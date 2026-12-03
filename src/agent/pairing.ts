/**
 * Pairing: how a web page earns the right to start runs on the companion.
 *
 * 1. `nocal agent install`, `pair`, `setup` or a first `serve` makes a
 *    one-time pair code `<A>.<B>`: two halves of 16 random bytes each, in
 *    base64url (22 characters). Only the sha256 (hex) of each half is saved,
 *    in `<config dir>/agent-companion.json` (mode 0600), with a 10 minute
 *    expiry.
 * 2. The CLI opens the web app at
 *    `#nocal-agent-pair=<A>.<B>&nocal-agent-port=<port>`. The fragment never
 *    reaches a server, and the app removes it at once.
 * 3. The page proves the listener is the companion before it sends A: it
 *    asks `GET /v1/status?pairNonce=<random>`. The companion answers
 *    `pairProofs`: HMAC-SHA256(key = sha256(B) as hex, pairNonce), in hex, for
 *    each open code. The page sends A only when its own proof is there.
 *    Otherwise it shows that something else uses the port. B never leaves
 *    the page, so a program that took the port first learns nothing.
 * 4. The page sends A to `POST /v1/pair`. The companion checks sha256(A)
 *    (once only, 5 wrong tries at most), and answers with a long-lived token
 *    tied to the page's origin. Only the token's hash is saved.
 * 5. Every other call carries the token as `Authorization: Bearer`.
 * 6. Before the page sends its token (or anything secret), it asks
 *    `GET /v1/status?nonce=<random>`. The companion answers `proofs`:
 *    HMAC-SHA256(key = sha256(token) as hex, nonce) for each token paired
 *    for that origin. Only the real companion holds the hash, so a program
 *    that took the port while the companion was down cannot answer.
 *
 * The CLI runs the step 3 check itself (`checkListener`) before it opens the
 * browser, so it never sends a person to a port another program holds.
 *
 * So a random site cannot drive the CLI: its origin is refused, and even an
 * allowed origin needs a token that only a code from this computer gives.
 *
 * One known gap: the pair link (with B) passes through the browser's command
 * line when the CLI opens it. On a Linux host shared with other users, they
 * may read it from /proc while the code is open (10 minutes at most).
 */
