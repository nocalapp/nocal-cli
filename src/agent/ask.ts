/**
 * `nocal ask`: one question to nocal's agent, run through the user's own
 * Claude Code, Codex or Gemini CLI. The API makes the run (`POST
 * /agent/runs/local/`) and gives the prompts and a run token; `runLocalAgent`
 * runs the CLI with nocal's MCP server as its only tool source, the same way
 * the companion does; `RunReporter` reports the answer. The CLI never calls
 * nocal's cloud AI.
 */
import { randomBytes } from "node:crypto";
import { fixedTokenSession } from "../auth/session.js";
import type { components } from "../generated/api.js";
import { CliError, ExitCode, firstApiError, usageError } from "../errors.js";
import { ApiClient, errorDetail } from "../http.js";
import { request } from "../request.js";
import type { Located } from "./detect.js";
import { HARNESSES } from "./harness.js";
import { RunReporter, finishFor } from "./report.js";
import { runLocalAgent } from "./runner.js";
import {
  CODE_BUDGET,
  CODE_MISSING,
  CODE_NOT_LOGGED_IN,
  CODE_STOPPED,
  HARNESS_IDS,
  HARNESS_NAMES,
  MODEL_RE,
  type HarnessId,
  type LocalAgentEvent,
  type LocalHarness,
  type StartRequest,
} from "./types.js";

// TODO: regenerate src/generated/api.ts after the next nocal API tag (the
// one after 4.2.0), then use the generated types and drop these extensions.
// The fields below come from the API change that lets the CLI start local
// runs with follow-ups. An older API leaves them out.
/** Fields newer APIs add to the run bodies. Missing and null mean the same. */
export interface RunFieldsNext {
  executor?: string | null;
  model?: string | null;
  conversation_id?: string | null;
  previous_run_id?: string | null;
}
export type LocalRunStartedNext = components["schemas"]["LocalRunStarted"] & RunFieldsNext;
export type RunListItemNext = components["schemas"]["AgentRunListItem"] & RunFieldsNext;
export type RunNext = components["schemas"]["AgentRun"] & RunFieldsNext;
interface RunListNext {
  runs: RunListItemNext[];
  has_more: boolean;
}

/** `--agent` values: the short name, the harness id, or the id with a dash. */
export const AGENT_FLAGS: Readonly<Record<HarnessId, string>> = { claude_code: "claude", codex: "codex", gemini_cli: "gemini" };

export function parseAgent(value: string): HarnessId {
  const v = value.trim().toLowerCase().replace(/-/g, "_");
  for (const id of HARNESS_IDS) if (v === id || v === AGENT_FLAGS[id]) return id;
  throw usageError(`--agent must be claude, codex or gemini: ${value}`);
}

export function parseModel(value: string | undefined): string | null {
  const model = value?.trim();
  if (!model) return null;
  if (!MODEL_RE.test(model)) throw usageError(`--model must be a plain model name, such as sonnet: ${value}`);
  return model;
}

/** A run or conversation id the CLI passes to the API. */
export function parseRunId(value: string, flag: string): string {
  if (!/^[A-Za-z0-9_-]{1,64}$/.test(value)) throw usageError(`${flag} must be an id that nocal printed: ${value}`);
  return value;
}

export function harnessError(code: string, message: string, fields?: Record<string, unknown>): CliError {
  const known = ["harness_missing", "harness_not_logged_in", "budget_exceeded", "run_cancelled"] as const;
  const cliCode = (known as readonly string[]).includes(code) ? (code as (typeof known)[number]) : "harness_failed";
  return new CliError(message, { code: cliCode, exitCode: ExitCode.Error, ...(fields ? { fields } : {}) });
}

/** Ready to run: installed, startable, and not logged out. */
export function isReady(h: LocalHarness): boolean {
  return h.path !== null && h.problems.length === 0;
}

/** The problem with a CLI that is not ready, with its fix. */
function notReady(h: LocalHarness): CliError {
  const problem = h.problems[0];
  const text = problem ? `${problem.text} ${problem.fix}` : `${h.name} is not ready.`;
  return harnessError(h.path !== null && h.loggedIn === false ? CODE_NOT_LOGGED_IN : CODE_MISSING, text);
}

/**
 * The CLI to run: `wanted`, or the first ready one in the order Claude
 * Code, Codex, Gemini CLI. Checks them one by one and stops at the first
 * ready one, so the usual case checks one CLI.
 */
