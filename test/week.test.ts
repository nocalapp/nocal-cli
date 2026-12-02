import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

const NOW = Date.parse("2026-10-09T12:00:00Z");
const NOTE_ID = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
const PREV_ID = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";

const NOTE = {
  id: NOTE_ID,
  user: 7,
  type: "WEEKLY",
  title: "Week of Oct 5",
  content: "",
  content_length: 0,
  content_raw_length: 0,
  creation_date: "2026-10-09T12:00:00.000001Z",
  last_modified_date: "2026-10-09T12:00:00.000001Z",
  associated_event: null,
  associated_date: null,
  associated_week: "2026-10-05",
  is_pinned: false,
  ordinal: null,
  folder_id: null,
  sort_key: "a0",
  source: "user",
  source_client: null,
  week_start: "2026-10-04",
  template: "blank",
  copied_from: null,
  created: true,
};

const OUT = {
  id: NOTE_ID,
  title: "Week of Oct 5",
  type: "WEEKLY",
  folder_id: null,
  creation_date: NOTE.creation_date,
  last_modified_date: NOTE.last_modified_date,
  associated_date: null,
  associated_week: "2026-10-05",
  associated_event: null,
  is_pinned: false,
  week_start: "2026-10-04",
  template: "blank",
  copied_from: null,
  created: true,
};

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

