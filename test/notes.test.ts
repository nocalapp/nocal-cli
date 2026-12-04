import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable } from "node:stream";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { encodeCursor } from "../src/paging.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

// The exact string the API sends. The CLI must pass it back unchanged.
const LAST_MODIFIED = "2026-10-09T14:03:27.123456Z";

const NOTE = {
  id: "a1b2c3d4e5f60718293a4b5c6d7e8f90",
  user: 42,
  type: "ADHOC",
  title: "Plan",
  content: "<h1>Plan</h1>",
  content_length: 4,
  content_raw_length: 4,
  creation_date: "2026-10-01T09:00:00.000001Z",
  last_modified_date: LAST_MODIFIED,
  associated_event: null,
  associated_date: null,
  associated_week: null,
  is_pinned: false,
  ordinal: null,
  folder_id: "f1",
  sort_key: "a",
  source: "web",
  source_client: null,
};

const SUMMARY = {
  id: "a1b2c3d4e5f60718293a4b5c6d7e8f90",
  title: "Plan",
  type: "ADHOC",
  folder_id: "f1",
  creation_date: "2026-10-01T09:00:00.000001Z",
  last_modified_date: LAST_MODIFIED,
  associated_date: null,
  associated_week: null,
  associated_event: null,
  is_pinned: false,
};

const ITEM = { ...NOTE, content: undefined, folder_breadcrumbs: [], ai_sources: [] };

function run(argv: string[], handler: FetchHandler, extra: { tty?: boolean; stdin?: Readable } = {}) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({
    env: { NOCAL_TOKEN: "t" },
    fetch: fetch as unknown as typeof globalThis.fetch,
    tty: extra.tty,
    ...(extra.stdin ? { stdin: extra.stdin } : {}),
  });
  return { ...env, fetch, code: main(argv, env.runtime) };
}

const page = (results: unknown[], next: string | null = null) => ({ next, previous: null, results });

/** A drf-standardized-errors body, as the API sends it. */
const apiErrors = (code: string, detail: string, details?: Record<string, unknown>) => ({
  type: "client_error",
  errors: [{ code, detail, attr: null, ...(details ? { details } : {}) }],
});

