import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable } from "node:stream";
import { Command } from "commander";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { createContext } from "../src/context.js";
import { registerSpecCommands, toText } from "../src/spec/run.js";
import type { CommandSpec } from "../src/spec/types.js";
import { API, fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

const F = "f".repeat(32);
const N = "n".repeat(32);

function setup(handler: FetchHandler, options: { tty?: boolean; stdin?: NodeJS.ReadableStream } = {}) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({
    env: { NOCAL_TOKEN: "t" },
    fetch: fetch as unknown as typeof globalThis.fetch,
    tty: options.tty,
    ...(options.stdin ? { stdin: options.stdin } : {}),
  });
  return { ...env, fetch };
}

/** A stdin that is a terminal and answers with `text`. */
function ttyStdin(text: string): NodeJS.ReadableStream {
  const stream = Readable.from([text]);
  return Object.assign(stream, { isTTY: true });
}

function bodyOf(init: RequestInit): unknown {
  return JSON.parse(String(init.body));
}

let dir: string;
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "nocal-gen-"));
});
afterEach(() => {
  rmSync(dir, { recursive: true, force: true });
});

describe("empty responses and destructive commands", () => {
  it("notes delete --yes sends DELETE and prints ok plus the path id", async () => {
    const { runtime, stdout, fetch } = setup((url, init) => {
      expect(init.method).toBe("DELETE");
      expect(url.pathname).toBe(`/notes/${N}/`);
      expect(url.search).toBe("");
      return new Response(null, { status: 204 });
    });
    expect(await main(["notes", "delete", N, "--yes"], runtime)).toBe(0);
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(JSON.parse(stdout.text)).toEqual({ ok: true, id: N });
  });

  it("without --yes and without a terminal, exits 2 with confirmation_required and sends nothing", async () => {
    const { runtime, stderr, fetch } = setup(() => new Response(null, { status: 204 }));
    expect(await main(["notes", "delete", N], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
    const error = JSON.parse(stderr.text).error;
    expect(error.code).toBe("confirmation_required");
    expect(error.message).toContain(`nocal notes delete ${N} --yes`);
  });

  it("on a terminal, asks and goes ahead on y", async () => {
    const { runtime, stdout, stderr, fetch } = setup(() => new Response(null, { status: 204 }), { tty: true, stdin: ttyStdin("y\n") });
    expect(await main(["notes", "delete", N], runtime)).toBe(0);
    expect(stderr.text).toContain("[y/N]");
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(stdout.text).toBe("Done.\n");
  });

  it("on a terminal, anything but y cancels with exit 1", async () => {
    const { runtime, stderr, fetch } = setup(() => new Response(null, { status: 204 }), { tty: true, stdin: ttyStdin("n\n") });
    expect(await main(["notes", "delete", N], runtime)).toBe(1);
    expect(fetch).not.toHaveBeenCalled();
    expect(stderr.text).toContain("Cancelled.");
  });
});

describe("lists", () => {
  it("a DRF page prints items, a cursor and count; the cursor reads the next page", async () => {
    const seen: string[] = [];
    const { runtime, stdout } = setup((url) => {
      seen.push(url.search);
      return jsonResponse(200, {
        count: 3,
        next: url.searchParams.get("page") ? null : `${API}/folders/${F}/notes/?page=2&per_page=2`,
        previous: null,
        results: [{ id: "a", title: "A" }],
      });
    });
    expect(await main(["folders", "notes", "list", F, "--limit", "2"], runtime)).toBe(0);
    const first = JSON.parse(stdout.text);
    expect(first.items).toEqual([{ id: "a", title: "A" }]);
    expect(first.count).toBe(3);
    expect(typeof first.next).toBe("string");

    const second = setup((url) => {
      seen.push(url.search);
      return jsonResponse(200, { count: 3, next: null, previous: null, results: [] });
    });
    expect(await main(["folders", "notes", "list", F, "--cursor", first.next], second.runtime)).toBe(0);
    expect(JSON.parse(second.stdout.text)).toEqual({ items: [], next: null, count: 3 });
    expect(seen).toEqual(["?per_page=2", "?per_page=2&page=2"]);
  });

  it("a before-style list pages from the last id", async () => {
    const seen: string[] = [];
    const { runtime, stdout } = setup((url) => {
      seen.push(url.search);
      return jsonResponse(200, { runs: [{ id: "r1", kind: "ask" }], has_more: true });
    });
    expect(await main(["runs", "list", "--limit", "1"], runtime)).toBe(0);
    const first = JSON.parse(stdout.text);
    expect(first.items).toEqual([{ id: "r1", kind: "ask" }]);
    expect(first.next).toEqual(expect.any(String));

    const second = setup((url) => {
      seen.push(url.search);
      return jsonResponse(200, { runs: [], has_more: false });
    });
    expect(await main(["runs", "list", "--cursor", first.next], second.runtime)).toBe(0);
    expect(JSON.parse(second.stdout.text)).toEqual({ items: [], next: null });
    expect(seen).toEqual(["?limit=1", "?limit=1&before=r1"]);
  });

  it("caps --limit at the API's page size from the manifest", async () => {
    const { runtime, stderr, fetch } = setup(() => jsonResponse(200, { runs: [], has_more: false }));
    expect(await main(["runs", "list", "--limit", "51"], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
    expect(JSON.parse(stderr.text).error.code).toBe("usage");
    const ok = setup(() => jsonResponse(200, { runs: [], has_more: false }));
    expect(await main(["runs", "list", "--limit", "50"], ok.runtime)).toBe(0);
  });

  it("refuses a page cursor on a before-style list", async () => {
    const { runtime, stderr, fetch } = setup(() => jsonResponse(200, {}));
    const pageCursor = Buffer.from(JSON.stringify({ v: 1, page: 2, per_page: null })).toString("base64url");
    expect(await main(["runs", "list", "--cursor", pageCursor], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
    expect(JSON.parse(stderr.text).error.code).toBe("usage");
  });

  it("a bare array prints items and a null next", async () => {
    const { runtime, stdout } = setup(() => jsonResponse(200, [{ id: 1, event_uid: "u" }]));
    expect(await main(["folders", "events", "list", F], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({ items: [{ id: 1, event_uid: "u" }], next: null });
  });

  it("prints a list as columns on a terminal", async () => {
    const { runtime, stdout } = setup(
      () =>
        jsonResponse(200, {
          count: 1,
          next: `${API}/notes/trash/?page=2`,
          previous: null,
          results: [{ id: "a", title: "Old\u001b[31m", deleted_at: "2026-12-01" }],
        }),
      { tty: true },
    );
    expect(await main(["notes", "trash", "list"], runtime)).toBe(0);
    expect(stdout.text).toMatch(/^a {2}Old\[31m {2}2026-12-01\nMore: --cursor \S+\n$/);
  });
});

describe("request bodies", () => {
  it("builds a JSON body from flags and -F fields", async () => {
    const { runtime, stdout } = setup((url, init) => {
      expect(init.method).toBe("POST");
      expect(url.pathname).toBe("/folders/");
      expect(bodyOf(init)).toEqual({ name: "Work", is_space: true, sort_key: "a", tags: [1, 2] });
      return jsonResponse(201, { id: F, name: "Work" });
    });
    expect(await main(["folders", "create", "--name", "Work", "--is-space", "-f", "sort_key=a", "-F", "tags[]=1", "-F", "tags[]=2"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({ id: F, name: "Work" });
  });

  it("refuses a missing required field before any request", async () => {
    const { runtime, stderr, fetch } = setup(() => jsonResponse(201, {}));
    expect(await main(["folders", "create"], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
    expect(JSON.parse(stderr.text).error.message).toBe("The name field is required. Pass --name.");
  });

  it("refuses a value outside an enum's choices", async () => {
    const { runtime, fetch } = setup(() => jsonResponse(201, {}));
    expect(await main(["notes", "import", "--file", "x.zip", "--duplicate-strategy", "merge"], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
  });

  it("an optional boolean is a switch: --x sends true, --no-x sends false, neither sends nothing", async () => {
    const bodies: unknown[] = [];
    for (const args of [["--is-space"], ["--no-is-space"], []]) {
      const { runtime } = setup((_url, init) => {
        bodies.push(bodyOf(init));
        return jsonResponse(200, { id: F });
      });
      expect(await main(["folders", "update", F, "--name", "n", ...args], runtime)).toBe(0);
    }
    expect(bodies).toEqual([{ name: "n", is_space: true }, { name: "n", is_space: false }, { name: "n" }]);
  });

  it("a switch takes no value", async () => {
    const { runtime, fetch } = setup(() => jsonResponse(201, {}));
    expect(await main(["folders", "create", "--name", "x", "--is-space", "yes"], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
  });

  it("a required boolean still takes true or false", async () => {
    const { runtime } = setup((_url, init) => {
      expect(bodyOf(init)).toEqual({ event_uid: "u1", calendar_id: "c1", is_recurring: false });
      return jsonResponse(201, { id: "s1" });
    });
    expect(await main(["folders", "events", "add", F, "--event-uid", "u1", "--calendar", "c1", "--is-recurring", "false"], runtime)).toBe(0);
  });

  it("null sends JSON null for a nullable field, and moves a folder to the root", async () => {
    const { runtime } = setup((_url, init) => {
      expect(bodyOf(init)).toEqual({ parent_id: null, icon: "null-ish" });
      return jsonResponse(200, { id: F, parent_id: null });
    });
    expect(await main(["folders", "update", F, "--parent", "null", "--icon", "null-ish"], runtime)).toBe(0);
  });

  it("null is a plain string for a field that does not take null", async () => {
    const { runtime } = setup((_url, init) => {
      expect(bodyOf(init)).toEqual({ name: "null" });
      return jsonResponse(200, { id: F });
    });
    expect(await main(["folders", "update", F, "--name", "null"], runtime)).toBe(0);
  });

  it("renamed id flags: --parent and --template send parent_id and template_id", async () => {
    const { runtime } = setup((_url, init) => {
      expect(bodyOf(init)).toEqual({ name: "n", parent_id: "p1", template_id: "t1" });
      return jsonResponse(201, { id: F });
    });
    expect(await main(["folders", "create", "--name", "n", "--parent", "p1", "--template", "t1"], runtime)).toBe(0);
  });

  it("reads --input from stdin and adds flags on top", async () => {
    const { runtime } = setup(
      (_url, init) => {
        expect(bodyOf(init)).toEqual({ name: "From flag", purpose: "p" });
        return jsonResponse(201, { id: F });
      },
      { stdin: Readable.from(['{"name":"From input","purpose":"p"}']) },
    );
    expect(await main(["folders", "create", "--input", "-", "--name", "From flag"], runtime)).toBe(0);
  });

  it("sends a repeatable array flag", async () => {
    const spec: CommandSpec = {
      operationId: "things_batch",
      command: ["things", "batch"],
      method: "POST",
      path: "/things/batch/",
      summary: "Get things.",
      description: "Get things.",
      scopes: ["notes:read"],
      pathParams: [],
      query: [],
      body: {
        contentType: "json",
        required: true,
        inputOnly: false,
        fields: [{ name: "ids", flag: "ids", type: "array", itemType: "string", required: true }],
      },
      response: { kind: "json" },
      destructive: false,
    };
    const module = (program: Command, ctx: ReturnType<typeof createContext>) => registerSpecCommands(program, ctx, [spec]);
    const { runtime } = setup((url, init) => {
      expect(url.pathname).toBe("/things/batch/");
      expect(bodyOf(init)).toEqual({ ids: ["e1", "e2"] });
      return jsonResponse(200, { things: [] });
    });
    expect(await main(["things", "batch", "--ids", "e1", "--ids", "e2"], runtime, { modules: [module] })).toBe(0);
  });

  it("drops a body the manifest marks as none", async () => {
    const { runtime } = setup((url, init) => {
      expect(url.pathname).toBe(`/folders/${F}/restore/`);
      expect(init.body).toBeUndefined();
      return jsonResponse(200, { id: F });
    });
    expect(await main(["folders", "restore", F], runtime)).toBe(0);
  });

  it("uploads a file as multipart form data", async () => {
    const file = join(dir, "notes.zip");
    writeFileSync(file, Buffer.from([1, 2, 3]));
    const { runtime, stdout } = setup(async (url, init) => {
      expect(url.pathname).toBe("/notes/import/");
      const form = init.body as FormData;
      expect(form).toBeInstanceOf(FormData);
      expect((init.headers as Record<string, string>)["Content-Type"]).toBeUndefined();
      const upload = form.get("file") as File;
      expect(upload.name).toBe("notes.zip");
      expect([...new Uint8Array(await upload.arrayBuffer())]).toEqual([1, 2, 3]);
      expect(form.get("duplicate_strategy")).toBe("new");
      return jsonResponse(200, { created: 1 });
    });
    expect(await main(["notes", "import", "--file", file, "--duplicate-strategy", "new"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({ created: 1 });
  });
});

describe("file downloads", () => {
  const zip = () =>
    new Response(new Uint8Array([80, 75, 3, 4]), { status: 200, headers: { "content-type": "application/zip" } });

  it("writes the file to --output and prints path and bytes", async () => {
    const out = join(dir, "export.zip");
    const { runtime, stdout } = setup((url, init) => {
      expect(url.pathname).toBe("/notes/export/");
      expect((init.headers as Record<string, string>).Accept).toBe("*/*");
      return zip();
    });
    expect(await main(["notes", "export", "--output", out], runtime)).toBe(0);
    expect([...readFileSync(out)]).toEqual([80, 75, 3, 4]);
    expect(JSON.parse(stdout.text)).toEqual({ path: out, bytes: 4 });
  });

  it("writes the bytes to stdout with --output -", async () => {
    const { runtime, stdout } = setup(() => zip());
    expect(await main(["notes", "export", "--output", "-"], runtime)).toBe(0);
    expect(stdout.chunks).toHaveLength(1);
    expect([...(stdout.chunks[0] as unknown as Uint8Array)]).toEqual([80, 75, 3, 4]);
  });

  it("needs --output", async () => {
    const { runtime, fetch } = setup(() => zip());
    expect(await main(["notes", "export"], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
  });

  it("maps an error body on a download like any other error", async () => {
    const { runtime, stderr } = setup(() => jsonResponse(400, { error: "Unsupported export format: x" }));
    expect(await main(["notes", "export", "--format", "x", "--output", join(dir, "x.zip")], runtime)).toBe(4);
    expect(JSON.parse(stderr.text).error).toMatchObject({ code: "api_error", status: 400 });
  });
});

describe("errors and objects", () => {
  it("maps a missing scope to insufficient_scope, like curated commands", async () => {
    const { runtime, stderr } = setup(() => jsonResponse(403, { detail: "Missing required scope: folders:write" }));
    expect(await main(["folders", "create", "--name", "x"], runtime)).toBe(4);
    expect(JSON.parse(stderr.text).error.code).toBe("insufficient_scope");
  });

  it("prints an object as key: value lines on a terminal", () => {
    expect(toText({}, { id: "a", body: "line 1\nline 2", tags: [1, 2], parent: null })).toBe(
      "id: a\nbody:\n  line 1\n  line 2\ntags: [2 items]\nparent: -",
    );
  });

  it("wraps a JSON value that is not an object", async () => {
    const { runtime, stdout } = setup(() => jsonResponse(200, null));
    expect(await main(["agent-context", "get"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({ value: null });
  });
});

describe("registerSpecCommands", () => {
  const spec: CommandSpec = {
    operationId: "thing_get",
    command: ["things", "get"],
    method: "GET",
    path: "/things/{id}/",
    summary: "Get a thing.",
    description: "Get a thing.",
    scopes: ["notes:read"],
    pathParams: [{ name: "id" }],
    query: [{ name: "depth", flag: "depth", type: "integer", required: true }],
    body: null,
    response: { kind: "json" },
    destructive: false,
  };

  it("refuses a generated command that would replace an existing one", () => {
    const program = new Command("nocal");
    program.command("things").command("get");
    const ctx = createContext(fakeRuntime().runtime, () => ({}));
    expect(() => registerSpecCommands(program, ctx, [spec])).toThrow(/clashes with an existing command/);
  });

  it("checks required and integer query flags before any request", async () => {
    const { runtime, stderr, fetch } = setup(() => jsonResponse(200, {}));
    const module = (program: Command, ctx: ReturnType<typeof createContext>) => registerSpecCommands(program, ctx, [spec]);
    expect(await main(["things", "get", "x"], runtime, { modules: [module] })).toBe(2);
    expect(JSON.parse(stderr.text).error.message).toBe("--depth is required.");
    stderr.chunks.length = 0;
    expect(await main(["things", "get", "x", "--depth", "two"], runtime, { modules: [module] })).toBe(2);
    expect(JSON.parse(stderr.text).error.message).toBe("--depth must be a whole number.");
    expect(fetch).not.toHaveBeenCalled();
  });
});

describe("reserved and removed names", () => {
  it("a blocked name is a hidden command that exits 2 with not_available_yet and names the fallback", async () => {
    const { runtime, stderr, fetch } = setup(() => jsonResponse(200, {}));
    expect(await main(["runs", "watch", "r1", "--follow"], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
    const error = JSON.parse(stderr.text).error;
    expect(error.code).toBe("not_available_yet");
    expect(error.reason).toBe("knox_only");
    expect(error.message).toContain("nocal api GET /agent/runs/<run_id>/events/");
    expect(error.message).toContain("nocal app");
  });

  it("hides blocked names and groups made only of them from help", async () => {
    const { runtime, stdout } = setup(() => jsonResponse(200, {}));
    expect(await main(["--help"], runtime)).toBe(0);
    expect(stdout.text).not.toMatch(/^\s+templates\b/m);
    expect(stdout.text).not.toMatch(/^\s+orgs\b/m);
    expect(stdout.text).toMatch(/^\s+folders\b/m);
    const runs = setup(() => jsonResponse(200, {}));
    expect(await main(["runs", "--help"], runs.runtime)).toBe(0);
    expect(runs.stdout.text).toMatch(/^\s+list\b/m);
    expect(runs.stdout.text).not.toMatch(/^\s+watch\b/m);
  });

  it("a removed name is a hidden command that exits 2 with command_removed", async () => {
    const { runtime, stderr } = setup(() => jsonResponse(200, {}));
    const module = (program: Command, ctx: ReturnType<typeof createContext>) =>
      registerSpecCommands(program, ctx, [], {}, { removed: [{ command: ["things", "frob"], message: "Use nocal things get." }] });
    expect(await main(["things", "frob", "x"], runtime, { modules: [module] })).toBe(2);
    expect(JSON.parse(stderr.text).error).toMatchObject({ code: "command_removed", message: "nocal things frob was removed. Use nocal things get." });
  });
});

describe("manifest help, confirm and preview", () => {
  it("folders list always sends flat=true and has no tree flags", async () => {
    const { runtime, stdout } = setup((url) => {
      expect(url.search).toBe("?flat=true");
      return jsonResponse(200, { count: 1, next: null, previous: null, results: [{ id: F, name: "A", parent_id: null }] });
    });
    expect(await main(["folders", "list"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text).items).toHaveLength(1);
    const bad = setup(() => jsonResponse(200, {}));
    expect(await main(["folders", "list", "--include-notes"], bad.runtime)).toBe(2);
  });

  it("folders delete asks with the manifest's confirm text", async () => {
    const { runtime, stderr, fetch } = setup(() => new Response(null, { status: 204 }));
    expect(await main(["folders", "delete", F], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
    expect(JSON.parse(stderr.text).error.message).toContain(
      `Move folder ${F} and all its notes and subfolders to the trash? (--contents-action unassign keeps the notes)`,
    );
  });

  it("notes clean asks first, but not with --dry-run", async () => {
    const { runtime, stderr, fetch } = setup(() => jsonResponse(200, { note_ids: [] }));
    expect(await main(["notes", "clean"], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
    expect(JSON.parse(stderr.text).error.code).toBe("confirmation_required");
    const preview = setup((_url, init) => {
      expect(bodyOf(init)).toEqual({ dry_run: true });
      return jsonResponse(200, { note_ids: ["n1"], count: 1, dry_run: true });
    });
    expect(await main(["notes", "clean", "--dry-run"], preview.runtime)).toBe(0);
  });

  it("help text has no HTML entities and no leading API route", async () => {
    for (const command of [["notes", "clean"], ["runs", "list"], ["agent-context", "get"]]) {
      const { runtime, stdout } = setup(() => jsonResponse(200, {}));
      expect(await main([...command, "--help"], runtime)).toBe(0);
      expect(stdout.text).not.toMatch(/&lt;|&gt;|&amp;/);
      expect(stdout.text.split("\n").slice(0, 4).join("\n")).not.toMatch(/`(GET|POST|PUT)/);
    }
  });
});

describe("file transfers", () => {
  const zip = () =>
    new Response(new Uint8Array([80, 75, 3, 4]), { status: 200, headers: { "content-type": "application/zip" } });

  it("a cut-off download leaves no file at --output", async () => {
    const out = join(dir, "export.zip");
    const { runtime } = setup(() => {
      const body = new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(new Uint8Array([1, 2]));
          controller.error(new Error("socket hang up"));
        },
      });
      return new Response(body, { status: 200, headers: { "content-type": "application/zip" } });
    });
    expect(await main(["notes", "export", "--output", out], runtime)).toBe(5);
    expect(() => readFileSync(out)).toThrow();
    expect(readdirSync(dir)).toEqual([]);
  });

  it("replaces an existing file only once the download is complete", async () => {
    const out = join(dir, "export.zip");
    writeFileSync(out, "old");
    const { runtime } = setup(() => zip());
    expect(await main(["notes", "export", "--output", out], runtime)).toBe(0);
    expect([...readFileSync(out)]).toEqual([80, 75, 3, 4]);
    expect(readdirSync(dir)).toEqual(["export.zip"]);
  });

  it("gives downloads and uploads at least 10 minutes", async () => {
    let timeoutMs: number | undefined;
    const original = AbortSignal.timeout;
    AbortSignal.timeout = (ms: number) => {
      timeoutMs = ms;
      return original.call(AbortSignal, ms);
    };
    try {
      const { runtime } = setup(() => zip());
      expect(await main(["notes", "export", "--output", join(dir, "a.zip")], runtime)).toBe(0);
      expect(timeoutMs).toBe(600_000);
      const short = setup(() => jsonResponse(200, { count: 0, next: null, previous: null, results: [] }));
      expect(await main(["notes", "recent"], short.runtime)).toBe(0);
      expect(timeoutMs).toBe(30_000);
    } finally {
      AbortSignal.timeout = original;
    }
  });
});