describe("nocal week start", () => {
  it("creates a blank note by default (201)", async () => {
    const r = run(["week", "start"], (url, init) => {
      expect(url.pathname).toBe("/notes/weekly/");
      expect(init.method).toBe("POST");
      expect(bodyOf(init)).toEqual({ template: "blank" });
      return jsonResponse(201, NOTE);
    });
    expect(await r.code).toBe(0);
    const out = JSON.parse(r.stdout.text);
    expect(out).toEqual(OUT);
    expect(out).not.toHaveProperty("content");
  });

  it("uses the week's empty note (200, created false)", async () => {
    const r = run(["week", "start"], () => jsonResponse(200, { ...NOTE, created: false }));
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ ...OUT, created: false });
  });

  it("sends copy_previous with --copy-previous and prints copied_from", async () => {
    const r = run(["week", "start", "--copy-previous"], (_url, init) => {
      expect(bodyOf(init)).toEqual({ template: "copy_previous" });
      return jsonResponse(201, { ...NOTE, template: "copy_previous", copied_from: PREV_ID });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ ...OUT, template: "copy_previous", copied_from: PREV_ID });
  });

  it("passes --week as date", async () => {
    const r = run(["week", "start", "--week", "2026-10-14", "--copy-previous"], (_url, init) => {
      expect(bodyOf(init)).toEqual({ template: "copy_previous", date: "2026-10-14" });
      return jsonResponse(201, NOTE);
    });
    expect(await r.code).toBe(0);
  });

  it.each([["2026-02-30"], ["10/14/2026"], ["2026-10-1"], ["1899-12-31"], ["9999-01-01"], ["today"], [""]])(
    "refuses --week %j (exit 2, no request)",
    async (value) => {
      const r = run(["week", "start", "--week", value], () => jsonResponse(201, NOTE));
      expect(await r.code).toBe(2);
      expect(r.fetch).not.toHaveBeenCalled();
      expect(JSON.parse(r.stderr.text).error.code).toBe("usage");
    },
  );

  it("prints one line on a terminal", async () => {
    const c = run(["week", "start"], () => jsonResponse(201, NOTE), true);
    expect(await c.code).toBe(0);
    expect(c.stdout.text).toBe(`Created weekly note ${NOTE_ID} for the week of 2026-10-04: Week of Oct 5\n`);
    const u = run(
      ["week", "start", "--copy-previous"],
      () => jsonResponse(200, { ...NOTE, created: false, template: "copy_previous", copied_from: PREV_ID, title: "Wk\u001b[31m" }),
      true,
    );
    expect(await u.code).toBe(0);
    expect(u.stdout.text).toBe(
      `Used the empty weekly note ${NOTE_ID} for the week of 2026-10-04, copied from note ${PREV_ID}: Wk[31m\n`,
    );
  });

  it("exits 6 with weekly_note_exists and the note id when the week's note has text", async () => {
    const body = apiErrors("weekly_note_exists", "The weekly note for this week already has content", { note_id: NOTE_ID });
    const r = run(["week", "start"], () => jsonResponse(409, body));
    expect(await r.code).toBe(6);
    const error = JSON.parse(r.stderr.text).error;
    expect(error).toMatchObject({ code: "weekly_note_exists", status: 409, note_id: NOTE_ID, details: body });
    expect(error.message).toContain("It was not changed.");
    expect(error.message).toContain(`nocal notes get ${NOTE_ID}`);
  });

  it("exits 6 with note_id null when the API sends no note id", async () => {
    const body = apiErrors("weekly_note_exists", "The weekly note for this week already has content");
    const r = run(["week", "start"], () => jsonResponse(409, body));
    expect(await r.code).toBe(6);
    const error = JSON.parse(r.stderr.text).error;
    expect(error).toMatchObject({ code: "weekly_note_exists", status: 409, details: body });
    expect(error.note_id).toBeNull();
    expect(error.message).toContain("It was not changed.");
    expect(error.message).not.toContain("nocal notes get");
  });

  it("exits 4 with advice on 404 no_previous_week", async () => {
    const r = run(["week", "start", "--copy-previous"], () =>
      jsonResponse(404, apiErrors("no_previous_week", "There is no earlier weekly note to copy")),
    );
    expect(await r.code).toBe(4);
    const error = JSON.parse(r.stderr.text).error;
    expect(error).toMatchObject({ code: "api_error", status: 404 });
    expect(error.message).toContain("Nothing was stored.");
    expect(error.message).toContain("without --copy-previous");
  });

  it("exits 4 on 404 note_not_found and says to run it again", async () => {
    const r = run(["week", "start", "--copy-previous"], () =>
      jsonResponse(404, apiErrors("note_not_found", "The weekly note was deleted. Try again.", { note_id: NOTE_ID })),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.message).toMatch(/deleted during the call\. Nothing was stored\. Run the command again\./);
  });

  it.each([["ydoc_sync_failed"], ["note_too_large"]])("exits 4 on 400 %s and says a retry will not help", async (code) => {
    const r = run(["week", "start", "--copy-previous"], () => jsonResponse(400, apiErrors(code, "x")));
    expect(await r.code).toBe(4);
    const message = JSON.parse(r.stderr.text).error.message;
    expect(message).toContain("Nothing was stored.");
    expect(message).toContain("Running it again will not help.");
  });

  it("exits 4 on 503 ydoc_sync_failed and says to try later", async () => {
    const r = run(["week", "start"], () => jsonResponse(503, apiErrors("ydoc_sync_failed", "Could not reach the converter")));
    expect(await r.code).toBe(4);
    const error = JSON.parse(r.stderr.text).error;
    expect(error).toMatchObject({ code: "api_error", status: 503 });
    expect(error.message).toBe("HTTP 503: nocal could not reach its note service. Nothing was stored. Try again later.");
  });

  it("does not say nothing was stored for another 5xx", async () => {
    const r = run(["week", "start"], () => jsonResponse(500, apiErrors("error", "Server error.")));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.message).not.toContain("Nothing was stored");
  });

  it("explains a 405 from an API without the endpoint", async () => {
    const r = run(["week", "start"], () =>
      jsonResponse(405, apiErrors("method_not_allowed", 'Method "POST" not allowed.')),
    );
    expect(await r.code).toBe(4);
    const error = JSON.parse(r.stderr.text).error;
    expect(error).toMatchObject({ code: "api_error", status: 405 });
    expect(error.message).toContain("does not support `nocal week start` yet");
    expect(error.message).not.toContain("Nothing was stored");
  });
});
