/**
 * Finds the coding-agent CLIs and checks that they are logged in, the same
 * way the nocal desktop app does.
 */
import { execFile } from "node:child_process";
import { accessSync, constants, statSync } from "node:fs";
import { homedir } from "node:os";
import { basename, delimiter, join } from "node:path";
import { parseCodexLoggedIn } from "./codex.js";
import { geminiLoggedIn } from "./gemini.js";
import { HARNESSES } from "./harness.js";
import { locateProgram, type Launch, type LocateOptions } from "./program.js";
import { HARNESS_IDS, HARNESS_NAMES, HARNESS_PROGRAMS, type HarnessId, type LocalHarness } from "./types.js";

/** How long one detection command (`--version`, `auth status`) may take. */
const CHECK_LIMIT_MS = 15_000;

/**
 * Folders CLIs usually install into. A LaunchAgent starts with a short PATH,
 * so these are searched after the login shell's PATH.
 */
export function extraDirs(home: string | null): string[] {
  const dirs = home
    ? [".local/bin", ".claude/local", ".npm-global/bin", ".bun/bin", ".volta/bin"].map((d) => join(home, d))
    : [];
  return [...dirs, "/opt/homebrew/bin", "/usr/local/bin"];
}

/** Runs a command to the end, or kills it after `limitMs`. Null when it could not run. */
export function output(
  program: string,
  args: string[],
  options: { pathEnv?: string; limitMs: number },
): Promise<{ ok: boolean; stdout: string; stderr: string } | null> {
  return new Promise((resolve) => {
    try {
      execFile(
        program,
        args,
        {
          timeout: options.limitMs,
          killSignal: "SIGKILL",
          maxBuffer: 1024 * 1024,
          env: options.pathEnv === undefined ? process.env : { ...process.env, PATH: options.pathEnv },
        },
        (error, stdout, stderr) => {
          if (error && (error as NodeJS.ErrnoException).code === "ENOENT") return resolve(null);
          if (error && error.killed) return resolve(null);
          resolve({ ok: !error, stdout: String(stdout), stderr: String(stderr) });
        },
      ).stdin?.end();
    } catch {
      resolve(null);
    }
  });
}

let loginPath: Promise<string> | null = null;

/** The login shell's PATH, read once. Empty when it cannot be read. */
export function loginShellPath(): Promise<string> {
  loginPath ??= (async () => {
    const shell = process.env.SHELL || "/bin/zsh";
    // A marker, so anything a profile prints before it is skipped.
    const out = await output(shell, ["-lc", "printf '__NOCAL_PATH__%s' \"$PATH\""], { limitMs: 5_000 });
    const text = out?.stdout ?? "";
    const at = text.indexOf("__NOCAL_PATH__");
    return at < 0 ? "" : text.slice(at + "__NOCAL_PATH__".length).trim();
  })();
  return loginPath;
}

/** Every folder searched for a CLI, in order, without repeats. */
export async function searchDirs(env: NodeJS.ProcessEnv = process.env): Promise<string[]> {
  const home = env.HOME || homedir() || null;
  const all = [...(await loginShellPath()).split(delimiter), ...(env.PATH ?? "").split(delimiter), ...extraDirs(home)];
  return [...new Set(all.filter((d) => d !== ""))];
}

