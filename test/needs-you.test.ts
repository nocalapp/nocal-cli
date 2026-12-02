import { beforeEach, describe, expect, it, vi } from "vitest";
import { main } from "../src/cli.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

function event(id: string, title: string, start: string, end: string) {
  return {
    id,
    uid: `uid-${id}`,
    title,
    description: "not in the output",
    start_time: start,
    end_time: end,
    start_time_zone: "UTC",
    end_time_zone: "UTC",
    is_all_day: false,
    status: "CONFIRMED",
    location: null,
    conferencing_details: null,
    organizer: "bob@example.com",
    calendar: "cal1",
    series: null,
    recurrence_id: null,
    attendees: [],
    attachments: [],
    labels: [],
    sender_trust: null,
    remote_id: "r",
    created: "2026-01-01T00:00:00Z",
    updated: "2026-01-01T00:00:00Z",
  };
}

function summary(id: string, title: string, start: string, end: string) {
  return {
    id,
    uid: `uid-${id}`,
    title,
    start_time: start,
    end_time: end,
    start_time_zone: "UTC",
    end_time_zone: "UTC",
    is_all_day: false,
    status: "CONFIRMED",
    location: null,
    join_url: null,
    organizer: "bob@example.com",
    calendar_id: "cal1",
    series_id: null,
    recurrence_id: null,
    attendees: [],
  };
}

const A = "a".repeat(32);
const B = "b".repeat(32);
const P = "c".repeat(32);
const REVIEW = `https://app.nocal.app/proposals/${P}`;

function item(kind: string, key: string, data: unknown, extra: Record<string, unknown> = {}) {
  return {
    key,
    kind,
    title: `${kind} title`,
    subtitle: `${kind} subtitle`,
    due_at: null,
    created_at: "2026-10-08T12:00:00Z",
    actions: ["open"],
    data,
    ...extra,
  };
}

const ITEMS = [
  item("proposal", `proposal:${P}`, {
    proposal_id: P,
    item_count: 2,
    source_client: "Claude Code",
    expires_at: "2026-10-16T12:00:00Z",
    review_url: REVIEW,
  }),
  item(
    "rsvp",
    `rsvp:${A}`,
    {
      event: event(A, "Sync", "2026-10-10T15:00:00Z", "2026-10-10T15:30:00Z"),
      next_occurrence: "2026-10-10T15:00:00Z",
      conflicts: [event(B, "Lunch", "2026-10-10T15:00:00Z", "2026-10-10T16:00:00Z")],
    },
    { due_at: "2026-10-10T15:00:00Z", actions: ["accept", "maybe", "decline"] },
  ),
  item("held", `held:${A}`, { event: event(A, "Sync", "2026-10-10T15:00:00Z", "2026-10-10T15:30:00Z"), next_occurrence: "2026-10-10T15:00:00Z", conflicts: [] }),
  item("conflict", `conflict:${A}:${B}`, {
    events: [event(A, "Sync", "2026-10-10T15:00:00Z", "2026-10-10T15:30:00Z"), event(B, "Lunch", "2026-10-10T15:00:00Z", "2026-10-10T16:00:00Z")],
    overlap_start: "2026-10-10T15:00:00Z",
    overlap_end: "2026-10-10T15:30:00Z",
  }),
  item("task", "task:lin1", {
    lineage_id: "lin1",
    task_uuid: "t1",
    text: "Write the plan",
    note_id: A,
    week_start: "2026-10-05",
    rolled_over_count: 2,
  }),
  item("ai", `ai:${B}`, { note_id: B, note_title: "Notes", sources: ["Claude Code"] }),
  item("org_invite", `org_invite:${A}`, {
    invite_id: A,
    org_id: B,
    org_name: "Acme",
    role: "member",
    token: "secret-token",
    invited_by: null,
    expires_at: "2026-10-20T00:00:00Z",
  }),
];

const FEED = {
  items: ITEMS,
  counts: { total: 7, proposal: 1, rsvp: 1, held: 1, conflict: 1, task: 1, ai: 1, org_invite: 1 },
  etag: "e1",
  generated_at: "2026-10-09T12:00:00Z",
  brief: { id: "b1", date: "2026-10-09", kind: "brief", summary: "Busy day", updated_at: "2026-10-09T07:00:00Z" },
};

const NOW = Date.parse("2026-10-09T12:00:00Z");

function run(argv: string[], handler: FetchHandler, tty = false) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch, tty, now: () => NOW });
  return { ...env, fetch, code: main(argv, env.runtime) };
}

beforeEach(() => {
  vi.stubEnv("TZ", "America/New_York");
});

