import { Readable } from "node:stream";
import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { pinPositions } from "../src/commands/notes.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

const A = "a".repeat(32);
const B = "b".repeat(32);
const C = "c".repeat(32);
const D = "d".repeat(32);

function item(id: string, extra: Record<string, unknown> = {}) {
  return {
    id,
    user: 1,
    type: "ADHOC",
    title: `Note ${id[0]}`,
    content_length: 1,
    content_raw_length: 1,
    creation_date: "2026-12-01T09:00:00Z",
    last_modified_date: "2026-12-01T09:00:00.000001Z",
    associated_date: null,
    associated_week: null,
    associated_event: null,
    folder_id: null,
    folder_breadcrumbs: [],
    ordinal: null,
    is_pinned: false,
    pin_sort_key: null,
    source: "web",
    source_client: null,
    ai_sources: [],
    ...extra,
  };
}

const pinned = (id: string, ordinal: number, key: string) => item(id, { is_pinned: true, ordinal, pin_sort_key: key });

/** GET /folders/?include_notes=true: B pinned second (in a folder), A pinned first (unfiled), C not pinned. */
function tree() {
  return {
    tree: [{ id: "f1", name: "Work", parent_id: null, is_space: false, children: [], notes: [pinned(B, 1, "j"), item(C)] }],
    unfiled_notes: [pinned(A, 0, "i")],
    workspace_revision: 3,
  };
}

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

function ttyStdin(text: string) {
  return Object.assign(Readable.from([text]), { isTTY: true });
}

describe("nocal notes pin", () => {
  it("reads the pins, adds the new note last, and PUTs the whole list in order", async () => {
    let sent: unknown;
    const r = run(["notes", "pin", C], async (url, init) => {
      if (init.method === "PUT") {
        expect(url.pathname).toBe("/notes/pins/");
        sent = JSON.parse(String(init.body));
        return jsonResponse(200, [pinned(A, 0, "i"), pinned(B, 1, "j"), pinned(C, 2, "k")]);
      }
      expect(url.pathname).toBe("/folders/");
      expect(url.searchParams.get("include_notes")).toBe("true");
      return jsonResponse(200, tree());
    });
    expect(await r.code).toBe(0);
    expect(sent).toEqual({
      pinnedNotes: [
        { note_id: A, pin_sort_key: "i" },
        { note_id: B, after_id: A },
        { note_id: C, after_id: B },
      ],
    });
    const out = JSON.parse(r.stdout.text);
    expect(out.next).toBeNull();
    expect(out.items.map((n: { id: string }) => n.id)).toEqual([A, B, C]);
    expect(out.items[2]).toMatchObject({ id: C, is_pinned: true, title: "Note c" });
  });

  it("writes nothing when every note is already pinned", async () => {
    const r = run(["notes", "pin", B, A], (_url, init) => {
      if (init.method === "PUT") throw new Error("no write expected");
      return jsonResponse(200, tree());
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text).items.map((n: { id: string }) => n.id)).toEqual([A, B]);
    expect(r.fetch).toHaveBeenCalledTimes(1);
  });

  it("resolves a d: id to the note's real id", async () => {
    let sent: { pinnedNotes: Array<{ note_id: string }> } | undefined;
    const r = run(["notes", "pin", "d:2026-12-02"], async (url, init) => {
      if (url.pathname === "/notes/d:2026-12-02/") {
        expect(url.searchParams.get("redirect")).toBe("false");
        return jsonResponse(200, { ...item(D), content: "" });
      }
      if (init.method === "PUT") {
        sent = JSON.parse(String(init.body));
        return jsonResponse(200, []);
      }
      return jsonResponse(200, { tree: [], unfiled_notes: [] });
    });
    expect(await r.code).toBe(0);
    expect(sent).toEqual({ pinnedNotes: [{ note_id: D, ordinal: 0 }] });
  });

  it("refuses a bad id before any request", async () => {
    const r = run(["notes", "pin", "nope"], () => {
      throw new Error("no request expected");
    });
    expect(await r.code).toBe(2);
    expect(JSON.parse(r.stderr.text).error.code).toBe("usage");
  });

  it("passes an API error through (too many pins)", async () => {
    const r = run(["notes", "pin", C], (_url, init) =>
      init.method === "PUT" ? jsonResponse(400, { pinnedNotes: ["Ensure this field has no more than 10 elements."] }) : jsonResponse(200, tree()),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.message).toContain("no more than 10");
  });

  it("prints the pinned notes as lines on a terminal", async () => {
    const r = run(["notes", "pin", C], (_url, init) =>
      init.method === "PUT" ? jsonResponse(200, [pinned(C, 0, "i")]) : jsonResponse(200, { tree: [], unfiled_notes: [] }),
      { tty: true },
    );
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toContain(`${C}  2026-12-01T09:00:00.000001Z  Note c`);
  });
});

