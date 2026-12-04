import { createHash } from "node:crypto";
import { appendFileSync, existsSync, lstatSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { createInterface } from "node:readline";
import type { Command } from "commander";
import { extraDirs, installedHarnesses } from "../agent/detect.js";
import { installedPort } from "../agent/service.js";
import { HARNESS_NAMES, type HarnessId } from "../agent/types.js";
import { agentRun } from "../agent-run.js";
import { agentRuntime, nodeHost, type CommandContext, type GlobalOptions, type Host } from "../context.js";
import type { Env } from "../config.js";
import { stripControl } from "../errors.js";
import { SKILL_FILES } from "../skill-files.js";
import { Pen } from "../style.js";
import { agentNotAllowed, dirOnPath, installMethod, npmGlobalBin, npmInstall } from "../update.js";
import { VERSION } from "../version.js";
import { completionScript, type Shell } from "./completion.js";
import { companionService, installCompanion, notAnswering, registeredService } from "./agent.js";
import { browserLogin, type LoginOutput } from "./login.js";
import type { CommandModule } from "./types.js";

/** `nocal setup --json` output. Public contract: add fields only. */
export interface SetupOutput {
  /** True when setup asked questions at a terminal. */
  asked: boolean;
  /** Commands to run instead, when setup could not ask. Empty otherwise. */
  run: string[];
  /** True when a login (or NOCAL_TOKEN) is in place at the end. */
  signed_in: boolean;
  /** The completion file this run wrote, or null. */
  completions: string | null;
  /** The skill folder this run installed, or null. */
  skill: string | null;
  /** True when this run installed nocal with npm (setup ran from npx). */
  installed: boolean;
  /** True when this run set up (or checked) the always-on agent companion, and it answered. */
  agent_companion: boolean;
}

/** The commands that end the setup. */
export const TRY_IT = ["nocal needs-you list", "nocal tasks list", "nocal notes list"];

const WITH_TOKEN = "nocal login --with-token < token.txt";

/** What setup needs from the outside world. Tests pass fakes. */
export interface SetupDeps {
  /** The browser login. Default: the one `nocal login` runs. */
  login: (ctx: CommandContext) => Promise<LoginOutput>;
  /** The coding-agent CLIs on PATH. Default: a quick file check (`installedHarnesses`). */
  harnesses: (env: Env, host: Host) => Promise<HarnessId[]>;
}

const AGENT_INSTALL = "nocal agent install";
const PAIR = "nocal agent pair";

/** The CLIs on PATH and in the usual install folders. */
async function harnessesOnPath(env: Env, host: Host): Promise<HarnessId[]> {
  const dirs = (env.PATH ?? "").split(host.platform === "win32" ? ";" : ":").filter(Boolean);
  return installedHarnesses([...dirs, ...extraDirs(host.home)], { platform: host.platform, pathext: env.PATHEXT });
}

/** "Claude Code", "Claude Code and Codex", "Claude Code, Codex and Gemini CLI". */
export function harnessNames(ids: readonly HarnessId[], joiner = "and"): string {
  const names = ids.map((id) => HARNESS_NAMES[id]);
  return names.length < 2 ? (names[0] ?? "") : `${names.slice(0, -1).join(", ")} ${joiner} ${names[names.length - 1]}`;
}

/** What setup does about the agent companion. */
interface CompanionPlan {
  /** Offer it: a CLI is on PATH, or `--agent`. */
  offer: boolean;
  /** It is registered to start at login already. */
  on: boolean;
  /** The CLIs found. */
  found: HarnessId[];
  /** The question's subject: the CLIs found, or all three. */
  names: string;
}

const NO_COMPANION: CompanionPlan = { offer: false, on: false, found: [], names: "" };

/** Said after the companion is set up when no coding-agent CLI was found. */
export const NO_HARNESS =
  "No Claude Code, Codex or Gemini CLI was found on this computer. Install Claude Code (https://claude.com/claude-code), then press Check again in nocal.";

async function companionPlan(ctx: CommandContext, host: Host, options: SetupOptions, fromNpx: boolean, deps: SetupDeps): Promise<CompanionPlan> {
  // An npx run can't install it: its cache can be deleted.
  if (options.agent === false || fromNpx) return NO_COMPANION;
  const agent = agentRuntime(ctx.runtime.agent);
  if (!companionService(ctx, agent, host)) return NO_COMPANION;
  const found = await deps.harnesses(ctx.runtime.env, host);
  if (found.length === 0 && options.agent !== true) return NO_COMPANION;
  const on = (await registeredService(ctx, agent, host)) !== null;
  return { offer: true, on, found, names: found.length ? harnessNames(found) : harnessNames(["claude_code", "codex", "gemini_cli"], "or") };
}

type Say = (kind: "ok" | "caution" | "note" | "fail", text: string) => void;

/**
 * `nocal agent install`, as setup runs it. A registered companion that
 * answers is kept; one that does not is registered and started again. It
 * does not open the browser: pairing is a separate step (`nocal agent pair`),
 * which only nocal in a browser needs. Returns true when the companion answered.
 */
async function setUpCompanion(program: Command, ctx: CommandContext, host: Host, plan: CompanionPlan, say: Say): Promise<boolean> {
  const agent = agentRuntime(ctx.runtime.agent);
  const service = companionService(ctx, agent, host)!;
  // Keep the port of a companion that is set up already (`install --port N`).
  const port = plan.on ? await installedPort(service.file) : undefined;
  let done;
  try {
    done = await installCompanion(ctx, { open: false, port: port === undefined ? undefined : String(port) }, host, service, program.opts<GlobalOptions>(), {
      reuse: true,
    });
  } catch (err) {
    say("fail", `Did not set up the agent companion: ${err instanceof Error ? stripControl(err.message) : String(err)}`);
    return false;
  }
  const out = done.output;
  if (done.warning) say("caution", done.warning);
  if (out.running) say("ok", "The nocal agent companion is on. It starts at login.");
  else say("caution", notAnswering(out));
  if (plan.found.length === 0) say("caution", NO_HARNESS);
  say("note", `To use it from nocal in a browser, run: ${PAIR}`);
  return out.running;
}

interface SetupOptions {
  yes?: boolean;
  completions: boolean;
  skill: boolean;
  /** `--agent` (true), `--no-agent` (false) or neither. */
  agent?: boolean;
}

/** The person at the terminal: questions go out, typed lines come back. */
export interface Ask {
  /** Ask one thing: a bold label, a dim hint, then `› `. Null when input ends (Ctrl-D). */
  ask(label: string, hint: string): Promise<string | null>;
  /** Show a line. */
  tell(text: string): void;
  close(): void;
}

/** Questions on stdout, answers from stdin, one line at a time. */
export function terminalAsk(stdin: NodeJS.ReadableStream, stdout: { write(s: string): unknown }, pen: Pen): Ask {
  const rl = createInterface({ input: stdin, terminal: false });
  const lines: string[] = [];
  const waiting: Array<(line: string | null) => void> = [];
  let ended = false;
  rl.on("line", (line) => {
    const next = waiting.shift();
    if (next) next(line);
    else lines.push(line);
  });
  rl.once("close", () => {
    ended = true;
    for (const next of waiting.splice(0)) next(null);
  });
  return {
    ask(label, hint) {
      stdout.write(`${label ? `\n${pen.bold(label)}\n` : ""}${hint ? `${pen.dim(hint)}\n` : ""}${pen.prompt()} `);
      if (lines.length) return Promise.resolve(lines.shift()!.trim());
      if (ended) {
        stdout.write("\n");
        return Promise.resolve(null);
      }
      return new Promise((resolve) => waiting.push((line) => resolve(line === null ? null : line.trim())));
    },
    tell(text) {
      stdout.write(`${text}\n`);
    },
    close() {
      rl.close();
    },
  };
}

/** Yes, skip (n or no), or ask again. Enter is `enter`. */
function answer(text: string, enter: "yes" | "skip"): "yes" | "skip" | "again" {
  if (text === "") return enter;
  if (/^(y|yes)$/i.test(text)) return "yes";
  if (/^(n|no)$/i.test(text)) return "skip";
  return "again";
}

/** Ask a yes-or-no question until it gets one. Enter skips, unless `enter` is "yes". Null when input ends. */
async function askYes(person: Ask, label: string, hint: string, enter: "yes" | "skip" = "skip"): Promise<boolean | null> {
  let line = await person.ask(label, hint);
  for (;;) {
    if (line === null) return null;
    const a = answer(line, enter);
    if (a !== "again") return a === "yes";
    line = await person.ask("", enter === "yes" ? "Press Enter for yes, or type n to skip." : "Type y, or press Enter to skip.");
  }
}

/** What an npm install from setup did. */
interface Installed {
  ok: boolean;
  /** Why it failed, for the person. */
  why?: string;
  /** When nocal is installed but not on PATH: the folder npm put it in. */
  missingBin?: string;
}

/**
 * Install this nocal version with npm, then check that `nocal` runs by name.
 * With `inherit`, npm prints to this terminal; without it (--yes), its output
 * stays off stdout.
 */
async function installWithNpm(host: Host, env: Env, inherit: boolean): Promise<Installed> {
  const command = npmInstall();
  const [file, ...args] = command.split(" ");
  const ran = await host.run(file!, args, { inherit });
  if (ran.code !== 0) {
    return {
      ok: false,
      why:
        ran.code === -1
          ? "npm did not run. Install Node.js and npm, then run the command below."
          : `npm stopped with exit ${ran.code}. If it said EACCES, npm's global folder needs other rights: see https://docs.npmjs.com/resolving-eacces-permissions-errors-when-installing-packages-globally`,
    };
  }
  // Under npx, PATH holds npx's own node_modules/.bin, where a `nocal`
  // always exists. So check for npm's global bin folder, not for a file.
  const asked = await host.run("npm", ["prefix", "-g"], { timeoutMs: 30_000 });
  const prefix = asked.code === 0 ? asked.stdout.trim().split(/\r?\n/).pop()?.trim() : undefined;
  if (!prefix) return { ok: true, missingBin: "npm's global bin folder (run: npm prefix -g)" };
  const bin = npmGlobalBin(prefix, host.platform);
  return dirOnPath(bin, env.PATH, host.platform) ? { ok: true } : { ok: true, missingBin: bin };
}

/** The lines that say nocal is installed but not on PATH, and how to fix it. */
function pathFix(bin: string, host: Host, plan: CompletionPlan | undefined): { text: string; command: string } {
  if (host.platform === "win32") {
    return {
      text: `npm installed nocal in ${bin}, but that folder is not on your Path, so \`nocal\` won't run by name. Add it in PowerShell with the line below, then open a new terminal. Or open Settings, search for "environment variables", choose "Edit environment variables for your account", select Path, choose Edit, then New, and paste ${bin}.`,
      command: `[Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path','User') + ';${bin.replace(/'/g, "''")}', 'User')`,
    };
  }
  const rc = plan?.rc?.file ?? join(host.home, ".profile");
  return {
    text: `npm installed nocal in ${bin}, but that folder is not on your PATH, so \`nocal\` won't run by name. Add this line to ${tilde(rc, host.home)}, then open a new terminal:`,
    command: `export PATH="${bin}:$PATH"`,
  };
}

/** May this run ask questions? Only with a person at a terminal: not with --json, in CI, through a pipe or in an agent. */
export function canAsk(ctx: CommandContext, json: boolean): boolean {
  const { runtime } = ctx;
  return (
    !json &&
    !runtime.env.CI &&
    !agentRun(runtime.env) &&
    Boolean((runtime.stdin as { isTTY?: boolean }).isTTY) &&
    Boolean(runtime.stdout.isTTY)
  );
}

/** Can a browser on this machine reach the CLI's login server? Not over SSH, and not on Linux with no display. */
export function browserLikely(env: Env, platform: string): boolean {
  if (env.SSH_CONNECTION || env.SSH_CLIENT || env.SSH_TTY) return false;
  if (platform === "linux" && !env.DISPLAY && !env.WAYLAND_DISPLAY) return false;
  return true;
}

// Shell completion: the standard per-user file for each shell, and the rc line when the shell needs one.

export interface CompletionPlan {
  shell: Shell;
  /** Where the script goes. */
  file: string;
  /** The rc file that must load it, and the line to add. Null when the shell loads it by itself (fish). */
  rc: { file: string; line: string; /** Text in the rc file that shows it loads the script already. */ marker: string } | null;
}

/**
 * The completion file's path as one word for the bash rc line. Inside
 * double quotes bash still expands `$`, backticks and `\\`, so a path with
 * any of those (or `"` or a control character) goes in single quotes, where
 * nothing is expanded.
 */
export function shellPath(file: string, home: string): string {
  if (/["$`\\\x00-\x1f\x7f]/.test(file)) return `'${file.replace(/'/g, "'\\''")}'`;
  return file.startsWith(`${home}/`) ? `"$HOME${file.slice(home.length)}"` : JSON.stringify(file);
}

export function completionPlan(env: Env, home: string, platform: string): CompletionPlan | undefined {
  if (platform === "win32") return undefined;
  const shell = basename(env.SHELL ?? "");
  if (shell === "zsh") {
    const file = join(home, ".zfunc", "_nocal");
    return {
      shell,
      file,
      rc: { file: join(env.ZDOTDIR || home, ".zshrc"), line: 'fpath+=("$HOME/.zfunc"); autoload -Uz compinit && compinit', marker: ".zfunc" },
    };
  }
  if (shell === "bash") {
    const data = env.XDG_DATA_HOME || join(home, ".local", "share");
    const file = join(data, "bash-completion", "completions", "nocal");
    const shown = shellPath(file, home);
    // Terminal on macOS opens login shells, which read ~/.bash_profile, not ~/.bashrc.
    const rcFile = join(home, platform === "darwin" ? ".bash_profile" : ".bashrc");
    return { shell, file, rc: { file: rcFile, line: `source ${shown}`, marker: "bash-completion/completions/nocal" } };
  }
  if (shell === "fish") {
    return { shell, file: join(env.XDG_CONFIG_HOME || join(home, ".config"), "fish", "completions", "nocal.fish"), rc: null };
  }
  return undefined;
}

function readText(file: string): string | undefined {
  try {
    return readFileSync(file, "utf8");
  } catch {
    return undefined;
  }
}

function writeText(file: string, text: string): void {
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, text);
}

/** The Claude Code skill folder: $CLAUDE_CONFIG_DIR/skills/nocal, else ~/.claude/skills/nocal. */
export function skillDir(env: Env, home: string): string {
  return join(env.CLAUDE_CONFIG_DIR || join(home, ".claude"), "skills", "nocal");
}

/**
 * The record setup writes beside the skill: a SHA-256 of each file it
 * installed, as `{"files":{"SKILL.md":"<hex>",...}}`. When a file no longer
 * matches its hash, the person edited the skill.
 */
export const SKILL_RECORD = ".nocal-skill.json";

type SkillState = "missing" | "current" | "old" | "modified" | "link" | "no-claude";

function sha256(text: string): string {
  return createHash("sha256").update(text).digest("hex");
}

/** The old record: one hash over every file's name and text. */
function joinedHash(dir: string): string {
  const hash = createHash("sha256");
  for (const name of Object.keys(SKILL_FILES).sort()) {
    hash.update(`${name}\0${readText(join(dir, name)) ?? ""}\0`);
  }
  return hash.digest("hex");
}

/** True when every file in the record still matches its recorded hash. */
function unedited(dir: string): boolean {
  let record: { files?: unknown; sha256?: unknown };
  try {
    record = JSON.parse(readText(join(dir, SKILL_RECORD)) ?? "") as typeof record;
  } catch {
    return false;
  }
  if (typeof record.sha256 === "string") return record.sha256 === joinedHash(dir);
  const files = record.files;
  if (!files || typeof files !== "object") return false;
  const entries = Object.entries(files as Record<string, unknown>);
  return (
    entries.length > 0 &&
    entries.every(([name, hash]) => {
      if (typeof hash !== "string" || name.includes("/") || name.includes("\\") || name.startsWith(".")) return false;
      const text = readText(join(dir, name));
      return text !== undefined && sha256(text) === hash;
    })
  );
}

/**
 * - missing: no skill folder.
 * - current: the files match this nocal's skill.
 * - old: every file setup recorded is still as setup wrote it. Safe to update,
 *   even when this nocal's skill has other files.
 * - modified: a file differs from what setup wrote (or setup never wrote
 *   them). Edits would be lost, so `--yes` leaves them.
 */
function skillState(dir: string): SkillState {
  if (!existsSync(dirname(dirname(dir)))) return "no-claude";
  try {
    if (lstatSync(dir).isSymbolicLink()) return "link";
  } catch {
    return "missing";
  }
  if (Object.entries(SKILL_FILES).every(([name, text]) => readText(join(dir, name)) === text)) return "current";
  return unedited(dir) ? "old" : "modified";
}

function installSkill(dir: string): void {
  const files: Record<string, string> = {};
  for (const [name, text] of Object.entries(SKILL_FILES)) {
    writeText(join(dir, name), text);
    files[name] = sha256(text);
  }
  writeText(join(dir, SKILL_RECORD), `${JSON.stringify({ files })}\n`);
}

/** A path with the home folder as `~`. */
function tilde(file: string, home: string): string {
  return file === home ? "~" : file.startsWith(`${home}/`) ? `~${file.slice(home.length)}` : file;
}

async function signedInAs(ctx: CommandContext): Promise<string | null | undefined> {
  // undefined: not signed in. null: signed in, account unknown. string: the email.
  try {
    if (ctx.envToken()) return null;
    const saved = await ctx.store().get(ctx.endpoints().apiUrl);
    if (!saved) return undefined;
    return saved.user?.login_email ? stripControl(saved.user.login_email) : null;
  } catch {
    return undefined;
  }
}

const NUMBERS = ["No questions", "One question", "Two questions", "Three questions", "Four questions", "Five questions"];

export function makeSetupCommand(partial: Partial<SetupDeps> = {}): CommandModule {
  const deps: SetupDeps = {
    login: partial.login ?? ((ctx: CommandContext) => browserLogin(ctx, true)),
    harnesses: partial.harnesses ?? harnessesOnPath,
  };
  return (program, ctx) => {
    program
      .command("setup")
      .description("Set up nocal: sign in, add tab completion and the Claude Code skill")
      .option("--yes", "Do every step without asking (never edits a shell rc file)")
      .option("--no-completions", "Skip tab completion")
      .option("--no-skill", "Skip the Claude Code skill")
      .option("--agent", "Always set up the agent companion for the nocal web app, even with --yes")
      .option("--no-agent", "Skip the agent companion")
      .addHelpText(
        "after",
        `
At a terminal, setup asks up to five questions. Each one says what Enter
does: it signs you in and turns on the agent companion, and skips the rest.
Each answer is saved at once.

  1. Sign in with your browser (nocal login).
  2. Write the tab completion file for your shell.
  3. Add the line that loads it to your shell's rc file (zsh and bash).
  4. Copy the nocal agent skill to ~/.claude/skills/nocal for Claude Code.
     If you edited the skill, setup says so: your edits will be replaced.
  5. When Claude Code, Codex or Gemini CLI is installed: let the nocal web
     app use it (nocal agent install). Enter means yes. With
     --agent this question comes right after sign-in.

When the companion is already set up, setup checks that it answers (and
starts it again if not). Setup does not pair a browser: run nocal agent
pair for that.

Without a terminal it asks nothing: it prints the commands to run instead.
--yes does every step without asking, but never edits an rc file: it
prints the line to add. It leaves a skill you edited, and with CI set it
does not sign in. It does not set up the agent companion, which listens
on 127.0.0.1, unless you also pass --agent. An AI agent may not run
setup --yes.`,
      )
      .action(async (options: SetupOptions) => {
        await runSetup(program, ctx, options, deps);
      });
  };
}

export const setupCommand = makeSetupCommand();

async function runSetup(program: Command, ctx: CommandContext, options: SetupOptions, deps: SetupDeps): Promise<void> {
  const login = deps.login;
  const { runtime } = ctx;
  const out = ctx.output();
  const json = out.mode === "json";
  const host: Host = runtime.host ?? nodeHost();
  const env = runtime.env;
  const browser = browserLikely(env, host.platform);
  const plan = options.completions ? completionPlan(env, host.home, host.platform) : undefined;
  const dir = skillDir(env, host.home);
  const result: SetupOutput = { asked: false, run: [], signed_in: false, completions: null, skill: null, installed: false, agent_companion: false };
  let who = await signedInAs(ctx);
  // From npx, nocal is not installed yet: the first step installs it.
  const fromNpx = installMethod(host) === "npx";
  // An AI agent never sets up the companion, so don't look.
  const companion = agentRun(env) ? NO_COMPANION : await companionPlan(ctx, host, options, fromNpx, deps);

  if (!options.yes && !canAsk(ctx, json)) {
    // No person to ask: say what to run instead.
    result.signed_in = who !== undefined;
    if (fromNpx) result.run.push(npmInstall());
    if (!result.signed_in) result.run.push(browser ? "nocal login" : WITH_TOKEN);
    if (options.completions || options.skill) result.run.push("nocal setup --yes");
    if (companion.offer && !companion.on) result.run.push(AGENT_INSTALL);
    out.result(result, (r) =>
      [
        "Setup asks questions, so it needs a terminal. Here, run these:",
        ...r.run.map((c) =>
          c === npmInstall()
            ? `  ${c}   # install nocal so you can run it by name`
            : c === "nocal login"
            ? "  nocal login              # sign in with your browser"
            : c === WITH_TOKEN
              ? `  ${WITH_TOKEN}   # sign in with a token, with no browser`
              : c === AGENT_INSTALL
                ? `  ${AGENT_INSTALL}      # let the nocal web app use ${companion.names} on this computer`
                : "  nocal setup --yes        # tab completion and the Claude Code skill, no questions",
        ),
      ].join("\n"),
    );
    return;
  }
  const marker = options.yes ? agentRun(env) : undefined;
  if (marker) throw agentNotAllowed("nocal setup --yes", marker);

  if (options.yes) {
    const notes: string[] = [];
    let wantCompletions = options.completions;
    let wantSkill = options.skill;
    if (fromNpx) {
      const done = await installWithNpm(host, env, false);
      result.installed = done.ok;
      if (!done.ok) {
        notes.push(`Did not install nocal. ${done.why} Install it with: ${npmInstall()}`);
        notes.push("Skipped tab completion and the Claude Code skill: they need nocal installed.");
        wantCompletions = false;
        wantSkill = false;
      } else if (done.missingBin) {
        const fix = pathFix(done.missingBin, host, plan);
        notes.push(`${fix.text} ${fix.command}`);
      }
    }
    if (who === undefined) {
      if (env.CI) {
        notes.push(`CI is set, so setup did not sign in. Sign in with a token: ${WITH_TOKEN}`);
      } else if (browser) {
        try {
          const done = await login(ctx);
          who = done.user?.login_email ?? null;
        } catch (err) {
          notes.push(`Not signed in: ${err instanceof Error ? err.message : String(err)}`);
        }
      } else {
        notes.push(`No browser here. Sign in with a token: ${WITH_TOKEN}`);
      }
    }
    // With --agent, the companion comes right after sign-in.
    if (companion.offer && options.agent) {
      result.agent_companion = await setUpCompanion(program, ctx, host, companion, (kind, text) => {
        if (kind !== "ok") notes.push(text);
      });
    }
    if (plan && wantCompletions) {
      writeText(plan.file, completionScript(plan.shell, program));
      result.completions = plan.file;
      if (plan.rc && !readText(plan.rc.file)?.includes(plan.rc.marker)) {
        notes.push(`To load tab completion, add this line to ${tilde(plan.rc.file, host.home)}: ${plan.rc.line}`);
      }
    }
    if (wantSkill) {
      const state = skillState(dir);
      if (state === "missing" || state === "old") {
        installSkill(dir);
        result.skill = dir;
      } else if (state === "modified") {
        notes.push(`${tilde(dir, host.home)} has your own edits. Left it as it is. Run nocal setup at a terminal to replace it.`);
      } else if (state === "link") {
        notes.push(`${tilde(dir, host.home)} is a link. Left it as it is.`);
      } else if (state === "no-claude") {
        notes.push("Claude Code is not set up here (no ~/.claude). Skipped the skill.");
      }
    }
    if (companion.offer && !options.agent && !companion.on) {
      notes.push(`To let the nocal web app use ${companion.names} on this computer, run: ${AGENT_INSTALL}`);
    }
    result.signed_in = who !== undefined;
    for (const note of notes) out.note(note);
    const pen = Pen.for(runtime.stdout, env);
    out.result(result, (r) =>
      [
        ...(r.installed ? [pen.ok(`Installed nocal ${VERSION} with npm.`)] : []),
        r.signed_in ? pen.ok("Signed in.") : pen.caution("Not signed in."),
        ...(r.completions ? [pen.ok(`Wrote ${tilde(r.completions, host.home)}.`)] : []),
        ...(r.skill ? [pen.ok(`Installed the nocal skill in ${tilde(r.skill, host.home)}.`)] : []),
        ...(r.agent_companion ? [pen.ok("The nocal agent companion is on. It starts at login.")] : []),
      ].join("\n"),
    );
    return;
  }

  // At a terminal: the questions.
  const pen = Pen.for(runtime.stdout, env);
  const person = terminalAsk(runtime.stdin, runtime.stdout, pen);
  try {
    await questions(program, ctx, {
      person,
      pen,
      host,
      plan,
      dir,
      browser,
      who,
      fromNpx,
      wantSkill: options.skill,
      wantCompletions: options.completions,
      login,
      companion,
      agentFirst: options.agent === true,
    });
  } finally {
    person.close();
  }
}

