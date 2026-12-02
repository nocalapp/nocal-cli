import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

const ORG = { id: "0123456789abcdef0123456789abcdef", name: "Acme" };

const MEMBER = {
  user: { id: 7, name: "Ada Lovelace", email: "ada@example.com", avatar_url: null },
  is_self: false,
  narrative: "Planning the launch.",
  updated_at: "2026-10-09T14:00:00Z",
  updated_by: "user",
  reporters: [{ source_client: "nocal CLI", occurred_at: "2026-10-09T13:00:00Z" }],
  threads: [
    {
      id: "fedcba9876543210fedcba9876543210",
      title: "Launch plan",
      status: "waiting",
      summary: "Waiting on legal",
      last_activity_at: "2026-10-09T14:00:00Z",
      pinned: true,
    },
  ],
};

const SELF = {
  user: { id: 1, name: "me@example.com", email: "me@example.com", avatar_url: "https://img.example/me.png" },
  is_self: true,
  narrative: "",
  updated_at: null,
  updated_by: "",
  reporters: [],
  threads: [],
};

function run(argv: string[], handler: FetchHandler, tty = false) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch, tty });
  return { ...env, fetch, code: main(argv, env.runtime) };
}

describe("nocal team list", () => {
  it("prints the team as a list", async () => {
    const r = run(["team", "list"], (url, init) => {
      expect(url.pathname).toBe("/agent/team/");
      expect(url.search).toBe("");
      expect(init.method).toBe("GET");
      return jsonResponse(200, { organization: ORG, members: [MEMBER, SELF] });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ organization: ORG, items: [MEMBER, SELF], next: null });
  });

  it("passes --org as organization_id", async () => {
    const r = run(["team", "list", "--org", ORG.id], (url) => {
      expect(url.searchParams.get("organization_id")).toBe(ORG.id);
      return jsonResponse(200, { organization: ORG, members: [] });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ organization: ORG, items: [], next: null });
  });

  it("prints readable, cleaned text on a terminal", async () => {
    const member = { ...MEMBER, narrative: "Planning\u001b[2J\nthe launch\u202e", user: { ...MEMBER.user, name: "Ada\u001b[31m" } };
    const r = run(["team", "list"], () => jsonResponse(200, { organization: ORG, members: [member, SELF] }), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(
      [
        `Acme (${ORG.id})`,
        "",
        "Ada[31m <ada@example.com>",
        "  Planning[2J",
        "  the launch",
        "  [waiting] Launch plan: Waiting on legal  fedcba9876543210fedcba9876543210",
        "  Updated 2026-10-09T14:00:00Z",
        "",
        "me@example.com <me@example.com> (you)",
        "",
      ].join("\n"),
    );
  });

  it("says so when no one shares a card", async () => {
    const r = run(["team", "list"], () => jsonResponse(200, { organization: ORG, members: [] }), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(`Acme (${ORG.id})\nNo teammates share their Working on card yet.\n`);
  });

  it("maps organization_required to its code and advises --org", async () => {
    const body = {
      error_code: "organization_required",
      message: "You are in more than one organization. Pass organization_id.",
      choices: [
        { id: "org1", name: "Acme" },
        { id: "org2", name: "Beta" },
      ],
    };
    const r = run(["team", "list"], () => jsonResponse(400, body));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toEqual({
      code: "organization_required",
      status: 400,
      message:
        "HTTP 400: You are in more than one organization. Pass organization_id. Pass --org <id>, with an id from details.choices. Choices: org1 (Acme), org2 (Beta)",
      details: body,
    });
  });

  it("keeps the -f advice for nocal api", async () => {
    const body = { error_code: "organization_required", message: "Pick one.", choices: [{ id: "org1", name: "Acme" }] };
    const r = run(["api", "GET", "/agent/team/"], () => jsonResponse(400, body));
    expect(await r.code).toBe(4);
    expect(r.stderr.text).toContain("Add -f organization_id=<id>");
  });

  it("passes no_organization through as api_error (exit 4)", async () => {
    const r = run(["team", "list"], () =>
      jsonResponse(404, { error_code: "no_organization", message: "You are not in an organization." }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({
      code: "api_error",
      status: 404,
      message: "HTTP 404: You are not in an organization.",
    });
  });

  it("maps a missing agent:read scope to insufficient_scope (exit 4)", async () => {
    const r = run(["team", "list"], () => jsonResponse(403, { detail: "Missing required scope: agent:read" }));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "insufficient_scope", status: 403 });
  });

  it("refuses an empty --org with no request", async () => {
    const r = run(["team", "list", "--org", " "], () => jsonResponse(200, {}));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });
});