describe("nocal notes list", () => {
  it("prints {items, next} with the curated note shape", async () => {
    const r = run(["notes", "list"], (url) => {
      expect(url.pathname).toBe("/notes/");
      return jsonResponse(200, page([ITEM]));
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ items: [SUMMARY], next: null });
  });

  it("maps --limit and --cursor to per_page and page, and next to a cursor", async () => {
    const r = run(["notes", "list", "--limit", "2", "--cursor", encodeCursor(3, 2)], (url) => {
      expect(url.searchParams.get("per_page")).toBe("2");
      expect(url.searchParams.get("page")).toBe("3");
      return jsonResponse(200, page([ITEM], "https://api.nocal.app/notes/?page=4&per_page=2"));
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text).next).toBe(encodeCursor(4, 2));
  });

  it("keeps the cursor's page size when --limit is left out", async () => {
    const r = run(["notes", "list", "--cursor", encodeCursor(2, 5)], (url) => {
      expect(url.searchParams.get("per_page")).toBe("5");
      expect(url.searchParams.get("page")).toBe("2");
      return jsonResponse(200, page([ITEM]));
    });
    expect(await r.code).toBe(0);
  });

  it("exits 4 when the API sends a next link with no page number", async () => {
    const r = run(["notes", "list"], () => jsonResponse(200, page([ITEM], "https://api.nocal.app/notes/?cursor=xyz")));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.code).toBe("api_error");
  });

  it("sends the folder, unfiled and trash filters", async () => {
    const a = run(["notes", "list", "--folder", "f1", "--include-trash"], (url) => {
      expect(url.searchParams.get("folder_id")).toBe("f1");
      expect(url.searchParams.get("include_trash")).toBe("true");
      return jsonResponse(200, page([]));
    });
    expect(await a.code).toBe(0);
    const b = run(["notes", "list", "--unfiled"], (url) => {
      expect(url.searchParams.has("folder_id")).toBe(true);
      expect(url.searchParams.get("folder_id")).toBe("");
      return jsonResponse(200, page([]));
    });
    expect(await b.code).toBe(0);
  });

  it("searches with --query", async () => {
    const r = run(["notes", "list", "--query", "standup"], (url) => {
      expect(url.pathname).toBe("/notes/search/");
      expect(url.searchParams.get("q")).toBe("standup");
      return jsonResponse(200, page([{ title_snippet: "x", content_snippet: "y", note: ITEM }]));
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ items: [SUMMARY], next: null });
  });

  it("prints an empty list as {items: [], next: null}, and text on a terminal", async () => {
    const a = run(["notes", "list"], () => jsonResponse(200, page([])));
    expect(await a.code).toBe(0);
    expect(JSON.parse(a.stdout.text)).toEqual({ items: [], next: null });
    const b = run(["notes", "list"], () => jsonResponse(200, page([])), { tty: true });
    expect(await b.code).toBe(0);
    expect(b.stdout.text).toBe("No notes.\n");
  });

  it("strips control characters from ids and dates in the terminal lines", async () => {
    const bad = { ...ITEM, id: "a1\u001b]0;x\u0007b", last_modified_date: "2026\u001b[2J" };
    const r = run(["notes", "list"], () => jsonResponse(200, page([bad])), { tty: true });
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("a1]0;xb  2026[2J  Plan\n");
  });

  it("strips control characters from the id in the create and edit lines", async () => {
    const bad = { ...NOTE, id: "n\u001b[31m1" };
    const a = run(["notes", "create", "--title", "Plan"], () => jsonResponse(201, bad), { tty: true });
    expect(await a.code).toBe(0);
    expect(a.stdout.text).toBe("Created note n[31m1: Plan\n");
    const b = run(["notes", "edit", NOTE.id, "--title", "Plan"], () => jsonResponse(200, bad), { tty: true });
    expect(await b.code).toBe(0);
    expect(b.stdout.text).toMatch(/^Updated note n\[31m1 \(last modified /);
  });

  it("prints one line per note and the next cursor on a terminal", async () => {
    const r = run(["notes", "list"], () => jsonResponse(200, page([ITEM], "https://api.nocal.app/notes/?page=2")), {
      tty: true,
    });
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(`a1b2c3d4e5f60718293a4b5c6d7e8f90  ${LAST_MODIFIED}  Plan\nMore: --cursor ${encodeCursor(2, null)}\n`);
  });

  it.each([
    [["notes", "list", "--limit", "0"]],
    [["notes", "list", "--limit", "101"]],
    [["notes", "list", "--cursor", "abc"]],
    [["notes", "list", "--cursor", "2"]],
    [["notes", "list", "--cursor", Buffer.from('{"v":2,"page":2,"per_page":null}').toString("base64url")]],
    [["notes", "list", "--cursor", encodeCursor(2, 5), "--limit", "10"]],
    [["notes", "list", "--cursor", encodeCursor(2, null), "--limit", "10"]],
    [["notes", "list", "--folder", "f1", "--unfiled"]],
    [["notes", "list", "--query", "x", "--folder", "f1"]],
  ])("%j is a usage error (exit 2) with no request", async (argv) => {
    const r = run(argv, () => {
      throw new Error("no request expected");
    });
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
    expect(JSON.parse(r.stderr.text).error.code).toBe("usage");
  });

  it("exits 4 on an API error", async () => {
    const r = run(["notes", "list", "--folder", "nope"], () => jsonResponse(404, apiErrors("not_found", "Not found.")));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "api_error", status: 404 });
  });
});

