/**
 * `nocal update` helpers and the update notice.
 *
 * The nocal site serves the builds at `/cli/nocal-<os>-<arch>`
 * (`nocal-windows-x64.exe` for Windows), the newest version at
 * `/cli/version` (plain text), and the checksums at `/cli/SHA256SUMS`. The
 * site redirects each file to the newest GitHub release. From 0.2.3 each
 * build also comes gzip-compressed, at the same name plus `.gz`, and
 * SHA256SUMS lists both.
 */
import { createHash } from "node:crypto";
import { chmodSync, constants, accessSync, lstatSync, mkdirSync, readFileSync, realpathSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { delimiter, dirname, join, resolve } from "node:path";
import { gunzipSync } from "node:zlib";
import { agentRun } from "./agent-run.js";
import { configDir, normalizeBaseUrl, type Env } from "./config.js";
import type { Host, Runtime } from "./context.js";
import { CliError, ExitCode, networkError } from "./errors.js";
import { Pen } from "./style.js";
import { VERSION } from "./version.js";

export const DEFAULT_UPDATE_SITE = "https://nocal.app";

/** The command that updates an npm install. */
export const NPM_UPDATE = "npm install -g @nocal/cli@latest";

/** The command that runs the newest nocal from npx's cache. */
export const NPX_LATEST = "npx @nocal/cli@latest";

/** The command that installs this nocal version for good, from npm. */
export function npmInstall(version: string = VERSION): string {
  return `npm install -g @nocal/cli@${version}`;
}

/** How often the notice asks the site: every 4 hours, in seconds. */
export const CHECK_EVERY = 4 * 60 * 60;
/** The longest the notice's request may take. */
export const CHECK_TIMEOUT_MS = 2_000;
/** The longest a command waits for that request after it is done. */
export const NOTICE_WAIT_MS = 300;

/** How this nocal was installed. */
export type InstallMethod = "binary" | "npm" | "npx" | "source";

/** The site that serves the builds: `NOCAL_UPDATE_SITE`, else https://nocal.app. */
export function updateSite(env: Env): string {
  const value = env.NOCAL_UPDATE_SITE;
  return value ? normalizeBaseUrl(value, "NOCAL_UPDATE_SITE") : DEFAULT_UPDATE_SITE;
}

/** The headers on every request to the site: only the nocal version. */
export function siteHeaders(): Record<string, string> {
  return { "x-nocal-cli": VERSION, "user-agent": `nocal-cli/${VERSION}` };
}

/** The build for a machine, like `nocal-macos-arm64`, or undefined when there is none. */
export function buildName(platform: string, arch: string): string | undefined {
  const os = platform === "darwin" ? "macos" : platform === "linux" ? "linux" : platform === "win32" ? "windows" : undefined;
  const cpu = arch === "arm64" ? "arm64" : arch === "x64" ? "x64" : undefined;
  if (!os || !cpu) return undefined;
  if (os === "windows") return cpu === "x64" ? "nocal-windows-x64.exe" : undefined;
  return `nocal-${os}-${cpu}`;
}

/** True when the bytes start like a program for macOS, Linux or Windows, not like a web page. */
export function isProgram(bytes: Uint8Array): boolean {
  const starts = [
    [0x7f, 0x45, 0x4c, 0x46], // ELF
    [0xcf, 0xfa, 0xed, 0xfe], // Mach-O 64-bit
    [0xca, 0xfe, 0xba, 0xbe], // Mach-O universal
    [0x4d, 0x5a], // MZ (Windows)
  ];
  return bytes.length > 1000 && starts.some((start) => start.every((b, i) => bytes[i] === b));
}

/** The SHA-256 (lowercase hex) that a SHA256SUMS file gives for `name`. */
export function sumFor(sums: string, name: string): string | undefined {
  for (const line of sums.split(/\r?\n/)) {
    const match = /^([0-9a-fA-F]{64})\s+\*?(.+)$/.exec(line.trim());
    if (match && match[2]!.trim() === name) return match[1]!.toLowerCase();
  }
  return undefined;
}

export function sha256Hex(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex");
}

/** The most a gzip-compressed build may unpack to: well above a real build. */
export const MAX_BUILD_BYTES = 512 * 1024 * 1024;

/** The bytes inside a gzip file, or undefined when they are not gzip or unpack too large. */
export function gunzipBuild(bytes: Uint8Array): Uint8Array | undefined {
  try {
    return new Uint8Array(gunzipSync(bytes, { maxOutputLength: MAX_BUILD_BYTES }));
  } catch {
    return undefined;
  }
}

/** A version as the site sends it: short, one word, no markup. */
export function plausible(version: string): boolean {
  return /^v?\d+\.\d+\.\d+[0-9A-Za-z.+-]*$/.test(version) && version.length <= 40;
}

/**
 * Is version `a` newer than `b`? Parts compare as numbers (0.10.0 > 0.9.0).
 * A pre-release (`1.0.0-beta.1`) is older than its release (`1.0.0`).
 */
export function newer(a: string, b: string): boolean {
  const split = (v: string) => {
    const [main = "", pre] = v.trim().replace(/^v/, "").split(/-(.*)/s, 2);
    return { nums: main.split("+")[0]!.split(".").map((p) => Number(p) || 0), pre };
  };
  const x = split(a);
  const y = split(b);
  for (let i = 0; i < Math.max(x.nums.length, y.nums.length); i++) {
    const d = (x.nums[i] ?? 0) - (y.nums[i] ?? 0);
    if (d !== 0) return d > 0;
  }
  if (x.pre === y.pre) return false;
  if (x.pre === undefined) return true;
  if (y.pre === undefined) return false;
  return x.pre.localeCompare(y.pre, "en", { numeric: true }) > 0;
}

/**
 * The version in `nocal --version` output. nocal prints the bare version
 * (`0.1.0`), and that output is part of the contract. `nocal 0.1.0` counts
 * too, so a build that adds the name still passes the update check.
 */
export function parseVersionOutput(text: string): string | undefined {
  const match = /^(?:nocal\s+)?v?(\d+\.\d+\.\d+[0-9A-Za-z.+-]*)$/.exec(text.trim());
  return match?.[1];
}

/**
 * The one-off run folders, where a package runs without an install:
 *
 * - npx: `<npm cache>/_npx/<hex hash>/node_modules/` (`~/.npm` on macOS and
 *   Linux, `%LocalAppData%\\npm-cache` on Windows, or `npm_config_cache`).
 * - pnpm dlx: `<pnpm cache>/dlx/<hash>/<folder>/node_modules/`.
 * - yarn dlx: `<temp>/xfs-<id>/dlx-<pid>/node_modules/`.
 * - bunx: `<temp>/bunx-<uid>-<package>/node_modules/` (a scoped package
 *   name adds one folder).
 */
const ONE_OFF_RUNS = [
  /[\\/]_npx[\\/][0-9a-f]+[\\/]node_modules[\\/]@nocal[\\/]cli[\\/]/i,
  /[\\/]dlx[\\/][^\\/]+[\\/][^\\/]+[\\/]node_modules[\\/]@nocal[\\/]cli[\\/]/,
  /[\\/]dlx-\d+[\\/]node_modules[\\/]@nocal[\\/]cli[\\/]/,
  /[\\/]bunx-[^\\/]+(?:[\\/][^\\/]+)?[\\/]node_modules[\\/]@nocal[\\/]cli[\\/]/,
];

/** True when this nocal runs from npx (or pnpm dlx, yarn dlx or bunx), not an install. */
export function npxRun(scriptPath: string): boolean {
  return ONE_OFF_RUNS.some((pattern) => pattern.test(scriptPath));
}

/** A folder for comparing PATH entries: absolute, no trailing separator, any case on Windows and macOS. */
function sameDir(dir: string, platform: string): string {
  const windows = platform === "win32";
  let clean = dir.trim().replace(/^"(.*)"$/, "$1");
  clean = windows ? clean.replace(/\//g, "\\") : resolve(clean);
  clean = clean.replace(/[\\/]+$/, "") || clean;
  return windows || platform === "darwin" ? clean.toLowerCase() : clean;
}

/** True when `dir` is one of the PATH entries. */
export function dirOnPath(dir: string, pathEnv: string | undefined, platform: string = process.platform): boolean {
  const want = sameDir(dir, platform);
  return (pathEnv ?? "")
    .split(platform === "win32" ? ";" : ":")
    .some((entry) => entry.trim() !== "" && sameDir(entry, platform) === want);
}

/** The folder npm puts global commands in: the prefix itself on Windows, `<prefix>/bin` elsewhere. */
export function npmGlobalBin(prefix: string, platform: string): string {
  return platform === "win32" ? prefix : join(prefix, "bin");
}

/** How this nocal was installed: from npm, run by npx, as one binary, or from a source checkout. */
export function installMethod(host: Pick<Host, "execPath" | "scriptPath">): InstallMethod {
  if (npxRun(host.scriptPath)) return "npx";
  if (/[\\/]node_modules[\\/]@nocal[\\/]cli[\\/]/.test(host.scriptPath)) return "npm";
  // The last part of the path, with / or \ (a Windows path) as the separator.
  if (/^nocal/i.test(host.execPath.split(/[\\/]/).pop() ?? "")) return "binary";
  return "source";
}

/** The file the person ran: `argv0` as a path, or found on PATH when it is a bare name. */
export function invokedFile(argv0: string, pathEnv: string | undefined, platform: string = process.platform): string | undefined {
  if (!argv0) return undefined;
  if (/[\\/]/.test(argv0)) return argv0;
  const names = platform === "win32" && !/\.exe$/i.test(argv0) ? [`${argv0}.exe`, argv0] : [argv0];
  for (const dir of (pathEnv ?? "").split(platform === "win32" ? ";" : delimiter)) {
    if (!dir) continue;
    for (const name of names) {
      const file = join(dir, name);
      try {
        if (statSync(file).isFile()) return file;
      } catch {
        // Not here.
      }
    }
  }
  return undefined;
}

/**
 * The file the person ran, to check for a link. A `bun --compile` binary may
 * report `bun` as argv0, so trust argv0 only when its name starts with
 * "nocal"; otherwise use the running program's own path.
 */
export function ranFile(host: Pick<Host, "argv0" | "execPath" | "platform">, pathEnv: string | undefined): string | undefined {
  const name = host.argv0.split(/[\\/]/).pop() ?? "";
  if (!/^nocal/i.test(name)) return host.execPath;
  return invokedFile(host.argv0, pathEnv, host.platform);
}

/** Why this file can't be replaced, or undefined when it can. */
export function refusal(file: string): string | undefined {
  let stat;
  try {
    stat = lstatSync(file);
  } catch {
    return `Can't find this nocal's own file (${file}).`;
  }
  if (stat.isSymbolicLink()) {
    let target = file;
    try {
      target = realpathSync(file);
    } catch {
      // Keep the link's own path.
    }
    return `This nocal (${file}) is a link to ${target}. Update it there instead.`;
  }
  try {
    accessSync(file, constants.W_OK);
    accessSync(dirname(file), constants.W_OK);
  } catch {
    return `Can't update: ${file} can't be written. Check who owns it, or install nocal again.`;
  }
  return undefined;
}

/**
 * Put new bytes in place of a file: write them beside it as `nocal.new`
 * (`nocal.new.exe` on Windows), make it runnable, let `check` try it, then
 * rename it over the old file. When the check fails, the old file stays and
 * the new one is removed. Windows can't replace a running program but can
 * rename it, so the old one moves to `nocal.exe.old` first; the next update
 * removes that. `beforeSwap` runs just before (on Windows: to stop the agent
 * companion, which may still run from `nocal.exe.old`).
 */
export async function replaceFile(
  file: string,
  bytes: Uint8Array,
  platform: string,
  check: (newFile: string) => Promise<void>,
  beforeSwap?: () => Promise<void>,
): Promise<void> {
  const windows = platform === "win32";
  const beside = windows ? file.replace(/(\.exe)?$/i, ".new.exe") : `${file}.new`;
  const old = `${file}.old`;
  const cant = (cause: unknown) =>
    updateFailed(`Can't update: the folder ${dirname(file)} can't be written. Check who owns it, or install nocal again.`, cause);
  try {
    // A stale file from a failed run may be there; then create it new, so a link
    // planted at that name can't redirect the write.
    rmSync(beside, { force: true });
    writeFileSync(beside, bytes, { mode: 0o755, flag: "wx" });
    chmodSync(beside, 0o755);
  } catch (err) {
    rmSync(beside, { force: true });
    throw cant(err);
  }
  try {
    await check(beside);
  } catch (err) {
    rmSync(beside, { force: true });
    throw err;
  }
  if (beforeSwap) await beforeSwap();
  try {
    if (windows) {
      rmSync(old, { force: true });
      renameSync(file, old);
      try {
        renameSync(beside, file);
      } catch (err) {
        try {
          renameSync(old, file);
        } catch {
          rmSync(beside, { force: true });
          throw updateFailed(
            `Can't update, and can't put the old nocal back. It is now ${old}. Rename it to ${file} to use it again.`,
            err,
          );
        }
        throw err;
      }
    } else {
      renameSync(beside, file);
    }
  } catch (err) {
    rmSync(beside, { force: true });
    if (err instanceof CliError) throw err;
    throw cant(err);
  }
}

export function updateFailed(message: string, cause?: unknown): CliError {
  return new CliError(message, { code: "update_failed", exitCode: ExitCode.Error, cause });
}

export function agentNotAllowed(command: string, marker: string): CliError {
  return new CliError(
    `An AI agent may not run \`${command}\` (${marker} is set). The user runs it in a terminal.`,
    {
      code: "agent_not_allowed",
      exitCode: ExitCode.Usage,
    },
  );
}

/** The hosts an update may come from, after redirects: the site, and GitHub's release downloads. */
export const DOWNLOAD_HOSTS = ["nocal.app", "github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];

const LOOPBACK = new Set(["127.0.0.1", "localhost", "[::1]"]);

/** True when a reply from this URL may be used: https on a known host, or http on loopback (tests). */
export function allowedDownload(url: string, site: string): boolean {
  let at: URL;
  try {
    at = new URL(url);
  } catch {
    return false;
  }
  if (at.protocol === "http:") return LOOPBACK.has(at.hostname);
  if (at.protocol !== "https:") return false;
  let siteHost: string | undefined;
  try {
    siteHost = new URL(site).hostname;
  } catch {
    siteHost = undefined;
  }
  return at.hostname === siteHost || DOWNLOAD_HOSTS.includes(at.hostname);
}

/**
 * GET a file from the site. Throws `network_error` when the site can't be
 * reached, and `update_failed` when a redirect ends on a host that is not
 * allowed (see `allowedDownload`).
 */
export async function getFromSite(fetchFn: typeof fetch, url: string, timeoutMs: number, signal?: AbortSignal): Promise<Response> {
  const timeout = AbortSignal.timeout(timeoutMs);
  let reply: Response;
  try {
    reply = await fetchFn(url, { headers: siteHeaders(), redirect: "follow", signal: signal ? AbortSignal.any([signal, timeout]) : timeout });
  } catch (err) {
    throw networkError(url, err);
  }
  // A mocked reply may have no url; then it is the URL asked for.
  const landed = reply.url || url;
  if (!allowedDownload(landed, new URL(url).origin)) {
    throw updateFailed(`${url} sent nocal to ${landed}, which is not a nocal download host. Nothing was changed.`);
  }
  return reply;
}

/** The newest version the site names, or undefined when its answer is not a version. */
export async function fetchNewest(fetchFn: typeof fetch, site: string, timeoutMs: number, signal?: AbortSignal): Promise<string | undefined> {
  const reply = await getFromSite(fetchFn, `${site}/cli/version`, timeoutMs, signal);
  if (!reply.ok) return undefined;
  const text = (await reply.text()).trim();
  return plausible(text) ? text.replace(/^v/, "") : undefined;
}

// The cache of the last check: update-check.json in the config directory.

/** What the last check found. */
export interface Check {
  /** When the site was last asked, in seconds since 1970. */
  checked: number;
  /** The newest version it named, or "" when it named none. */
  newest: string;
}

export function checkPath(env: Env): string {
  return join(configDir(env), "update-check.json");
}

export function loadCheck(file: string): Check {
  try {
    const data = JSON.parse(readFileSync(file, "utf8")) as Partial<Check>;
    return {
      checked: typeof data.checked === "number" ? data.checked : 0,
      newest: typeof data.newest === "string" && plausible(data.newest) ? data.newest : "",
    };
  } catch {
    return { checked: 0, newest: "" };
  }
}

export function saveCheck(file: string, check: Check): void {
  try {
    mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
    writeFileSync(file, `${JSON.stringify(check)}\n`);
  } catch {
    // The notice must never fail a command.
  }
}

/** Is it time to ask the site again? Every 4 hours, or when the clock went back. */
export function due(last: Check, nowSeconds: number): boolean {
  return last.checked === 0 || last.checked > nowSeconds || nowSeconds - last.checked >= CHECK_EVERY;
}

/** What the notice needs to know about this run. */
export interface NoticeRun {
  env: Env;
  /** The command's first word, such as `update` or `notes`. */
  command: string | undefined;
  json: boolean;
  stdoutTTY: boolean;
  stderrTTY: boolean;
}

/** Why the notice is off for this run, or undefined when it is on. */
export function noticeSkip(run: NoticeRun): string | undefined {
  const value = run.env.NOCAL_NO_UPDATE_CHECK;
  if (value && value !== "0") return "NOCAL_NO_UPDATE_CHECK";
  if (run.env.CI) return "CI";
  if (agentRun(run.env)) return "an AI agent's run";
  if (run.command === "update") return "nocal update";
  if (run.json || !run.stdoutTTY) return "JSON output";
  if (!run.stderrTTY) return "not at a terminal";
  return undefined;
}

/** The notice line, or undefined when no newer nocal is out. */
export function noticeText(newest: string, current: string, method: InstallMethod): string | undefined {
  if (!plausible(newest) || !newer(newest, current)) return undefined;
  const run = method === "npm" ? NPM_UPDATE : method === "npx" ? NPX_LATEST : "nocal update";
  return `nocal ${newest.replace(/^v/, "")} is out (you have ${current}). Run: ${run}`;
}

/** The first word of the command line that is not a flag or a global flag's value. */
export function commandWord(argv: string[]): string | undefined {
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!;
    if (arg === "--api-url" || arg === "--profile") {
      i++;
      continue;
    }
    if (arg.startsWith("-")) continue;
    return arg;
  }
  return undefined;
}

export interface Notice {
  /** After the command: print the line when a newer nocal is out. Waits 300 ms at most. Never throws. */
  finish(): Promise<void>;
}

/**
 * Start the update notice for one run, before the command. Undefined when
 * it is off. Every 4 hours it asks the site in the background (2 seconds
 * at most). It never throws, and it never slows or fails a command.
 */
export function startNotice(runtime: Runtime, argv: string[]): Notice | undefined {
  try {
    const host = runtime.host;
    if (!runtime.updateNotice || !host) return undefined;
    const run: NoticeRun = {
      env: runtime.env,
      command: commandWord(argv),
      json: argv.includes("--json"),
      stdoutTTY: Boolean(runtime.stdout.isTTY),
      stderrTTY: Boolean(runtime.stderr.isTTY),
    };
    if (noticeSkip(run)) return undefined;
    const method = installMethod(host);
    // A source checkout updates with git.
    if (method === "source") return undefined;
    const file = checkPath(runtime.env);
    const last = loadCheck(file);
    const now = Math.floor(runtime.now() / 1000);
    let asking: Promise<string | undefined> | undefined;
    const stop = new AbortController();
    if (due(last, now)) {
      // Saved first: a slow or failed answer still counts as a check, so
      // the site is asked at most every 4 hours.
      saveCheck(file, { checked: now, newest: last.newest });
      const site = updateSite(runtime.env);
      asking = fetchNewest(runtime.fetch, site, CHECK_TIMEOUT_MS, stop.signal)
        .then((newest) => {
          if (newest) saveCheck(file, { checked: now, newest });
          return newest;
        })
        .catch(() => undefined);
    }
    return {
      async finish() {
        try {
          let newest = last.newest;
          if (asking) {
            let timer: NodeJS.Timeout | undefined;
            const wait = new Promise<undefined>((resolve) => {
              timer = setTimeout(() => resolve(undefined), NOTICE_WAIT_MS);
            });
            const answer = await Promise.race([asking, wait]);
            clearTimeout(timer);
            // Let the process exit now, not when the request ends.
            stop.abort();
            if (answer) newest = answer;
          }
          const line = noticeText(newest, VERSION, method);
          if (!line) return;
          const pen = Pen.for(runtime.stderr, runtime.env);
          const [said, cmd] = line.split("Run: ");
          const text = pen.color ? `${pen.dim(said!)}${pen.dim("Run:")} ${pen.bold(cmd!)}` : line;
          runtime.stderr.write(`\n${pen.caution(text)}\n`);
        } catch {
          // Never fail a command.
        }
      },
    };
  } catch {
    return undefined;
  }
}
