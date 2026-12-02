/**
 * How to start a coding-agent CLI without a shell.
 *
 * On macOS and Linux the CLI is one executable file on PATH. On Windows it
 * is either a real `.exe` (the native Claude Code installer, say) or an npm
 * shim: `claude.cmd` and `claude.ps1`, small scripts that run
 * `node <package>\cli.js`. Running a `.cmd` needs cmd.exe, which reads its
 * arguments as shell text, so the run's prompts could break out. nocal never
 * runs a shim: it reads the shim to find the JavaScript file it launches,
 * then starts node with that file directly (shell: false).
 */
import { accessSync, constants, readFileSync, statSync } from "node:fs";
import { basename, dirname, isAbsolute, join, relative, resolve } from "node:path";

/** A program and the arguments that go before the CLI's own. */
export interface Launch {
  program: string;
  args: string[];
}

export type Located =
  /** Ready to start. `path` is the file found on PATH (the `.exe` or the shim). */
  | { ok: true; path: string; launch: Launch }
  /** Installed, but nocal can't start it without a shell. */
  | { ok: false; path: string; why: string };

export interface LocateOptions {
  /** Defaults to `process.platform`. */
  platform?: NodeJS.Platform;
  /** Windows: `PATHEXT`. Only its program kinds (`.EXE`, `.COM`) are run directly. */
  pathext?: string;
  /** The node that runs a shim's JavaScript when no `node.exe` sits next to the shim. */
  nodePath?: string | null;
}

function isFile(path: string): boolean {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

function isExecutable(path: string): boolean {
  if (!isFile(path)) return false;
  try {
    accessSync(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/** The file path a shim names, relative to its own folder: `node_modules\@x\y\cli.js`. */
const CMD_TARGET = /"%~?dp0%?\\([^"%*?<>|]+)"/g;
const PS1_TARGET = /"\$basedir\/([^"$`*?<>|]+)"/g;

/**
 * The file an npm shim (cmd-shim's `.cmd` or `.ps1`) launches, as a full
 * path inside the shim's folder. Null when the shim names none, or names a
 * file outside its folder or one that is not there.
 */
export function shimTarget(shimPath: string, text: string): string | null {
  const pattern = /\.ps1$/i.test(shimPath) ? PS1_TARGET : CMD_TARGET;
  const dir = dirname(shimPath);
  for (const match of text.matchAll(pattern)) {
    const rel = match[1]!.split(/[\\/]+/).filter(Boolean);
    // The node.exe the shim prefers is not the target.
    if (rel.length === 1 && /^node(\.exe)?$/i.test(rel[0]!)) continue;
    if (rel.some((part) => part === "..")) return null;
    const full = resolve(dir, ...rel);
    const inside = relative(dir, full);
    if (!inside || inside.startsWith("..") || isAbsolute(inside)) return null;
    return isFile(full) ? full : null;
  }
  return null;
}

/** node.exe next to the shim, else `nodePath` when it is a real node. */
function nodeFor(shimPath: string, nodePath: string | null | undefined): string | null {
  const beside = join(dirname(shimPath), "node.exe");
  if (isFile(beside)) return beside;
  // A one-file nocal is not node, so it can't run JavaScript.
  if (nodePath && /^node(\.exe)?$/i.test(basename(nodePath)) && isFile(nodePath)) return nodePath;
  return null;
}

/** How to start a shim's target without a shell, or why it can't be started. */
export function fromShim(shimPath: string, nodePath: string | null | undefined): Located {
  let text: string;
  try {
    text = readFileSync(shimPath, "utf8");
  } catch {
    return { ok: false, path: shimPath, why: `nocal could not read ${shimPath}.` };
  }
  const target = shimTarget(shimPath, text);
  if (!target) {
    return { ok: false, path: shimPath, why: `${shimPath} is not an npm shim nocal can read, and nocal never starts a CLI through a shell.` };
  }
  if (/\.exe$/i.test(target)) return { ok: true, path: shimPath, launch: { program: target, args: [] } };
  if (!/\.(c|m)?js$/i.test(target) && /\.[^\\/.]+$/.test(target)) {
    return { ok: false, path: shimPath, why: `${shimPath} starts ${target}, which nocal can't run without a shell.` };
  }
  const node = nodeFor(shimPath, nodePath);
  if (!node) return { ok: false, path: shimPath, why: `${shimPath} needs Node.js, and nocal found no node.exe to run it.` };
  return { ok: true, path: shimPath, launch: { program: node, args: [target] } };
}

/** PATHEXT's program kinds, in its order: `.EXE` and `.COM`. Never `.CMD`, `.BAT` or a script. */
function programExts(pathext: string | undefined): string[] {
  const exts = (pathext || ".COM;.EXE;.BAT;.CMD").split(";").map((e) => e.trim().toLowerCase());
  const programs = exts.filter((e) => e === ".exe" || e === ".com");
  return programs.length ? programs : [".exe"];
}

/** node.exe in `dirs`, for a shim with no node.exe beside it. */
export function nodeOnPath(dirs: readonly string[]): string | null {
  for (const dir of dirs) {
    const path = join(dir, "node.exe");
    if (isFile(path)) return path;
  }
  return null;
}

/**
 * Find `program` in `dirs` and say how to start it with no shell. On
 * Windows a real `.exe` anywhere on PATH wins over an npm shim, then a
 * `.cmd` shim, then a `.ps1` one. The extensionless file npm also writes (a
 * shell script for Git Bash) is never used there. Null when nothing is found.
 */
export function locateProgram(program: string, dirs: readonly string[], options: LocateOptions = {}): Located | null {
  const platform = options.platform ?? process.platform;
  if (platform !== "win32") {
    for (const dir of dirs) {
      const path = join(dir, program);
      if (isExecutable(path)) return { ok: true, path, launch: { program: path, args: [] } };
    }
    return null;
  }
  for (const ext of programExts(options.pathext)) {
    for (const dir of dirs) {
      const path = join(dir, `${program}${ext}`);
      if (isFile(path)) return { ok: true, path, launch: { program: path, args: [] } };
    }
  }
  const node = options.nodePath === undefined ? nodeOnPath(dirs) : options.nodePath;
  let unrunnable: Located | null = null;
  for (const ext of [".cmd", ".ps1"]) {
    for (const dir of dirs) {
      const path = join(dir, `${program}${ext}`);
      if (!isFile(path)) continue;
      const found = fromShim(path, node);
      if (found.ok) return found;
      unrunnable ??= found;
    }
  }
  return unrunnable;
}
