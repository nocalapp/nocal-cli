import { spawn } from "node:child_process";
import { chmodSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { DISABLED_FEATURES, codexArgs, codexEnv, parseCodexLoggedIn } from "../src/agent/codex.js";
import { checkHarness } from "../src/agent/detect.js";
import { geminiArgs, geminiEnv, geminiLoggedIn, linkOrCopy, userAuthType, writeGeminiFiles } from "../src/agent/gemini.js";
import { HARNESSES } from "../src/agent/harness.js";
import { childEnv, runLocalAgent, stopLeftoverRuns } from "../src/agent/runner.js";
import { validateStart } from "../src/agent/server.js";
import { errorCode, type HarnessId, type LocalAgentEvent, type StartRequest } from "../src/agent/types.js";

// The same stream fixtures the Rust crate nocal-harness reads.
// codex-*.jsonl come from a
// real Codex 0.169.0 run against a fake MCP server.
const fixture = (name: string) => readFileSync(new URL(`../crates/nocal-harness/fixtures/${name}`, import.meta.url), "utf8");

const req = (harness: HarnessId, extra: Partial<StartRequest> = {}): StartRequest => ({
  runId: "run-1",
  harness,
  model: null,
  systemPrompt: "You are nocal.",
  firstMessage: "What's on tomorrow?",
  mcpUrl: "http://127.0.0.1:9/mcp",
  runToken: "nocal_run_secret",
  budgetSeconds: 30,
  ...extra,
});

const parseAll = (harness: HarnessId, text: string, model: string | null = null): LocalAgentEvent[] => {
  const parser = HARNESSES[harness].parser(req(harness, { model }));
  return text.split("\n").flatMap((l) => parser.line(l));
};

describe("codex", () => {
  it("locks the run down with fixed flags", () => {
    const args = codexArgs({ model: null, mcpUrl: "http://127.0.0.1:9/mcp" }, "/runs/r1");
    const joined = args.join(" ");
    for (const expected of [
      "exec --json --ephemeral --skip-git-repo-check --ignore-user-config --ignore-rules",
      "--sandbox read-only --cd /runs/r1",
      '-c approval_policy="never"',
      '-c model_instructions_file="/runs/r1/system.md"',
      '-c web_search="disabled"',
      '-c mcp_servers.nocal.url="http://127.0.0.1:9/mcp"',
      '-c mcp_servers.nocal.bearer_token_env_var="NOCAL_RUN_TOKEN"',
      '-c mcp_servers.nocal.default_tools_approval_mode="approve"',
    ]) {
      expect(joined).toContain(expected);
    }
    for (const feature of DISABLED_FEATURES) expect(joined).toContain(`--disable ${feature}`);
    expect(args.at(-1)).toBe("-");
    expect(joined).not.toContain("code_mode_host");
    expect(joined).not.toContain("danger");
    expect(codexArgs({ model: "gpt-5", mcpUrl: "x" }, "/r").slice(-3)).toEqual(["--model", "gpt-5", "-"]);
  });

  it("quotes paths as TOML strings", () => {
    const args = codexArgs({ model: null, mcpUrl: 'http://h/mcp"x' }, '/a "b"');
    expect(args).toContain('model_instructions_file="/a \\"b\\"/system.md"');
    expect(args).toContain('mcp_servers.nocal.url="http://h/mcp\\"x"');
  });

  it("puts the token in the env, never in the args", () => {
    expect(codexEnv({ runToken: "nocal_run_secret" })).toEqual({ NOCAL_RUN_TOKEN: "nocal_run_secret" });
    expect(codexArgs(req("codex"), "/r").join(" ")).not.toContain("nocal_run_secret");
  });

  it("parses a real run", () => {
    expect(parseAll("codex", fixture("codex-success.jsonl"), "gpt-5")).toEqual([
      { type: "started", model: "gpt-5" },
      { type: "text", text: "You have one meeting today: Standup at 09:00." },
      {
        type: "done",
        ok: true,
        error: null,
        errorCode: null,
        resultText: "You have one meeting today: Standup at 09:00.",
        inputTokens: 34979,
        outputTokens: 355,
      },
    ]);
  });

  it("turns a logged-out run into harness_not_logged_in", () => {
    const events = parseAll("codex", fixture("codex-not-logged-in.jsonl"));
    expect(events).toHaveLength(2);
    expect(events[1]).toMatchObject({ type: "done", ok: false, errorCode: "harness_not_logged_in" });
  });

  it("reads login status", () => {
    expect(parseCodexLoggedIn(true, "Logged in using ChatGPT\n")).toBe(true);
    expect(parseCodexLoggedIn(false, "Not logged in\n")).toBe(false);
    expect(parseCodexLoggedIn(false, "Error loading configuration")).toBeNull();
  });
});

describe("gemini", () => {
  it("has few, fixed flags", () => {
    expect(geminiArgs({ model: null })).toEqual([
      "--output-format",
      "stream-json",
      "--allowed-mcp-server-names",
      "nocal",
      "--extensions",
      "none",
    ]);
    expect(geminiArgs({ model: "pro" }).slice(-2)).toEqual(["--model", "pro"]);
  });

  it("points at a private home", () => {
    const env = geminiEnv(req("gemini_cli"), "/run");
    expect(env).toEqual({
      GEMINI_CLI_HOME: "/run/home",
      GEMINI_SYSTEM_MD: "/run/system.md",
      NO_BROWSER: "true",
      GEMINI_CLI_TRUST_WORKSPACE: "true",
    });
  });

  it("writes only nocal's settings and a link to the login", async () => {
    const root = mkdtempSync(join(tmpdir(), "nocal-gem-"));
    const home = join(root, "user");
    mkdirSync(join(home, ".gemini"), { recursive: true });
    writeFileSync(join(home, ".gemini", "oauth_creds.json"), "{}");
    writeFileSync(join(home, ".gemini", "GEMINI.md"), "user memory");
    writeFileSync(
      join(home, ".gemini", "settings.json"),
      JSON.stringify({ security: { auth: { selectedType: "oauth-personal" } }, mcpServers: { mine: { command: "x" } }, hooks: {} }),
    );
    const run = join(root, "run");
    mkdirSync(run, { mode: 0o700 });
    await writeGeminiFiles(req("gemini_cli"), run, home);
    const gem = join(run, "home", ".gemini");
    expect(readdirSync(gem).sort()).toEqual(["oauth_creds.json", "settings.json"]);
    expect(lstatSync(join(gem, "oauth_creds.json")).isSymbolicLink()).toBe(true);
    expect(readlinkSync(join(gem, "oauth_creds.json"))).toBe(join(home, ".gemini", "oauth_creds.json"));
    expect(statSync(join(gem, "settings.json")).mode & 0o777).toBe(0o600);
    expect(statSync(gem).mode & 0o777).toBe(0o700);
    const settings = JSON.parse(readFileSync(join(gem, "settings.json"), "utf8"));
    expect(settings.mcpServers).toEqual({
      nocal: { httpUrl: "http://127.0.0.1:9/mcp", headers: { Authorization: "Bearer nocal_run_secret" }, trust: true },
    });
    expect(settings.mcp.allowed).toEqual(["nocal"]);
    expect(settings.tools.core).toEqual(["mcp_nocal_*"]);
    expect(settings.tools.exclude).toEqual(expect.arrayContaining(["run_shell_command", "read_file", "write_file", "web_fetch"]));
    expect(settings.security.auth.selectedType).toBe("oauth-personal");
    expect(settings.hooks).toBeUndefined();
  });

  it("checks the login without a status command", () => {
    const home = mkdtempSync(join(tmpdir(), "nocal-gemhome-"));
    expect(geminiLoggedIn(home, {})).toBe(false);
    expect(geminiLoggedIn(home, { GEMINI_API_KEY: "k" })).toBe(true);
    mkdirSync(join(home, ".gemini"));
    writeFileSync(join(home, ".gemini", "oauth_creds.json"), "{}");
    expect(geminiLoggedIn(home, {})).toBe(true);
    writeFileSync(join(home, ".gemini", "settings.json"), JSON.stringify({ security: { auth: { selectedType: "gemini-api-key" } } }));
    expect(geminiLoggedIn(home, {})).toBeNull();
    writeFileSync(join(home, ".gemini", "settings.json"), JSON.stringify({ security: { auth: { selectedType: '"evil' } } }));
    expect(userAuthType(home)).toBeNull();
  });

  it("gathers deltas into one text per turn", () => {
    expect(parseAll("gemini_cli", fixture("gemini-success.jsonl"))).toEqual([
      { type: "started", model: "auto" },
      { type: "text", text: "Let me check your calendar." },
      { type: "text", text: "You have one meeting today: Standup at 09:00." },
      {
        type: "done",
        ok: true,
        error: null,
        errorCode: null,
        resultText: "You have one meeting today: Standup at 09:00.",
        inputTokens: 1400,
        outputTokens: 130,
      },
    ]);
  });

  it("fails on an error result", () => {
    expect(parseAll("gemini_cli", fixture("gemini-error.jsonl")).at(-1)).toMatchObject({
      type: "done",
      ok: false,
      error: "Reached max session turns for this session.",
      errorCode: "harness_failed",
    });
  });
});

describe("every harness", () => {
  it("knows each login message", () => {
    for (const text of ["Not logged in", "unexpected status 401 Unauthorized: Missing bearer", "Please set an Auth method in your settings.json"]) {
      expect(errorCode(text)).toBe("harness_not_logged_in");
    }
  });

  it("accepts the three harness ids and the run token prefixes", () => {
    const good = { ...req("codex"), mcpUrl: "https://api.nocal.app/mcp", runToken: "nocal_run_abcdefghijklmnopqrstuvwxyz" };
    for (const harness of ["claude_code", "codex", "gemini_cli"]) {
      expect(validateStart({ ...good, harness }, []).harness).toBe(harness);
    }
    expect(() => validateStart({ ...good, harness: "gemini" }, [])).toThrow();
    expect(validateStart({ ...good, runToken: "nrt_abcdefghijklmnopqrstuvwxyz" }, []).runToken).toMatch(/^nrt_/);
  });

  it("sets only the harness's own env vars", () => {
    const env = childEnv("/bin", { CLAUDECODE: "1", NOCAL_TOKEN: "x" }, { NOCAL_RUN_TOKEN: "t" });
    expect(env).toEqual({ PATH: "/bin", NOCAL_RUN_TOKEN: "t", NOCAL_AGENT: "1", NOCAL_AGENT_RUN: "1" });
  });

  it("reports a missing Codex and Gemini CLI with their fixes", async () => {
    const codex = await checkHarness("codex", { dirs: async () => ["/nope"] });
    expect(codex.problems[0]).toEqual({ text: "Codex is not installed.", fix: HARNESSES.codex.installFix });
    const gemini = await checkHarness("gemini_cli", { dirs: async () => ["/nope"] });
    expect(gemini.problems[0]?.text).toBe("Gemini CLI is not installed.");
  });

  it("checks a fake Codex's login status", async () => {
    const dir = mkdtempSync(join(tmpdir(), "nocal-codexbin-"));
    writeFileSync(
      join(dir, "codex"),
      '#!/bin/sh\ncase "$1" in --version) echo "codex-cli 0.169.0";; login) echo "Not logged in" >&2; exit 1;; esac\n',
    );
    chmodSync(join(dir, "codex"), 0o755);
    const found = await checkHarness("codex", { dirs: async () => [dir, "/usr/bin", "/bin"] });
    expect(found).toMatchObject({ version: "0.169.0", loggedIn: false });
    expect(found.problems[0]?.fix).toBe("Run `codex login` in a terminal.");
  });
});

/** Runs a fake CLI (a shell script) as `harness` and returns its events. */
async function runFake(harness: HarnessId, script: string): Promise<{ events: LocalAgentEvent[]; baseDir: string }> {
  const root = mkdtempSync(join(tmpdir(), "nocal-fakerun-"));
  const program = join(root, harness);
  writeFileSync(program, `#!/bin/sh\n${script}\n`);
  chmodSync(program, 0o755);
  const baseDir = join(root, "runs");
  const events: LocalAgentEvent[] = [];
  await runLocalAgent(req(harness), { program, pathEnv: process.env.PATH ?? "", baseDir }, new AbortController().signal, (e) => events.push(e));
  return { events, baseDir };
}

describe("fake CLI runs", () => {
  it("runs Codex with the token in its env and the prompt on stdin", async () => {
    const { events, baseDir } = await runFake(
      "codex",
      `input=$(cat)
[ "$input" = "What's on tomorrow?" ] || { echo "bad stdin" >&2; exit 3; }
[ "$NOCAL_RUN_TOKEN" = "nocal_run_secret" ] || { echo "no token" >&2; exit 4; }
[ -f system.md ] && [ ! -f mcp.json ] || { echo "bad files" >&2; exit 5; }
case "$*" in *nocal_run_secret*) echo "token in args" >&2; exit 6;; esac
cat '${new URL("../crates/nocal-harness/fixtures/codex-success.jsonl", import.meta.url).pathname}'`,
    );
    expect(events.map((e) => e.type)).toEqual(["started", "text", "done"]);
    expect(events.at(-1)).toMatchObject({ ok: true, resultText: "You have one meeting today: Standup at 09:00." });
    expect(existsSync(join(baseDir, "run-1"))).toBe(false);
  });

  it("uses the stream's last error when Codex exits without a result", async () => {
    const { events } = await runFake(
      "codex",
      `cat >/dev/null
echo '{"type":"thread.started","thread_id":"t"}'
echo '{"type":"error","message":"Reconnecting... 1/5 (stream disconnected)"}'
exit 1`,
    );
    expect(events.at(-1)).toMatchObject({ ok: false, error: "Reconnecting... 1/5 (stream disconnected)", errorCode: "harness_failed" });
  });

  it("runs Gemini in its private home and maps the auth exit to not logged in", async () => {
    const { events, baseDir } = await runFake(
      "gemini_cli",
      `cat >/dev/null
[ -f "$GEMINI_CLI_HOME/.gemini/settings.json" ] || { echo "no home" >&2; exit 3; }
[ -f "$GEMINI_SYSTEM_MD" ] || { echo "no system md" >&2; exit 4; }
[ "$NO_BROWSER" = "true" ] || { echo "would prompt" >&2; exit 5; }
echo "Please set an Auth method in your settings.json or specify one of the following environment variables before running: GEMINI_API_KEY" >&2
exit 41`,
    );
    expect(events.at(-1)).toMatchObject({ type: "done", ok: false, errorCode: "harness_not_logged_in" });
    expect(existsSync(join(baseDir, "run-1"))).toBe(false);
  });

  it("streams a Gemini run", async () => {
    const { events } = await runFake("gemini_cli", `cat >/dev/null\ncat '${new URL("../crates/nocal-harness/fixtures/gemini-success.jsonl", import.meta.url).pathname}'`);
    expect(events.map((e) => e.type)).toEqual(["started", "text", "text", "done"]);
  });
});

describe("a run that hangs", () => {
  it("ends after the kill grace when a program the CLI started holds its output open", async () => {
    const root = mkdtempSync(join(tmpdir(), "nocal-hang-"));
    const pidFile = join(root, "grandchild.pid");
    const program = join(root, "claude");
    // The grandchild leaves the CLI's process group (so the stop can't reach
    // it) but keeps the CLI's stdout and stderr open.
    const grandchild = `const c=require("child_process").spawn("sleep",["30"],{detached:true,stdio:["ignore","inherit","inherit"]});require("fs").writeFileSync(${JSON.stringify(pidFile)},String(c.pid));c.unref()`;
    writeFileSync(program, `#!/bin/sh\ncat >/dev/null\n'${process.execPath}' -e '${grandchild}'\nsleep 30\n`);
    chmodSync(program, 0o755);
    const events: LocalAgentEvent[] = [];
    const started = Date.now();
    try {
      await runLocalAgent(
        req("claude_code", { budgetSeconds: 1 }),
        { program, pathEnv: process.env.PATH ?? "", baseDir: join(root, "runs"), killGraceMs: 200 },
        new AbortController().signal,
        (e) => events.push(e),
      );
    } finally {
      try {
        process.kill(Number(readFileSync(pidFile, "utf8")), "SIGKILL");
      } catch {
        // Gone already.
      }
    }
    expect(Date.now() - started).toBeLessThan(5_000);
    expect(events.at(-1)).toMatchObject({ type: "done", ok: false, errorCode: "budget_exceeded" });
  });
});

describe("Gemini's login file", () => {
  const files = () => {
    const root = mkdtempSync(join(tmpdir(), "nocal-gemlink-"));
    const source = join(root, "oauth_creds.json");
    writeFileSync(source, '{"token":"x"}');
    return { source, target: join(root, "run", "oauth_creds.json") };
  };
  const eperm = async () => {
    throw Object.assign(new Error("EPERM: operation not permitted, symlink"), { code: "EPERM" });
  };

  it("is a symlink where it can be", async () => {
    const { source, target } = files();
    mkdirSync(join(target, ".."));
    expect(await linkOrCopy(source, target)).toBe("symlink");
    expect(readlinkSync(target)).toBe(source);
  });

  it("falls back to a hard link when a symlink gives EPERM (Windows)", async () => {
    const { source, target } = files();
    mkdirSync(join(target, ".."));
    const { link } = await import("node:fs/promises");
    expect(await linkOrCopy(source, target, { symlink: eperm, link })).toBe("hardlink");
    expect(statSync(target).ino).toBe(statSync(source).ino);
  });

  it("falls back to a private copy when it can't link at all", async () => {
    const { source, target } = files();
    expect(await linkOrCopy(source, target, { symlink: eperm, link: eperm })).toBe("copy");
    expect(readFileSync(target, "utf8")).toBe('{"token":"x"}');
    expect(lstatSync(target).isSymbolicLink()).toBe(false);
    expect(statSync(target).mode & 0o777).toBe(0o600);
  });
});

describe("stopLeftoverRuns", () => {
  it("stops a leftover whose working folder is the run folder", async () => {
    const root = mkdtempSync(join(tmpdir(), "nocal-sweepcwd-"));
    const runs = join(root, "runs");
    mkdirSync(runs, { mode: 0o700 });
    chmodSync(runs, 0o700);
    const run = join(runs, "gem-run");
    mkdirSync(run);
    // Its command line does not name the folder; its working folder is it.
    const child = spawn("/bin/sleep", ["60"], { cwd: run, detached: true, stdio: "ignore" });
    await new Promise((resolve) => child.once("spawn", resolve));
    writeFileSync(join(run, "pid"), `${child.pid}\n/bin/sleep\n`);
    const exited = new Promise((resolve) => child.once("exit", resolve));
    expect(stopLeftoverRuns(runs)).toBe(1);
    await exited;
    expect(existsSync(run)).toBe(false);
  });
});
