/**
 * The harness golden file: per CLI, the models it offers, the flags, the
 * env, the run files and the stream parser cases. It lives with the Rust
 * crate (crates/nocal-harness/fixtures), whose tests read the same file, so
 * the two can't drift silently. The nocal desktop app's model picker tests
 * against a copy.
 *
 * By default the test compares src/agent with the file. After a deliberate
 * change in src/agent, run
 * `UPDATE_GOLDEN=1 npx vitest run test/harness-golden.test.ts` to write the
 * file again, review the diff, and make `cargo test` pass.
 */
import { mkdtempSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative } from "node:path";
import { describe, expect, it } from "vitest";
import { parseCodexLoggedIn } from "../src/agent/codex.js";
import { parseLoggedIn, parseVersion } from "../src/agent/detect.js";
import { geminiSettings, writeGeminiFiles } from "../src/agent/gemini.js";
import { HARNESSES } from "../src/agent/harness.js";
import { childEnv, safeRunId } from "../src/agent/runner.js";
import { HARNESS_IDS, HARNESS_MODELS, HARNESS_NAMES, HARNESS_PROGRAMS, MODEL_RE, errorCode, type HarnessId, type StartRequest } from "../src/agent/types.js";

const GOLDEN = new URL("../crates/nocal-harness/fixtures/harness-golden.json", import.meta.url);
const fixture = (name: string) => readFileSync(new URL(`../crates/nocal-harness/fixtures/${name}`, import.meta.url), "utf8");
const lines = (text: string) => text.split("\n").filter((l) => l !== "");

const DIR = "/runs/run-1";
const REQUEST: StartRequest = {
  runId: "run-1",
  harness: "claude_code",
  model: null,
  systemPrompt: "You are nocal.",
  firstMessage: "What's on tomorrow?",
  mcpUrl: "http://127.0.0.1:9/mcp",
  runToken: "nocal_run_secret",
  budgetSeconds: 30,
};

const CLAUDE_LINES = [
  JSON.stringify({ type: "system", subtype: "init", model: "claude-sonnet-4-5" }),
  "not json",
  JSON.stringify({
    type: "assistant",
    message: { content: [{ type: "text", text: "Looking." }, { type: "tool_use", name: "mcp__nocal__events" }, { type: "text", text: "  " }] },
  }),
  JSON.stringify({ type: "result", subtype: "success", is_error: false, result: "Two meetings.", usage: { input_tokens: 120, output_tokens: 30 } }),
];

const PARSER_CASES: Record<HarnessId, { name: string; model: string | null; lines: string[] }[]> = {
  claude_code: [
    { name: "success", model: null, lines: CLAUDE_LINES },
    {
      name: "error from the errors list",
      model: null,
      lines: [JSON.stringify({ type: "result", subtype: "error_during_execution", is_error: true, result: "", errors: ["Boom", "Again"] })],
    },
    {
      name: "error with no text",
      model: null,
      lines: [JSON.stringify({ type: "result", subtype: "error_max_turns", is_error: true })],
    },
    {
      name: "login error",
      model: null,
      lines: [JSON.stringify({ type: "result", subtype: "success", is_error: true, result: "Invalid API key · Please run /login" })],
    },
  ],
  codex: [
    { name: "real success run", model: null, lines: lines(fixture("codex-success.jsonl")) },
    { name: "real logged-out run", model: "gpt-5.5", lines: lines(fixture("codex-not-logged-in.jsonl")) },
    {
      name: "failed turn with no message uses the last error",
      model: null,
      lines: [JSON.stringify({ type: "error", message: "Reconnecting... 2/5" }), JSON.stringify({ type: "turn.failed", error: {} })],
    },
  ],
  gemini_cli: [
    { name: "success with deltas", model: null, lines: lines(fixture("gemini-success.jsonl")) },
    { name: "error result", model: "gemini-2.5-pro", lines: lines(fixture("gemini-error.jsonl")) },
  ],
};

const ERROR_TEXTS = [
  "Not logged in · Please run /login",
  "Run `claude auth login`",
  "Please run `codex login` again",
  "Invalid API key",
  'API Error: 401 {"type":"authentication_error"}',
  "OAuth token has expired",
  "Please log in first",
  "unexpected status 401 Unauthorized",
  "Missing bearer or basic authentication in header",
  "token_expired",
  "Your refresh token was already used",
  "Please set an Auth method in your settings.json",
  "When using Gemini API, you must specify the GEMINI_API_KEY environment variable.",
  "Rate limit reached",
  "Something broke",
];