export async function pickHarness(wanted: HarnessId | null, check: (id: HarnessId) => Promise<LocalHarness>): Promise<LocalHarness> {
  if (wanted) {
    const h = await check(wanted);
    if (!isReady(h)) throw notReady(h);
    return h;
  }
  const seen: LocalHarness[] = [];
  for (const id of HARNESS_IDS) {
    const h = await check(id);
    if (isReady(h)) return h;
    seen.push(h);
  }
  const loggedOut = seen.some((h) => h.path !== null && h.loggedIn === false);
  const lines = seen.map((h) => (h.problems[0] ? `${h.problems[0].text} ${h.problems[0].fix}` : `${h.name} is not ready.`));
  return Promise.reject(
    harnessError(loggedOut ? CODE_NOT_LOGGED_IN : CODE_MISSING, `No coding-agent CLI is ready to run nocal's agent. ${lines.join(" ")}`),
  );
}

/** How to start the CLI, or the harness error. */
export function launchOf(id: HarnessId, located: Located): { program: string; args: string[]; pathEnv: string } {
  const name = HARNESS_NAMES[id];
  if (!located) throw harnessError(CODE_MISSING, `${name} is not installed. ${HARNESSES[id].installFix}`);
  if (!located.ok) throw harnessError(CODE_MISSING, `${name} is installed, but nocal can't start it: ${located.why} ${HARNESSES[id].installFix}`);
  return { program: located.program, args: located.args, pathEnv: located.pathEnv };
}

// ---------------------------------------------------------------- history

/** How many pages of runs `--continue` and `nocal chats list` read at most. */
export const MAX_RUN_PAGES = 4;
export const RUN_PAGE = 50;

export async function listRuns(api: ApiClient, before?: string): Promise<RunListNext> {
  const page = await request(api, "get", "/agent/runs/", { query: { limit: RUN_PAGE, ...(before ? { before } : {}) } });
  return page as RunListNext;
}

/** A run's conversation: its `conversation_id`, or its own id (an older API, or a first ask). */
export function conversationOf(run: RunFieldsNext & { id: string }): string {
  return run.conversation_id || run.id;
}

/** The newest ask run, for `--continue`. Null when there is none in the recent runs. */
export async function latestAsk(api: ApiClient): Promise<RunListItemNext | null> {
  let before: string | undefined;
  for (let i = 0; i < MAX_RUN_PAGES; i++) {
    const page = await listRuns(api, before);
    const ask = page.runs.find((r) => r.kind === "ask");
    if (ask) return ask;
    if (!page.has_more || page.runs.length === 0) return null;
    before = page.runs[page.runs.length - 1]!.id;
  }
  return null;
}

/**
 * One conversation's runs, newest first. Null when this API can't list a
 * conversation (an older API ignores `conversation_id` and sends no
 * `conversation_id` on its runs).
 */
export async function conversationRuns(api: ApiClient, conversationId: string): Promise<RunListItemNext[] | null> {
  // The `conversation_id` filter is not in the 4.2.0 schema yet (see the TODO above).
  const page = await api.requestJson<RunListNext>({
    method: "GET",
    path: "/agent/runs/",
    query: [
      ["conversation_id", conversationId],
      ["limit", String(RUN_PAGE)],
    ],
  });
  const runs = Array.isArray(page?.runs) ? page.runs : [];
  if (runs.length > 0 && !runs.some((r) => "conversation_id" in r)) return null;
  return runs.filter((r) => r.kind === "ask" && conversationOf(r) === conversationId);
}

// ---------------------------------------------------------------- start errors

const START_ADVICE: Record<string, (message: string, details: Record<string, unknown>) => string> = {
  invalid_previous_run_id: (m) =>
    `This conversation can't be continued: ${m} Ask again without --continue or --chat to start a new conversation.`,
  agent_runs_not_entitled: (m) => `${m} nocal agent runs need Full Access or a paid team seat.`,
  run_in_progress: (_m, d) => {
    const id = typeof d.run_id === "string" ? d.run_id : null;
    return id
      ? `Another nocal agent run is still running (${id}). Wait for it to end, or stop it with \`nocal runs cancel ${id}\`.`
      : "Another nocal agent run is still running. Wait for it to end, or stop it with `nocal runs cancel <run_id>`.";
  },
  rate_limited: () => "Too many agent runs in a short time. Try again in a minute.",
  executor_not_available: (m) => `${m} This nocal API can't run asks through that CLI. Try another --agent.`,
  kind_not_available: (m) => `${m} This nocal API can't run asks through that CLI. Try another --agent.`,
  invalid_model: (m) => `${m} Pass a model name such as sonnet, or leave out --model.`,
  message_required: () => "Ask a question: nocal ask \"<question>\".",
  message_too_long: (m) => `${m} Ask a shorter question.`,
  invalid_body: (m) => `${m} This nocal CLI and the nocal API do not agree on the request. Update nocal.`,
  invalid_kind: (m) => `${m} This nocal CLI and the nocal API do not agree on the request. Update nocal.`,
};

