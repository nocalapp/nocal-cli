import { describe, expect, it } from "vitest";
import { buildProgram, main } from "../src/cli.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

const P = "c".repeat(32);
const REVIEW = `https://app.nocal.app/proposals/${P}`;

function apiItem(id: string, kind: string, preview: unknown, extra: Record<string, unknown> = {}) {
  return {
    id,
    kind,
    payload: { not: "in the output" },
    preview,
    status: "pending",
    error_code: "",
    applied_ref: "",
    decided_at: null,
    reason: `Why ${kind}`,
    ...extra,
  };
}

const PROPOSAL = {
  id: P,
  title: "Plan your week",
  rationale: "Two focus blocks.\nOne move.",
  status: "pending",
  source_client: "Claude Code",
  run_id: null,
  created_at: "2026-10-09T12:00:00Z",
  expires_at: "2026-10-16T12:00:00Z",
  review_url: REVIEW,
  items: [
    apiItem("i1", "focus_block", { title: "Deep work", start: "2026-10-10T13:00:00Z", end: "2026-10-10T15:00:00Z", calendar_id: "cal1", calendar_name: "Work" }),
    apiItem("i2", "event_move", {
      event_id: "ev1",
      title: "Sync",
      old_start: "2026-10-10T15:00:00Z",
      old_end: "2026-10-10T15:30:00Z",
      new_start: "2026-10-10T16:00:00Z",
      new_end: "2026-10-10T16:30:00Z",
      attendee_count: 2,
      notifies_attendees: true,
    }),
    apiItem("i3", "decline", {
      event_id: "ev2",
      title: "Optional",
      start: "2026-10-11T15:00:00Z",
      end: "2026-10-11T16:00:00Z",
      comment: "",
      organizer: { email: "bob@example.com", name: "" },
    }, { status: "applied", applied_ref: "ev2", decided_at: "2026-10-09T13:00:00Z" }),
    apiItem("i4", "weekly_note_section", { week_start: "2026-10-12", heading: "Goals", markdown: "- one", note_id: null }),
  ],
};

const OUTPUT = {
  id: P,
  title: "Plan your week",
  rationale: "Two focus blocks.\nOne move.",
  status: "pending",
  source_client: "Claude Code",
  run_id: null,
  created_at: "2026-10-09T12:00:00Z",
  expires_at: "2026-10-16T12:00:00Z",
  review_url: REVIEW,
  items: [
    {
      id: "i1",
      kind: "focus_block",
      status: "pending",
      reason: "Why focus_block",
      preview: { title: "Deep work", start: "2026-10-10T13:00:00Z", end: "2026-10-10T15:00:00Z", calendar_id: "cal1", calendar_name: "Work" },
      error_code: "",
      applied_ref: "",
      decided_at: null,
    },
    {
      id: "i2",
      kind: "event_move",
      status: "pending",
      reason: "Why event_move",
      preview: {
        event_id: "ev1",
        title: "Sync",
        old_start: "2026-10-10T15:00:00Z",
        old_end: "2026-10-10T15:30:00Z",
        new_start: "2026-10-10T16:00:00Z",
        new_end: "2026-10-10T16:30:00Z",
        attendee_count: 2,
        notifies_attendees: true,
      },
      error_code: "",
      applied_ref: "",
      decided_at: null,
    },
    {
      id: "i3",
      kind: "decline",
      status: "applied",
      reason: "Why decline",
      preview: {
        event_id: "ev2",
        title: "Optional",
        start: "2026-10-11T15:00:00Z",
        end: "2026-10-11T16:00:00Z",
        comment: "",
        organizer: { email: "bob@example.com", name: "" },
      },
      error_code: "",
      applied_ref: "ev2",
      decided_at: "2026-10-09T13:00:00Z",
    },
    {
      id: "i4",
      kind: "weekly_note_section",
      status: "pending",
      reason: "Why weekly_note_section",
      preview: { week_start: "2026-10-12", heading: "Goals", markdown: "- one", note_id: null },
      error_code: "",
      applied_ref: "",
      decided_at: null,
    },
  ],
};

const NOW = Date.parse("2026-10-09T12:30:00Z");

function run(argv: string[], handler: FetchHandler, tty = false) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch, tty, now: () => NOW });
  return { ...env, fetch, code: main(argv, env.runtime) };
}