describe("nocal notes get", () => {
  const withMarkdown = { ...NOTE, content_markdown: "# Plan\n\n- one\n" };

  it("asks for Markdown and prints the note with content_markdown as JSON", async () => {
    const r = run(["notes", "get", "a1b2c3d4e5f60718293a4b5c6d7e8f90"], (url) => {
      expect(url.pathname).toBe("/notes/a1b2c3d4e5f60718293a4b5c6d7e8f90/");
      expect(url.searchParams.get("content_format")).toBe("markdown");
      return jsonResponse(200, withMarkdown);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ ...SUMMARY, content_markdown: "# Plan\n\n- one\n" });
  });

  it("prints only the Markdown on a terminal", async () => {
    const r = run(["notes", "get", "a1b2c3d4e5f60718293a4b5c6d7e8f90"], () => jsonResponse(200, withMarkdown), { tty: true });
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("# Plan\n\n- one\n");
  });

  it.each([
    ["d:2026-10-09", "/notes/d:2026-10-09/"],
    ["w:2026-10-05", "/notes/w:2026-10-05/"],
    ["e:abc_DEF-1", "/notes/e:abc_DEF-1/"],
  ])("resolves %s without a redirect, then reads the real note", async (ref, path) => {
    const seen: string[] = [];
    const r = run(["notes", "get", ref], (url) => {
      seen.push(url.pathname + url.search);
      if (url.pathname === path) {
        expect(url.searchParams.get("redirect")).toBe("false");
        return jsonResponse(200, { ...NOTE, id: "d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0", type: "DAILY" });
      }
      expect(url.pathname).toBe("/notes/d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0/");
      return jsonResponse(200, { ...withMarkdown, id: "d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0", type: "DAILY" });
    });
    expect(await r.code).toBe(0);
    expect(seen).toEqual([`${path}?redirect=false`, "/notes/d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0/?content_format=markdown"]);
    expect(JSON.parse(r.stdout.text)).toMatchObject({ id: "d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0", type: "DAILY" });
  });

  it.each(["../me", "recent", "trash", "search", "pins", "export", "aB3dE9", "..", "e:"])(
    "refuses %j, which is not a note id (exit 2, no request)",
    async (ref) => {
      const r = run(["notes", "get", ref], () => jsonResponse(200, {}));
      expect(await r.code).toBe(2);
      expect(r.fetch).not.toHaveBeenCalled();
    },
  );

  it("exits 4 when the API sends no content_markdown (no Markdown support yet)", async () => {
    const r = run(["notes", "get", "a1b2c3d4e5f60718293a4b5c6d7e8f90"], () => jsonResponse(200, NOTE));
    expect(await r.code).toBe(4);
    expect(r.stdout.text).toBe("");
    expect(JSON.parse(r.stderr.text).error).toEqual({
      code: "api_error",
      message: "This nocal API does not support Markdown notes yet. Update the server or try again later.",
    });
  });

  it("drops terminal escapes from the body on a terminal, and keeps them in JSON", async () => {
    const markdown = "# Plan\n\tone\r\n\u001b]52;c;cGF3bmVk\u0007two\u202e\n";
    const a = run(["notes", "get", "a1b2c3d4e5f60718293a4b5c6d7e8f90"], () => jsonResponse(200, { ...NOTE, content_markdown: markdown }), { tty: true });
    expect(await a.code).toBe(0);
    expect(a.stdout.text).toBe("# Plan\n\tone\n]52;c;cGF3bmVktwo\n");
    const b = run(["notes", "get", "a1b2c3d4e5f60718293a4b5c6d7e8f90"], () => jsonResponse(200, { ...NOTE, content_markdown: markdown }));
    expect(await b.code).toBe(0);
    expect(JSON.parse(b.stdout.text).content_markdown).toBe(markdown);
  });

  it("exits 4 with status 404 and the API's body for a missing note", async () => {
    const body = apiErrors("not_found", "Not found.");
    const r = run(["notes", "get", "ffffffffffffffffffffffffffffffff"], () => jsonResponse(404, body));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toEqual({
      code: "api_error",
      message: "HTTP 404: Not found.",
      status: 404,
      details: body,
    });
  });

  it("exits 4 with status 503 when the note converter is down", async () => {
    const r = run(["notes", "get", "a1b2c3d4e5f60718293a4b5c6d7e8f90"], () =>
      jsonResponse(503, { type: "server_error", errors: [{ code: "ydoc_sync_failed", detail: "Try later.", attr: null }] }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "api_error", status: 503, message: "HTTP 503: Try later." });
  });
});

