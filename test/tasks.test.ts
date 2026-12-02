import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

const NOW = Date.parse("2026-10-09T12:00:00Z");
const NOTE_ID = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
const UUID = "0123456789abcdef0123456789abcdef";

const TASK = {
  uuid: UUID,
  lineage_id: "fedcba9876543210fedcba9876543210",
  text: "Write the plan",
  is_completed: false,
  reset_period: "never",
  modified_at: "2026-10-09T11:00:00.123456Z",
  created_at: "2026-10-09T10:00:00.000001Z",
  note_id: NOTE_ID,
  note_title: "Week of Oct 5",
  cascade_to: null,
};

const OUT = { ...TASK };

const apiErrors = (code: string, detail: string, details?: Record<string, unknown>) => ({
  type: "client_error",
  errors: [{ code, detail, attr: null, ...(details ? { details } : {}) }],
});

function run(argv: string[], handler: FetchHandler, tty = false) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch, tty, now: () => NOW });
  return { ...env, fetch, code: main(argv, env.runtime) };
}

const bodyOf = (init: RequestInit) => JSON.parse(String(init.body));

describe("nocal tasks list", () => {
  it("asks for 50 tasks by default and prints curated tasks", async () => {
    const r = run(["tasks", "list"], (url, init) => {
      expect(url.pathname).toBe("/tasks/");
      expect(url.searchParams.get("limit")).toBe("50");
      expect(init.method).toBe("GET");
      return jsonResponse(200, [{ ...TASK, extra: "not in the output" }]);
    });
    expect(await r.code).toBe(0);
    const out = JSON.parse(r.stdout.text);
    expect(out).toEqual({ items: [OUT], next: null, truncated: false });
    expect(r.stdout.text).not.toContain("not in the output");
  });

  it("fills missing fields with null", async () => {
    const sparse = { uuid: UUID, lineage_id: UUID, modified_at: "m", created_at: "c", note_id: null, note_title: null, cascade_to: null };
    const r = run(["tasks", "list"], () => jsonResponse(200, [sparse]));
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text).items[0]).toEqual({
      ...sparse,
      text: null,
      is_completed: null,
      reset_period: null,
    });
  });

  it("sets truncated when the API sends as many tasks as asked for", async () => {
    const r = run(["tasks", "list", "--limit", "2"], (url) => {
      expect(url.searchParams.get("limit")).toBe("2");
      return jsonResponse(200, [TASK, { ...TASK, uuid: "b".repeat(32) }]);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toMatchObject({ next: null, truncated: true });
  });

  it("lists one folder's tasks with --folder", async () => {
    const r = run(["tasks", "list", "--folder", "f1", "--limit", "5"], (url) => {
      expect(url.pathname).toBe("/folders/f1/tasks/");
      expect(url.searchParams.get("limit")).toBe("5");
      return jsonResponse(200, [TASK]);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ items: [OUT], next: null, truncated: false });
  });

  it("exits 4 on an unknown folder", async () => {
    const r = run(["tasks", "list", "--folder", "nope"], () => jsonResponse(404, apiErrors("not_found", "Not found.")));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.status).toBe(404);
  });

  it.each([["0"], ["51"], ["1.5"], ["x"], ["-1"]])("refuses --limit %s (exit 2, no request)", async (limit) => {
    const r = run(["tasks", "list", "--limit", limit], () => jsonResponse(200, []));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it.each([["../notes"], ["a/b"], ["x y"], [""]])("refuses --folder %j (exit 2, no request)", async (folder) => {
    const r = run(["tasks", "list", "--folder", folder], () => jsonResponse(200, []));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("prints one line per task on a terminal, with a note when truncated", async () => {
    const t = run(["tasks", "list", "--limit", "1"], () => jsonResponse(200, [TASK]), true);
    expect(await t.code).toBe(0);
    expect(t.stdout.text).toBe(
      `[ ] Write the plan  (Week of Oct 5)  ${UUID}\nShowing the first 1 open tasks. There may be more.\n`,
    );
    const e = run(["tasks", "list"], () => jsonResponse(200, []), true);
    expect(await e.code).toBe(0);
    expect(e.stdout.text).toBe("No open tasks.\n");
  });

  it("cleans control characters on a terminal and keeps them in JSON", async () => {
    const dirty = { ...TASK, text: "Plan\u001b[31m\nweek\u202e", note_title: "Wk\u0007\r" };
    const t = run(["tasks", "list"], () => jsonResponse(200, [dirty]), true);
    expect(await t.code).toBe(0);
    expect(t.stdout.text).toBe(`[ ] Plan[31m week  (Wk )  ${UUID}\n`);
    const j = run(["tasks", "list"], () => jsonResponse(200, [dirty]));
    expect(await j.code).toBe(0);
    expect(JSON.parse(j.stdout.text).items[0]).toMatchObject({ text: dirty.text, note_title: dirty.note_title });
  });

  it("exits 4 with insufficient_scope when the login lacks notes:read", async () => {
    const r = run(["tasks", "list"], () =>
      jsonResponse(403, { type: "client_error", errors: [{ code: "permission_denied", detail: "Missing required scope: notes:read", attr: null }] }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "insufficient_scope", status: 403 });
  });
});

describe("nocal tasks add", () => {
  it("adds a task to this week's note: joins the words and sends no note_id", async () => {
    const r = run(["tasks", "add", "Write", "the", "plan"], (url, init) => {
      expect(url.pathname).toBe("/tasks/");
      expect(init.method).toBe("POST");
      expect(bodyOf(init)).toEqual({ text: "Write the plan" });
      return jsonResponse(201, TASK);
    });
    expect(await r.code).toBe(0);
    expect(r.fetch).toHaveBeenCalledTimes(1);
    expect(JSON.parse(r.stdout.text)).toEqual(OUT);
  });

  it("collapses whitespace before it sends the text", async () => {
    const r = run(["tasks", "add", "  Write\n the\t\tplan  "], (_url, init) => {
      expect(bodyOf(init)).toEqual({ text: "Write the plan" });
      return jsonResponse(201, TASK);
    });
    expect(await r.code).toBe(0);
  });

  it("adds to a note with --note", async () => {
    const r = run(["tasks", "add", "--note", NOTE_ID, "Write the plan"], (_url, init) => {
      expect(bodyOf(init)).toEqual({ text: "Write the plan", note_id: NOTE_ID });
      return jsonResponse(201, TASK);
    });
    expect(await r.code).toBe(0);
    expect(r.fetch).toHaveBeenCalledTimes(1);
  });

  it("resolves a d: note id first", async () => {
    const calls: string[] = [];
    const r = run(["tasks", "add", "--note", "d:2026-10-09", "x"], (url, init) => {
      calls.push(`${init.method} ${url.pathname}`);
      if (init.method === "GET") return jsonResponse(200, { id: "d".repeat(32), title: "Oct 9" });
      expect(bodyOf(init)).toEqual({ text: "x", note_id: "d".repeat(32) });
      return jsonResponse(201, TASK);
    });
    expect(await r.code).toBe(0);
    expect(calls).toEqual(["GET /notes/d:2026-10-09/", "POST /tasks/"]);
  });

  it("refuses a bad --note (exit 2, no request)", async () => {
    const r = run(["tasks", "add", "--note", "../x", "hi"], () => jsonResponse(201, TASK));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("refuses blank text (exit 2, no request)", async () => {
    const r = run(["tasks", "add", "  ", "\n"], () => jsonResponse(201, TASK));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
    expect(JSON.parse(r.stderr.text).error.code).toBe("usage");
  });

  it("refuses text over 2000 characters after collapsing (exit 2, no request)", async () => {
    const long = run(["tasks", "add", "x".repeat(2001)], () => jsonResponse(201, TASK));
    expect(await long.code).toBe(2);
    expect(long.fetch).not.toHaveBeenCalled();
    // 2000 characters once the spaces collapse: allowed.
    const ok = run(["tasks", "add", `${"x".repeat(1000)}     ${"y".repeat(999)}`], () => jsonResponse(201, TASK));
    expect(await ok.code).toBe(0);
    // Counts characters, not UTF-16 units.
    const emoji = run(["tasks", "add", "\u{1F600}".repeat(2000)], () => jsonResponse(201, TASK));
    expect(await emoji.code).toBe(0);
  });

  it("exits 6 with code conflict on a 409 content_conflict, and never retries", async () => {
    const body = apiErrors("content_conflict", "The note kept changing while the task was added. Try again.", { note_id: NOTE_ID });
    const r = run(["tasks", "add", "x"], () => jsonResponse(409, body));
    expect(await r.code).toBe(6);
    expect(r.fetch).toHaveBeenCalledTimes(1);
    const err = JSON.parse(r.stderr.text).error;
    expect(err).toMatchObject({ code: "conflict", status: 409, details: body });
    expect(err.message).toContain("Nothing was stored");
    expect(err.message).toContain("nocal tasks list");
  });

  it("exits 4 with a clear message on a 503, and never retries", async () => {
    const body = { type: "server_error", errors: [{ code: "ydoc_sync_failed", detail: "Could not convert.", attr: null }] };
    const r = run(["tasks", "add", "x"], () => jsonResponse(503, body));
    expect(await r.code).toBe(4);
    expect(r.fetch).toHaveBeenCalledTimes(1);
    const err = JSON.parse(r.stderr.text).error;
    expect(err).toMatchObject({ code: "api_error", status: 503, details: body });
    expect(err.message).toContain("Nothing was stored. Try again later.");
  });

  it.each([
    ["a 503 without ydoc_sync_failed", 503, { type: "server_error", errors: [{ code: "service_unavailable", detail: "Try later.", attr: null }] }],
    ["a 502", 502, undefined],
    ["a 504", 504, undefined],
    ["a 500 task_not_created", 500, { type: "server_error", errors: [{ code: "task_not_created", detail: "Not created.", attr: null }] }],
  ])("says the task may have been added on %s, and never retries", async (_name, status, body) => {
    const r = run(["tasks", "add", "x"], () => (body ? jsonResponse(status, body) : new Response("Bad gateway", { status })));
    expect(await r.code).toBe(4);
    expect(r.fetch).toHaveBeenCalledTimes(1);
    const err = JSON.parse(r.stderr.text).error;
    expect(err).toMatchObject({ code: "api_error", status });
    expect(err.message).toContain("The task may have been added. Run `nocal tasks list` before you add it again.");
    expect(err.message).not.toContain("Nothing was stored");
  });

  it("says a d: note must already exist when it is not found, and adds nothing", async () => {
    const calls: string[] = [];
    const r = run(["tasks", "add", "--note", "d:2026-10-09", "x"], (url, init) => {
      calls.push(`${init.method} ${url.pathname}`);
      return jsonResponse(404, apiErrors("not_found", "Not found."));
    });
    expect(await r.code).toBe(4);
    expect(calls).toEqual(["GET /notes/d:2026-10-09/"]);
    const err = JSON.parse(r.stderr.text).error;
    expect(err).toMatchObject({ code: "api_error", status: 404 });
    expect(err.message).toContain("must already exist");
    expect(err.message).toContain("Leave out --note");
  });

  it("exits 4 on a 400 and a 404", async () => {
    const a = run(["tasks", "add", "x"], () => jsonResponse(400, apiErrors("note_too_large", "Too large.")));
    expect(await a.code).toBe(4);
    expect(a.fetch).toHaveBeenCalledTimes(1);
    const b = run(["tasks", "add", "--note", NOTE_ID, "x"], () => jsonResponse(404, apiErrors("not_found", "Note not found")));
    expect(await b.code).toBe(4);
    expect(JSON.parse(b.stderr.text).error.status).toBe(404);
  });

  it("says to list before a retry when the request fails on the network, and does not retry", async () => {
    const r = run(["tasks", "add", "x"], () => {
      throw new TypeError("fetch failed");
    });
    expect(await r.code).toBe(5);
    expect(r.fetch).toHaveBeenCalledTimes(1);
    const err = JSON.parse(r.stderr.text).error;
    expect(err.code).toBe("network_error");
    expect(err.message).toContain("The task may have been added. Run `nocal tasks list` before you add it again.");
  });

  it("exits 4 with insufficient_scope when the login lacks notes:write", async () => {
    const r = run(["tasks", "add", "x"], () =>
      jsonResponse(403, { type: "client_error", errors: [{ code: "permission_denied", detail: "Missing required scope: notes:write", attr: null }] }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.code).toBe("insufficient_scope");
  });

  it("prints a cleaned line on a terminal", async () => {
    const t = run(["tasks", "add", "x"], () => jsonResponse(201, { ...TASK, text: "a\u001b[2Jb", note_title: "N\u202e" }), true);
    expect(await t.code).toBe(0);
    expect(t.stdout.text).toBe(`Added task ${UUID} to N: a[2Jb\n`);
  });
});

describe("nocal tasks done and undo", () => {
  it.each([
    ["done", true],
    ["undo", false],
  ] as const)("%s sends is_completed and the current time", async (cmd, isCompleted) => {
    const r = run(["tasks", cmd, UUID], (url, init) => {
      expect(url.pathname).toBe(`/tasks/${UUID}/`);
      expect(init.method).toBe("PATCH");
      expect(bodyOf(init)).toEqual({ is_completed: isCompleted, modified_at: "2026-10-09T12:00:00.000Z" });
      return jsonResponse(200, { status: "updated" });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ uuid: UUID, is_completed: isCompleted });
  });

  it("prints a line on a terminal", async () => {
    const d = run(["tasks", "done", UUID], () => jsonResponse(200, { status: "updated" }), true);
    expect(await d.code).toBe(0);
    expect(d.stdout.text).toBe(`Checked off task ${UUID}.\n`);
    const u = run(["tasks", "undo", UUID], () => jsonResponse(200, { status: "updated" }), true);
    expect(await u.code).toBe(0);
    expect(u.stdout.text).toBe(`Marked task ${UUID} as not done.\n`);
  });

  it.each([["../me"], [".."], ["a-b"], ["x".repeat(33)], ["abc/def"], ["report-org-seat-usage"]])(
    "refuses task id %j (exit 2, no request)",
    async (uuid) => {
      const r = run(["tasks", "done", uuid], () => jsonResponse(200, { status: "updated" }));
      expect(await r.code).toBe(2);
      expect(r.fetch).not.toHaveBeenCalled();
    },
  );

  it("exits 4 on an unknown task", async () => {
    const r = run(["tasks", "undo", UUID], () => new Response(null, { status: 404 }));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "api_error", status: 404 });
  });

  it("exits 6 with code conflict on a 409 content_conflict, and never retries", async () => {
    const body = apiErrors("content_conflict", "The note kept changing. Retry.");
    const r = run(["tasks", "done", UUID], () => jsonResponse(409, body));
    expect(await r.code).toBe(6);
    expect(r.fetch).toHaveBeenCalledTimes(1);
    const err = JSON.parse(r.stderr.text).error;
    expect(err).toMatchObject({ code: "conflict", status: 409, details: body, current_last_modified: null });
    expect(err.message).toBe("The note changed while the task was updated. Nothing was stored. Run the command again.");
  });

  it.each([
    [
      "a 409 task_not_in_note",
      409,
      "task_not_in_note",
      `HTTP 409: task ${UUID} is no longer in its note. Nothing was stored. Run \`nocal tasks list\` to get the current tasks.`,
    ],
    ["a 503 ydoc_sync_failed", 503, "ydoc_sync_failed", "HTTP 503: nocal could not update the note. Nothing was stored. Try again later."],
    [
      "a 404 task_not_found",
      404,
      "task_not_found",
      `HTTP 404: task ${UUID} was removed from its note. Nothing was stored. Run \`nocal tasks list\` to get the current tasks.`,
    ],
    ["a 404 note_not_found", 404, "note_not_found", `HTTP 404: the note of task ${UUID} was deleted. Nothing was stored.`],
    ["a 400 ydoc_sync_failed", 400, "ydoc_sync_failed", "HTTP 400: nocal cannot update this note (it cannot be converted or is too large). Nothing was stored. Running it again will not help."],
    ["a 400 note_too_large", 400, "note_too_large", "HTTP 400: nocal cannot update this note (it cannot be converted or is too large). Nothing was stored. Running it again will not help."],
  ])("exits 4 with a clear message on %s, and never retries", async (_name, status, code, message) => {
    const body = apiErrors(code, "Server detail.");
    const r = run(["tasks", "undo", UUID], () => jsonResponse(status, body));
    expect(await r.code).toBe(4);
    expect(r.fetch).toHaveBeenCalledTimes(1);
    const err = JSON.parse(r.stderr.text).error;
    expect(err).toMatchObject({ code: "api_error", status, details: body, message });
  });

  it("keeps the API message for a 409 with another code", async () => {
    const body = apiErrors("something_else", "Other conflict.");
    const r = run(["tasks", "done", UUID], () => jsonResponse(409, body));
    expect(await r.code).toBe(4);
    const err = JSON.parse(r.stderr.text).error;
    expect(err).toMatchObject({ code: "api_error", status: 409 });
    expect(err.message).not.toContain("Nothing was stored");
  });

  it("exits 4 with insufficient_scope when the login lacks notes:write", async () => {
    const r = run(["tasks", "done", UUID], () =>
      jsonResponse(403, { type: "client_error", errors: [{ code: "permission_denied", detail: "Missing required scope: notes:write", attr: null }] }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.code).toBe("insufficient_scope");
  });
});