describe("nocal needs-you list", () => {
  it("prints curated items for each kind, with no actions, token or brief", async () => {
    const r = run(["needs-you", "list"], (url, init) => {
      expect(url.pathname).toBe("/agent/needs-you/");
      expect(init.method).toBe("GET");
      return jsonResponse(200, FEED);
    });
    expect(await r.code).toBe(0);
    const out = JSON.parse(r.stdout.text);
    expect(Object.keys(out).sort()).toEqual(["counts", "items", "next"]);
    expect(out.next).toBeNull();
    expect(out.counts).toEqual(FEED.counts);
    for (const i of out.items) {
      expect(Object.keys(i).sort()).toEqual(["created_at", "data", "due_at", "key", "kind", "subtitle", "title"]);
    }
    const byKind = Object.fromEntries(out.items.map((i: { kind: string; data: unknown }) => [i.kind, i.data]));
    expect(byKind.proposal).toEqual({
      proposal_id: P,
      item_count: 2,
      source_client: "Claude Code",
      expires_at: "2026-10-16T12:00:00Z",
      review_url: REVIEW,
    });
    expect(byKind.rsvp).toEqual({
      event: summary(A, "Sync", "2026-10-10T15:00:00Z", "2026-10-10T15:30:00Z"),
      next_occurrence: "2026-10-10T15:00:00Z",
      conflicts: [summary(B, "Lunch", "2026-10-10T15:00:00Z", "2026-10-10T16:00:00Z")],
    });
    expect(byKind.held.conflicts).toEqual([]);
    expect(byKind.conflict).toEqual({
      events: [summary(A, "Sync", "2026-10-10T15:00:00Z", "2026-10-10T15:30:00Z"), summary(B, "Lunch", "2026-10-10T15:00:00Z", "2026-10-10T16:00:00Z")],
      overlap_start: "2026-10-10T15:00:00Z",
      overlap_end: "2026-10-10T15:30:00Z",
    });
    expect(byKind.task).toEqual({ lineage_id: "lin1", task_uuid: "t1", text: "Write the plan", note_id: A, week_start: "2026-10-05", rolled_over_count: 2 });
    expect(byKind.ai).toEqual({ note_id: B, note_title: "Notes", sources: ["Claude Code"] });
    expect(byKind.org_invite).toEqual({
      invite_id: A,
      org_id: B,
      org_name: "Acme",
      role: "member",
      invited_by: null,
      expires_at: "2026-10-20T00:00:00Z",
    });
    expect(r.stdout.text).not.toContain("secret-token");
    expect(r.stdout.text).not.toContain("Busy day");
    expect(out.items[1]).toMatchObject({ kind: "rsvp", key: `rsvp:${A}`, due_at: "2026-10-10T15:00:00Z", title: "rsvp title" });
  });

  it("prints an empty feed", async () => {
    const r = run(["needs-you", "list"], () =>
      jsonResponse(200, { items: [], counts: { total: 0 }, etag: "e", generated_at: "2026-10-09T12:00:00Z", brief: null }),
    );
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ items: [], counts: { total: 0 }, next: null });
    const t = run(["needs-you", "list"], () => jsonResponse(200, { items: [], counts: { total: 0 }, etag: "e", generated_at: "x", brief: null }), true);
    expect(await t.code).toBe(0);
    expect(t.stdout.text).toBe("Nothing needs you.\n");
  });

  it("filters by --kind (repeatable) and keeps the whole feed's counts", async () => {
    const r = run(["needs-you", "list", "--kind", "task", "--kind", "ai"], () => jsonResponse(200, FEED));
    expect(await r.code).toBe(0);
    const out = JSON.parse(r.stdout.text);
    expect(out.items.map((i: { kind: string }) => i.kind)).toEqual(["task", "ai"]);
    expect(out.counts.total).toBe(7);
  });

  it("says when no item of that kind needs you, on a terminal", async () => {
    const r = run(["needs-you", "list", "--kind", "held"], () => jsonResponse(200, { ...FEED, items: [ITEMS[0]] }), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("Nothing of that kind needs you.\n");
  });

  it("drops high-risk invites and inviter emails from a first-party feed (an app token or an older API)", async () => {
    const risky = (id: string, title: string) => ({
      ...event(id, title, "2026-10-10T15:00:00Z", "2026-10-10T15:30:00Z"),
      sender_trust: { level: "high-risk", reasons: ["spam"] },
    });
    const C = "d".repeat(32);
    const feed = {
      ...FEED,
      items: [
        item("rsvp", `rsvp:${C}`, { event: risky(C, "Win a prize"), next_occurrence: "2026-10-10T15:00:00Z", conflicts: [] }),
        item("held", `held:${C}`, { event: risky(C, "Win a prize"), next_occurrence: "2026-10-10T15:00:00Z", conflicts: [] }),
        item("rsvp", `rsvp:${A}`, {
          event: event(A, "Sync", "2026-10-10T15:00:00Z", "2026-10-10T15:30:00Z"),
          next_occurrence: "2026-10-10T15:00:00Z",
          // The API sends sender_trust null for events inside conflicts.
          conflicts: [event(C, "Other", "2026-10-10T15:00:00Z", "2026-10-10T15:30:00Z"), event(B, "Lunch", "2026-10-10T15:00:00Z", "2026-10-10T16:00:00Z")],
        }),
        item("conflict", `conflict:${A}:${C}`, {
          events: [event(A, "Sync", "2026-10-10T15:00:00Z", "2026-10-10T15:30:00Z"), event(C, "Other", "2026-10-10T15:00:00Z", "2026-10-10T15:30:00Z")],
          overlap_start: "2026-10-10T15:00:00Z",
          overlap_end: "2026-10-10T15:30:00Z",
        }),
        item("org_invite", `org_invite:${A}`, {
          invite_id: A,
          org_id: B,
          org_name: "Acme",
          role: "member",
          token: "secret-token",
          invited_by: "boss@acme.example",
          expires_at: "2026-10-20T00:00:00Z",
        }, { subtitle: "Invited by boss@acme.example" }),
      ],
      counts: { total: 5, rsvp: 2, held: 1, conflict: 1, org_invite: 1 },
    };
    const r = run(["needs-you", "list"], () => jsonResponse(200, feed));
    expect(await r.code).toBe(0);
    const out = JSON.parse(r.stdout.text);
    expect(out.items.map((i: { key: string }) => i.key)).toEqual([`rsvp:${A}`, `conflict:${A}:${C}`, `org_invite:${A}`]);
    expect(out.items[0].data.conflicts.map((e: { id: string }) => e.id)).toEqual([C, B]);
    expect(out.items[2].data.invited_by).toBeNull();
    expect(out.items[2].subtitle).toBe("You're invited to join");
    expect(out.counts).toEqual(feed.counts);
    expect(r.stdout.text).not.toContain("Win a prize");
    expect(r.stdout.text).not.toContain("boss@acme.example");
    expect(r.stdout.text).not.toContain("secret-token");
    const t = run(["needs-you", "list", "--kind", "org_invite"], () => jsonResponse(200, feed), true);
    expect(await t.code).toBe(0);
    expect(t.stdout.text).toBe(`[org_invite] org_invite title: You're invited to join  org_invite:${A}\n`);
  });

  it("keeps an org invite whose inviter has a name", async () => {
    const named = item("org_invite", `org_invite:${A}`, {
      invite_id: A,
      org_id: B,
      org_name: "Acme",
      role: "member",
      token: null,
      invited_by: "Ada Boss",
      expires_at: "2026-10-20T00:00:00Z",
    }, { subtitle: "Invited by Ada Boss" });
    const r = run(["needs-you", "list"], () => jsonResponse(200, { ...FEED, items: [named] }));
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text).items[0]).toMatchObject({ subtitle: "Invited by Ada Boss", data: { invited_by: "Ada Boss" } });
  });

  it("gives a kind it does not know null data", async () => {
    const r = run(["needs-you", "list"], () =>
      jsonResponse(200, { ...FEED, items: [item("future", "future:1", { secret: "x" })], counts: { total: 1, future: 1 } }),
    );
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text).items[0]).toMatchObject({ kind: "future", key: "future:1", data: null });
  });

  it("fills a missing review_url with null (an older API)", async () => {
    const old = item("proposal", `proposal:${P}`, { proposal_id: P, item_count: 1, source_client: "", expires_at: "2026-10-16T12:00:00Z" });
    const r = run(["needs-you", "list"], () => jsonResponse(200, { ...FEED, items: [old] }));
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text).items[0].data.review_url).toBeNull();
    const t = run(["needs-you", "list"], () => jsonResponse(200, { ...FEED, items: [old] }), true);
    expect(await t.code).toBe(0);
    expect(t.stdout.text).toContain("\n  Review in nocal: open it in the nocal app.\n");
  });

  it("prints one line per item on a terminal, with the review link for proposals", async () => {
    const r = run(["needs-you", "list", "--kind", "proposal", "--kind", "rsvp"], () => jsonResponse(200, FEED), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(
      [
        `[proposal] proposal title: proposal subtitle  proposal:${P}`,
        `  Review in nocal: ${REVIEW}`,
        `[rsvp] rsvp title: rsvp subtitle  due 2026-10-10T15:00:00Z  rsvp:${A}`,
        "",
      ].join("\n"),
    );
  });

  it("cleans control characters on a terminal and keeps them in JSON", async () => {
    const dirty = item("proposal", `proposal:${P}`, {
      proposal_id: P,
      item_count: 1,
      source_client: "",
      expires_at: "2026-10-16T12:00:00Z",
      review_url: `${REVIEW}\u001b[2J`,
    }, { title: "Plan\u001b[31m\nweek\u202e", subtitle: "x\u0007y" });
    const t = run(["needs-you", "list"], () => jsonResponse(200, { ...FEED, items: [dirty] }), true);
    expect(await t.code).toBe(0);
    expect(t.stdout.text).toBe(`[proposal] Plan[31m week: xy  proposal:${P}\n  Review in nocal: ${REVIEW}[2J\n`);
    const j = run(["needs-you", "list"], () => jsonResponse(200, { ...FEED, items: [dirty] }));
    expect(await j.code).toBe(0);
    expect(JSON.parse(j.stdout.text).items[0].title).toBe("Plan\u001b[31m\nweek\u202e");
  });

  it("refuses an unknown --kind (exit 2, no request)", async () => {
    const r = run(["needs-you", "list", "--kind", "rsvps"], () => jsonResponse(200, FEED));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("exits 4 with insufficient_scope when the login lacks agent:read", async () => {
    const r = run(["needs-you", "list"], () =>
      jsonResponse(403, { type: "client_error", errors: [{ code: "permission_denied", detail: "Missing required scope: agent:read", attr: null }] }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "insufficient_scope", status: 403 });
  });
});

describe("nocal needs-you dismiss", () => {
  it("posts the key with until null, and prints the curated result", async () => {
    const r = run(["needs-you", "dismiss", `rsvp:${A}`], async (url, init) => {
      expect(url.pathname).toBe("/agent/needs-you/dismiss/");
      expect(init.method).toBe("POST");
      expect(JSON.parse(String(init.body))).toEqual({ key: `rsvp:${A}`, until: null });
      return jsonResponse(200, { key: `rsvp:${A}`, until: null, extra: "dropped" });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ key: `rsvp:${A}`, until: null });
  });

  it("sends --until as an ISO 8601 instant (a date is the start of that local day)", async () => {
    const r = run(["needs-you", "dismiss", "task:lin1", "--until", "2026-10-12"], (_url, init) => {
      expect(JSON.parse(String(init.body))).toEqual({ key: "task:lin1", until: "2026-10-12T04:00:00.000Z" });
      return jsonResponse(200, { key: "task:lin1", until: "2026-10-12T04:00:00Z" });
    }, true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("Dismissed task:lin1 until 2026-10-12T04:00:00Z.\n");
    const u = run(["needs-you", "dismiss", "task:lin1", "--until", "2026-10-12T09:00:00Z"], (_url, init) => {
      expect(JSON.parse(String(init.body)).until).toBe("2026-10-12T09:00:00.000Z");
      return jsonResponse(200, { key: "task:lin1", until: "2026-10-12T09:00:00Z" });
    });
    expect(await u.code).toBe(0);
  });

  it.each([
    [["needs-you", "dismiss", "nokey"]],
    [["needs-you", "dismiss", "rsvp: x"]],
    [["needs-you", "dismiss", `rsvp:${"a".repeat(200)}`]],
    [["needs-you", "dismiss", "task:lin1", "--until", "tomorrow"]],
    [["needs-you", "dismiss", "task:lin1", "--until", "2026-10-08"]],
    [["needs-you", "dismiss", "task:lin1", "--until", "2026-10-09"]],
    [["needs-you", "dismiss", "task:lin1", "--until", "2026-10-09T12:00:00Z"]],
    [["needs-you", "dismiss"]],
  ])("%j is a usage error (exit 2) with no request", async (argv) => {
    const r = run(argv, () => jsonResponse(200, {}));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("exits 4 with the API's message when the item is not in the feed", async () => {
    const r = run(["needs-you", "dismiss", `ai:${A}`], () =>
      jsonResponse(404, { error_code: "item_not_found", message: "No Needs you item has this key." }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "api_error", status: 404 });
    expect(JSON.parse(r.stderr.text).error.message).toContain("No Needs you item has this key.");
  });

  it("exits 4 with insufficient_scope when the login lacks agent:write", async () => {
    const r = run(["needs-you", "dismiss", `ai:${A}`], () =>
      jsonResponse(403, { type: "client_error", errors: [{ code: "permission_denied", detail: "Missing required scope: agent:write", attr: null }] }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "insufficient_scope", status: 403 });
  });
});
