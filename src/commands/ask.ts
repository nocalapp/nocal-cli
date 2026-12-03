import { join } from "node:path";
import {
  BrokenPipe,
  ENGINE_FLAGS,
  conversationNotFound,
  conversationRuns,
  harnessError,
  isReady,
  latestAsk,
  launchOf,
  parseEngine,
  parseModel,
  parseRunId,
  pickHarness,
  runAsk,
  runTokenClient,
  testHarness,
  type AgentTestOutput,
  type AskOutput,
} from "../agent/ask.js";
import { HARNESSES } from "../agent/harness.js";
import { stopLeftoverRuns } from "../agent/runner.js";
import { HARNESS_IDS, HARNESS_MODELS, type HarnessId } from "../agent/types.js";
import { configDir, type Env } from "../config.js";
import { agentRuntime, type CommandContext } from "../context.js";
import { CliError, ExitCode, SilentExit, sanitizeBody, stripControl, usageError } from "../errors.js";
import { ensurePrivateDir } from "../private-file.js";
import { userAgent } from "../version.js";
import type { CommandModule } from "./types.js";

export type { AgentTestOutput, AskOutput };

/** One engine in `nocal agent engines --json`. Public contract: add fields only. */
export interface AgentEngineOutput {
  /** The engine as the API names it: `claude_code`, `codex` or `gemini_cli`. */
  executor: HarnessId;
  /** What to pass to `--engine`: `claude`, `codex` or `gemini`. */
  flag: string;
  name: string;
  installed: boolean;
  /** Null when the login check could not tell. */
  logged_in: boolean | null;
  /** Installed, startable and not logged out: `nocal ask` can use it. */
  ready: boolean;
  path: string | null;
  version: string | null;
  /** Model aliases to pass to `--model`. Any model id the CLI knows works too. */
  models: string[];
  problems: Array<{ text: string; fix: string }>;
}

/** `nocal agent engines --json` output. Public contract: add fields only. */
export interface AgentEnginesOutput {
  items: AgentEngineOutput[];
  next: null;
}

interface AskFlags {
  engine?: string;
  model?: string;
  continue?: boolean;
  conversation?: string;
}

/**
 * Why `nocal ask` may not run here, or undefined. Every nocal agent run
 * (the companion's or an ask's) sets NOCAL_AGENT_RUN=1, and Codex runs get
 * NOCAL_RUN_TOKEN: an ask from inside one would start a run inside a run.
 * NOCAL_AGENT does not block it: a person or a coding agent may ask.
 */
export function askBlockedBy(env: Env): string | undefined {
  if (env.NOCAL_AGENT_RUN) return "NOCAL_AGENT_RUN";
  if (env.NOCAL_RUN_TOKEN) return "NOCAL_RUN_TOKEN";
  return undefined;
}

export function refuseInRun(env: Env, command = "nocal ask"): void {
  const marker = askBlockedBy(env);
  if (!marker) return;
  throw new CliError(`\`${command}\` can't run inside a nocal agent run (${marker} is set): it would start a run inside a run.`, {
    code: "agent_not_allowed",
    exitCode: ExitCode.Usage,
  });
}

const ASK_HELP = `
nocal ask runs nocal's agent through a coding-agent CLI on this computer:
Claude Code, Codex or Gemini CLI, run headless with your own login. The
model runs in that CLI, with nocal's tools as its only tools. The nocal CLI
never runs nocal's cloud AI.

Examples:
  nocal ask "What's on my calendar tomorrow?"
  nocal ask --engine codex --model gpt-5.5 "Who am I meeting this week?"
  nocal ask --continue "And on Friday?"
  nocal ask --conversation <conversation_id> "Move the 1:1 to the afternoon?"

The answer goes to stdout as it arrives. The conversation id goes to
stderr at the end; list conversations with \`nocal conversations list\`.
--json prints {run_id, conversation_id, previous_run_id, executor, model,
status, answer} once the run ends. \`nocal agent engines\` lists the
engines; \`nocal agent test\` checks one.

Error codes: harness_missing, harness_not_logged_in, harness_failed,
budget_exceeded, run_cancelled (exit 1); agent_not_allowed (exit 2);
insufficient_scope, agent_runs_not_entitled, run_in_progress,
rate_limited, invalid_previous_run_id, conversation_not_found (exit 4).`;

