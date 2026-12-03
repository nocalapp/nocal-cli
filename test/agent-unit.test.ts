import { chmodSync, existsSync, mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { describe, expect, it } from "vitest";
import { claudeArgs, errorCode, parseLine } from "../src/agent/claude.js";
import { checkHarness, parseLoggedIn, parseVersion } from "../src/agent/detect.js";
import { locateProgram } from "../src/agent/program.js";
import { hostAllowed, mcpUrlAllowed, originAllowed, parseOrigin } from "../src/agent/origins.js";
import { agentRun } from "../src/agent-run.js";
import { HARNESSES } from "../src/agent/harness.js";
import { childEnv, stopLeftoverRuns } from "../src/agent/runner.js";
import type { StartRequest } from "../src/agent/types.js";
import { validateStart } from "../src/agent/server.js";

const FAKE = new URL("./fixtures/fake-claude.mjs", import.meta.url).pathname;

describe("claudeArgs", () => {
  it("gives exactly the safe flags", () => {
    expect(claudeArgs({ model: null }, "/r")).toEqual([
      "-p",
      "--output-format",
      "stream-json",
      "--verbose",
      "--tools",
      "",
      "--strict-mcp-config",
      "--mcp-config",
      "/r/mcp.json",
      "--allowedTools",
      "mcp__nocal",
      "--permission-mode",
      "dontAsk",
      "--setting-sources",
      "project",
      "--no-session-persistence",
      "--system-prompt-file",
      "/r/system.md",
    ]);
  });

  it("adds --model only for a model", () => {
    expect(claudeArgs({ model: "sonnet" }, "/r").slice(-2)).toEqual(["--model", "sonnet"]);
    expect(claudeArgs({ model: "  " }, "/r")).not.toContain("--model");
  });
});

describe("parseLine", () => {
  it("reads init, text and result", () => {
    expect(parseLine(JSON.stringify({ type: "system", subtype: "init", model: "m" }))).toEqual([{ type: "started", model: "m" }]);
    expect(
      parseLine(
        JSON.stringify({ type: "assistant", message: { content: [{ type: "text", text: "Hi" }, { type: "tool_use" }, { type: "text", text: " " }] } }),
      ),
    ).toEqual([{ type: "text", text: "Hi" }]);
    expect(parseLine(JSON.stringify({ type: "result", subtype: "success", result: "Done", usage: { input_tokens: 3, output_tokens: 4 } }))).toEqual([
      { type: "done", ok: true, error: null, errorCode: null, resultText: "Done", inputTokens: 3, outputTokens: 4 },
    ]);
  });

  it("reads an error result", () => {
    const [done] = parseLine(JSON.stringify({ type: "result", subtype: "error_during_execution", is_error: true, errors: ["boom", 3, "bang"] }));
    expect(done).toMatchObject({ type: "done", ok: false, error: "boom\nbang", errorCode: "harness_failed", resultText: null });
    const [empty] = parseLine(JSON.stringify({ type: "result", subtype: "error_max_turns", is_error: true }));
    expect(empty).toMatchObject({ error: "Claude Code stopped with an error (error_max_turns)." });
    const [login] = parseLine(JSON.stringify({ type: "result", subtype: "success", is_error: true, result: "Invalid API key · Please run /login" }));
    expect(login).toMatchObject({ ok: false, errorCode: "harness_not_logged_in" });
  });

  it("ignores lines that are not JSON or not known", () => {
    expect(parseLine("hello")).toEqual([]);
    expect(parseLine("[1]")).toEqual([]);
    expect(parseLine(JSON.stringify({ type: "user" }))).toEqual([]);
  });

  it("maps login errors", () => {
    expect(errorCode("Not logged in")).toBe("harness_not_logged_in");
    expect(errorCode("socket hang up")).toBe("harness_failed");
  });
});

describe("detection", () => {
  it("parses version and login", () => {
    expect(parseVersion("\n2.1.333 (Claude Code)\n")).toBe("2.1.333");
    expect(parseVersion("codex-cli v0.169.0")).toBe("0.169.0");
    expect(parseVersion("")).toBeNull();
    expect(parseLoggedIn('{"loggedIn":true}')).toBe(true);
    expect(parseLoggedIn('{"loggedIn":"yes"}')).toBeNull();
    expect(parseLoggedIn("nope")).toBeNull();
  });

  it("finds a CLI in an extra folder and checks it", async () => {
    const dir = mkdtempSync(join(tmpdir(), "nocal-which-"));
    symlinkSync(FAKE, join(dir, "claude"));
    expect(locateProgram("claude", ["/nope", dir], { platform: "linux" })).toMatchObject({ ok: true, path: join(dir, "claude") });
    const found = await checkHarness("claude_code", { dirs: async () => [dir, dirname(process.execPath), "/usr/bin", "/bin"] });
    expect(found).toMatchObject({ id: "claude_code", path: join(dir, "claude"), version: "2.1.333", loggedIn: true, problems: [] });
  });

  it("reports a missing CLI with its fix", async () => {
    const found = await checkHarness("claude_code", { dirs: async () => ["/nope"] });
    expect(found.path).toBeNull();
    expect(found.problems[0]?.text).toBe("Claude Code is not installed.");
  });
});

describe("origins", () => {
  it("allows only exact listed origins", () => {
    const allowed = new Set(["https://go.nocal.app", "http://localhost:5175"]);
    expect(originAllowed("https://go.nocal.app", allowed)).toBe(true);
    expect(originAllowed("https://go.nocal.app.evil.com", allowed)).toBe(false);
    expect(originAllowed("http://go.nocal.app", allowed)).toBe(false);
    expect(originAllowed("null", allowed)).toBe(false);
    expect(originAllowed(undefined, allowed)).toBe(false);
  });

  it("parses --allow-origin values", () => {
    expect(parseOrigin("https://x.nocal.app/path", "--allow-origin")).toBe("https://x.nocal.app");
    expect(() => parseOrigin("http://evil.com", "--allow-origin")).toThrow(/https/);
    expect(() => parseOrigin("file:///x", "--allow-origin")).toThrow();
  });

  it("checks the Host header against loopback names", () => {
    expect(hostAllowed("127.0.0.1:47821", 47821)).toBe(true);
    expect(hostAllowed("localhost:47821", 47821)).toBe(true);
    expect(hostAllowed("evil.com:47821", 47821)).toBe(false);
    expect(hostAllowed("127.0.0.1:1", 47821)).toBe(false);
    expect(hostAllowed(undefined, 47821)).toBe(false);
  });

  it("allows only nocal's /mcp", () => {
    expect(mcpUrlAllowed("https://api.nocal.app/mcp", [])).toBe(true);
    // Loopback only when the configured API is loopback on that port.
    expect(mcpUrlAllowed("http://localhost:8000/mcp", [])).toBe(false);
    expect(mcpUrlAllowed("http://127.0.0.1:8000/mcp", [])).toBe(false);
    expect(mcpUrlAllowed("http://localhost:8000/mcp", ["http://localhost:8000"])).toBe(true);
    expect(mcpUrlAllowed("http://127.0.0.1:8000/mcp", ["http://localhost:8000"])).toBe(true);
    expect(mcpUrlAllowed("http://localhost:9999/mcp", ["http://localhost:8000"])).toBe(false);
    expect(mcpUrlAllowed("https://localhost:8000/mcp", ["http://localhost:8000"])).toBe(false);
    expect(mcpUrlAllowed("https://staging.example.com/mcp", ["https://staging.example.com"])).toBe(true);
    expect(mcpUrlAllowed("https://evil.com/mcp", [])).toBe(false);
    expect(mcpUrlAllowed("http://api.nocal.app/mcp", [])).toBe(false);
    expect(mcpUrlAllowed("https://api.nocal.app/other", [])).toBe(false);
    expect(mcpUrlAllowed("https://u:p@api.nocal.app/mcp", [])).toBe(false);
    expect(mcpUrlAllowed("not a url", [])).toBe(false);
  });
});

describe("validateStart", () => {
  const good = {
    runId: "run-1",
    harness: "claude_code",
    model: null,
    systemPrompt: "You are nocal.",
    firstMessage: "What's on tomorrow?",
    mcpUrl: "https://api.nocal.app/mcp",
    runToken: "nocal_run_abcdefghijklmnopqrstuvwxyz",
    budgetSeconds: 420,
  };

  it("accepts a good request", () => {
    expect(validateStart(good, [])).toMatchObject({ runId: "run-1", model: null });
    expect(validateStart({ ...good, model: "claude-opus-4-1[1m]" }, []).model).toBe("claude-opus-4-1[1m]");
  });

  it.each([
    ["a run id with a path", { runId: "../x" }],
    ["another harness", { harness: "bash" }],
    ["a model that looks like a flag", { model: "--dangerously-skip-permissions" }],
    ["a model with a space", { model: "a b" }],
    ["another MCP server", { mcpUrl: "https://evil.com/mcp" }],
    ["a token that is not a run token", { runToken: "knox_abc" }],
    ["a huge budget", { budgetSeconds: 99999 }],
    ["no prompt", { systemPrompt: "" }],
  ])("refuses %s", (_name, change) => {
    expect(() => validateStart({ ...good, ...change }, [])).toThrow();
  });
});

describe("stopLeftoverRuns", () => {
  const base = () => {
    const root = mkdtempSync(join(tmpdir(), "nocal-sweep-"));
    const runs = join(root, "runs");
    mkdirSync(runs, { mode: 0o700 });
    chmodSync(runs, 0o700);
    return { root, runs };
  };

  it("deletes leftover run folders in a private folder", () => {
    const { runs } = base();
    mkdirSync(join(runs, "old-run"));
    writeFileSync(join(runs, "old-run", "pid"), "999999\n");
    stopLeftoverRuns(runs);
    expect(existsSync(join(runs, "old-run"))).toBe(false);
  });

  it("with keepLiveOwner, keeps a run whose nocal process still runs and removes a dead owner's", () => {
    const { runs } = base();
    mkdirSync(join(runs, "live"));
    writeFileSync(join(runs, "live", "pid"), `999999\nclaude\n${process.pid}\n`);
    mkdirSync(join(runs, "dead"));
    writeFileSync(join(runs, "dead", "pid"), "999999\nclaude\n999998\n");
    mkdirSync(join(runs, "starting"));
    stopLeftoverRuns(runs, { keepLiveOwner: true });
    expect(existsSync(join(runs, "live"))).toBe(true);
    expect(existsSync(join(runs, "dead"))).toBe(false);
    // No pid file yet and made just now: its run may still be starting.
    expect(existsSync(join(runs, "starting"))).toBe(true);
  });

  it("touches nothing when the folder is open to others", () => {
    const { runs } = base();
    mkdirSync(join(runs, "old-run"));
    chmodSync(runs, 0o777);
    stopLeftoverRuns(runs);
    expect(existsSync(join(runs, "old-run"))).toBe(true);
  });

  it("never follows a symlink: not for the folder, not for an entry", () => {
    const { root, runs } = base();
    const victim = join(root, "victim");
    mkdirSync(victim);
    writeFileSync(join(victim, "keep.txt"), "x");
    // The runs folder itself is a link to someone else's files.
    const linked = join(root, "linked-runs");
    symlinkSync(victim, linked);
    stopLeftoverRuns(linked);
    expect(existsSync(join(victim, "keep.txt"))).toBe(true);
    // An entry inside the runs folder is a link.
    symlinkSync(victim, join(runs, "evil"));
    stopLeftoverRuns(runs);
    expect(existsSync(join(victim, "keep.txt"))).toBe(true);
    expect(existsSync(join(runs, "evil"))).toBe(true);
  });
});

describe("childEnv", () => {
  it("keeps the user's CLAUDE.md out and drops nesting and nocal login vars", () => {
    const env = childEnv("/bin", { CLAUDECODE: "1", NOCAL_TOKEN: "x", HOME: "/h" }, HARNESSES.claude_code.env({} as StartRequest, "/tmp/run"));
    expect(env.CLAUDE_CODE_DISABLE_CLAUDE_MDS).toBe("1");
    expect(env.CLAUDECODE).toBeUndefined();
    expect(env.NOCAL_TOKEN).toBeUndefined();
    expect(env.PATH).toBe("/bin");
  });

  it("marks every run as an AI agent's, even when the companion has NOCAL_AGENT=0", () => {
    for (const id of ["claude_code", "codex", "gemini_cli"] as const) {
      const req = { runToken: "nocal_run_abcdefghijklmnop" } as StartRequest;
      const env = childEnv("/bin", { NOCAL_AGENT: "0" }, HARNESSES[id].env(req, "/tmp/run"));
      expect(env.NOCAL_AGENT).toBe("1");
      expect(env.NOCAL_AGENT_RUN).toBe("1");
      expect(agentRun(env)).toBe("NOCAL_AGENT");
    }
  });
});