async function questions(
  program: Command,
  ctx: CommandContext,
  s: {
    person: Ask;
    pen: Pen;
    host: Host;
    plan: CompletionPlan | undefined;
    dir: string;
    browser: boolean;
    who: string | null | undefined;
    fromNpx: boolean;
    wantSkill: boolean;
    wantCompletions: boolean;
    login: SetupDeps["login"];
    companion: CompanionPlan;
    /** `--agent`: ask about the companion right after sign-in. */
    agentFirst: boolean;
  },
): Promise<void> {
  const { person, pen, host, dir } = s;
  let plan = s.plan;
  const home = host.home;
  const script = plan ? completionScript(plan.shell, program) : "";
  const completionCurrent = plan ? readText(plan.file) === script : true;
  const state = s.wantSkill ? skillState(dir) : "current";
  const rcNeeded = Boolean(plan?.rc && !readText(plan.rc.file)?.includes(plan.rc.marker));
  const skillAsked = state === "missing" || state === "old" || state === "modified";
  const count =
    (s.fromNpx ? 1 : 0) +
    (s.who === undefined && s.browser ? 1 : 0) +
    (plan && !completionCurrent ? 1 : 0) +
    (rcNeeded ? 1 : 0) +
    (skillAsked ? 1 : 0) +
    (s.companion.offer && !s.companion.on ? 1 : 0);
  // Some questions depend on an earlier answer: the rc line comes only once
  // the completion file is written, and a skipped npx install skips the rest.
  const afterInstall = Boolean(plan && !completionCurrent) || rcNeeded || skillAsked;
  const maybe = (rcNeeded && plan !== undefined && !existsSync(plan.file)) || (s.fromNpx && afterInstall);
  const asks = maybe && count > 1 ? `Up to ${(NUMBERS[count] ?? "").toLowerCase()}` : NUMBERS[count];
  person.tell(pen.title("Set up nocal", count ? `${asks}. Each one says what Enter does.` : "Nothing to ask: you are set up."));
  let more = true;
  let installed = !s.fromNpx;
  let wantSkill = s.wantSkill;

  // 4. The agent companion, for the nocal web app.
  const say: Say = (kind, text) => person.tell(pen[kind](text));
  const companionStep = async (): Promise<void> => {
    if (!more || !s.companion.offer) return;
    if (s.companion.on) {
      // Set up already: check that it answers.
      await setUpCompanion(program, ctx, host, s.companion, say);
      return;
    }
    const yes = await askYes(
      person,
      `Let the nocal web app use ${s.companion.names} on this computer?`,
      "Starts the nocal agent companion at login (127.0.0.1 only). Press Enter for yes, or type n to skip.",
      "yes",
    );
    if (yes === null) more = false;
    else if (yes) await setUpCompanion(program, ctx, host, s.companion, say);
    else person.tell(pen.note(`Set it up later with: ${AGENT_INSTALL}`));
  };

  // 0. Install, when setup runs from npx.
  if (s.fromNpx) {
    const command = npmInstall();
    const yes = await askYes(person, "Install nocal so you can run it by name?", `Runs ${command}. Press Enter to install, or type n to skip.`, "yes");
    if (yes === null) more = false;
    else if (yes) {
      const done = await installWithNpm(host, ctx.runtime.env, true);
      if (done.ok) {
        installed = true;
        person.tell(pen.ok(`Installed nocal ${VERSION}.`));
        if (done.missingBin) {
          const fix = pathFix(done.missingBin, host, plan);
          person.tell(pen.caution(fix.text));
          person.tell(pen.cmd(fix.command));
        }
      } else {
        person.tell(pen.fail(`Did not install nocal. ${done.why ?? ""}`.trim()));
      }
    }
    if (!installed) {
      person.tell(pen.note("Install it later with:"));
      person.tell(pen.cmd(command));
      if (plan || wantSkill) person.tell(pen.note("Skipping tab completion and the Claude Code skill: they need nocal installed."));
      plan = undefined;
      wantSkill = false;
    }
  }

  // 1. Sign in.
  if (s.who !== undefined) {
    person.tell(pen.ok(s.who ? `You are signed in as ${s.who}.` : "You are signed in."));
  } else if (!s.browser) {
    person.tell(pen.caution("No browser here, so sign in with a token:"));
    person.tell(pen.cmd(WITH_TOKEN));
  } else {
    const yes = await askYes(
      person,
      "Sign in",
      "Opens nocal in your browser. Press Enter to sign in, or type n to skip.",
      "yes",
    );
    if (yes === null) more = false;
    else if (!yes) person.tell(pen.note("Sign in later with: nocal login"));
    else if (yes) {
      try {
        const done = await s.login(ctx);
        const email = done.user?.login_email;
        person.tell(pen.ok(email ? `Signed in as ${stripControl(email)}.` : "Signed in."));
      } catch (err) {
        person.tell(pen.fail(err instanceof Error ? stripControl(err.message) : String(err)));
        person.tell(pen.note("Sign in later with: nocal login"));
      }
    }
  }

  if (s.agentFirst) await companionStep();

  // 2. Tab completion.
  if (more && plan) {
    if (completionCurrent) {
      person.tell(pen.ok(`Tab completion for ${plan.shell} is up to date.`));
    } else {
      const yes = await askYes(person, "Tab completion", `Writes the ${plan.shell} completion to ${tilde(plan.file, home)}. Type y to add it.`);
      if (yes === null) more = false;
      else if (yes) {
        try {
          writeText(plan.file, script);
          person.tell(pen.ok(`Wrote ${tilde(plan.file, home)}.`));
        } catch (err) {
          person.tell(pen.fail(`Can't write ${tilde(plan.file, home)}: ${err instanceof Error ? err.message : String(err)}`));
        }
      }
    }
    const rc = plan.rc;
    if (more && rc && existsSync(plan.file) && !readText(rc.file)?.includes(rc.marker)) {
      person.tell(`\n${pen.bold(`Add this line to ${tilde(rc.file, home)}?`)}\n${pen.cmd(rc.line)}`);
      const yes = await askYes(person, "", "It loads tab completion in new terminals. Type y to add it.");
      if (yes === null) more = false;
      else if (yes) {
        try {
          const old = readText(rc.file) ?? "";
          appendFileSync(rc.file, `${old && !old.endsWith("\n") ? "\n" : ""}\n# nocal tab completion\n${rc.line}\n`);
          person.tell(pen.ok(`Added it to ${tilde(rc.file, home)}. Open a new terminal to use it.`));
        } catch (err) {
          person.tell(pen.fail(`Can't change ${tilde(rc.file, home)}: ${err instanceof Error ? err.message : String(err)}`));
        }
      } else {
        person.tell(pen.note(`Add it yourself to load tab completion.`));
      }
    }
  } else if (more && s.wantCompletions && installed) {
    person.tell(pen.note("Tab completion works in bash, zsh and fish. Run: nocal completion --help"));
  }

  // 3. The Claude Code skill.
  if (more && wantSkill) {
    const shown = tilde(dir, home);
    if (state === "current") person.tell(pen.ok(`The nocal skill for Claude Code is up to date.`));
    else if (state === "link") person.tell(pen.ok(`${shown} is a link to ${safeReal(dir)}. Left it as it is.`));
    else if (state === "no-claude") person.tell(pen.note("Claude Code is not set up here, so the skill is skipped."));
    else {
      const yes = await askYes(
        person,
        "Claude Code skill",
        state === "modified"
          ? `${shown} has your own edits. A new nocal skill is ready, and your edits will be replaced. Type y to replace it.`
          : `Teaches Claude Code to use nocal. ${state === "old" ? "Updates" : "Copies"} it to ${shown}. Type y to add it.`,
      );
      if (yes === null) more = false;
      else if (yes) {
        try {
          installSkill(dir);
          person.tell(pen.ok(`Installed the nocal skill in ${shown}.`));
        } catch (err) {
          person.tell(pen.fail(`Can't write ${shown}: ${err instanceof Error ? err.message : String(err)}`));
        }
      }
    }
    if (more) person.tell(pen.note("Skills for Codex and Gemini CLI come later."));
  }

  if (!s.agentFirst) await companionStep();

  person.tell(`\n${pen.bold("Try it")}`);
  for (const command of TRY_IT) person.tell(pen.cmd(installed ? command : command.replace(/^nocal /, "npx @nocal/cli ")));
}

function safeReal(file: string): string {
  try {
    return realpathSync(file);
  } catch {
    return file;
  }
}