describe("nocal notes unpin", () => {
  it("removes the note and keeps the order of the rest", async () => {
    let sent: unknown;
    const r = run(["notes", "unpin", A], (_url, init) => {
      if (init.method === "PUT") {
        sent = JSON.parse(String(init.body));
        return jsonResponse(200, [pinned(B, 0, "j")]);
      }
      return jsonResponse(200, tree());
    });
    expect(await r.code).toBe(0);
    expect(sent).toEqual({ pinnedNotes: [{ note_id: B, pin_sort_key: "j" }] });
    expect(JSON.parse(r.stdout.text).items.map((n: { id: string }) => n.id)).toEqual([B]);
  });

  it("sends an empty list to unpin the last note", async () => {
    let sent: unknown;
    const r = run(["notes", "unpin", A, B], (_url, init) => {
      if (init.method === "PUT") {
        sent = JSON.parse(String(init.body));
        return jsonResponse(200, []);
      }
      return jsonResponse(200, tree());
    });
    expect(await r.code).toBe(0);
    expect(sent).toEqual({ pinnedNotes: [] });
    expect(JSON.parse(r.stdout.text)).toEqual({ items: [], next: null });
  });

  it("writes nothing for a note that is not pinned", async () => {
    const r = run(["notes", "unpin", C], (_url, init) => {
      if (init.method === "PUT") throw new Error("no write expected");
      return jsonResponse(200, tree());
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text).items).toHaveLength(2);
  });
});

describe("pinPositions", () => {
  it("gives the first pin ordinal 0 when it has no key, and chains the rest", () => {
    expect(pinPositions([A, B], new Map())).toEqual([
      { note_id: A, ordinal: 0 },
      { note_id: B, after_id: A },
    ]);
  });
});

describe("nocal notes trash restore", () => {
  it("POSTs operation=restore with the ids and prints ok", async () => {
    let sent: unknown;
    const r = run(["notes", "trash", "restore", A, B, A], (url, init) => {
      expect(url.pathname).toBe("/notes/trash/");
      expect(init.method).toBe("POST");
      sent = JSON.parse(String(init.body));
      return new Response(null, { status: 200 });
    });
    expect(await r.code).toBe(0);
    expect(sent).toEqual({ operation: "restore", note_ids: [A, B] });
    expect(JSON.parse(r.stdout.text)).toEqual({ ok: true, note_ids: [A, B] });
  });

  it("refuses an id that is not a note id", async () => {
    const r = run(["notes", "trash", "restore", "d:2026-12-02"], () => {
      throw new Error("no request expected");
    });
    expect(await r.code).toBe(2);
  });

  it("maps an API error", async () => {
    const r = run(["notes", "trash", "restore", A], () => jsonResponse(400, { error: "No note IDs provided" }));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.message).toContain("No note IDs provided");
  });

  it("prints a line on a terminal", async () => {
    const r = run(["notes", "trash", "restore", A], () => new Response(null, { status: 200 }), { tty: true });
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("Restored 1 note from the trash.\n");
  });
});

describe("nocal notes trash empty", () => {
  it("with --yes, POSTs operation=delete_all and prints ok", async () => {
    let sent: unknown;
    const r = run(["notes", "trash", "empty", "--yes"], (_url, init) => {
      sent = JSON.parse(String(init.body));
      return new Response(null, { status: 204 });
    });
    expect(await r.code).toBe(0);
    expect(sent).toEqual({ operation: "delete_all" });
    expect(JSON.parse(r.stdout.text)).toEqual({ ok: true });
  });

  it("without --yes in a script, exits 2 with confirmation_required and sends nothing", async () => {
    const r = run(["notes", "trash", "empty"], () => {
      throw new Error("no request expected");
    });
    expect(await r.code).toBe(2);
    expect(JSON.parse(r.stderr.text).error.code).toBe("confirmation_required");
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("on a terminal, asks and goes ahead on y", async () => {
    const r = run(["notes", "trash", "empty"], () => new Response(null, { status: 204 }), { tty: true, stdin: ttyStdin("y\n") });
    expect(await r.code).toBe(0);
    expect(r.stderr.text).toContain("[y/N]");
    expect(r.stdout.text).toBe("Emptied the trash.\n");
  });

  it("on a terminal, no cancels with exit 1", async () => {
    const r = run(["notes", "trash", "empty"], () => new Response(null, { status: 204 }), { tty: true, stdin: ttyStdin("n\n") });
    expect(await r.code).toBe(1);
    expect(r.fetch).not.toHaveBeenCalled();
  });
});
