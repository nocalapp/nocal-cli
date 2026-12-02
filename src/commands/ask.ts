import { join } from "node:path";
import { Option } from "commander";
import {
  AGENT_FLAGS,
  conversationRuns,
  harnessError,
  isReady,
  latestAsk,
  launchOf,
  parseAgent,
  parseModel,
  parseRunId,
  pickHarness,
  runAsk,
  runTokenClient,
  testHarness,
  type AskOutput,
  type AskTestOutput,
} from "../agent/ask.js";
import { HARNESSES } from "../agent/harness.js";
import { HARNESS_IDS, MODEL_ALIASES, type HarnessId } from "../agent/types.js";
import { configDir, type Env } from "../config.js";
import { agentRuntime, type CommandContext } from "../context.js";
import { CliError, ExitCode, sanitizeBody, stripControl, usageError } from "../errors.js";
import { ensurePrivateDir } from "../private-file.js";
import { userAgent } from "../version.js";
import type { CommandModule } from "./types.js";

export type { AskOutput, AskTestOutput };

/** One CLI in `nocal ask --agents --json`. Public contract: add fields only. */
export interface AskAgentOutput {
  /** The harness id: `claude_code`, `codex` or `gemini_cli`. */
  agent: HarnessId;
  /** What to pass to `--agent`: `claude`, `codex` or `gemini`. */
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

/** `nocal ask --agents --json` output. Public contract: add fields only. */
export interface AskAgentsOutput {
  items: AskAgentOutput[];
  next: null;
}

interface AskFlags {
  agent?: string;
  model?: string;
  continue?: boolean;
  chat?: string;
  agents?: boolean;
  test?: boolean;
}

/**
 * Why `nocal ask` may not run here, or undefined. A nocal agent run (the
 * companion's or an ask's) sets NOCAL_AGENT=1, and Codex runs get
 * NOCAL_RUN_TOKEN: an ask from inside one would start a run inside a run.
 * A coding agent (CLAUDECODE, GEMINI_CLI, CODEX_SANDBOX) may ask.
 */
export function askBlockedBy(env: Env): string | undefined {
  if (env.NOCAL_RUN_TOKEN) return "NOCAL_RUN_TOKEN";
  if (env.NOCAL_AGENT && env.NOCAL_AGENT !== "0") return "NOCAL_AGENT";
  return undefined;
}

function refuseInRun(env: Env): void {
  const marker = askBlockedBy(env);
  if (!marker) return;
  throw new CliError(
    `\`nocal ask\` can't run inside a nocal agent run (${marker} is set): it would start a run inside a run.`,
    { code: "agent_not_allowed", exitCode: ExitCode.Usage },
  );
}

const ASK_HELP = `
nocal ask runs nocal's agent through a coding-agent CLI on this computer:
Claude Code, Codex or Gemini CLI, run headless with your own login. The
model runs in that CLI, with nocal's tools as its only tools. The nocal CLI
never runs nocal's cloud AI.

Examples:
  nocal ask "What's on my calendar tomorrow?"
  nocal ask --agent codex --model gpt-5.5 "Who am I meeting this week?"
  nocal ask --continue "And on Friday?"
  nocal ask --chat <conversation_id> "Move the 1:1 to the afternoon?"
  nocal ask --agents
  nocal ask --test --agent gemini

The answer goes to stdout as it arrives. The conversation id goes to
stderr at the end; list conversations with \`nocal chats list\`.
--json prints {run_id, conversation_id, previous_run_id, agent, model,
status, answer} once the run ends.

Error codes: harness_missing, harness_not_logged_in, harness_failed,
budget_exceeded, run_cancelled (exit 1); agent_not_allowed (exit 2);
insufficient_scope, agent_runs_not_entitled, run_in_progress,
rate_limited, invalid_previous_run_id (exit 4).`;

export const askCommand: CommandModule = (program, ctx) => {
  program
    .command("ask")
    .summary("Ask nocal's agent, run through your own Claude Code, Codex or Gemini CLI")
    .description("Ask nocal's agent a question. It runs through Claude Code, Codex or Gemini CLI on this computer, with your own login.")
    .argument("[question...]", "What to ask")
    .option("--agent <name>", "The CLI to run it: claude, codex or gemini (default: the first ready one, in that order)")
    .option("--model <name>", "The model the CLI uses, such as sonnet (default: the CLI's own)")
    .addOption(new Option("--continue", "Follow up your most recent conversation").conflicts("chat"))
    .option("--chat <conversation_id>", "Follow up this conversation (ids from `nocal chats list`)")
    .addOption(new Option("--agents", "List the CLIs: installed, logged in, ready, and their models").conflicts(["continue", "chat", "test"]))
    .addOption(new Option("--test", "Check that the CLI runs headless (one tiny prompt; never calls nocal)").conflicts(["continue", "chat"]))
    .addHelpText("after", ASK_HELP)
    .action(async (words: string[], flags: AskFlags) => {
      if (flags.agents) return listAgents(ctx, flags);
      refuseInRun(ctx.runtime.env);
      if (flags.test) return runTest(ctx, flags);
      const question = words.join(" ").trim();
      if (!question) throw usageError('Ask a question: nocal ask "<question>".');
      return ask(ctx, question, flags);
    });
};

function agentDeps(ctx: CommandContext) {
  return agentRuntime(ctx.runtime.agent);
}

async function runsDir(ctx: CommandContext): Promise<string> {
  // Not the companion's folder: its start-up sweep stops leftover runs there.
  const dir = join(configDir(ctx.runtime.env), "ask-runs");
  await ensurePrivateDir(dir);
  return dir;
}

async function listAgents(ctx: CommandContext, flags: AskFlags): Promise<void> {
  const deps = agentDeps(ctx);
  const ids = flags.agent ? [parseAgent(flags.agent)] : [...HARNESS_IDS];
  const found = await Promise.all(ids.map((id) => deps.checkHarness(id)));
  const items: AskAgentOutput[] = found.map((h) => ({
    agent: h.id,
    flag: AGENT_FLAGS[h.id],
    name: h.name,
    installed: h.path !== null,
    logged_in: h.loggedIn,
    ready: isReady(h),
    path: h.path,
    version: h.version,
    models: [...MODEL_ALIASES[h.id]],
    problems: h.problems.map((p) => ({ text: p.text, fix: p.fix })),
  }));
  ctx.output().result<AskAgentsOutput>({ items, next: null }, (out) =>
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

async function runTest(ctx: CommandContext, flags: AskFlags): Promise<void> {
  const deps = agentDeps(ctx);
  const model = parseModel(flags.model);
  const h = await pickHarness(flags.agent ? parseAgent(flags.agent) : null, deps.checkHarness);
  const launch = launchOf(h.id, await deps.locateHarness(h.id));
  if (ctx.output().mode === "human" && ctx.runtime.stderr.isTTY) ctx.output().note(`Testing ${h.name} with one tiny prompt...`);
  const result = await testHarness(h.id, model, launch, await runsDir(ctx), ctx.runtime.now, deps.onInterrupt);
  if (!result.ok) {
    const fix = result.error_code === "harness_not_logged_in" ? ` ${HARNESSES[h.id].loginFix}` : "";
    throw harnessError(result.error_code ?? "harness_failed", `${h.name} could not run headless: ${result.error ?? "no answer"}${fix}`, {
      agent: h.id,
      seconds: result.seconds,
    });
  }
  ctx.output().result(result, (r) => `${r.name} runs headless (${r.seconds} s). It answered: ${stripControl(r.answer ?? "")}`);
}

async function previousRun(ctx: CommandContext, flags: AskFlags): Promise<string | null> {
  if (flags.continue) {
    const last = await latestAsk(ctx.api());
    if (!last) throw usageError('No earlier ask to continue. Ask without --continue: nocal ask "<question>".');
    return last.id;
  }
  if (flags.chat !== undefined) {
    const id = parseRunId(flags.chat, "--chat");
    const runs = await conversationRuns(ctx.api(), id);
    // An older API can't list a conversation; send the id as is (the
    // conversation id is its first ask's run id) and let the API decide.
    if (runs === null) return id;
    const newest = runs[0];
    if (!newest) {
      throw new CliError(`No conversation has id ${id}. List them with \`nocal chats list\`.`, {
        code: "invalid_previous_run_id",
        exitCode: ExitCode.Api,
      });
    }
    return newest.id;
  }
  return null;
}

async function ask(ctx: CommandContext, question: string, flags: AskFlags): Promise<void> {
  const deps = agentDeps(ctx);
  const model = parseModel(flags.model);
  const wanted = flags.agent ? parseAgent(flags.agent) : null;
  const output = ctx.output();
  const human = output.mode === "human";
  const progress = human && Boolean(ctx.runtime.stderr.isTTY);

  // The CLI first: no run is made for a CLI that can't start.
  const h = await pickHarness(wanted, deps.checkHarness);
  const launch = launchOf(h.id, await deps.locateHarness(h.id));
  const previousRunId = await previousRun(ctx, flags);
  if (progress) {
    ctx.output().note(`Asking nocal through ${h.name}${model ? ` (${model})` : ""}${previousRunId ? ", following up" : ""}...`);
  }

  let printed = 0;
  const result = await runAsk(
    { question, harness: h.id, model, previousRunId },
    {
      api: ctx.api(),
      runApi: (token) =>
        runTokenClient({ baseUrl: ctx.endpoints().apiUrl, fetch: ctx.runtime.fetch, userAgent: userAgent(), timeoutMs: ctx.timeoutMs() }, token),
      launch,
      runsDir: await runsDir(ctx),
      onInterrupt: deps.onInterrupt,
      onText: (text) => {
        if (!human) return;
        ctx.runtime.stdout.write(`${printed++ > 0 ? "\n" : ""}${sanitizeBody(text).replace(/\n*$/, "\n")}`);
      },
      warn: (text) => ctx.output().note(`warning: ${text}`),
    },
  );
  if (human) {
    if (printed === 0) ctx.runtime.stdout.write("(no answer)\n");
    const id = stripControl(result.conversation_id);
    ctx.output().note(`\nConversation: ${id}\nFollow up: nocal ask --chat ${id} "<question>"`);
    return;
  }
  output.json(result);
}
