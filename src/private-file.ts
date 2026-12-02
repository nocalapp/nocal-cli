import { randomBytes } from "node:crypto";
import { chmod, mkdir, open, rename, rm, stat, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import { CliError, ExitCode } from "./errors.js";

export interface PrivateFileOptions {
  /** Defaults to `process.platform`. */
  platform?: string;
  /** Defaults to `fs.rename`. Tests pass one that fails. */
  rename?: (from: string, to: string) => Promise<void>;
  /** Waits between rename retries on Windows. */
  sleep?: (ms: number) => Promise<void>;
}

const RENAME_RETRY_CODES = new Set(["EPERM", "EBUSY", "EACCES"]);
const RENAME_RETRIES = 5;

/**
 * Write JSON to a file that only the current user can read or write (mode
 * 0600, in a 0700 directory). The text goes to a new temp file first, which
 * then replaces the real file, so a crash never leaves half a file. Used for
 * `credentials.json` and `config.json`.
 */
export async function writePrivateJson(filePath: string, data: unknown, options: PrivateFileOptions = {}): Promise<void> {
  const platform = options.platform ?? process.platform;
  const dir = dirname(filePath);
  await mkdir(dir, { recursive: true, mode: 0o700 });
  await secureDirectory(dir, platform);
  const tmp = `${filePath}.${randomBytes(8).toString("hex")}.tmp`;
  try {
    // 'wx' fails if the file exists, so we never write through a planted file or link.
    await writeFile(tmp, `${JSON.stringify(data, null, 2)}\n`, { mode: 0o600, flag: "wx" });
    // writeFile's mode is masked by the umask; set it again to be sure.
    await chmod(tmp, 0o600);
    await replace(tmp, filePath, platform, options);
  } catch (err) {
    await rm(tmp, { force: true }).catch(() => undefined);
    throw err;
  }
}

/**
 * mkdir does not change an existing directory. If ours is open to group or
 * other writes, close it. If someone else owns it and others can write
 * to it, refuse: another user could swap the file.
 */
async function secureDirectory(dir: string, platform: string): Promise<void> {
  if (platform === "win32" || typeof process.getuid !== "function") return;
  const info = await stat(dir);
  if ((info.mode & 0o022) === 0) return;
  if (info.uid === process.getuid()) {
    await chmod(dir, 0o700);
    return;
  }
  throw new CliError(
    `The credentials directory ${dir} is owned by another user and others can write to it. Set NOCAL_CONFIG_DIR to a private directory.`,
    { code: "error", exitCode: ExitCode.Error },
  );
}

/** On Windows, a virus scanner or indexer can hold the file for a moment. Retry. */
async function replace(from: string, to: string, platform: string, options: PrivateFileOptions): Promise<void> {
  const renameFile = options.rename ?? rename;
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  for (let attempt = 0; ; attempt++) {
    try {
      await renameFile(from, to);
      return;
    } catch (err) {
      const code = (err as NodeJS.ErrnoException).code ?? "";
      if (platform !== "win32" || !RENAME_RETRY_CODES.has(code) || attempt >= RENAME_RETRIES) throw err;
      await sleep(50 * (attempt + 1));
    }
  }
}

/** True when `key` is the object's own property (not one from Object.prototype, such as `constructor`). */
export function hasOwn(object: unknown, key: string): boolean {
  return typeof object === "object" && object !== null && Object.prototype.hasOwnProperty.call(object, key);
}

/** A plain JSON object (not null, not an array). */
export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export interface FileLockOptions {
  /** A lock older than this is left over from a crashed process and is taken over. Default: 10 seconds. */
  staleMs?: number;
  /** Give up after waiting this long. Default: 15 seconds. */
  waitMs?: number;
  /** Waits between tries. Tests pass a fast one. */
  sleep?: (ms: number) => Promise<void>;
  now?: () => number;
}

const LOCK_STALE_MS = 10_000;
const LOCK_WAIT_MS = 15_000;

/**
 * Run `fn` while holding `<filePath>.lock`, so two nocal processes do not
 * both read the file, change it and write it back, losing one change.
 * The lock is a file made with O_EXCL (flag "wx"): only one process can
 * create it. A lock older than `staleMs` belongs to a process that died
 * and is taken over (see `takeOverStaleLock`).
 */
/**
 * Remove a stale lock so the caller can retry open("wx").
 *
 * Checking the age and then deleting is a race: a slow waiter could delete
 * a fresh lock another waiter just took. So a waiter first takes a second
 * lock, `<lock>.takeover`, with O_EXCL. Only its holder checks the age again
 * and deletes. A fresh lock can only appear after the stale one is gone, and
 * only the takeover holder removes it, so the check stays true until the
 * delete. A takeover lock left by a crash is removed after `staleMs`.
 */
async function takeOverStaleLock(lockPath: string, staleMs: number): Promise<void> {
  const takeover = `${lockPath}.takeover`;
  const ageOf = (path: string) =>
    stat(path).then(
      (info) => Date.now() - info.mtimeMs,
      () => -1,
    );
  try {
    await (await open(takeover, "wx", 0o600)).close();
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== "EEXIST") throw err;
    if ((await ageOf(takeover)) > staleMs) await rm(takeover, { force: true });
    return; // Another waiter is taking over; retry the lock.
  }
  try {
    if ((await ageOf(lockPath)) > staleMs) await rm(lockPath, { force: true });
  } finally {
    await rm(takeover, { force: true }).catch(() => undefined);
  }
}

export async function withFileLock<T>(filePath: string, fn: () => Promise<T>, options: FileLockOptions = {}): Promise<T> {
  const lockPath = `${filePath}.lock`;
  const staleMs = options.staleMs ?? LOCK_STALE_MS;
  const waitMs = options.waitMs ?? LOCK_WAIT_MS;
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  const now = options.now ?? Date.now;
  await mkdir(dirname(filePath), { recursive: true, mode: 0o700 });
  const start = now();
  for (let attempt = 0; ; attempt++) {
    try {
      const handle = await open(lockPath, "wx", 0o600);
      await handle.writeFile(String(process.pid));
      await handle.close();
      break;
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== "EEXIST") throw err;
    }
    const age = await stat(lockPath).then(
      (info) => Date.now() - info.mtimeMs,
      () => 0,
    );
    if (age > staleMs) {
      await takeOverStaleLock(lockPath, staleMs);
      continue;
    }
    if (now() - start > waitMs) {
      throw new CliError(
        `Another nocal process holds ${lockPath}. Try again. If no nocal process is running, delete that file.`,
        { code: "error", exitCode: ExitCode.Error },
      );
    }
    await sleep(Math.min(10 * 2 ** attempt, 200));
  }
  try {
    return await fn();
  } finally {
    await rm(lockPath, { force: true }).catch(() => undefined);
  }
}
