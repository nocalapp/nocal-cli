import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { askBlockedBy } from "../src/commands/ask.js";
import { main } from "../src/cli.js";
import type { AgentRuntime } from "../src/context.js";
import type { HarnessId, LocalHarness } from "../src/agent/types.js";
import { HARNESS_NAMES } from "../src/agent/types.js";
import { HARNESSES } from "../src/agent/harness.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

// `nocal ask` with a fake `claude` (test/fixtures/fake-claude.mjs, which
// never calls a model) and a mocked API. No real network, no real CLI.

const FAKE = new URL("./fixtures/fake-claude.mjs", import.meta.url).pathname;
const RUN = "r".repeat(32);
const TOKEN = `nocal_run_${"x".repeat(20)}`;

function harness(id: HarnessId, state: "ready" | "missing" | "logged_out" = "ready"): LocalHarness {
  const name = HARNESS_NAMES[id];
  if (state === "missing") return { id, name, path: null, version: null, loggedIn: null, problems: [{ text: `${name} is not installed.`, fix: HARNESSES[id].installFix }] };
  if (state === "logged_out")
    return { id, name, path: `/bin/${id}`, version: "1.0", loggedIn: false, problems: [{ text: `${name} is not logged in.`, fix: HARNESSES[id].loginFix }] };
  return { id, name, path: `/bin/${id}`, version: "1.0", loggedIn: true, problems: [] };
}

function started(extra: Record<string, unknown> = {}) {
  return {
    run_id: RUN,
    run_token: TOKEN,
    mcp_url: "https://api.nocal.app/mcp",
    system_prompt: "You are nocal.",
    first_message: "What's on tomorrow?",
    budget_seconds: 30,
    done: false,
    conversation_id: RUN,
    previous_run_id: null,
    ...extra,
  };
}

let configDir: string;
beforeEach(() => {
  configDir = mkdtempSync(join(tmpdir(), "nocal-ask-"));
  vi.stubEnv("FAKE_CLAUDE_MODE", "ok");
});
afterEach(() => {
  vi.unstubAllEnvs();
  rmSync(configDir, { recursive: true, force: true });
});

interface Setup {
  states?: Partial<Record<HarnessId, "ready" | "missing" | "logged_out">>;
  env?: Record<string, string>;
  tty?: boolean;
  interrupt?: boolean;
}

function run(argv: string[], handler: FetchHandler, setup: Setup = {}) {
  const fetch = mockFetch(handler);
  const checked: HarnessId[] = [];
  const agent: Partial<AgentRuntime> = {
    checkHarness: async (id) => {
      checked.push(id);
      return harness(id, setup.states?.[id] ?? "ready");
    },
    locateHarness: async () => ({ ok: true, program: process.execPath, args: [FAKE], pathEnv: process.env.PATH ?? "" }),
    onInterrupt: (stop) => {
      if (setup.interrupt) setTimeout(stop, 50);
      return () => undefined;
    },
  };
  const env = fakeRuntime({
    env: { NOCAL_TOKEN: "user-token", NOCAL_CONFIG_DIR: configDir, ...setup.env },
    fetch: fetch as unknown as typeof globalThis.fetch,
    tty: setup.tty ?? false,
    agent,
  });
  return { ...env, fetch, checked, code: main(argv, env.runtime) };
}

/** A fake API: the local start, reports, and the runs list. Records what was sent. */
function api(options: { start?: (body: Record<string, unknown>) => Response; runs?: (url: URL) => Response } = {}) {
  const starts: Record<string, unknown>[] = [];
  const reports: Array<{ auth: string | null; body: Record<string, unknown> }> = [];
  const handler: FetchHandler = (url, init) => {
    const headers = new Headers(init.headers);
    if (url.pathname === "/agent/runs/local/") {
      const body = JSON.parse(String(init.body)) as Record<string, unknown>;
      starts.push(body);
      expect(headers.get("authorization")).toBe("Bearer user-token");
      return options.start ? options.start(body) : jsonResponse(201, started());
    }
    if (url.pathname === `/agent/runs/${RUN}/report/`) {
      reports.push({ auth: headers.get("authorization"), body: JSON.parse(String(init.body)) as Record<string, unknown> });
      return jsonResponse(200, { cancel_requested: false });
    }
    if (url.pathname === "/agent/runs/" && options.runs) return options.runs(url);
    throw new Error(`unexpected ${init.method} ${url.pathname}${url.search}`);
  };
  return { handler, starts, reports };
}

