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
  /** Close stdout's reader this many ms after the run starts. */
  brokenPipe?: number;
  /** Close stdout's reader at the first write to stdout. */
  pipeBreaksOnWrite?: boolean;
  /** Call the interrupt every this many ms (Ctrl-C again and again). */
  interruptEvery?: number;
}

function run(argv: string[], handler: FetchHandler, setup: Setup = {}) {
  const fetch = mockFetch(handler);
  const checked: HarnessId[] = [];
  let breakPipe: (() => void) | null = null;
  const agent: Partial<AgentRuntime> = {
    checkHarness: async (id) => {
      checked.push(id);
      return harness(id, setup.states?.[id] ?? "ready");
    },
    locateHarness: async () => ({ ok: true, program: process.execPath, args: [FAKE], pathEnv: process.env.PATH ?? "" }),
    onInterrupt: (stop) => {
      if (setup.interrupt) setTimeout(stop, 50);
      if (setup.interruptEvery) {
        const timer = setInterval(stop, setup.interruptEvery);
        return () => clearInterval(timer);
      }
      return () => undefined;
    },
    onBrokenPipe: (stop) => {
      if (setup.brokenPipe !== undefined) setTimeout(stop, setup.brokenPipe);
      breakPipe = stop;
      return () => {
        breakPipe = null;
      };
    },
  };
  const env = fakeRuntime({
    env: { NOCAL_TOKEN: "user-token", NOCAL_CONFIG_DIR: configDir, ...setup.env },
    fetch: fetch as unknown as typeof globalThis.fetch,
    tty: setup.tty ?? false,
    agent,
  });
  if (setup.pipeBreaksOnWrite) {
    const write = env.stdout.write.bind(env.stdout);
    env.stdout.write = (chunk: string) => {
      write(chunk);
      breakPipe?.();
      return true;
    };
  }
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
      executor: "claude_code",
      model: "claude-test",
      status: "completed",
      answer: "First.\n\nSecond.",
    });
    // Reports carry the run token, never the user's login.
    expect(a.reports.every((rep) => rep.auth === `Bearer ${TOKEN}`)).toBe(true);
    // Texts that arrive while a report is on its way go with the next one.
    expect(a.reports.flatMap((rep) => (rep.body.texts as string[] | undefined) ?? [])).toEqual(["First.", "Second."]);
    expect(a.reports.filter((rep) => rep.body.finish)).toHaveLength(1);
    expect(a.reports.at(-1)?.body.finish).toEqual({ status: "completed", model: "claude-test", input_tokens: 10, output_tokens: 5 });
    expect(r.stderr.text).toBe("");
  });

  it("streams the answer as text and prints the conversation id on stderr", async () => {
    const a = api();
    const r = run(["ask", "hi"], a.handler, { tty: true });
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("First.\n\nSecond.\n");
    expect(r.stderr.text).toContain("Asking nocal through Claude Code...");
    expect(r.stderr.text).toContain(`Conversation: ${RUN}`);
    expect(r.stderr.text).toContain(`nocal ask --conversation ${RUN}`);
  });

  it("prints no progress when stderr is not a terminal", async () => {
    const r = run(["ask", "hi"], api().handler, { tty: false });
    expect(await r.code).toBe(0);
    expect(r.stderr.text).not.toContain("Asking");
  });

  it("passes --engine and --model", async () => {
    const a = api();
    const r = run(["ask", "--json", "--engine", "claude", "--model", "opus", "hi"], a.handler);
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
    const r = run(["ask", "--json", "--engine", "codex", "hi"], api().handler, { states: { codex: "missing" } });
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

  it("--conversation follows up the newest turn of that conversation", async () => {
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
    const r = run(["ask", "--json", "--conversation", conv, "more"], a.handler);
    expect(await r.code).toBe(0);
    expect(query).toContain(`conversation_id=${conv}`);
    expect(a.starts[0]).toMatchObject({ input: { previous_run_id: newest } });
  });

  it("--conversation on an API that can't list conversations sends the id as is", async () => {
    const conv = "c".repeat(32);
    const a = api({
      runs: () => jsonResponse(200, { runs: [{ id: "z".repeat(32), kind: "brief", status: "completed", title: "", started_at: "x" }], has_more: false }),
    });
    const r = run(["ask", "--json", "--conversation", conv, "more"], a.handler);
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

  it("--conversation with an unknown conversation fails", async () => {
    const r = run(["ask", "--json", "--conversation", "c".repeat(32), "x"], api({ runs: () => jsonResponse(200, { runs: [], has_more: false }) }).handler);
    expect(await r.code).toBe(4);
    const err = JSON.parse(r.stderr.text).error;
    expect(err.code).toBe("conversation_not_found");
    expect(err.status).toBeUndefined();
  });

  it("--continue and --conversation conflict", async () => {
    const r = run(["ask", "--json", "--continue", "--conversation", "x", "q"], api().handler);
    expect(await r.code).toBe(2);
  });

  it("rejects a model that is not a plain name, and an unknown agent", async () => {
    expect(await run(["ask", "--json", "--model", "a b", "q"], api().handler).code).toBe(2);
    expect(await run(["ask", "--json", "--engine", "cursor", "q"], api().handler).code).toBe(2);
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
      ["executor", 400, { error_code: "executor_not_available", message: "executor must name a local CLI." }, "api_error", 4, "another --engine"],
      ["too long", 400, { error_code: "message_too_long", message: "Too long." }, "api_error", 4, "shorter question"],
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

  describe("a 401 from the start", () => {
    it("with a good login says only that the API needs a newer release, and never refreshes", async () => {
      const starts: string[] = [];
      const r = run(["ask", "--json", "hi"], (url, init) => {
        if (url.pathname === "/agent/runs/local/") {
          starts.push(new Headers(init.headers).get("authorization") ?? "");
          return jsonResponse(401, { detail: "Invalid token." });
        }
        if (url.pathname === "/agent/runs/") {
          expect(url.searchParams.get("limit")).toBe("1");
          return jsonResponse(200, { runs: [], has_more: false });
        }
        throw new Error(url.pathname);
      });
      expect(await r.code).toBe(4);
      const err = JSON.parse(r.stderr.text).error;
      expect(err).toMatchObject({ code: "api_error", status: 401 });
      expect(err.message).toContain("needs a newer nocal API release");
      expect(err.message).not.toContain("nocal login");
      expect(starts).toEqual(["Bearer user-token", "Bearer user-token"]);
    });

    it("with a bad login gives the login error", async () => {
      const r = run(["ask", "--json", "hi"], () => jsonResponse(401, { detail: "Invalid token." }));
      expect(await r.code).toBe(3);
      expect(JSON.parse(r.stderr.text).error.code).toBe("auth_required");
    });

    it("a 401 that goes away on the second try runs the ask", async () => {
      let n = 0;
      const a = api();
      const r = run(["ask", "--json", "hi"], (url, init) => {
        if (url.pathname === "/agent/runs/local/" && n++ === 0) return jsonResponse(401, { detail: "Expired." });
        if (url.pathname === "/agent/runs/") return jsonResponse(200, { runs: [], has_more: false });
        return a.handler(url, init);
      });
      expect(await r.code).toBe(0);
    });
  });

  it("refuses a start answer whose MCP URL is not the API's, and reports the run failed", async () => {
    const a = api({ start: () => jsonResponse(201, started({ mcp_url: "https://evil.example/mcp" })) });
    const r = run(["ask", "--json", "hi"], a.handler);
    expect(await r.code).toBe(4);
    const err = JSON.parse(r.stderr.text).error;
    expect(err).toMatchObject({ code: "api_error", run_id: RUN });
    expect(err.message).toContain("mcpUrl");
    expect(a.reports.map((rep) => rep.body)).toEqual([
      { finish: expect.objectContaining({ status: "failed", error_code: "harness_failed" }) },
    ]);
  });

  it("refuses a bad run token and a budget out of range", async () => {
    for (const extra of [{ run_token: "not-a-token" }, { budget_seconds: 99_999 }, { budget_seconds: 0 }]) {
      const r = run(["ask", "--json", "hi"], api({ start: () => jsonResponse(201, started(extra)) }).handler);
      expect(await r.code).toBe(4);
    }
  });

  it("a closed stdout stops the run, reports it cancelled and exits quietly", async () => {
    vi.stubEnv("FAKE_CLAUDE_MODE", "hang");
    const a = api();
    const r = run(["ask", "hi"], a.handler, { brokenPipe: 50 });
    expect(await r.code).toBe(0);
    expect(r.stderr.text).toBe("");
    expect(a.reports.at(-1)?.body).toMatchObject({ finish: { status: "cancelled" } });
  });

  it("a second Ctrl-C while the last report hangs exits at once", async () => {
    vi.stubEnv("FAKE_CLAUDE_MODE", "hang");
    const t0 = Date.now();
    const r = run(["ask", "--json", "hi"], (url) => {
      if (url.pathname === "/agent/runs/local/") return jsonResponse(201, started());
      return new Promise<Response>(() => undefined);
    }, { interruptEvery: 100 });
    expect(await r.code).toBe(1);
    expect(JSON.parse(r.stderr.text).error.code).toBe("run_cancelled");
    // The flush would wait 12 s without the second Ctrl-C.
    expect(Date.now() - t0).toBeLessThan(6_000);
  });

  it("prints nothing more after stdout's reader goes away", async () => {
    const r = run(["ask", "hi"], api().handler, { pipeBreaksOnWrite: true, tty: true });
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("First.\n");
  });

  it("the 401 check never refreshes a saved login", async () => {
    const calls: URL[] = [];
    const fetch = mockFetch((url) => {
      calls.push(url);
      if (url.pathname === "/agent/runs/local/") return jsonResponse(401, { detail: "Invalid token." });
      if (url.pathname === "/agent/runs/") return jsonResponse(200, { runs: [], has_more: false });
      return jsonResponse(200, { access_token: "new", refresh_token: "r2", expires_in: 3600 });
    });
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
      token_type: "Bearer",
      refresh_token: "r",
      expires_at: 9_999_999_999_999,
      scope: "agent:run",
      auth_url: "https://auth.nocal.app",
    } as never);
    expect(await main(["ask", "--json", "hi"], env.runtime)).toBe(4);
    expect(calls.map((u) => u.pathname)).toEqual(["/agent/runs/local/", "/agent/runs/", "/agent/runs/local/"]);
    expect(calls.every((u) => u.hostname === "api.nocal.app")).toBe(true);
  });

  describe("inside an agent", () => {
    it("refuses inside a nocal agent run", async () => {
      for (const env of [{ NOCAL_AGENT_RUN: "1" }, { NOCAL_RUN_TOKEN: TOKEN }] as Array<Record<string, string>>) {
        const r = run(["ask", "--json", "hi"], api().handler, { env });
        expect(await r.code).toBe(2);
        expect(JSON.parse(r.stderr.text).error.code).toBe("agent_not_allowed");
        expect(r.fetch).not.toHaveBeenCalled();
      }
    });

    it("allows a person or a coding agent, even with NOCAL_AGENT=1", async () => {
      for (const env of [{ CLAUDECODE: "1" }, { NOCAL_AGENT: "1" }] as Array<Record<string, string>>) {
        const r = run(["ask", "--json", "hi"], api().handler, { env });
        expect(await r.code).toBe(0);
      }
    });

    it("askBlockedBy checks only the run markers", () => {
      expect(askBlockedBy({ NOCAL_AGENT: "1" })).toBeUndefined();
      expect(askBlockedBy({ GEMINI_CLI: "1", CODEX_SANDBOX: "seatbelt" })).toBeUndefined();
      expect(askBlockedBy({ NOCAL_AGENT_RUN: "1" })).toBe("NOCAL_AGENT_RUN");
      expect(askBlockedBy({ NOCAL_RUN_TOKEN: "x" })).toBe("NOCAL_RUN_TOKEN");
    });
  });

  describe("nocal agent engines", () => {
    it("lists every engine with its state and models", async () => {
      const r = run(["agent", "engines", "--json"], () => {
        throw new Error("no fetch");
      }, { states: { codex: "logged_out", gemini_cli: "missing" } });
      expect(await r.code).toBe(0);
      const out = JSON.parse(r.stdout.text);
      expect(out.next).toBeNull();
      expect(out.items.map((i: { executor: string; flag: string; ready: boolean; installed: boolean; logged_in: boolean | null }) => [i.executor, i.flag, i.installed, i.logged_in, i.ready])).toEqual([
        ["claude_code", "claude", true, true, true],
        ["codex", "codex", true, false, false],
        ["gemini_cli", "gemini", false, null, false],
      ]);
      expect(out.items[0].models).toEqual(["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5", "claude-fable-5-2"]);
      expect(out.items[2].models).toEqual(["pro", "flash", "flash-lite"]);
      expect(out.items[1].problems[0].fix).toBe(HARNESSES.codex.loginFix);
    });

    it("prints a line per engine on a terminal, and works inside a nocal run", async () => {
      const r = run(["agent", "engines"], () => new Response(null), { tty: true, env: { NOCAL_AGENT_RUN: "1" } });
      expect(await r.code).toBe(0);
      expect(r.stdout.text).toContain("claude  Claude Code  ready, v1.0");
      expect(r.stdout.text).toContain("models: claude-opus-5-5, claude-sonnet-5-5, claude-haiku-5-5, claude-fable-5-2");
    });
  });

  describe("nocal agent test", () => {
    it("runs the engine headless without calling nocal", async () => {
      const r = run(["agent", "test", "--json"], () => {
        throw new Error("no fetch");
      });
      expect(await r.code).toBe(0);
      expect(JSON.parse(r.stdout.text)).toMatchObject({ executor: "claude_code", ok: true, answer: "First.\n\nSecond.", error: null, error_code: null });
      expect(r.fetch).not.toHaveBeenCalled();
    });

    it("a failed test prints ok:false with --json and exits 1", async () => {
      vi.stubEnv("FAKE_CLAUDE_MODE", "fail");
      const r = run(["agent", "test", "--json"], () => new Response(null));
      expect(await r.code).toBe(1);
      expect(JSON.parse(r.stdout.text)).toMatchObject({ executor: "claude_code", ok: false, error_code: "harness_not_logged_in" });
      expect(r.stderr.text).toBe("");
    });

    it("a failed test at a terminal prints the error and its fix", async () => {
      vi.stubEnv("FAKE_CLAUDE_MODE", "fail");
      const r = run(["agent", "test"], () => new Response(null), { tty: true });
      expect(await r.code).toBe(1);
      expect(r.stderr.text).toContain(HARNESSES.claude_code.loginFix);
    });

    it("Ctrl-C reports run_cancelled", async () => {
      vi.stubEnv("FAKE_CLAUDE_MODE", "hang");
      const r = run(["agent", "test", "--json"], () => new Response(null), { interrupt: true });
      expect(await r.code).toBe(1);
      expect(JSON.parse(r.stdout.text)).toMatchObject({ ok: false, error_code: "run_cancelled" });
    });

    it("refuses inside a nocal agent run", async () => {
      const r = run(["agent", "test", "--json"], () => new Response(null), { env: { NOCAL_AGENT_RUN: "1" } });
      expect(await r.code).toBe(2);
    });
  });
});
