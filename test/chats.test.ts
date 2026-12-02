import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

// `nocal chats list` and `get`: conversations grouped from the runs list.

const id = (c: string) => c.repeat(32);

function run(argv: string[], handler: FetchHandler, tty = false) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch, tty });
  return { ...env, fetch, code: main(argv, env.runtime) };
}

const ask = (rid: string, conv: string | undefined, title: string, at: string, extra: Record<string, unknown> = {}) => ({
  id: rid,
  kind: "ask",
  status: "completed",
  title,
  started_at: at,
  ...(conv ? { conversation_id: conv, previous_run_id: conv === rid ? null : conv, executor: "codex", model: "gpt-5.5" } : {}),
  ...extra,
});

describe("nocal chats list", () => {
  it("groups ask runs by conversation, newest first, with the first ask as the title", async () => {
    const r = run(["chats", "list", "--json"], (url) => {
      expect(url.pathname).toBe("/agent/runs/");
      expect(url.searchParams.get("limit")).toBe("50");
      return jsonResponse(200, {
        runs: [
          ask(id("b"), id("a"), "and Friday?", "2026-12-02T10:00:00Z", { executor: "claude_code", model: "sonnet" }),
          { id: id("x"), kind: "brief", status: "completed", title: "", started_at: "2026-12-02T09:30:00Z" },
          ask(id("c"), id("c"), "Who is Sam?", "2026-12-02T09:00:00Z"),
          ask(id("a"), id("a"), "What's on tomorrow?", "2026-12-02T08:00:00Z"),
        ],
        has_more: false,
      });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({
      items: [
        { conversation_id: id("a"), title: "What's on tomorrow?", agent: "claude_code", model: "sonnet", last_run_id: id("b"), last_started_at: "2026-12-02T10:00:00Z" },
        { conversation_id: id("c"), title: "Who is Sam?", agent: "codex", model: "gpt-5.5", last_run_id: id("c"), last_started_at: "2026-12-02T09:00:00Z" },
      ],
      next: null,
    });
  });

  it("an older API (no conversation_id) lists each ask as its own conversation", async () => {
    const r = run(["chats", "list", "--json"], () =>
      jsonResponse(200, { runs: [ask(id("b"), undefined, "two", "2"), ask(id("a"), undefined, "one", "1")], has_more: false }),
    );
    expect(await r.code).toBe(0);
    const out = JSON.parse(r.stdout.text);
    expect(out.items.map((i: { conversation_id: string; agent: null }) => [i.conversation_id, i.agent])).toEqual([
      [id("b"), null],
      [id("a"), null],
    ]);
  });

  it("stops at --limit and pages from the next conversation", async () => {
    const seen: string[] = [];
    const handler: FetchHandler = (url) => {
      seen.push(url.search);
      if (!url.searchParams.get("before")) {
        return jsonResponse(200, {
          runs: [ask(id("b"), id("b"), "two", "2"), ask(id("a"), id("a"), "one", "1")],
          has_more: true,
        });
      }
      expect(url.searchParams.get("before")).toBe(id("b"));
      return jsonResponse(200, { runs: [ask(id("a"), id("a"), "one", "1")], has_more: false });
    };
    const first = run(["chats", "list", "--json", "--limit", "1"], handler);
    expect(await first.code).toBe(0);
    const page = JSON.parse(first.stdout.text);
    expect(page.items.map((i: { conversation_id: string }) => i.conversation_id)).toEqual([id("b")]);
    expect(page.next).toEqual(expect.any(String));
    const second = run(["chats", "list", "--json", "--cursor", page.next], handler);
    expect(await second.code).toBe(0);
    expect(JSON.parse(second.stdout.text)).toMatchObject({ items: [{ conversation_id: id("a") }], next: null });
  });

  it("prints one line per conversation on a terminal", async () => {
    const r = run(["chats", "list"], () => jsonResponse(200, { runs: [ask(id("a"), id("a"), "Hi\u001b[31m", "2026-12-02T08:00:00Z")], has_more: false }), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(`${id("a")}  2026-12-02T08:00:00Z  codex  Hi[31m\n`);
  });

  it("says how to start when there are none", async () => {
    const r = run(["chats", "list"], () => jsonResponse(200, { runs: [], has_more: false }), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toContain("nocal ask");
  });
});

describe("nocal chats get", () => {
  it("prints the turns oldest first, with each answer", async () => {
    const conv = id("a");
    const r = run(["chats", "get", conv, "--json"], (url) => {
      if (url.pathname === "/agent/runs/") {
        expect(url.searchParams.get("conversation_id")).toBe(conv);
        return jsonResponse(200, { runs: [ask(id("b"), conv, "and Friday?", "2"), ask(conv, conv, "tomorrow?", "1")], has_more: false });
      }
      const rid = url.pathname.split("/")[3]!;
      return jsonResponse(200, { id: rid, kind: "ask", status: "completed", error_code: "", started_at: "x", finished_at: "y", output_text: `answer ${rid[0]}`, executor: "codex", model: "gpt-5.5" });
    });
    expect(await r.code).toBe(0);
    const out = JSON.parse(r.stdout.text);
    expect(out.conversation_id).toBe(conv);
    expect(out.turns.map((t: { run_id: string; question: string; answer: string }) => [t.run_id, t.question, t.answer])).toEqual([
      [conv, "tomorrow?", "answer a"],
      [id("b"), "and Friday?", "answer b"],
    ]);
    expect(out.turns[0]).toMatchObject({ status: "completed", error_code: null, agent: "codex", model: "gpt-5.5", finished_at: "y" });
  });

  it("an unknown conversation exits 4", async () => {
    const r = run(["chats", "get", id("z"), "--json"], () => jsonResponse(200, { runs: [], has_more: false }));
    expect(await r.code).toBe(4);
  });

  it("an older API that can't list a conversation exits 4 and says so", async () => {
    const r = run(["chats", "get", id("z"), "--json"], () =>
      jsonResponse(200, { runs: [{ id: id("q"), kind: "brief", status: "completed", title: "", started_at: "x" }], has_more: false }),
    );
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.message).toContain("newer nocal API");
  });

  it("refuses an id that is not plain", async () => {
    const r = run(["chats", "get", "../x", "--json"], () => jsonResponse(200, {}));
    expect(await r.code).toBe(2);
  });
});