async function filesOf(id: HarnessId): Promise<Record<string, unknown>> {
  const dir = mkdtempSync(join(tmpdir(), "golden-"));
  const req = { ...REQUEST, harness: id };
  if (id === "gemini_cli") await writeGeminiFiles(req, dir, null);
  else await HARNESSES[id].writeFiles(req, dir);
  const out: Record<string, unknown> = {};
  const walk = (d: string) => {
    for (const name of readdirSync(d).sort()) {
      const path = join(d, name);
      if (statSync(path).isDirectory()) walk(path);
      else {
        const text = readFileSync(path, "utf8");
        out[relative(dir, path).split("\\").join("/")] = name.endsWith(".json") ? JSON.parse(text) : text;
      }
    }
  };
  walk(dir);
  return out;
}

async function build() {
  const harnesses: Record<string, unknown> = {};
  for (const id of HARNESS_IDS) {
    const spec = HARNESSES[id];
    const req = { ...REQUEST, harness: id };
    harnesses[id] = {
      program: HARNESS_PROGRAMS[id],
      name: HARNESS_NAMES[id],
      installFix: spec.installFix,
      loginFix: spec.loginFix,
      models: HARNESS_MODELS[id],
      args: spec.args(req, DIR),
      argsWithModel: spec.args({ ...req, model: " some-model " }, DIR),
      env: spec.env(req, DIR),
      files: await filesOf(id),
      parser: PARSER_CASES[id].map((c) => {
        const parser = spec.parser({ ...req, model: c.model });
        return { ...c, events: c.lines.flatMap((l) => parser.line(l)), lastError: parser.lastError() };
      }),
    };
  }
  const env = childEnv("/bin", { CLAUDECODE: "1", CLAUDE_CODE_ENTRYPOINT: "cli", NOCAL_TOKEN: "t", KEEP: "1" }, {});
  return {
    keepInStep:
      "Generated by nocal-cli test/harness-golden.test.ts from src/agent. The Rust crate nocal-harness tests read this same file. Change the CLI first, regenerate with UPDATE_GOLDEN=1, then make the Rust tests pass.",
    order: HARNESS_IDS,
    dir: DIR,
    request: REQUEST,
    harnesses,
    geminiSettingsWithAuth: geminiSettings(REQUEST, "oauth-personal"),
    childEnv: {
      removes: ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "NOCAL_TOKEN"].filter((k) => !(k in env)),
      sets: { NOCAL_AGENT: env.NOCAL_AGENT, NOCAL_AGENT_RUN: env.NOCAL_AGENT_RUN },
    },
    errorCodes: ERROR_TEXTS.map((text) => ({ text, code: errorCode(text) })),
    runIds: Object.fromEntries(["run-1", "a_B-9", "", "../x", "a b", "x".repeat(65)].map((id) => [id, safeRunId(id)])),
    versions: Object.fromEntries(["2.1.333 (Claude Code)", "codex-cli 0.169.0", "v0.72.0", "", "no digits"].map((v) => [v, parseVersion(v)])),
    claudeAuthStatus: Object.fromEntries(['{"loggedIn":true}', '{"loggedIn":false}', "nope", '{"x":1}'].map((v) => [v, parseLoggedIn(v)])),
    codexLoginStatus: [
      { ok: true, output: "Logged in using ChatGPT", loggedIn: parseCodexLoggedIn(true, "Logged in using ChatGPT") },
      { ok: false, output: "Not logged in", loggedIn: parseCodexLoggedIn(false, "Not logged in") },
      { ok: false, output: "error", loggedIn: parseCodexLoggedIn(false, "error") },
    ],
  };
}

describe("harness golden file", () => {
  it("offers only model names a run accepts, each once", () => {
    for (const id of HARNESS_IDS) {
      const ids = HARNESS_MODELS[id].map((m) => m.id);
      for (const model of ids) expect(model).toMatch(MODEL_RE);
      expect(new Set(ids).size).toBe(ids.length);
    }
  });

  it("matches what src/agent does", async () => {
    const built = JSON.parse(JSON.stringify(await build()));
    if (process.env.UPDATE_GOLDEN === "1") writeFileSync(GOLDEN, JSON.stringify(built, null, 2) + "\n");
    expect(JSON.parse(readFileSync(GOLDEN, "utf8"))).toEqual(built);
  });
});
