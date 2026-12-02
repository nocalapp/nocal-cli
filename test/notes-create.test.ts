import { Readable } from "node:stream";
import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

// `nocal notes edit <d:|w:|e:> --create`: create a missing daily, weekly or
// meeting note with GET create_if_not_found, then PATCH it. Never PUT.

const ID = "d0".repeat(16);
const NEW_LAST_MODIFIED = "2026-12-02T08:00:00.000001Z";

function note(extra: Record<string, unknown> = {}) {
  return {
    id: ID,
    user: 1,
    type: "DAILY",
    title: "Wednesday, December 2nd",
    content: "",
    content_length: 0,
    content_raw_length: 0,
    creation_date: NEW_LAST_MODIFIED,
    last_modified_date: NEW_LAST_MODIFIED,
    associated_date: "2026-12-02",
    associated_week: null,
    associated_event: null,
    folder_id: null,
    is_pinned: false,
    ordinal: null,
    sort_key: "a",
    source: "web",
    source_client: null,
    ...extra,
  };
}

const notFound = () => jsonResponse(404, { type: "client_error", errors: [{ code: "not_found", detail: "Note not found", attr: null }] });

function run(argv: string[], handler: FetchHandler, stdin = "# Today\n", tty = false) {
  const calls: string[] = [];
  const fetch = mockFetch((url, init) => {
    calls.push(`${init.method} ${url.pathname}${url.search}`);
    return handler(url, init);
  });
  const env = fakeRuntime({
    env: { NOCAL_TOKEN: "t" },
    fetch: fetch as unknown as typeof globalThis.fetch,
    stdin: Readable.from([stdin]),
    tty,
  });
  return { ...env, calls, code: main(argv, env.runtime) };
}

describe("nocal notes edit --create", () => {
  it("creates a missing daily note, then writes the body with the new note's last_modified_date", async () => {
    let patch: Record<string, unknown> | undefined;
    const r = run(["notes", "edit", "d:2026-12-02", "--create", "--file", "-"], (url, init) => {
      if (init.method === "PATCH") {
        patch = JSON.parse(String(init.body));
        return jsonResponse(200, note({ last_modified_date: "2026-12-02T08:00:01.000001Z" }));
      }
      return url.searchParams.get("create_if_not_found") === "true" ? jsonResponse(201, note()) : notFound();
    });
    expect(await r.code).toBe(0);
    expect(r.calls).toEqual([
      "GET /notes/d:2026-12-02/?redirect=false",
      "GET /notes/d:2026-12-02/?redirect=false&create_if_not_found=true",
      `PATCH /notes/${ID}/`,
    ]);
    expect(patch).toEqual({ content_markdown: "# Today\n", expected_last_modified: NEW_LAST_MODIFIED });
    expect(JSON.parse(r.stdout.text)).toMatchObject({ id: ID, last_modified_date: "2026-12-02T08:00:01.000001Z" });
  });

  it("works for a weekly note and a title only", async () => {
    const r = run(["notes", "edit", "w:2026-11-30", "--create", "--title", "Week"], (url, init) => {
      if (init.method === "PATCH") {
        expect(JSON.parse(String(init.body))).toEqual({ title: "Week" });
        return jsonResponse(200, note({ title: "Week" }));
      }
      expect(url.pathname).toBe("/notes/w:2026-11-30/");
      return url.searchParams.has("create_if_not_found") ? jsonResponse(201, note()) : notFound();
    });
    expect(await r.code).toBe(0);
  });

  it("an existing note with --file still needs --expected-last-modified or --force, and nothing is written", async () => {
    const r = run(["notes", "edit", "d:2026-12-02", "--create", "--file", "-"], (_url, init) => {
      if (init.method !== "GET") throw new Error("no write expected");
      return jsonResponse(200, note());
    });
    expect(await r.code).toBe(2);
    expect(JSON.parse(r.stderr.text).error.message).toContain("The note already exists.");
    expect(r.calls).toEqual(["GET /notes/d:2026-12-02/?redirect=false"]);
  });

  it("an existing note with --expected-last-modified is a normal safe edit", async () => {
    const r = run(
      ["notes", "edit", "d:2026-12-02", "--create", "--file", "-", "--expected-last-modified", "X"],
      (_url, init) => {
        if (init.method === "PATCH") {
          expect(JSON.parse(String(init.body)).expected_last_modified).toBe("X");
          return jsonResponse(200, note());
        }
        return jsonResponse(200, note());
      },
    );
    expect(await r.code).toBe(0);
    expect(r.calls).toHaveLength(2);
  });

  it("prints that it created the note on a terminal", async () => {
    const r = run(
      ["notes", "edit", "d:2026-12-02", "--create", "--title", "T"],
      (url, init) =>
        init.method === "PATCH" ? jsonResponse(200, note()) : url.searchParams.has("create_if_not_found") ? jsonResponse(201, note()) : notFound(),
      "",
      true,
    );
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toContain(`Created and updated note ${ID}`);
  });

  it("refuses --create with a plain note id before any request", async () => {
    const r = run(["notes", "edit", ID, "--create", "--title", "T"], () => {
      throw new Error("no request expected");
    });
    expect(await r.code).toBe(2);
    expect(JSON.parse(r.stderr.text).error.message).toContain("--create works only with a d:, w: or e: note id");
  });

  it("without --create, a missing note is still a 404 (exit 4) and nothing is created", async () => {
    const r = run(["notes", "edit", "d:2026-12-02", "--title", "T"], () => notFound());
    expect(await r.code).toBe(4);
    expect(r.calls).toEqual(["GET /notes/d:2026-12-02/?redirect=false"]);
  });

  it("passes a create error through", async () => {
    const r = run(["notes", "edit", "e:abc", "--create", "--title", "T"], (url) =>
      url.searchParams.has("create_if_not_found") ? jsonResponse(400, { error: "Event not found on primary calendar." }) : notFound(),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.message).toContain("primary calendar");
  });
});