export const askCommand: CommandModule = (program, ctx) => {
  program
    .command("ask")
    .summary("Ask nocal's agent, run through your own Claude Code, Codex or Gemini CLI")
    .description("Ask nocal's agent a question. It runs through Claude Code, Codex or Gemini CLI on this computer, with your own login.")
    .argument("[question...]", "What to ask")
    .option("--engine <name>", "The CLI to run it: claude, codex or gemini (default: the first ready one, in that order)")
    .option("--model <name>", "The model the CLI uses, such as sonnet (default: the CLI's own)")
    .option("--continue", "Follow up your most recent conversation")
    .option("--conversation <conversation_id>", "Follow up this conversation (ids from `nocal conversations list`)")
    .addHelpText("after", ASK_HELP)
    .action(async (words: string[], flags: AskFlags) => {
      if (flags.continue && flags.conversation !== undefined) throw usageError("Pass --continue or --conversation, not both.");
      refuseInRun(ctx.runtime.env);
      const question = words.join(" ").trim();
      if (!question) throw usageError('Ask a question: nocal ask "<question>".');
      return ask(ctx, question, flags);
    });
};

function agentDeps(ctx: CommandContext) {
  return agentRuntime(ctx.runtime.agent);
}

/**
 * The folder for ask and test runs. Not the companion's folder: its sweep
 * stops every leftover run there. This sweep removes only runs whose nocal
 * process is gone, since other terminals may be running asks.
 */
async function runsDir(ctx: CommandContext): Promise<string> {
  const dir = join(configDir(ctx.runtime.env), "ask-runs");
  await ensurePrivateDir(dir);
  stopLeftoverRuns(dir, { keepLiveOwner: true });
  return dir;
}

/** `nocal agent engines`. */
export async function listEngines(ctx: CommandContext, flags: { engine?: string }): Promise<void> {
  const deps = agentDeps(ctx);
  const ids = flags.engine ? [parseEngine(flags.engine)] : [...HARNESS_IDS];
  const found = await Promise.all(ids.map((id) => deps.checkHarness(id)));
  const items: AgentEngineOutput[] = found.map((h) => ({
    executor: h.id,
    flag: ENGINE_FLAGS[h.id],
    name: h.name,
    installed: h.path !== null,
    logged_in: h.loggedIn,
    ready: isReady(h),
    path: h.path,
    version: h.version,
    models: HARNESS_MODELS[h.id].map((m) => m.id),
    problems: h.problems.map((p) => ({ text: p.text, fix: p.fix })),
  }));
  ctx.output().result<AgentEnginesOutput>({ items, next: null }, (out) =>
    out.items
      .map((a) => {
        const state = !a.installed ? "not installed" : a.ready ? `ready${a.version ? `, v${stripControl(a.version)}` : ""}` : "not ready";
        const models = a.models.length ? a.models.join(", ") : "any model id";
        const lines = [`${a.flag.padEnd(7)} ${a.name.padEnd(12)} ${state}`, `        models: ${models}`];
        for (const p of a.problems) lines.push(`        ${stripControl(p.text)} ${stripControl(p.fix)}`);
        return lines.join("\n");
      })
      .join("\n"),
  );
}

/**
 * `nocal agent test`. A run that fails prints `{ok:false,...}` with --json
 * and exits 1; at a terminal it prints the error. An engine that is not
 * ready fails before any run, with the error object.
 */
