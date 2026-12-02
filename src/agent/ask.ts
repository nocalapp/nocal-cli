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
import { validateStart } from "./server.js";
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

/** `--engine` values: the short name, the executor id, or the id with a dash. */
export const ENGINE_FLAGS: Readonly<Record<HarnessId, string>> = { claude_code: "claude", codex: "codex", gemini_cli: "gemini" };

export function parseEngine(value: string): HarnessId {
  const v = value.trim().toLowerCase().replace(/-/g, "_");
  for (const id of HARNESS_IDS) if (v === id || v === ENGINE_FLAGS[id]) return id;
  throw usageError(`--engine must be claude, codex or gemini: ${value}`);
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

/** How many pages of runs `--continue`, `--conversation` and `nocal conversations` read at most. */
export const MAX_RUN_PAGES = 4;
export const RUN_PAGE = 50;

export async function listRuns(api: ApiClient, before?: string): Promise<RunListNext> {
  const page = await request(api, "get", "/agent/runs/", { query: { limit: RUN_PAGE, ...(before ? { before } : {}) } });
  return page as RunListNext;
}

/** The error for a conversation id that matches no ask. */
export function conversationNotFound(id: string): CliError {
  return new CliError(`No conversation has id ${id}. List them with \`nocal conversations list\`.`, {
    code: "conversation_not_found",
    exitCode: ExitCode.Api,
  });
}

/** Runs `work` on each item, at most `limit` at a time, keeping the order. */
export async function mapLimit<T, R>(items: readonly T[], limit: number, work: (item: T) => Promise<R>): Promise<R[]> {
  const out = new Array<R>(items.length);
  let next = 0;
  const worker = async () => {
    while (next < items.length) {
      const i = next++;
      out[i] = await work(items[i]!);
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker));
  return out;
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

/** One page of a conversation's runs, newest first. The filter is not in the 4.2.0 schema yet (see the TODO above). */
async function conversationPage(api: ApiClient, conversationId: string, limit: number, before?: string): Promise<RunListNext> {
  const page = await api.requestJson<RunListNext>({
    method: "GET",
    path: "/agent/runs/",
    query: [["conversation_id", conversationId], ["limit", String(limit)], ...(before ? [["before", before] as [string, string]] : [])],
  });
  return { runs: Array.isArray(page?.runs) ? page.runs : [], has_more: Boolean(page?.has_more) };
}

/**
 * One conversation's runs, newest first, following pages up to
 * `MAX_RUN_PAGES` (200 runs). Null when this API can't list a conversation
 * (an older API ignores `conversation_id` and sends no `conversation_id` on
 * its runs).
 */
export async function conversationRuns(api: ApiClient, conversationId: string): Promise<RunListItemNext[] | null> {
  const runs: RunListItemNext[] = [];
  let before: string | undefined;
  for (let i = 0; i < MAX_RUN_PAGES; i++) {
    const page = await conversationPage(api, conversationId, RUN_PAGE, before);
    if (i === 0 && page.runs.length > 0 && !page.runs.some((r) => "conversation_id" in r)) return null;
    runs.push(...page.runs);
    if (!page.has_more || page.runs.length === 0) break;
    before = page.runs[page.runs.length - 1]!.id;
  }
  return runs.filter((r) => r.kind === "ask" && conversationOf(r) === conversationId);
}

/** The id of a conversation's newest turn, from one run of the filtered list. Null when there is none. */
export async function newestTurnId(api: ApiClient, conversationId: string): Promise<string | null> {
  const page = await conversationPage(api, conversationId, 1);
  return page.runs[0]?.id ?? null;
}

// ---------------------------------------------------------------- start errors

const START_ADVICE: Record<string, (message: string, details: Record<string, unknown>) => string> = {
  invalid_previous_run_id: (m) =>
    `This conversation can't be continued: ${m} Ask again without --continue or --conversation to start a new conversation.`,
  agent_runs_not_entitled: (m) => `${m} nocal agent runs need Full Access or a paid team seat.`,
  run_in_progress: (_m, d) => {
    const id = typeof d.run_id === "string" ? d.run_id : null;
    return id
      ? `Another nocal agent run is still running (${id}). Wait for it to end, or stop it with \`nocal runs cancel ${id}\`.`
      : "Another nocal agent run is still running. Wait for it to end, or stop it with `nocal runs cancel <run_id>`.";
  },
  rate_limited: () => "Too many agent runs in a short time. Try again in a minute.",
  executor_not_available: (m) => `${m} This nocal API can't run asks through that CLI. Try another --engine.`,
  kind_not_available: (m) => `${m} This nocal API can't run asks through that CLI. Try another --engine.`,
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
  if (err.code !== "api_error" && err.code !== "rate_limited") return err;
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
  /** The conversation: pass it to `--conversation` to follow up. */
  conversation_id: string;
  /** The ask this run followed up, or null. */
  previous_run_id: string | null;
  /** The engine that ran it, as the API names it: `claude_code`, `codex` or `gemini_cli`. */
  executor: HarnessId;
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
  /** The API URL: the start answer's MCP URL must be on it. */
  apiUrl: string;
  /** An API client for the run token (report only). `signal` aborts its requests. */
  runApi: (runToken: string, signal: AbortSignal) => ApiClient;
  launch: { program: string; args: string[]; pathEnv: string };
  runsDir: string;
  onInterrupt: (stop: () => void) => () => void;
  /** Calls `stop` when stdout's reader goes away. */
  onBrokenPipe: (stop: () => void) => () => void;
  /** Each text block as it arrives. */
  onText: (text: string) => void;
  /** A warning for stderr. */
  warn: (text: string) => void;
  heartbeatMs?: number;
  flushMs?: number;
}

/** The longest a report may take. Reports are small; a hung API must not hold the CLI. */
const REPORT_TIMEOUT_MS = 10_000;

/** The API client a run token reports with: no refresh, never the user's login. */
export function runTokenClient(
  base: { baseUrl: string; fetch: typeof fetch; userAgent: string; timeoutMs: number },
  token: string,
  signal?: AbortSignal,
): ApiClient {
  return new ApiClient({
    ...base,
    timeoutMs: Math.min(base.timeoutMs, REPORT_TIMEOUT_MS),
    session: fixedTokenSession(token, "env"),
    ...(signal ? { signal } : {}),
  });
}

const START_PATH = "/agent/runs/local/";

/**
 * Starts the run. On a 401, tells a login problem from an API that takes
 * only the app's login on this route (API 4.2.0): it reads one run with the
 * same login, which refreshes it if needed, then tries the start once more.
 * The start itself never refreshes, so an old API costs no refresh.
 */
async function startRun(api: ApiClient, json: Record<string, unknown>): Promise<LocalRunStartedNext> {
  // `input.previous_run_id` is not in the 4.2.0 schema yet (see the TODO above).
  const start = () => api.requestJson<LocalRunStartedNext>({ method: "POST", path: START_PATH, json, noRefresh: true });
  try {
    return await start();
  } catch (err) {
    if (!(err instanceof CliError) || err.status !== 401) throw startError(err);
  }
  // Throws the login's own error (exit 3) when the login is the problem.
  await api.requestJson({ method: "GET", path: "/agent/runs/", query: [["limit", "1"]] });
  try {
    return await start();
  } catch (err) {
    if (!(err instanceof CliError) || err.status !== 401) throw startError(err);
    throw new CliError("This nocal API can't run `nocal ask` yet: it needs a newer nocal API release. Your login is fine.", {
      code: "api_error",
      exitCode: ExitCode.Api,
      status: 401,
      ...(err.details !== undefined ? { details: err.details } : {}),
      cause: err,
    });
  }
}

export async function runAsk(req: AskRequest, deps: AskDeps): Promise<AskOutput> {
  const input: Record<string, unknown> = { message: req.question };
  if (req.previousRunId) input.previous_run_id = req.previousRunId;
  const started = await startRun(deps.api, { kind: "ask", input, executor: req.harness, ...(req.model ? { model: req.model } : {}) });
  const runId = started.run_id;
  const previous = started.previous_run_id ?? null;
  if (req.previousRunId && !previous) {
    deps.warn("This nocal API did not take the follow-up, so the earlier turns were not included. The answer starts a new conversation.");
  }
  const base = {
    run_id: runId,
    conversation_id: started.conversation_id || runId,
    previous_run_id: previous,
    executor: req.harness,
  };
  const fields = { run_id: runId, conversation_id: base.conversation_id };

  if (started.done) {
    // nocal answered without a model (a quick answer); nothing to run.
    const run = await request(deps.api, "get", "/agent/runs/{run_id}/", { path: { run_id: runId } });
    const answer = run.output_text ?? "";
    if (answer) deps.onText(answer);
    return { ...base, model: null, status: run.status, answer };
  }

  const controller = new AbortController();
  const reportsEnd = new AbortController();
  let ended = false;
  const stop = () => {
    // A second Ctrl-C while the last reports go out: stop waiting for them.
    if (ended) reporter.abandonFlush();
    controller.abort();
  };
  const reporter = new RunReporter(deps.runApi(started.run_token, reportsEnd.signal), runId, stop, deps.heartbeatMs, deps.flushMs);

  // The same checks the companion makes on the web app's request: the MCP
  // URL is the API's own, the token looks like a run token, the budget is
  // sane. The CLI runs with what is checked here.
  let run: StartRequest;
  try {
    run = validateStart(
      {
        runId,
        harness: req.harness,
        model: req.model,
        systemPrompt: started.system_prompt,
        firstMessage: started.first_message,
        mcpUrl: started.mcp_url,
        runToken: started.run_token,
        budgetSeconds: started.budget_seconds,
      },
      [deps.apiUrl],
    );
  } catch (error) {
    const why = (error as Error).message;
    reporter.finish({ status: "failed", error_code: "harness_failed", message: `The CLI refused the run: ${why}`, input_tokens: 0, output_tokens: 0 });
    await reporter.flush();
    reportsEnd.abort();
    throw new CliError(`The nocal API sent a run this CLI will not start: ${why} Nothing was run.`, {
      code: "api_error",
      exitCode: ExitCode.Api,
      fields,
    });
  }

  const unlisten = deps.onInterrupt(stop);
  let pipeBroken = false;
  const unlistenPipe = deps.onBrokenPipe(() => {
    pipeBroken = true;
    controller.abort();
  });
  const texts: string[] = [];
  let model: string | null = req.model;
  let done: Extract<LocalAgentEvent, { type: "done" }> | null = null;
  const show = (text: string) => {
    if (!pipeBroken) deps.onText(text);
  };
  try {
    reporter.startHeartbeat();
    await runLocalAgent(run, { ...deps.launch, baseDir: deps.runsDir }, controller.signal, (event) => {
      if (event.type === "started") {
        model = event.model ?? model;
      } else if (event.type === "text") {
        texts.push(event.text);
        show(event.text);
        reporter.text(event.text);
      } else if (event.type === "done") {
        done = event;
        // A CLI that gave only a result line still has an answer.
        if (event.ok && texts.length === 0 && event.resultText?.trim()) {
          texts.push(event.resultText);
          show(event.resultText);
          reporter.text(event.resultText);
        }
        reporter.finish(finishFor(event, model));
      }
    });
    ended = true;
    await reporter.flush();
  } finally {
    // Ends any report still on its way, so the CLI can exit.
    reportsEnd.abort();
    unlisten();
    unlistenPipe();
  }
  const end = done as Extract<LocalAgentEvent, { type: "done" }> | null;
  if (pipeBroken) throw new BrokenPipe();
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
  if (reporter.unsent > 0) {
    deps.warn("nocal could not save all of this answer to your run history, so the saved answer may be incomplete. The answer above is complete.");
  } else if (!reporter.finished) {
    deps.warn("nocal could not save this answer to your run history. The answer above is complete.");
  }
  return { ...base, model, status: "completed", answer: texts.join("\n\n") };
}

/** stdout's reader went away mid-run: the run was stopped and reported; exit quietly. */
export class BrokenPipe extends Error {
  constructor() {
    super("stdout closed");
  }
}

// ---------------------------------------------------------------- --test

/** `nocal agent test --json` output. Public contract: add fields only. */
export interface AgentTestOutput {
  /** The engine tested: `claude_code`, `codex` or `gemini_cli`. */
  executor: HarnessId;
  name: string;
  ok: boolean;
  seconds: number;
  /** What the CLI answered, or null. */
  answer: string | null;
  /** Why it failed, or null. */
  error: string | null;
  /** `harness_not_logged_in`, `harness_failed`, `budget_exceeded` or `run_cancelled`; null when it passed. */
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
): Promise<AgentTestOutput> {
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
  const code = end?.errorCode === CODE_STOPPED ? "run_cancelled" : (end?.errorCode ?? "harness_failed");
  return {
    executor: harness,
    name: HARNESS_NAMES[harness],
    ok: Boolean(end?.ok),
    seconds: Math.round((now() - start) / 100) / 10,
    answer,
    error: end?.ok ? null : end?.errorCode === CODE_STOPPED ? "The test was stopped." : (end?.error ?? "The CLI ended without an answer."),
    error_code: end?.ok ? null : code,
  };
}