const OWN_CODES = new Set(["invalid_previous_run_id", "agent_runs_not_entitled", "run_in_progress", "rate_limited"]);

/** The CliError for a refused start: each API error code gets its own message. */
export function startError(err: unknown): unknown {
  if (!(err instanceof CliError)) return err;
  if (err.code === "auth_required" && err.status === 401) {
    return new CliError(
      `${err.message} If you are logged in, this nocal API may not take \`nocal ask\` yet: it needs a newer nocal API.`,
      { code: err.code, exitCode: err.exitCode, status: 401, ...(err.details !== undefined ? { details: err.details } : {}), cause: err },
    );
  }
  if (err.code !== "api_error") return err;
  const item = firstApiError(err.details);
  const code = typeof item?.code === "string" ? item.code : undefined;
  const advice = code ? START_ADVICE[code] : undefined;
  if (!code || !advice) return err;
  const details = (item?.details && typeof item.details === "object" ? item.details : {}) as Record<string, unknown>;
  const message = (errorDetail(err.details) ?? code).trim().replace(/([^.!?])$/, "$1.");
  const fields: Record<string, unknown> = {};
  if (code === "run_in_progress") fields.run_id = typeof details.run_id === "string" ? details.run_id : null;
  return new CliError(advice(message, details), {
    code: OWN_CODES.has(code) ? (code as "rate_limited") : "api_error",
    exitCode: ExitCode.Api,
    ...(err.status !== undefined ? { status: err.status } : {}),
    details: err.details,
    ...(Object.keys(fields).length ? { fields } : {}),
    cause: err,
  });
}

// ---------------------------------------------------------------- the run

/** `nocal ask --json` output. Public contract: add fields only. */
export interface AskOutput {
  run_id: string;
  /** The conversation: pass it to `--chat` to follow up. */
  conversation_id: string;
  /** The ask this run followed up, or null. */
  previous_run_id: string | null;
  /** The CLI that ran it: `claude_code`, `codex` or `gemini_cli`. */
  agent: HarnessId;
  /** The model the CLI reported, else the `--model` asked for, else null. */
  model: string | null;
  /** Always `completed`: a failed run exits with an error instead. */
  status: string;
  /** The answer: the model's text blocks, joined by a blank line. */
  answer: string;
}

export interface AskRequest {
  question: string;
  harness: HarnessId;
  model: string | null;
  previousRunId: string | null;
}

export interface AskDeps {
  api: ApiClient;
  /** An API client for the run token (report only). */
  runApi: (runToken: string) => ApiClient;
  launch: { program: string; args: string[]; pathEnv: string };
  runsDir: string;
  onInterrupt: (stop: () => void) => () => void;
  /** Each text block as it arrives. */
  onText: (text: string) => void;
  /** A warning for stderr. */
  warn: (text: string) => void;
  heartbeatMs?: number;
}

/** The API client a run token reports with: no refresh, never the user's login. */
export function runTokenClient(base: { baseUrl: string; fetch: typeof fetch; userAgent: string; timeoutMs: number }, token: string): ApiClient {
  return new ApiClient({ ...base, session: fixedTokenSession(token, "env") });
}