describe("nocal ask", () => {
  it("runs the first ready CLI, reports with the run token and prints one JSON object", async () => {
    const a = api();
    const r = run(["ask", "--json", "What's", "on", "tomorrow?"], a.handler);
    expect(await r.code).toBe(0);
    expect(r.checked).toEqual(["claude_code"]);
    expect(a.starts).toEqual([{ kind: "ask", input: { message: "What's on tomorrow?" }, executor: "claude_code" }]);
    expect(JSON.parse(r.stdout.text)).toEqual({
      run_id: RUN,
      conversation_id: RUN,
      previous_run_id: null,
      agent: "claude_code",
      model: "claude-test",
      status: "completed",
      answer: "First.\n\nSecond.",
    });
    // Reports carry the run token, never the user's login.
    expect(a.reports.every((rep) => rep.auth === `Bearer ${TOKEN}`)).toBe(true);
    expect(a.reports.map((rep) => rep.body)).toEqual([
      { texts: ["First."] },
      { texts: ["Second."] },
      { finish: { status: "completed", model: "claude-test", input_tokens: 10, output_tokens: 5 } },
    ]);
    expect(r.stderr.text).toBe("");
  });

  it("streams the answer as text and prints the conversation id on stderr", async () => {
    const a = api();
    const r = run(["ask", "hi"], a.handler, { tty: true });
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("First.\n\nSecond.\n");
    expect(r.stderr.text).toContain("Asking nocal through Claude Code...");
    expect(r.stderr.text).toContain(`Conversation: ${RUN}`);
    expect(r.stderr.text).toContain(`nocal ask --chat ${RUN}`);
  });

  it("prints no progress when stderr is not a terminal", async () => {
    const r = run(["ask", "hi"], api().handler, { tty: false });
    expect(await r.code).toBe(0);
    expect(r.stderr.text).not.toContain("Asking");
  });

  it("passes --agent and --model", async () => {
    const a = api();
    const r = run(["ask", "--json", "--agent", "claude", "--model", "opus", "hi"], a.handler);
    expect(await r.code).toBe(0);
    expect(a.starts[0]).toMatchObject({ executor: "claude_code", model: "opus" });
  });

  it("skips CLIs that are not ready, in order", async () => {
    const a = api({ start: () => jsonResponse(201, started()) });
    const r = run(["ask", "--json", "hi"], a.handler, { states: { claude_code: "missing", codex: "logged_out" } });
    // gemini is picked; the fake CLI still answers in Claude's format, which
    // the Gemini parser does not read, so only the pick is checked here.
    await r.code;
    expect(r.checked).toEqual(["claude_code", "codex", "gemini_cli"]);
    expect(a.starts[0]).toMatchObject({ executor: "gemini_cli" });
  });

  it("names each CLI and its fix when none is ready", async () => {
    const r = run(["ask", "--json", "hi"], api().handler, { states: { claude_code: "missing", codex: "missing", gemini_cli: "logged_out" } });
    expect(await r.code).toBe(1);
    const err = JSON.parse(r.stderr.text).error;
    expect(err.code).toBe("harness_not_logged_in");
    expect(err.message).toContain(HARNESSES.claude_code.installFix);
    expect(err.message).toContain(HARNESSES.gemini_cli.loginFix);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("a chosen CLI that is not installed fails before any run is made", async () => {
    const r = run(["ask", "--json", "--agent", "codex", "hi"], api().handler, { states: { codex: "missing" } });
    expect(await r.code).toBe(1);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "harness_missing" });
    expect(JSON.parse(r.stderr.text).error.message).toContain(HARNESSES.codex.installFix);
    expect(r.fetch).not.toHaveBeenCalled();
  });

  it("a CLI that fails with a login error reports the run failed and names the fix", async () => {
    vi.stubEnv("FAKE_CLAUDE_MODE", "fail");
    const a = api();
    const r = run(["ask", "--json", "hi"], a.handler);
    expect(await r.code).toBe(1);
    const err = JSON.parse(r.stderr.text).error;
    expect(err).toMatchObject({ code: "harness_not_logged_in", run_id: RUN, conversation_id: RUN });
    expect(err.message).toContain(HARNESSES.claude_code.loginFix);
    expect(a.reports.at(-1)?.body).toMatchObject({ finish: { status: "failed", error_code: "harness_not_logged_in" } });
  });

  it("Ctrl-C stops the CLI and reports the run cancelled", async () => {
    vi.stubEnv("FAKE_CLAUDE_MODE", "hang");
    const a = api();
    const r = run(["ask", "--json", "hi"], a.handler, { interrupt: true });
    expect(await r.code).toBe(1);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ code: "run_cancelled", run_id: RUN });
    expect(a.reports.at(-1)?.body).toMatchObject({ finish: { status: "cancelled" } });
  });

  it("a run nocal answered at once (done) prints the stored answer and runs no CLI", async () => {
    const r = run(["ask", "--json", "open my week"], (url) => {
      if (url.pathname === "/agent/runs/local/") return jsonResponse(201, started({ done: true, run_token: "", system_prompt: "", first_message: "" }));
      if (url.pathname === `/agent/runs/${RUN}/`) return jsonResponse(200, { id: RUN, kind: "ask", status: "completed", output_text: "Opened." });
      throw new Error(url.pathname);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toMatchObject({ answer: "Opened.", model: null, status: "completed" });
  });

  it("--continue follows up the newest ask", async () => {
    const older = "o".repeat(32);
    const a = api({
      start: () => jsonResponse(201, started({ conversation_id: older, previous_run_id: "n".repeat(32) })),
      runs: () =>
        jsonResponse(200, {
          runs: [
            { id: "b".repeat(32), kind: "brief", status: "completed", title: "", started_at: "2026-12-02T09:00:00Z" },
            { id: "n".repeat(32), kind: "ask", status: "completed", title: "Hi", started_at: "2026-12-02T08:00:00Z", conversation_id: older },
          ],
          has_more: false,
        }),
    });
    const r = run(["ask", "--json", "--continue", "and Friday?"], a.handler);
    expect(await r.code).toBe(0);
    expect(a.starts[0]).toMatchObject({ input: { message: "and Friday?", previous_run_id: "n".repeat(32) } });
    expect(JSON.parse(r.stdout.text)).toMatchObject({ conversation_id: older, previous_run_id: "n".repeat(32) });
  });

  it("--continue with no earlier ask is a usage error", async () => {
    const r = run(["ask", "--json", "--continue", "x"], api({ runs: () => jsonResponse(200, { runs: [], has_more: false }) }).handler);
    expect(await r.code).toBe(2);
  });

  it("--chat follows up the newest turn of that conversation", async () => {
    const conv = "c".repeat(32);
    const newest = "d".repeat(32);
    let query = "";
    const a = api({
      start: () => jsonResponse(201, started({ conversation_id: conv, previous_run_id: newest })),
      runs: (url) => {
        query = url.search;
        return jsonResponse(200, {
          runs: [
            { id: newest, kind: "ask", status: "completed", title: "2", started_at: "2026-12-02T09:00:00Z", conversation_id: conv },
            { id: conv, kind: "ask", status: "completed", title: "1", started_at: "2026-12-02T08:00:00Z", conversation_id: conv },
          ],
          has_more: false,
        });
      },
    });
    const r = run(["ask", "--json", "--chat", conv, "more"], a.handler);
    expect(await r.code).toBe(0);
    expect(query).toContain(`conversation_id=${conv}`);
    expect(a.starts[0]).toMatchObject({ input: { previous_run_id: newest } });
  });

  it("--chat on an API that can't list conversations sends the id as is", async () => {
    const conv = "c".repeat(32);
    const a = api({
      runs: () => jsonResponse(200, { runs: [{ id: "z".repeat(32), kind: "brief", status: "completed", title: "", started_at: "x" }], has_more: false }),
    });
    const r = run(["ask", "--json", "--chat", conv, "more"], a.handler);
    expect(await r.code).toBe(0);
    expect(a.starts[0]).toMatchObject({ input: { previous_run_id: conv } });
    // The API answered without previous_run_id: it ignored the follow-up.
    expect(r.stderr.text).toContain("earlier turns were not included");
  });

  it("warns when the API leaves out the follow-up fields", async () => {
    const legacy = started();
    delete (legacy as Record<string, unknown>).conversation_id;
    delete (legacy as Record<string, unknown>).previous_run_id;
    const a = api({
      start: () => jsonResponse(201, legacy),
      runs: () =>
        jsonResponse(200, { runs: [{ id: "n".repeat(32), kind: "ask", status: "completed", title: "Hi", started_at: "x" }], has_more: false }),
    });
    const r = run(["ask", "--json", "--continue", "more"], a.handler);
    expect(await r.code).toBe(0);
    expect(r.stderr.text).toContain("warning: This nocal API did not take the follow-up");
    expect(JSON.parse(r.stdout.text)).toMatchObject({ conversation_id: RUN, previous_run_id: null });
  });

  it("--chat with an unknown conversation fails", async () => {
    const r = run(["ask", "--json", "--chat", "c".repeat(32), "x"], api({ runs: () => jsonResponse(200, { runs: [], has_more: false }) }).handler);
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.code).toBe("invalid_previous_run_id");
  });

  it("--continue and --chat conflict", async () => {
    const r = run(["ask", "--json", "--continue", "--chat", "x", "q"], api().handler);
    expect(await r.code).toBe(2);
  });

  it("rejects a model that is not a plain name, and an unknown agent", async () => {
    expect(await run(["ask", "--json", "--model", "a b", "q"], api().handler).code).toBe(2);
    expect(await run(["ask", "--json", "--agent", "cursor", "q"], api().handler).code).toBe(2);
    expect(await run(["ask", "--json"], api().handler).code).toBe(2);
  });

  describe("start errors", () => {
    const cases: Array<[string, number, Record<string, unknown>, string, number, string]> = [
      ["insufficient_scope (flat body)", 403, { error_code: "insufficient_scope", message: "This token needs the agent:run scope. Sign in again to grant it.", missing_scopes: ["agent:run"], required_scopes: ["agent:run"] }, "insufficient_scope", 4, "NOCAL_TOKEN"],
      ["insufficient_scope (detail prefix)", 403, { detail: "Missing required scope: agent:run" }, "insufficient_scope", 4, "agent:run"],
      ["not entitled", 402, { error_code: "agent_runs_not_entitled", message: "Agent runs need Full Access or a paid team seat." }, "agent_runs_not_entitled", 4, "Full Access"],
      ["run in progress", 409, { error_code: "run_in_progress", message: "A run is running.", run_id: "q".repeat(32) }, "run_in_progress", 4, `nocal runs cancel ${"q".repeat(32)}`],
      ["rate limited", 429, { error_code: "rate_limited", message: "Too many run starts." }, "rate_limited", 4, "Try again"],
      ["bad previous run", 400, { error_code: "invalid_previous_run_id", message: "No such ask." }, "invalid_previous_run_id", 4, "start a new conversation"],
      ["bad model", 400, { error_code: "invalid_model", message: "model must be a model name such as sonnet." }, "api_error", 4, "leave out --model"],
      ["executor", 400, { error_code: "executor_not_available", message: "executor must name a local CLI." }, "api_error", 4, "another --agent"],
      ["too long", 400, { error_code: "message_too_long", message: "Too long." }, "api_error", 4, "shorter question"],
      ["unauthorized", 401, { detail: "Invalid token." }, "auth_required", 3, "newer nocal API"],
    ];
    for (const [name, status, body, code, exit, text] of cases) {
      it(name, async () => {
        const r = run(["ask", "--json", "hi"], api({ start: () => jsonResponse(status, body) }).handler);
        expect(await r.code).toBe(exit);
        const err = JSON.parse(r.stderr.text).error;
        expect(err.code).toBe(code);
        expect(err.status).toBe(status);
        expect(err.message).toContain(text);
        if (code === "run_in_progress") expect(err.run_id).toBe("q".repeat(32));
      });
    }

    it("insufficient_scope from a saved login says to log in once", async () => {
      const fetch = mockFetch(() =>
        jsonResponse(403, { error_code: "insufficient_scope", message: "This token needs the agent:run scope.", missing_scopes: ["agent:run"] }),
      );
      const env = fakeRuntime({
        env: { NOCAL_CONFIG_DIR: configDir },
        fetch: fetch as unknown as typeof globalThis.fetch,
        agent: {
          checkHarness: async (id) => harness(id),
          locateHarness: async () => ({ ok: true, program: process.execPath, args: [FAKE], pathEnv: "" }),
          onInterrupt: () => () => undefined,
        },
      });
      await env.store.set("https://api.nocal.app", {
        access_token: "a",
        refresh_token: "r",
        expires_at: 9_999_999_999_999,
        scope: "agent:read agent:write",
        auth_url: "https://auth.nocal.app",
      } as never);
      expect(await main(["ask", "--json", "hi"], env.runtime)).toBe(4);
      const err = JSON.parse(env.stderr.text).error;
      expect(err.code).toBe("insufficient_scope");
      expect(err.message).toContain("does not include agent:run. Run `nocal login` once to pick up newer permissions");
    });
  });

  describe("inside an agent", () => {
    it("refuses inside a nocal agent run", async () => {
      for (const env of [{ NOCAL_AGENT: "1" }, { NOCAL_RUN_TOKEN: TOKEN }] as Array<Record<string, string>>) {
        const r = run(["ask", "--json", "hi"], api().handler, { env });
        expect(await r.code).toBe(2);
        expect(JSON.parse(r.stderr.text).error.code).toBe("agent_not_allowed");
        expect(r.fetch).not.toHaveBeenCalled();
      }
    });

    it("allows a coding agent such as Claude Code", async () => {
      const r = run(["ask", "--json", "hi"], api().handler, { env: { CLAUDECODE: "1" } });
      expect(await r.code).toBe(0);
    });

    it("askBlockedBy: NOCAL_AGENT=0 is a person", () => {
      expect(askBlockedBy({ NOCAL_AGENT: "0" })).toBeUndefined();
      expect(askBlockedBy({ GEMINI_CLI: "1", CODEX_SANDBOX: "seatbelt" })).toBeUndefined();
      expect(askBlockedBy({ NOCAL_AGENT: "1" })).toBe("NOCAL_AGENT");
    });
  });

  describe("--agents", () => {
    it("lists every CLI with its state and models", async () => {
      const r = run(["ask", "--agents", "--json"], () => {
        throw new Error("no fetch");
      }, { states: { codex: "logged_out", gemini_cli: "missing" } });
      expect(await r.code).toBe(0);
      const out = JSON.parse(r.stdout.text);
      expect(out.next).toBeNull();
      expect(out.items.map((i: { agent: string; flag: string; ready: boolean; installed: boolean; logged_in: boolean | null }) => [i.agent, i.flag, i.installed, i.logged_in, i.ready])).toEqual([
        ["claude_code", "claude", true, true, true],
        ["codex", "codex", true, false, false],
        ["gemini_cli", "gemini", false, null, false],
      ]);
      expect(out.items[0].models).toEqual(["sonnet", "opus", "haiku"]);
      expect(out.items[1].problems[0].fix).toBe(HARNESSES.codex.loginFix);
    });

    it("prints a line per CLI on a terminal, and works inside a nocal run", async () => {
      const r = run(["ask", "--agents"], () => new Response(null), { tty: true, env: { NOCAL_AGENT: "1" } });
      expect(await r.code).toBe(0);
      expect(r.stdout.text).toContain("claude  Claude Code  ready, v1.0");
      expect(r.stdout.text).toContain("models: sonnet, opus, haiku");
    });
  });

  describe("--test", () => {
    it("runs the CLI headless without calling nocal", async () => {
      const r = run(["ask", "--test", "--json"], () => {
        throw new Error("no fetch");
      });
      expect(await r.code).toBe(0);
      expect(JSON.parse(r.stdout.text)).toMatchObject({ agent: "claude_code", ok: true, answer: "First.\n\nSecond.", error: null });
      expect(r.fetch).not.toHaveBeenCalled();
    });

    it("fails with the CLI's error code and fix", async () => {
      vi.stubEnv("FAKE_CLAUDE_MODE", "fail");
      const r = run(["ask", "--test", "--json"], () => new Response(null));
      expect(await r.code).toBe(1);
      const err = JSON.parse(r.stderr.text).error;
      expect(err.code).toBe("harness_not_logged_in");
      expect(err.message).toContain(HARNESSES.claude_code.loginFix);
    });
  });
});