export async function testEngine(ctx: CommandContext, flags: { engine?: string; model?: string }): Promise<void> {
  refuseInRun(ctx.runtime.env, "nocal agent test");
  const deps = agentDeps(ctx);
  const model = parseModel(flags.model);
  const h = await pickHarness(flags.engine ? parseEngine(flags.engine) : null, deps.checkHarness);
  const launch = launchOf(h.id, await deps.locateHarness(h.id));
  const output = ctx.output();
  if (output.mode === "human" && ctx.runtime.stderr.isTTY) output.note(`Testing ${h.name} with one tiny prompt...`);
  const result = await testHarness(h.id, model, launch, await runsDir(ctx), ctx.runtime.now, deps.onInterrupt);
  if (!result.ok && output.mode !== "human") {
    output.json(result);
    throw new SilentExit(ExitCode.Error);
  }
  if (!result.ok) {
    const fix = result.error_code === "harness_not_logged_in" ? ` ${HARNESSES[h.id].loginFix}` : "";
    throw harnessError(result.error_code ?? "harness_failed", `${h.name} could not run headless: ${result.error ?? "no answer"}${fix}`, {
      executor: h.id,
      seconds: result.seconds,
    });
  }
  output.result(result, (r) => `${r.name} runs headless (${r.seconds} s). It answered: ${stripControl(r.answer ?? "")}`);
}

async function previousRun(ctx: CommandContext, flags: AskFlags): Promise<string | null> {
  if (flags.continue) {
    const last = await latestAsk(ctx.api());
    if (!last) throw usageError('No earlier ask to continue. Ask without --continue: nocal ask "<question>".');
    return last.id;
  }
  if (flags.conversation !== undefined) {
    const id = parseRunId(flags.conversation, "--conversation");
    const runs = await conversationRuns(ctx.api(), id);
    // An older API can't list a conversation; send the id as is (the
    // conversation id is its first ask's run id) and let the API decide.
    if (runs === null) return id;
    const newest = runs[0];
    if (!newest) throw conversationNotFound(id);
    return newest.id;
  }
  return null;
}

async function ask(ctx: CommandContext, question: string, flags: AskFlags): Promise<void> {
  const deps = agentDeps(ctx);
  const model = parseModel(flags.model);
  const wanted = flags.engine ? parseEngine(flags.engine) : null;
  const output = ctx.output();
  const human = output.mode === "human";
  const progress = human && Boolean(ctx.runtime.stderr.isTTY);

  // The CLI first: no run is made for a CLI that can't start.
  const h = await pickHarness(wanted, deps.checkHarness);
  const launch = launchOf(h.id, await deps.locateHarness(h.id));
  const previousRunId = await previousRun(ctx, flags);
  if (progress) {
    output.note(`Asking nocal through ${h.name}${model ? ` (${model})` : ""}${previousRunId ? ", following up" : ""}...`);
  }

  let printed = 0;
  let result: AskOutput;
  try {
    result = await runAsk(
      { question, harness: h.id, model, previousRunId },
      {
        api: ctx.api(),
        apiUrl: ctx.endpoints().apiUrl,
        runApi: (token, signal) =>
          runTokenClient({ baseUrl: ctx.endpoints().apiUrl, fetch: ctx.runtime.fetch, userAgent: userAgent(), timeoutMs: ctx.timeoutMs() }, token, signal),
        launch,
        runsDir: await runsDir(ctx),
        onInterrupt: deps.onInterrupt,
        onBrokenPipe: deps.onBrokenPipe,
        onText: (text) => {
          if (!human) return;
          ctx.runtime.stdout.write(`${printed++ > 0 ? "\n" : ""}${sanitizeBody(text).replace(/\n*$/, "\n")}`);
        },
        warn: (text) => output.note(`warning: ${text}`),
      },
    );
  } catch (err) {
    // stdout's reader went away: the run was stopped and reported.
    if (err instanceof BrokenPipe) throw new SilentExit(0);
    throw err;
  }
  if (human) {
    if (printed === 0) ctx.runtime.stdout.write("(no answer)\n");
    const id = stripControl(result.conversation_id);
    output.note(`\nConversation: ${id}\nFollow up: nocal ask --conversation ${id} "<question>"`);
    return;
  }
  output.json(result);
}