describe("nocal notes create", () => {
  let dir: string;
  beforeAll(async () => {
    dir = await mkdtemp(join(tmpdir(), "nocal-notes-"));
  });
  afterAll(async () => {
    await rm(dir, { recursive: true, force: true });
  });

  it("creates a note from a Markdown file in a folder", async () => {
    const file = join(dir, "plan.md");
    await writeFile(file, "# Plan\n");
    const r = run(["notes", "create", "--title", "Plan", "--folder", "f1", "--file", file], (url, init) => {
      expect(url.pathname).toBe("/notes/");
      expect(init.method).toBe("POST");
      expect(JSON.parse(init.body as string)).toEqual({ title: "Plan", content_markdown: "# Plan\n", folder_id: "f1" });
      return jsonResponse(201, NOTE);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual(SUMMARY);
  });

  it("reads the body from stdin with --file -", async () => {
    const r = run(
      ["notes", "create", "--title", "Plan", "--file", "-"],
      (_url, init) => {
        expect(JSON.parse(init.body as string)).toEqual({ title: "Plan", content_markdown: "from stdin" });
        return jsonResponse(201, NOTE);
      },
      { stdin: Readable.from([Buffer.from("from stdin")]), tty: true },
    );
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("Created note a1b2c3d4e5f60718293a4b5c6d7e8f90: Plan\n");
  });

  it("creates an empty note without --file", async () => {
    const r = run(["notes", "create", "--title", "Empty"], (_url, init) => {
      expect(JSON.parse(init.body as string)).toEqual({ title: "Empty" });
      return jsonResponse(201, { ...NOTE, title: "Empty" });
    });
    expect(await r.code).toBe(0);
  });

  it("needs --title (exit 2)", async () => {
    const r = run(["notes", "create"], () => jsonResponse(201, NOTE));
    expect(await r.code).toBe(2);
  });

  it("exits 2 when the file cannot be read", async () => {
    const r = run(["notes", "create", "--title", "x", "--file", join(dir, "missing.md")], () => jsonResponse(201, NOTE));
    expect(await r.code).toBe(2);
    expect(JSON.parse(r.stderr.text).error.message).toMatch(/^Could not read --file file/);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("exits 4 on a validation error, with the API's body in details", async () => {
    const body = { type: "validation_error", errors: [{ code: "note_too_large", detail: "Too large.", attr: null }] };
    const r = run(["notes", "create", "--title", "x"], () => jsonResponse(400, body));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ status: 400, details: body });
  });
});

describe("nocal notes edit", () => {
  const stdin = (text: string) => Readable.from([Buffer.from(text)]);

  it("needs --expected-last-modified or --force with --file (exit 2, no request)", async () => {
    const r = run(["notes", "edit", "a1b2c3d4e5f60718293a4b5c6d7e8f90", "--file", "-"], () => jsonResponse(200, NOTE), { stdin: stdin("x") });
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
    const error = JSON.parse(r.stderr.text).error;
    expect(error.code).toBe("usage");
    expect(error.message).toMatch(/nocal notes get <id> --json/);
    expect(error.message).toMatch(/--force/);
  });

  it("with --force, reads last_modified_date first, then PATCHes content_markdown with it unchanged", async () => {
    const calls: string[] = [];
    const r = run(
      ["notes", "edit", "a1b2c3d4e5f60718293a4b5c6d7e8f90", "--file", "-", "--force"],
      (url, init) => {
        calls.push(`${init.method} ${url.pathname}${url.search}`);
        if (init.method === "GET") return jsonResponse(200, NOTE);
        expect(JSON.parse(init.body as string)).toEqual({
          content_markdown: "# New\n",
          expected_last_modified: LAST_MODIFIED,
        });
        return jsonResponse(200, { ...NOTE, last_modified_date: "2026-10-09T14:05:00.000002Z" });
      },
      { stdin: stdin("# New\n") },
    );
    expect(await r.code).toBe(0);
    // The plain GET: no content_format, so it needs no Markdown conversion.
    expect(calls).toEqual(["GET /notes/a1b2c3d4e5f60718293a4b5c6d7e8f90/", "PATCH /notes/a1b2c3d4e5f60718293a4b5c6d7e8f90/"]);
    expect(JSON.parse(r.stdout.text)).toEqual({ ...SUMMARY, last_modified_date: "2026-10-09T14:05:00.000002Z" });
  });

  it("uses --expected-last-modified as given and skips the read", async () => {
    const given = "2026-10-09T14:00:00.000001+00:00";
    const r = run(
      ["notes", "edit", "a1b2c3d4e5f60718293a4b5c6d7e8f90", "--file", "-", "--title", "New title", "--expected-last-modified", given],
      (_url, init) => {
        expect(init.method).toBe("PATCH");
        expect(JSON.parse(init.body as string)).toEqual({
          title: "New title",
          content_markdown: "body",
          expected_last_modified: given,
        });
        return jsonResponse(200, { ...NOTE, title: "New title" });
      },
      { stdin: stdin("body"), tty: true },
    );
    expect(await r.code).toBe(0);
    expect(r.fetch).toHaveBeenCalledTimes(1);
    expect(r.stdout.text).toBe(`Updated note a1b2c3d4e5f60718293a4b5c6d7e8f90 (last modified ${LAST_MODIFIED})\n`);
  });

  it("changes only the title without a body or a conflict check", async () => {
    const r = run(["notes", "edit", "a1b2c3d4e5f60718293a4b5c6d7e8f90", "--title", "Renamed"], (_url, init) => {
      expect(init.method).toBe("PATCH");
      expect(JSON.parse(init.body as string)).toEqual({ title: "Renamed" });
      return jsonResponse(200, { ...NOTE, title: "Renamed" });
    });
    expect(await r.code).toBe(0);
    expect(r.fetch).toHaveBeenCalledTimes(1);
  });

  it("edits a daily note by d: id with --force, using the resolved last_modified_date", async () => {
    const calls: string[] = [];
    const r = run(
      ["notes", "edit", "d:2026-10-09", "--file", "-", "--force"],
      (url, init) => {
        calls.push(`${init.method} ${url.pathname}`);
        if (init.method === "GET") return jsonResponse(200, { ...NOTE, id: "d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0", type: "DAILY" });
        expect(JSON.parse(init.body as string).expected_last_modified).toBe(LAST_MODIFIED);
        return jsonResponse(200, { ...NOTE, id: "d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0", type: "DAILY" });
      },
      { stdin: stdin("today") },
    );
    expect(await r.code).toBe(0);
    expect(calls).toEqual(["GET /notes/d:2026-10-09/", "PATCH /notes/d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0/"]);
  });

  it("exits 6 with code conflict and current_last_modified on a 409, and never retries", async () => {
    const current = "2026-10-09T14:04:00.000009Z";
    const body = apiErrors("content_conflict", "The note changed.", { current_last_modified: current });
    const r = run(
      ["notes", "edit", "a1b2c3d4e5f60718293a4b5c6d7e8f90", "--file", "-", "--expected-last-modified", LAST_MODIFIED],
      () => jsonResponse(409, body),
      { stdin: stdin("x") },
    );
    expect(await r.code).toBe(6);
    expect(r.fetch).toHaveBeenCalledTimes(1);
    expect(JSON.parse(r.stderr.text)).toEqual({
      error: {
        code: "conflict",
        message: `Note a1b2c3d4e5f60718293a4b5c6d7e8f90 changed since ${LAST_MODIFIED}. Its last_modified_date is now ${current}. Read it again, merge your change, and edit again.`,
        status: 409,
        details: body,
        current_last_modified: current,
      },
    });
  });

  it("treats another 409 as a plain API error (exit 4)", async () => {
    const r = run(["notes", "edit", "a1b2c3d4e5f60718293a4b5c6d7e8f90", "--title", "x"], () => jsonResponse(409, apiErrors("other", "Nope.")));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.code).toBe("api_error");
  });

  it("exits 4 on 404 and 503", async () => {
    const a = run(["notes", "edit", "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee", "--file", "-", "--force"], () => jsonResponse(404, apiErrors("not_found", "Not found.")), {
      stdin: stdin("x"),
    });
    expect(await a.code).toBe(4);
    expect(JSON.parse(a.stderr.text).error.status).toBe(404);
    const b = run(
      ["notes", "edit", "a1b2c3d4e5f60718293a4b5c6d7e8f90", "--file", "-", "--expected-last-modified", LAST_MODIFIED],
      () => jsonResponse(503, apiErrors("service_unavailable", "Try later.")),
      { stdin: stdin("x") },
    );
    expect(await b.code).toBe(4);
    expect(JSON.parse(b.stderr.text).error.status).toBe(503);
  });

  it.each([
    [["notes", "edit", "a1b2c3d4e5f60718293a4b5c6d7e8f90"]],
    [["notes", "edit", "a1b2c3d4e5f60718293a4b5c6d7e8f90", "--title", "x", "--expected-last-modified", LAST_MODIFIED]],
    [["notes", "edit", "a1b2c3d4e5f60718293a4b5c6d7e8f90", "--title", "x", "--force"]],
    [["notes", "edit", "a1b2c3d4e5f60718293a4b5c6d7e8f90", "--file", "-", "--force", "--expected-last-modified", LAST_MODIFIED]],
  ])("%j is a usage error (exit 2) with no request", async (argv) => {
    const r = run(argv, () => jsonResponse(200, NOTE));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });
});
