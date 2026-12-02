/**
 * Pairing: how a web page earns the right to start runs on the companion.
 *
 * 1. `nocal agent install`, `pair` or a first `serve` makes a one-time pair
 *    code. Only its hash is saved, in `<config dir>/agent-companion.json`
 *    (mode 0600), with a 10 minute expiry.
 * 2. The CLI opens the web app at `#nocal-agent-pair=<code>&nocal-agent-port=<port>`.
 *    The fragment never reaches a server, and the app removes it at once.
 * 3. The app sends the code to `POST /v1/pair`. The companion checks it (once
 *    only), and answers with a long-lived token tied to the page's origin.
 *    Only the token's hash is saved.
 * 4. Every other call carries the token as `Authorization: Bearer`.
 * 5. Before the page sends its token (or anything secret), it asks
 *    `GET /v1/status?nonce=<random>`. The companion answers with
 *    HMAC-SHA256(key = sha256(token) as hex, nonce) for each token paired
 *    for that origin. Only the real companion holds the hash, so a program
 *    that took the port while the companion was down cannot answer.
 *
 * So a random site cannot drive the CLI: its origin is refused, and even an
 * allowed origin needs a token that only a code from this computer gives.
 */
import { createHash, createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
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
  hash: string;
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

export async function readState(configDir: string): Promise<CompanionState> {
  try {
    const value = JSON.parse(await readFile(statePath(configDir), "utf8")) as Partial<CompanionState>;
    return {
      version: 1,
      tokens: Array.isArray(value.tokens)
        ? value.tokens.filter((t): t is PairedToken => typeof t?.hash === "string" && typeof t?.origin === "string")
        : [],
      pending:
        value.pending && typeof value.pending.hash === "string" && typeof value.pending.expires_at === "number"
          ? {
              hash: value.pending.hash,
              expires_at: value.pending.expires_at,
              attempts: typeof value.pending.attempts === "number" ? value.pending.attempts : 0,
            }
          : null,
    };
  } catch {
    return empty();
  }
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

/** Makes a new one-time pair code and saves its hash. Returns the code. */
export async function newPairCode(configDir: string, now: number): Promise<string> {
  const code = randomBytes(24).toString("base64url");
  await withStateLock(configDir, async () => {
    const state = await readState(configDir);
    state.pending = { hash: sha256(code), expires_at: now + PAIR_CODE_TTL_MS, attempts: 0 };
    await writeState(configDir, state);
  });
  return code;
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
 * Trades a pair code for a token tied to `origin`. The code works once, even
 * when two requests send it at the same moment. After MAX_PAIR_ATTEMPTS wrong
 * codes, the code is dropped.
 */
export function redeemPairCode(configDir: string, code: string, origin: string, now: number): Promise<PairResult> {
  return withStateLock(configDir, async (): Promise<PairResult> => {
    const state = await readState(configDir);
    if (!state.pending) return { ok: false, reason: "no_code" };
    if (state.pending.expires_at <= now) {
      state.pending = null;
      await writeState(configDir, state);
      return { ok: false, reason: "expired" };
    }
    if (!sameHash(sha256(code), state.pending.hash)) {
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

/** A nonce the page sends to `GET /v1/status`. */
export const NONCE_RE = /^[A-Za-z0-9_-]{16,128}$/;

/** The proof for one token: HMAC-SHA256 keyed by the token's sha256 (hex), over the nonce. Hex. */
export function proofFor(tokenHash: string, nonce: string): string {
  return createHmac("sha256", tokenHash).update(nonce).digest("hex");
}

/** Proofs for every token paired for `origin`. The page checks that its own is there. */
export async function pairingProofs(configDir: string, origin: string, nonce: string): Promise<string[]> {
  const state = await readState(configDir);
  return state.tokens.filter((t) => t.origin === origin).map((t) => proofFor(t.hash, nonce));
}
