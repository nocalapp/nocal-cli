import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

const THREAD = {
  id: "0123456789abcdef0123456789abcdef",
  title: "Ship the CLI",
  status: "active",
  summary: "Tests pass",
  last_activity_at: "2026-10-09T14:00:00Z",
  links: ["https://github.com/nocalapp/nocal-cli/pull/14"],
  pinned: false,
  hidden_from_team: false,
  sources: ["nocal CLI"],
};

const CARD = {
  narrative: "Finishing the CLI.",
  team_visible: true,
  team_visibility_asked: true,
  updated_at: "2026-10-09T14:00:00Z",
  updated_by: "nocal CLI",
  narrative_by_person: false,
  threads: [THREAD],
  reporters: [{ source_client: "nocal CLI", occurred_at: "2026-10-09T14:00:00Z" }],
};

const EMPTY_CARD = {
  narrative: "",
  team_visible: false,
  team_visibility_asked: false,
  updated_at: null,
  updated_by: "",
  narrative_by_person: false,
  threads: [],
  reporters: [],
};

/** The card as the CLI prints it: without the app's UI flags. */
function printed(card: Record<string, unknown>) {
  const { team_visibility_asked: _asked, narrative_by_person: _byPerson, ...rest } = card;
  return rest;
}

function run(argv: string[], handler: FetchHandler, tty = false) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch, tty });
  return { ...env, fetch, code: main(argv, env.runtime) };
}

const sentBody = (r: ReturnType<typeof run>) => JSON.parse(String(r.fetch.mock.calls[0]![1]!.body));

