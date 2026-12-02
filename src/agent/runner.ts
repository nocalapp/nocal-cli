/**
 * Runs one local agent run: the CLI in an empty private folder, nocal's MCP
 * server as its only tool source, its stdout turned into `LocalAgentEvent`s.
 * It is the reference for the desktop app's Rust port (Claude Code only today).
 */
import { spawn } from "node:child_process";
import { execFile, execFileSync } from "node:child_process";
import { lstatSync, readdirSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { rm } from "node:fs/promises";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { HARNESSES } from "./harness.js";
import { ensurePrivateDir, ownPrivateDir, writePrivateText } from "../private-file.js";
import { CODE_BUDGET, CODE_FAILED, CODE_STOPPED, HARNESS_NAMES, errorCode, failed, type LocalAgentEvent, type StartRequest } from "./types.js";

/** How long a stopped group gets between SIGTERM and SIGKILL. */
export const KILL_GRACE_MS = 3_000;
/** How many stderr lines become the error when the CLI fails without a result. */
const STDERR_TAIL_LINES = 4;
const PID_FILE = "pid";

/** Where a run happens and with what. Tests point it at a fake CLI. */
export interface RunSetup {
  program: string;
  /** Arguments before the CLI's own: on Windows, the JavaScript file node runs for an npm shim (see program.ts). */
  args?: string[];
  pathEnv: string;
  /** The folder that holds one private folder per run. */
  baseDir: string;
  killGraceMs?: number;
}

/** A run id is used as a folder name, so it must be a plain token. */
export function safeRunId(id: string): boolean {
  return /^[A-Za-z0-9_-]{1,64}$/.test(id);
}

/** Last `n` non-empty lines. */
export function tail(lines: readonly string[], n: number): string {
  const kept = lines.filter((l) => l.trim() !== "");
  return kept.slice(Math.max(0, kept.length - n)).join("\n");
}

function signalGroup(pgid: number, signal: NodeJS.Signals): void {
  if (process.platform === "win32") {
    // Windows has no process groups: stop the process and its children.
    // execFile runs taskkill.exe itself, with no shell.
    try {
      execFile("taskkill", ["/PID", String(pgid), "/T", "/F"], { windowsHide: true }, () => undefined);
    } catch {
      // taskkill did not start.
    }
    return;
  }
  try {
    process.kill(-pgid, signal);
  } catch {
    // The group is already gone.
  }
}

/**
 * The child's environment: the user's, with nocal's PATH, without anything
 * that would confuse the CLI, and with the harness's own vars (`extra`).
 */
export function childEnv(pathEnv: string, env: NodeJS.ProcessEnv, extra: Record<string, string>): NodeJS.ProcessEnv {
  const next: NodeJS.ProcessEnv = { ...env, PATH: pathEnv };
  // Set when the companion was started from a Claude Code terminal. The CLI
  // would treat this run as nested inside that one.
  delete next.CLAUDECODE;
  delete next.CLAUDE_CODE_ENTRYPOINT;
  // The user's nocal login is not the run's business: it has its run token.
  delete next.NOCAL_TOKEN;
  // Marks the run as an AI agent's (see agent-run.ts), even when the
  // companion was started with NOCAL_AGENT=0. A nocal command the CLI runs
  // gets no update notice and may not run `nocal update` or `setup --yes`.
  // NOCAL_AGENT_RUN marks a nocal agent run only (people and other agents
  // never set it), so `nocal ask` inside a run can refuse to start a run
  // inside a run.
  return { ...next, ...extra, NOCAL_AGENT: "1", NOCAL_AGENT_RUN: "1" };
}

/**
 * Runs the CLI to the end. Calls `onEvent` for each event, ending with
 * exactly one `done`. Stops the process group when `signal` aborts or the
 * budget runs out. The run's folder is gone when this resolves.
 */
export async function runLocalAgent(
  req: StartRequest,
  setup: RunSetup,
  signal: AbortSignal,
  onEvent: (event: LocalAgentEvent) => void,
): Promise<void> {
  if (!safeRunId(req.runId)) {
    onEvent(failed("Bad run id.", CODE_FAILED));
    return;
  }
  const dir = join(setup.baseDir, req.runId);
  try {
    await runIn(req, setup, dir, signal, onEvent);
  } catch (error) {
    onEvent(failed(`Could not start ${HARNESS_NAMES[req.harness]}: ${(error as Error).message}`, CODE_FAILED));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

async function runIn(
  req: StartRequest,
  setup: RunSetup,
  dir: string,
  signal: AbortSignal,
  onEvent: (event: LocalAgentEvent) => void,
): Promise<void> {
  await ensurePrivateDir(setup.baseDir);
  await rm(dir, { recursive: true, force: true });
  await ensurePrivateDir(dir);
  const harness = HARNESSES[req.harness];
  await harness.writeFiles(req, dir);
  const parser = harness.parser(req);

  // Never through a shell: the prompts would be read as shell text.
  const child = spawn(setup.program, [...(setup.args ?? []), ...harness.args(req, dir)], {
    shell: false,
    // Windows: no console window for the CLI.
    windowsHide: true,
    cwd: dir,
    env: childEnv(setup.pathEnv, process.env, harness.env(req, dir)),
    stdio: ["pipe", "pipe", "pipe"],
    // Its own process group, so a stop reaches everything it starts. Not on
    // Windows, where detached would give it a console of its own;
    // `taskkill /T` reaches its children there.
    detached: process.platform !== "win32",
  });
  await new Promise<void>((resolve, reject) => {
    child.once("spawn", resolve);
    child.once("error", reject);
  });
  const pgid = child.pid!;
  // The CLI's process group, the program, and the nocal process that owns
  // the run (the start-up sweep keeps a run whose owner still runs).
  await writePrivateText(join(dir, PID_FILE), `${pgid}\n${setup.program}\n${process.pid}\n`);

  // The first message, then EOF, so the CLI answers once and exits.
  child.stdin.on("error", () => undefined);
  child.stdin.end(req.firstMessage);

  const stderrLines: string[] = [];
  const stderrReader = createInterface({ input: child.stderr });
  stderrReader.on("line", (line) => {
    stderrLines.push(line);
    if (stderrLines.length > 50) stderrLines.shift();
  });

  let done: LocalAgentEvent | null = null;
  const stdoutLines = createInterface({ input: child.stdout });
  const stdoutDone = new Promise<void>((resolve) => {
    stdoutLines.on("line", (line) => {
      for (const event of parser.line(line)) {
        // Held back: the stderr tail goes first.
        if (event.type === "done") done = event;
        else onEvent(event);
      }
    });
    stdoutLines.on("close", resolve);
  });

  const grace = setup.killGraceMs ?? KILL_GRACE_MS;
  let stopReason: "stopped" | "budget" | null = null;
  let killed = false;
  let exitCode: number | null = null;
  let hasExited = false;
  let finish: (code: number | null) => void = () => undefined;
  const exited = new Promise<number | null>((resolve) => {
    finish = resolve;
  });
  // Normally the run ends when the CLI exits and its output closes. A
  // program it started can keep the output open; once the CLI was killed,
  // its exit is enough, so the run slot is freed.
  child.once("close", (code) => finish(code));
  child.once("exit", (code) => {
    exitCode = code;
    hasExited = true;
    if (killed) finish(code);
  });
  const timers: NodeJS.Timeout[] = [];
  const stop = (reason: "stopped" | "budget") => {
    if (stopReason) return;
    stopReason = reason;
    signalGroup(pgid, "SIGTERM");
    timers.push(
      setTimeout(() => {
        killed = true;
        signalGroup(pgid, "SIGKILL");
        if (hasExited) finish(exitCode);
      }, grace),
    );
  };
  const onAbort = () => stop("stopped");
  if (signal.aborted) onAbort();
  else signal.addEventListener("abort", onAbort, { once: true });
  const budgetMs = Math.max(1, req.budgetSeconds) * 1000;
  timers.push(setTimeout(() => stop("budget"), budgetMs));
  // The hard deadline: the budget, the kill grace, and a little more. The
  // run ends then even if the CLI never reports its exit.
  timers.push(
    setTimeout(() => {
      stop("budget");
      finish(exitCode);
    }, budgetMs + grace + 1_000),
  );

  const code = await exited;
  for (const timer of timers) clearTimeout(timer);
  signal.removeEventListener("abort", onAbort);
  // Stop reading output a leftover program still holds open.
  if (child.stdout.readable || child.stderr.readable) {
    child.stdout.destroy();
    child.stderr.destroy();
    stdoutLines.close();
    stderrReader.close();
  }
  await stdoutDone;
  // Anything the CLI left running in its group goes too. Not on Windows:
  // the pid may already belong to another program there.
  if (process.platform !== "win32") signalGroup(pgid, "SIGTERM");

  const stderrTail = tail(stderrLines, STDERR_TAIL_LINES);
  if (stderrTail) onEvent({ type: "stderr", tail: stderrTail });
  const result = done as LocalAgentEvent | null;
  const name = HARNESS_NAMES[req.harness];
  let last: LocalAgentEvent;
  if (result?.type === "done" && result.ok) {
    // A result that arrived before the stop still counts.
    last = result;
  } else if (stopReason === "stopped") {
    last = failed("Stopped.", CODE_STOPPED);
  } else if (stopReason === "budget") {
    last = failed(`${name} ran past its ${req.budgetSeconds} s limit.`, CODE_BUDGET);
  } else if (result) {
    last = result;
  } else {
    const error = parser.lastError() || stderrTail || `${name} exited (code ${code ?? "none"}).`;
    last = failed(error, errorCode(error));
  }
  onEvent(last);
}

/** True while a process with this pid runs (EPERM: it runs as another user). */
export function processAlive(pid: number): boolean {
  if (pid === process.pid) return true;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

/** A run folder made in the last minute: its run may still be starting. */
function folderIsNew(dir: string): boolean {
  try {
    return Date.now() - lstatSync(dir).mtimeMs < 60_000;
  } catch {
    return false;
  }
}

/** A process's working folder, from `lsof`. Null when it cannot tell. */
function processCwd(pid: number): string | null {
  try {
    const out = execFileSync("lsof", ["-a", "-p", String(pid), "-d", "cwd", "-Fn"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    });
    const line = out.split("\n").find((l) => l.startsWith("n"));
    return line ? line.slice(1) : null;
  } catch {
    return null;
  }
}

/** lsof prints the resolved path (/private/var, not /var). */
function realDir(dir: string): string {
  try {
    return realpathSync(dir);
  } catch {
    return dir;
  }
}

/**
 * Stops runs an earlier companion left behind (it was killed), and deletes
 * their folders. With `keepLiveOwner` (the `nocal ask` folder), it skips a
 * run whose owning nocal process still runs, so a sweep never stops another
 * terminal's live run. The process check is POSIX only (`ps`, `lsof`, process
 * groups); on Windows it deletes the folders it can. A group is killed only while its leader still has the run's
 * folder in its command line or as its working folder, since pids get reused.
 *
 * It touches nothing unless `baseDir` is a real folder (not a symlink) that
 * this user owns with mode 0700, and it skips any entry that is not such a
 * folder. So another user cannot point the sweep at their own files.
 */
export function stopLeftoverRuns(baseDir: string, options: { keepLiveOwner?: boolean } = {}): number {
  if (!ownPrivateDir(baseDir)) return 0;
  let entries: string[];
  try {
    entries = readdirSync(baseDir);
  } catch {
    return 0;
  }
  let stopped = 0;
  for (const entry of entries) {
    const dir = join(baseDir, entry);
    let isOwnFolder = false;
    try {
      const info = lstatSync(dir);
      isOwnFolder =
        info.isDirectory() && !info.isSymbolicLink() && (typeof process.getuid !== "function" || info.uid === process.getuid());
    } catch {
      isOwnFolder = false;
    }
    if (!isOwnFolder) continue;
    let pid: number | null = null;
    let owner: number | null = null;
    try {
      const lines = readFileSync(join(dir, PID_FILE), "utf8").split("\n");
      const first = lines[0]?.trim() ?? "";
      const third = lines[2]?.trim() ?? "";
      pid = /^\d+$/.test(first) ? Number(first) : null;
      owner = /^\d+$/.test(third) ? Number(third) : null;
    } catch {
      pid = null;
    }
    // `nocal ask` runs from many terminals at once: keep a run whose owner
    // still runs, and a folder whose run has not written its pid file yet.
    if (options.keepLiveOwner && (owner === null ? !pid && folderIsNew(dir) : processAlive(owner))) continue;
    if (pid) {
      let command = "";
      try {
        command = execFileSync("ps", ["-o", "command=", "-p", String(pid)], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
      } catch {
        command = "";
      }
      if (command.includes(dir) || processCwd(pid) === realDir(dir)) {
        signalGroup(pid, "SIGKILL");
        stopped += 1;
      }
    }
    // rmSync removes symlinks inside the folder; it never follows them.
    try {
      rmSync(dir, { recursive: true, force: true });
    } catch {
      // A file is still in use (Windows); the next start tries again.
    }
  }
  return stopped;
}