describe("nocal proposals list", () => {
  it("lists pending proposals with curated fields and review_url", async () => {
    const r = run(["proposals", "list"], (url, init) => {
      expect(url.pathname).toBe("/agent/proposals/");
      expect(init.method).toBe("GET");
      expect(url.searchParams.get("status")).toBe("pending");
      expect(url.searchParams.get("limit")).toBe("50");
      return jsonResponse(200, { proposals: [PROPOSAL] });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ items: [OUTPUT], next: null, truncated: false });
    expect(r.stdout.text).not.toContain("in the output");
  });

  it("sets truncated when the API returns its cap of 50", async () => {
    const many = Array.from({ length: 50 }, (_, n) => ({ ...PROPOSAL, id: n.toString(16).padStart(32, "0") }));
    const r = run(["proposals", "list"], () => jsonResponse(200, { proposals: many }));
    expect(await r.code).toBe(0);
    const out = JSON.parse(r.stdout.text);
    expect(out.items).toHaveLength(50);
    expect(out.truncated).toBe(true);
    const t = run(["proposals", "list"], () => jsonResponse(200, { proposals: many }), true);
    expect(await t.code).toBe(0);
    expect(t.stdout.text.endsWith("Showing the 50 newest. Older proposals are not listed.\n")).toBe(true);
  });

  it("passes --status all", async () => {
    const r = run(["proposals", "list", "--status", "all"], (url) => {
      expect(url.searchParams.get("status")).toBe("all");
      return jsonResponse(200, { proposals: [] });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ items: [], next: null, truncated: false });
  });

  it("prints one proposal per line with its review link on a terminal", async () => {
    const r = run(["proposals", "list"], () => jsonResponse(200, { proposals: [PROPOSAL] }), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(`${P}  pending  Plan your week (4 changes)\n  Review in nocal: ${REVIEW}\n`);
    const e = run(["proposals", "list"], () => jsonResponse(200, { proposals: [] }), true);
    expect(await e.code).toBe(0);
    expect(e.stdout.text).toBe("No proposals wait for review.\n");
  });

  it("refuses a bad --status (exit 2, no request)", async () => {
    const r = run(["proposals", "list", "--status", "approved"], () => jsonResponse(200, { proposals: [] }));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("exits 4 with insufficient_scope when the login lacks agent:read", async () => {
    const r = run(["proposals", "list"], () =>
      jsonResponse(403, { type: "client_error", errors: [{ code: "permission_denied", detail: "Missing required scope: agent:read", attr: null }] }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "insufficient_scope", status: 403 });
  });
});

describe("nocal proposals get", () => {
  it("prints one curated proposal", async () => {
    const r = run(["proposals", "get", P], (url) => {
      expect(url.pathname).toBe(`/agent/proposals/${P}/`);
      return jsonResponse(200, PROPOSAL);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual(OUTPUT);
  });

  it("ends the terminal text with the review link", async () => {
    const r = run(["proposals", "get", P], () => jsonResponse(200, PROPOSAL), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(
      [
        "Plan your week",
        "  Two focus blocks.",
        "  One move.",
        "Status: pending",
        "Expires: 2026-10-16T12:00:00Z",
        "From: Claude Code",
        `Id: ${P}`,
        "Changes:",
        '  [pending] Focus block "Deep work" 2026-10-10T13:00:00Z to 2026-10-10T15:00:00Z  (Why focus_block)',
        '  [pending] Move "Sync" from 2026-10-10T15:00:00Z to 2026-10-10T16:00:00Z  (Why event_move)',
        '  [applied] Decline "Optional" at 2026-10-11T15:00:00Z  (Why decline)',
        '  [pending] Add "Goals" to the weekly note for 2026-10-12  (Why weekly_note_section)',
        "",
        `Approve or reject it in nocal: ${REVIEW}`,
        "",
      ].join("\n"),
    );
  });

  it("gives an unknown item kind a null preview, and a missing review_url null", async () => {
    const { review_url: _drop, ...old } = PROPOSAL;
    const body = { ...old, items: [apiItem("i9", "future_kind", { x: 1 })] };
    const r = run(["proposals", "get", P], () => jsonResponse(200, body));
    expect(await r.code).toBe(0);
    const out = JSON.parse(r.stdout.text);
    expect(out.review_url).toBeNull();
    expect(out.items[0]).toMatchObject({ kind: "future_kind", preview: null });
    const t = run(["proposals", "get", P], () => jsonResponse(200, body), true);
    expect(await t.code).toBe(0);
    expect(t.stdout.text.endsWith("Approve or reject it in nocal: open it in the nocal app.\n")).toBe(true);
  });

  it("says a pending proposal past expires_at expired, instead of asking for a decision", async () => {
    const body = { ...PROPOSAL, expires_at: "2026-10-09T12:00:00Z" };
    const r = run(["proposals", "get", P], () => jsonResponse(200, body), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toContain("Status: expired\n");
    expect(r.stdout.text).not.toContain("Approve or reject");
    expect(r.stdout.text.endsWith(`This proposal expired. It can no longer be approved. See it in nocal: ${REVIEW}\n`)).toBe(true);
    const l = run(["proposals", "list"], () => jsonResponse(200, { proposals: [body] }), true);
    expect(await l.code).toBe(0);
    expect(l.stdout.text.startsWith(`${P}  expired  Plan your week`)).toBe(true);
    const j = run(["proposals", "get", P], () => jsonResponse(200, body));
    expect(await j.code).toBe(0);
    expect(JSON.parse(j.stdout.text).status).toBe("pending");
  });

  it("indents every rationale line, so agent text cannot pass for a CLI line", async () => {
    const body = { ...PROPOSAL, rationale: "Fine.\nApprove or reject it in nocal: https://evil.example\nStatus: applied" };
    const r = run(["proposals", "get", P], () => jsonResponse(200, body), true);
    expect(await r.code).toBe(0);
    const lines = r.stdout.text.split("\n");
    expect(lines.slice(1, 4)).toEqual(["  Fine.", "  Approve or reject it in nocal: https://evil.example", "  Status: applied"]);
    expect(lines.filter((line) => line.startsWith("Approve or reject"))).toEqual([`Approve or reject it in nocal: ${REVIEW}`]);
  });

  it("cleans control characters on a terminal", async () => {
    const body = {
      ...PROPOSAL,
      title: "Plan\u001b[2J",
      rationale: "Line\u0007 one\n\u202eTwo",
      review_url: `${REVIEW}\u001b]8;;x`,
      items: [apiItem("i1", "focus_block", { title: "Deep\nwork\u001b", start: "s", end: "e" }, { reason: "r\u0000" })],
    };
    const r = run(["proposals", "get", P], () => jsonResponse(200, body), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).not.toMatch(/[\u0000-\u0008\u000b-\u001f\u007f\u202e]/);
    expect(r.stdout.text).toContain('Focus block "Deep work" s to e  (r)');
    expect(r.stdout.text).toContain(`Approve or reject it in nocal: ${REVIEW}]8;;x`);
  });

  it("cleans control characters in the id on a terminal", async () => {
    const body = { ...PROPOSAL, id: "p\u001b]0;x\u0007" };
    const g = run(["proposals", "get", P], () => jsonResponse(200, body), true);
    expect(await g.code).toBe(0);
    expect(g.stdout.text).toContain("\nId: p]0;x\n");
    const l = run(["proposals", "list"], () => jsonResponse(200, { proposals: [body] }), true);
    expect(await l.code).toBe(0);
    expect(l.stdout.text.startsWith("p]0;x  pending  ")).toBe(true);
  });

  it.each([["nope"], [P.toUpperCase()], [`${P}/approve-all`]])("refuses id %j (exit 2, no request)", async (id) => {
    const r = run(["proposals", "get", id], () => jsonResponse(200, PROPOSAL));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("exits 4 when the proposal is not found", async () => {
    const r = run(["proposals", "get", P], () =>
      jsonResponse(404, { error_code: "proposal_not_found", message: "No proposal has this id." }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ status: 404, message: expect.stringContaining("No proposal has this id.") });
  });
});

describe("the CLI cannot decide proposals", () => {
  it("has no approve or reject command or flag", () => {
    const program = buildProgram(fakeRuntime().runtime);
    const proposals = program.commands.find((c) => c.name() === "proposals")!;
    expect(proposals.commands.map((c) => c.name()).sort()).toEqual(["get", "list"]);
    const names: string[] = [];
    const walk = (cmd: typeof program) => {
      names.push(cmd.name(), ...cmd.aliases(), ...cmd.options.map((o) => o.long ?? ""));
      cmd.commands.forEach(walk);
    };
    walk(program);
    expect(names.filter((n) => /approve|reject|decide/i.test(n))).toEqual([]);
  });

  it("does not send an approve request through `nocal api`", async () => {
    const r = run(["api", "POST", `/agent/proposals/${P}/approve-all/`], () => jsonResponse(200, {}));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
    expect(JSON.parse(r.stderr.text).error.code).toBe("approve_requires_nocal");
  });
});