function isExecutable(path: string): boolean {
  try {
    if (!statSync(path).isFile()) return false;
    accessSync(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/** The first executable file named `program` in `dirs`. */
export function whichIn(program: string, dirs: readonly string[]): string | null {
  for (const dir of dirs) {
    const path = join(dir, program);
    if (isExecutable(path)) return path;
  }
  return null;
}

/** `2.1.333 (Claude Code)` -> `2.1.333`. The first word that starts with a digit, after an optional `v`. */
export function parseVersion(out: string): string | null {
  const line = out.split("\n").find((l) => l.trim() !== "");
  if (!line) return null;
  for (const word of line.trim().split(/\s+/)) {
    const w = word.replace(/^v+/, "");
    if (/^\d/.test(w)) return w;
  }
  return null;
}

/** `claude auth status --json` -> its `loggedIn`. */
export function parseLoggedIn(out: string): boolean | null {
  try {
    const value = JSON.parse(out.trim()) as unknown;
    if (typeof value === "object" && value !== null && "loggedIn" in value) {
      const loggedIn = (value as { loggedIn: unknown }).loggedIn;
      return typeof loggedIn === "boolean" ? loggedIn : null;
    }
  } catch {
    // Not JSON: the check could not tell.
  }
  return null;
}

/** Where a CLI is looked for, and the PATH it runs with. Tests pass fake folders. */
export interface Locator {
  dirs(): Promise<string[]>;
  /** The user's home folder, for checks that read a CLI's settings. */
  home?: string | null;
  /** The env, for checks that read a CLI's auth vars. */
  env?: NodeJS.ProcessEnv;
  /** How to find a program on Windows (see program.ts). Defaults to this machine. */
  locate?: LocateOptions;
}

/**
 * This machine's way to find a program: its platform, PATHEXT, and the node
 * that runs an npm shim's JavaScript (this process's node, else node.exe on
 * PATH; a one-file nocal is not node).
 */
export function localLocateOptions(env: NodeJS.ProcessEnv = process.env): LocateOptions {
  const self = /^node(\.exe)?$/i.test(basename(process.execPath)) ? process.execPath : undefined;
  return { platform: process.platform, pathext: env.PATHEXT, ...(self ? { nodePath: self } : {}) };
}

export const defaultLocator: Locator = { dirs: () => searchDirs() };

/** Whether the CLI at `path` is logged in. Null when the check could not tell. */
async function checkLogin(
  id: HarnessId,
  launch: Launch,
  pathEnv: string,
  locator: Locator,
): Promise<boolean | null> {
  if (id === "claude_code") {
    const auth = await output(launch.program, [...launch.args, "auth", "status", "--json"], { pathEnv, limitMs: CHECK_LIMIT_MS });
    return auth ? parseLoggedIn(auth.stdout) : null;
  }
  if (id === "codex") {
    const status = await output(launch.program, [...launch.args, "login", "status"], { pathEnv, limitMs: CHECK_LIMIT_MS });
    return status ? parseCodexLoggedIn(status.ok, `${status.stdout}\n${status.stderr}`) : null;
  }
  // Gemini CLI has no status command; read its settings and env.
  const env = locator.env ?? process.env;
  return geminiLoggedIn(locator.home !== undefined ? locator.home : env.HOME || homedir() || null, env);
}

export async function checkHarness(id: HarnessId, locator: Locator = defaultLocator): Promise<LocalHarness> {
  const name = HARNESS_NAMES[id];
  const dirs = await locator.dirs();
  const located = locateProgram(HARNESS_PROGRAMS[id], dirs, locator.locate ?? localLocateOptions(locator.env));
  const found: LocalHarness = { id, name, path: located?.path ?? null, version: null, loggedIn: null, problems: [] };
  if (!located) {
    found.problems.push({ text: `${name} is not installed.`, fix: HARNESSES[id].installFix });
    return found;
  }
  if (!located.ok) {
    found.problems.push({ text: `${name} is installed, but nocal can't start it: ${located.why}`, fix: HARNESSES[id].installFix });
    return found;
  }
  const launch = located.launch;
  const pathEnv = dirs.join(delimiter);
  const [version, loggedIn] = await Promise.all([
    output(launch.program, [...launch.args, "--version"], { pathEnv, limitMs: CHECK_LIMIT_MS }),
    checkLogin(id, launch, pathEnv, locator),
  ]);
  found.version = version ? parseVersion(version.stdout) : null;
  found.loggedIn = loggedIn;
  if (found.loggedIn === false) found.problems.push({ text: `${name} is not logged in.`, fix: HARNESSES[id].loginFix });
  return found;
}

export function detect(locator: Locator = defaultLocator): Promise<LocalHarness[]> {
  return Promise.all(HARNESS_IDS.map((id) => checkHarness(id, locator)));
}

/**
 * The CLIs found in `dirs`, by file alone: no `--version` or login check, so
 * it is quick. `nocal setup` uses it to decide whether to offer the companion.
 */
export function installedHarnesses(dirs: readonly string[], options: LocateOptions = {}): HarnessId[] {
  return HARNESS_IDS.filter((id) => locateProgram(HARNESS_PROGRAMS[id], dirs, { nodePath: null, ...options }) !== null);
}
