import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

function run(argv: string[], handler: FetchHandler, tty = false) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch, tty });
  return { ...env, fetch, code: main(argv, env.runtime) };
}

const BRIEF = {
  id: "b1",
  date: "2026-12-02",
  kind: "brief",
  summary: "A full day.\nTwo hard meetings.",
  sections: [
    { heading: "Today", items: ["Ship slice 2", "1:1 with Ada"] },
    { heading: "Answer", items: ["Invite from Bob"] },
  ],
  run_id: "r".repeat(32),
  updated_at: "2026-12-02T08:00:00Z",
};

describe("nocal brief today", () => {
  it("prints the date, the brief and a null close", async () => {
    const r = run(["brief", "today"], (url) => {
      expect(url.pathname).toBe("/agent/briefs/today/");
      return jsonResponse(200, { date: "2026-12-02", brief: BRIEF, close: null });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ date: "2026-12-02", brief: BRIEF, close: null });
  });

  it("keeps only well-formed sections", async () => {
    const r = run(["brief", "today"], () =>
      jsonResponse(200, { date: "2026-12-02", brief: { ...BRIEF, sections: [{ heading: "A", items: ["x", 3] }, "junk", { items: "no" }] }, close: null }),
    );
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text).brief.sections).toEqual([
      { heading: "A", items: ["x"] },
      { heading: "", items: [] },
    ]);
  });

  it("prints readable, cleaned text on a terminal", async () => {
    const r = run(
      ["brief", "today"],
      () => jsonResponse(200, { date: "2026-12-02", brief: { ...BRIEF, summary: "A full day.\u001b[2J\nTwo hard meetings." }, close: null }),
      true,
    );
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(
      [
        "Today: 2026-12-02",
        "",
        "Brief:",
        "  A full day.[2J",
        "  Two hard meetings.",
        "",
        "  Today",
        "    - Ship slice 2",
        "    - 1:1 with Ada",
        "",
        "  Answer",
        "    - Invite from Bob",
        "",
        "Close: none yet.",
        "",
      ].join("\n"),
    );
  });

  it("exits 4 when the token lacks agent:read", async () => {
    const r = run(["brief", "today"], () => jsonResponse(403, { detail: "Missing required scope: agent:read" }));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.code).toBe("insufficient_scope");
  });
});