export async function runAsk(req: AskRequest, deps: AskDeps): Promise<AskOutput> {
  const input: Record<string, unknown> = { message: req.question };
  if (req.previousRunId) input.previous_run_id = req.previousRunId;
  let started: LocalRunStartedNext;
  try {
    // `input.previous_run_id` is not in the 4.2.0 schema yet (see the TODO above).
    started = await deps.api.requestJson<LocalRunStartedNext>({
      method: "POST",
      path: "/agent/runs/local/",
      json: { kind: "ask", input, executor: req.harness, ...(req.model ? { model: req.model } : {}) },
    });
  } catch (err) {
    throw startError(err);
  }
  const runId = started.run_id;
  const previous = started.previous_run_id ?? null;
  if (req.previousRunId && !previous) {
    deps.warn("This nocal API did not take the follow-up, so the earlier turns were not included. The answer starts a new conversation.");
  }
  const base = {
    run_id: runId,
    conversation_id: started.conversation_id || runId,
    previous_run_id: previous,
    agent: req.harness,
  };

  if (started.done) {
    // nocal answered without a model (a quick answer); nothing to run.
    const run = await request(deps.api, "get", "/agent/runs/{run_id}/", { path: { run_id: runId } });
    const answer = run.output_text ?? "";
    if (answer) deps.onText(answer);
    return { ...base, model: null, status: run.status, answer };
  }

  const controller = new AbortController();
  const stop = () => controller.abort();
  const reporter = new RunReporter(deps.runApi(started.run_token), runId, stop, deps.heartbeatMs);
  const unlisten = deps.onInterrupt(stop);
  const run: StartRequest = {
    runId,
    harness: req.harness,
    model: req.model,
    systemPrompt: started.system_prompt,
    firstMessage: started.first_message,
    mcpUrl: started.mcp_url,
    runToken: started.run_token,
    budgetSeconds: started.budget_seconds,
  };
  const texts: string[] = [];
  let model: string | null = req.model;
  let done: Extract<LocalAgentEvent, { type: "done" }> | null = null;
  try {
    reporter.startHeartbeat();
    await runLocalAgent(run, { ...deps.launch, baseDir: deps.runsDir }, controller.signal, (event) => {
      if (event.type === "started") {
        model = event.model ?? model;
      } else if (event.type === "text") {
        texts.push(event.text);
        deps.onText(event.text);
        reporter.text(event.text);
      } else if (event.type === "done") {
        done = event;
        // A CLI that gave only a result line still has an answer.
        if (event.ok && texts.length === 0 && event.resultText?.trim()) {
          texts.push(event.resultText);
          deps.onText(event.resultText);
          reporter.text(event.resultText);
        }
        reporter.finish(finishFor(event, model));
      }
    });
    await reporter.flush();
  } finally {
    unlisten();
  }
  const end = done as Extract<LocalAgentEvent, { type: "done" }> | null;
  const fields = { run_id: runId, conversation_id: base.conversation_id };
  if (!end || !end.ok) {
    const error = end?.error ?? "The run ended without an answer.";
    const name = HARNESS_NAMES[req.harness];
    if (end?.errorCode === CODE_STOPPED) throw harnessError("run_cancelled", "The run was stopped.", fields);
    if (end?.errorCode === CODE_BUDGET) throw harnessError(CODE_BUDGET, error, fields);
    if (end?.errorCode === CODE_NOT_LOGGED_IN) {
      throw harnessError(CODE_NOT_LOGGED_IN, `${name} is not logged in: ${error.trim()} ${HARNESSES[req.harness].loginFix}`, fields);
    }
    throw harnessError("harness_failed", `${name} failed: ${error.trim()}`, fields);
  }
  if (!reporter.finished) deps.warn("nocal could not save this answer to your run history. The answer above is complete.");
  return { ...base, model, status: "completed", answer: texts.join("\n\n") };
}

// ---------------------------------------------------------------- --test

/** `nocal ask --test --json` output. Public contract: add fields only. */
export interface AskTestOutput {
  agent: HarnessId;
  name: string;
  ok: boolean;
  seconds: number;
  /** What the CLI answered, or null. */
  answer: string | null;
  /** Why it failed, or null. */
  error: string | null;
  error_code: string | null;
}

/** Where the test's MCP server points: a closed loopback port, so the test never reaches nocal. */
export const TEST_MCP_URL = "http://127.0.0.1:9/mcp";
const TEST_SYSTEM = "You check that this command-line tool runs. Do not use any tool. Reply with the single word OK.";

/**
 * Runs the CLI headless exactly as an ask does, with a tiny prompt and no
 * nocal server: its MCP URL points at a closed local port and its token is
 * fake. One small model call; passes when the CLI answers.
 */
export async function testHarness(
  harness: HarnessId,
  model: string | null,
  launch: { program: string; args: string[]; pathEnv: string },
  runsDir: string,
  now: () => number,
  onInterrupt: (stop: () => void) => () => void,
): Promise<AskTestOutput> {
  const controller = new AbortController();
  const unlisten = onInterrupt(() => controller.abort());
  const start = now();
  let done: Extract<LocalAgentEvent, { type: "done" }> | null = null;
  const texts: string[] = [];
  try {
    await runLocalAgent(
      {
        runId: `test-${randomBytes(6).toString("hex")}`,
        harness,
        model,
        systemPrompt: TEST_SYSTEM,
        firstMessage: "Reply with OK.",
        mcpUrl: TEST_MCP_URL,
        runToken: `nocal_run_${"test".repeat(5)}`,
        budgetSeconds: 90,
      },
      { ...launch, baseDir: runsDir },
      controller.signal,
      (event) => {
        if (event.type === "text") texts.push(event.text);
        if (event.type === "done") done = event;
      },
    );
  } finally {
    unlisten();
  }
  const end = done as Extract<LocalAgentEvent, { type: "done" }> | null;
  const answer = texts.join("\n\n").trim() || end?.resultText?.trim() || null;
  return {
    agent: harness,
    name: HARNESS_NAMES[harness],
    ok: Boolean(end?.ok),
    seconds: Math.round((now() - start) / 100) / 10,
    answer,
    error: end?.ok ? null : (end?.error ?? "The CLI ended without an answer."),
    error_code: end?.ok ? null : (end?.errorCode ?? "harness_failed"),
  };
}