import { createHash, createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { isRecord } from "../json.js";
import { withFileLock, writePrivateJson } from "../private-file.js";

export const STATE_FILE = "agent-companion.json";
export const PAIR_CODE_TTL_MS = 10 * 60 * 1000;
/** Wrong codes allowed before the code is dropped. */
export const MAX_PAIR_ATTEMPTS = 5;
/** Paired pages kept; the oldest goes first. */
const MAX_TOKENS = 20;
const TOKEN_PREFIX = "nca_";

export interface PairedToken {
  hash: string;
  origin: string;
  created_at: string;
}

export interface PendingCode {
  /** sha256 (hex) of half A, the half the page sends to `POST /v1/pair`. */
  a_hash: string;
  /** sha256 (hex) of half B, the key of the `pairProofs` HMAC. */
  b_hash: string;
  expires_at: number;
  /** Wrong codes tried against this code. A new code starts at 0. */
  attempts: number;
}

export interface CompanionState {
  version: 1;
  tokens: PairedToken[];
  pending: PendingCode | null;
}

const empty = (): CompanionState => ({ version: 1, tokens: [], pending: null });

export const sha256 = (text: string): string => createHash("sha256").update(text).digest("hex");

function sameHash(a: string, b: string): boolean {
  const x = Buffer.from(a, "utf8");
  const y = Buffer.from(b, "utf8");
  return x.length === y.length && timingSafeEqual(x, y);
}

export function statePath(configDir: string): string {
  return join(configDir, STATE_FILE);
}

/**
 * Reads the state file. A missing file or one that is not JSON reads as
 * empty. Any other error (no permission, a disk error) is thrown, so a read
 * that fails never looks like "not paired" and never leads to a write over
 * the file.
 */
export async function readState(configDir: string): Promise<CompanionState> {
  let text: string;
  try {
    text = await readFile(statePath(configDir), "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return empty();
    throw error;
  }
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return empty();
  }
  if (!isRecord(value)) return empty();
  const pending = isRecord(value.pending) ? value.pending : null;
  return {
    version: 1,
    tokens: Array.isArray(value.tokens)
      ? value.tokens.filter((t): t is PairedToken => isRecord(t) && typeof t.hash === "string" && typeof t.origin === "string")
      : [],
    pending:
      pending && typeof pending.a_hash === "string" && typeof pending.b_hash === "string" && typeof pending.expires_at === "number"
        ? {
            a_hash: pending.a_hash,
            b_hash: pending.b_hash,
            expires_at: pending.expires_at,
            attempts: typeof pending.attempts === "number" ? pending.attempts : 0,
          }
        : null,
  };
}

export async function writeState(configDir: string, state: CompanionState): Promise<void> {
  await writePrivateJson(statePath(configDir), state);
}

/**
 * Runs one read-change-write of the state file at a time, across processes
 * (the companion and `nocal agent pair`), so two requests cannot both use one
 * pair code. The file is written by rename, so a reader never sees half of it.
 */
export function withStateLock<T>(configDir: string, work: () => Promise<T>): Promise<T> {
  return withFileLock(statePath(configDir), work);
}

/** One half of a pair code: 16 random bytes in base64url (22 characters). */
const half = () => randomBytes(16).toString("base64url");

/** Splits `<A>.<B>`. Null when it is not a pair code. */
export function splitPairCode(code: string): { a: string; b: string } | null {
  const match = /^([A-Za-z0-9_-]{22})\.([A-Za-z0-9_-]{22})$/.exec(code);
  return match ? { a: match[1]!, b: match[2]! } : null;
}

/**
 * Makes a new one-time pair code `<A>.<B>` and saves the hash of each half.
 * It replaces any open code. Returns the code.
 */
export async function newPairCode(configDir: string, now: number): Promise<string> {
  const a = half();
  const b = half();
  await withStateLock(configDir, async () => {
    const state = await readState(configDir);
    state.pending = { a_hash: sha256(a), b_hash: sha256(b), expires_at: now + PAIR_CODE_TTL_MS, attempts: 0 };
    await writeState(configDir, state);
  });
  return `${a}.${b}`;
}

/** Removes every paired page and any open pair code. Returns how many pages were paired. */
export async function revokeAll(configDir: string): Promise<number> {
  return withStateLock(configDir, async () => {
    const state = await readState(configDir);
    const count = state.tokens.length;
    await writeState(configDir, { version: 1, tokens: [], pending: null });
    return count;
  });
}

/** The web app URL that pairs it with the companion on `port`. */
export function pairUrl(appUrl: string, port: number, code: string): string {
  const url = new URL(appUrl);
  url.hash = new URLSearchParams({ "nocal-agent-pair": code, "nocal-agent-port": String(port) }).toString();
  return url.toString();
}

export type PairResult = { ok: true; token: string } | { ok: false; reason: "no_code" | "expired" | "wrong_code" };

/**
 * Trades half A of a pair code for a token tied to `origin`. The code works once, even
 * when two requests send it at the same moment. After MAX_PAIR_ATTEMPTS wrong
 * codes, the code is dropped.
 */
export function redeemPairCode(configDir: string, a: string, origin: string, now: number): Promise<PairResult> {
  return withStateLock(configDir, async (): Promise<PairResult> => {
    const state = await readState(configDir);
    if (!state.pending) return { ok: false, reason: "no_code" };
    if (state.pending.expires_at <= now) {
      state.pending = null;
      await writeState(configDir, state);
      return { ok: false, reason: "expired" };
    }
    if (!sameHash(sha256(a), state.pending.a_hash)) {
      state.pending.attempts += 1;
      if (state.pending.attempts >= MAX_PAIR_ATTEMPTS) state.pending = null;
      await writeState(configDir, state);
      return { ok: false, reason: "wrong_code" };
    }
    const token = TOKEN_PREFIX + randomBytes(32).toString("base64url");
    state.pending = null;
    state.tokens = [...state.tokens, { hash: sha256(token), origin, created_at: new Date(now).toISOString() }].slice(
      -MAX_TOKENS,
    );
    await writeState(configDir, state);
    return { ok: true, token };
  });
}

/** True when `token` was paired for exactly this origin. */
export async function tokenValid(configDir: string, token: string | undefined, origin: string): Promise<boolean> {
  if (!token || !token.startsWith(TOKEN_PREFIX) || token.length > 200) return false;
  const hash = sha256(token);
  const state = await readState(configDir);
  return state.tokens.some((t) => t.origin === origin && sameHash(t.hash, hash));
}

/** Bearer token from an Authorization header. */
export function bearer(header: string | undefined): string | undefined {
  const match = /^Bearer ([A-Za-z0-9_-]+)$/.exec(header ?? "");
  return match?.[1];
}

/** A nonce the page sends to `GET /v1/status` (`nonce` and `pairNonce`). */
export const NONCE_RE = /^[A-Za-z0-9_-]{16,128}$/;

/**
 * HMAC-SHA256 keyed by a sha256 hex text, over the nonce, in hex. The key is
 * a token's hash for `proofs`, and half B's hash for `pairProofs`.
 */
export function proofFor(keyHash: string, nonce: string): string {
  return createHmac("sha256", keyHash).update(nonce).digest("hex");
}

/** Proofs for every token paired for `origin`. The page checks that its own is there. */
export async function pairingProofs(configDir: string, origin: string, nonce: string): Promise<string[]> {
  const state = await readState(configDir);
  return state.tokens.filter((t) => t.origin === origin).map((t) => proofFor(t.hash, nonce));
}

/** `pairProofs`: one proof per open pair code (keyed by sha256 of half B). See step 3 above. */
export async function pairCodeProofs(configDir: string, nonce: string, now: number): Promise<string[]> {
  const state = await readState(configDir);
  return state.pending && state.pending.expires_at > now ? [proofFor(state.pending.b_hash, nonce)] : [];
}

/** The proof the page (and the CLI) expects for pair code `code` and `nonce`. */
export function expectedPairProof(code: string, nonce: string): string | null {
  const parts = splitPairCode(code);
  return parts ? proofFor(sha256(parts.b), nonce) : null;
}