describe("nocal working-on get", () => {
  it("prints the card as JSON", async () => {
    const r = run(["working-on", "get"], (url, init) => {
      expect(url.pathname).toBe("/agent/working-on/");
      expect(init.method).toBe("GET");
      return jsonResponse(200, CARD);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual(printed(CARD));
  });

  it("keeps an empty card and a null updated_at", async () => {
    const r = run(["working-on", "get"], () => jsonResponse(200, EMPTY_CARD));
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual(printed(EMPTY_CARD));
  });

  it("prints readable, cleaned text on a terminal", async () => {
    const card = { ...CARD, narrative: "Line one\u001b[2J\nLine two\u202e", threads: [{ ...THREAD, title: "Ship\u001b[31m it" }] };
    const r = run(["working-on", "get"], () => jsonResponse(200, card), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(
      [
        "Line one[2J",
        "Line two",
        "",
        "Threads:",
        "  [active] Ship[31m it: Tests pass  0123456789abcdef0123456789abcdef",
        "Shared with your team: yes",
        "Updated 2026-10-09T14:00:00Z by nocal CLI",
        "",
      ].join("\n"),
    );
  });

  it("says so when the card is empty", async () => {
    const r = run(["working-on", "get"], () => jsonResponse(200, EMPTY_CARD), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("Your Working on card is empty.\n");
  });

  it("maps a missing agent:read scope to insufficient_scope (exit 4)", async () => {
    const r = run(["working-on", "get"], () => jsonResponse(403, { detail: "Missing required scope: agent:read" }));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "insufficient_scope", status: 403 });
  });
});

describe("nocal working-on update", () => {
  const RESULT = { updated: 0, created: 1, thread_ids: [THREAD.id] };

  it("posts one thread entry and prints the result", async () => {
    const r = run(["working-on", "update", "Ship the CLI", "--summary", "Tests pass", "--status", "waiting", "--link", "https://a.example/1", "--link", "https://a.example/2"], (url, init) => {
      expect(url.pathname).toBe("/agent/working-on/updates/");
      expect(init.method).toBe("POST");
      return jsonResponse(200, RESULT);
    });
    expect(await r.code).toBe(0);
    expect(sentBody(r)).toEqual({
      threads: [
        { title: "Ship the CLI", status: "waiting", summary: "Tests pass", links: ["https://a.example/1", "https://a.example/2"] },
      ],
    });
    expect(JSON.parse(r.stdout.text)).toEqual({ ...RESULT, thread_id: THREAD.id });
  });

  it("never sends the narrative, team_visible or a source", async () => {
    const r = run(["working-on", "update", "Ship the CLI"], () => jsonResponse(200, RESULT));
    expect(await r.code).toBe(0);
    expect(sentBody(r)).toEqual({ threads: [{ title: "Ship the CLI" }] });
  });

  it("sends five valid links, up to 2048 characters each", async () => {
    const long = `https://a.example/${"x".repeat(2048 - "https://a.example/".length)}`;
    const links = ["https://xn--bcher-kva.example/a%20b?q=1#f", long, "https://a.example/3", "https://a.example:8443/4", "https://a.example/5"];
    const r = run(["working-on", "update", "Ship", ...links.flatMap((l) => ["--link", l])], () => jsonResponse(200, RESULT));
    expect(await r.code).toBe(0);
    expect(sentBody(r)).toEqual({ threads: [{ title: "Ship", links }] });
  });

  it("updates a thread by id without a title", async () => {
    const r = run(["working-on", "update", "--thread", THREAD.id, "--status", "done"], () =>
      jsonResponse(200, { updated: 1, created: 0, thread_ids: [THREAD.id] }),
    );
    expect(await r.code).toBe(0);
    expect(sentBody(r)).toEqual({ threads: [{ thread_id: THREAD.id, status: "done" }] });
  });

  it("prints a short line on a terminal", async () => {
    const created = run(["working-on", "update", "Ship"], () => jsonResponse(200, RESULT), true);
    expect(await created.code).toBe(0);
    expect(created.stdout.text).toBe(`Created thread ${THREAD.id}.\n`);
    const updated = run(["working-on", "update", "Ship"], () => jsonResponse(200, { ...RESULT, created: 0, updated: 1 }), true);
    expect(await updated.code).toBe(0);
    expect(updated.stdout.text).toBe(`Updated thread ${THREAD.id}.\n`);
  });

  it("prints thread_id null when the API sends no ids", async () => {
    const r = run(["working-on", "update", "Ship"], () => jsonResponse(200, { updated: 0, created: 0, thread_ids: [] }));
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ updated: 0, created: 0, thread_ids: [], thread_id: null });
  });

  it.each([
    [["working-on", "update"]],
    [["working-on", "update", "  "]],
    [["working-on", "update", "Ship", "--status", "dropped"]],
    [["working-on", "update", "--thread", " "]],
    [["working-on", "update", "Ship", "--narrative", "x"]],
    [["working-on", "update", "Ship", "--team-visible"]],
    [["working-on", "update", "Ship", "--link", "http://a.example/x"]],
    [["working-on", "update", "Ship", "--link", "javascript:alert(1)"]],
    [["working-on", "update", "Ship", "--link", "https:/a.example/x"]],
    [["working-on", "update", "Ship", "--link", "https:\\\\a.example/x"]],
    [["working-on", "update", "Ship", "--link", "not a url"]],
    [["working-on", "update", "Ship", "--link", "a.example/x"]],
    [["working-on", "update", "Ship", "--link", "https://user:pw@a.example/x"]],
    [["working-on", "update", "Ship", "--link", "https://user@a.example/x"]],
    [["working-on", "update", "Ship", "--link", "https://@a.example/x"]],
    [["working-on", "update", "Ship", "--link", "https://b\u00fccher.example/x"]],
    [["working-on", "update", "Ship", "--link", "https://a.example/\u202ex"]],
    [["working-on", "update", "Ship", "--link", "https://a.example/a b"]],
    [["working-on", "update", "Ship", "--link", " https://a.example/x"]],
    [["working-on", "update", "Ship", "--link", "https://a.example/x\t"]],
    [["working-on", "update", "Ship", "--link", ""]],
    [["working-on", "update", "Ship", "--link", `https://a.example/${"x".repeat(2049)}`]],
    [["working-on", "update", "Ship", ...[1, 2, 3, 4, 5, 6].flatMap((n) => ["--link", `https://a.example/${n}`])]],
  ])("%j is a usage error (exit 2) with no request", async (argv) => {
    const r = run(argv, () => jsonResponse(200, RESULT));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("passes the API's 400 through as api_error (exit 4)", async () => {
    const body = { error_code: "title_too_long", message: "title is longer than 120 characters.", thread_index: 0 };
    const r = run(["working-on", "update", "x".repeat(200)], () => jsonResponse(400, body));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toEqual({
      code: "api_error",
      status: 400,
      message: "HTTP 400: title is longer than 120 characters.",
      details: body,
    });
  });

  it("maps a missing agent:write scope to insufficient_scope (exit 4)", async () => {
    const r = run(["working-on", "update", "Ship"], () => jsonResponse(403, { detail: "Missing required scope: agent:write" }));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({
      code: "insufficient_scope",
      status: 403,
      message: "HTTP 403: Missing required scope: agent:write. Use a NOCAL_TOKEN with that scope, or unset NOCAL_TOKEN and run `nocal login`.",
    });
  });

  it("maps an endpoint closed to OAuth to not_available_to_apps (exit 4)", async () => {
    const r = run(["working-on", "update", "Ship"], () =>
      jsonResponse(403, { detail: "This endpoint is not available to OAuth clients." }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "not_available_to_apps", status: 403 });
  });
});
