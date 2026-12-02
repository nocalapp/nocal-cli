/**
 * Shapes the local agent companion shares with the nocal web app. They are
 * the reference for the desktop app's Rust port (Claude Code only today), so
 * the app can run the same code over either transport.
 * Public contract: add fields only.
 */

export type HarnessId = "claude_code" | "codex" | "gemini_cli";
/** Also the order the app's Auto choice tries them in. */
export const HARNESS_IDS: readonly HarnessId[] = ["claude_code", "codex", "gemini_cli"];

export const HARNESS_PROGRAMS: Readonly<Record<HarnessId, string>> = { claude_code: "claude", codex: "codex", gemini_cli: "gemini" };
export const HARNESS_NAMES: Readonly<Record<HarnessId, string>> = {
  claude_code: "Claude Code",
  codex: "Codex",
  gemini_cli: "Gemini CLI",
};

/**
 * A model name a run may pass to the CLI: an alias (`sonnet`) or a model id.
 * The API checks the same pattern.
 */
export const MODEL_RE = /^[A-Za-z0-9][A-Za-z0-9._:[\]-]{0,63}$/;

/**
 * The model aliases each CLI offers, for `nocal agent engines`. Any name that
 * fits `MODEL_RE` is passed on, so a full model id works too.
 */
export const MODEL_ALIASES: Readonly<Record<HarnessId, readonly string[]>> = {
  claude_code: ["sonnet", "opus", "haiku"],
  codex: [],
  gemini_cli: ["pro", "flash", "flash-lite"],
};

export interface HarnessProblem {
  text: string;
  /** What to do about it. */
  fix: string;
}

/** What the companion found for one CLI. */
export interface LocalHarness {
  id: HarnessId;
  name: string;
  /** Full path of the CLI; null when it is not installed. */
  path: string | null;
  version: string | null;
  /** Null when the login check could not tell. */
  loggedIn: boolean | null;
  problems: HarnessProblem[];
}

/** Everything one run needs. The API made the run; the app passes this on. */
export interface StartRequest {
  runId: string;
  harness: HarnessId;
  model: string | null;
  systemPrompt: string;
  firstMessage: string;
  mcpUrl: string;
  runToken: string;
  budgetSeconds: number;
}

/** What a run sends while it runs. `done` is always the last one. */
export type LocalAgentEvent =
  | { type: "started"; model: string | null }
  | { type: "text"; text: string }
  | { type: "stderr"; tail: string }
  | {
      type: "done";
      ok: boolean;
      error: string | null;
      errorCode: string | null;
      resultText: string | null;
      inputTokens: number | null;
      outputTokens: number | null;
    };

export const CODE_STOPPED = "stopped";
export const CODE_BUDGET = "budget_exceeded";
export const CODE_FAILED = "harness_failed";
export const CODE_NOT_LOGGED_IN = "harness_not_logged_in";
export const CODE_MISSING = "harness_missing";

export function failed(error: string, code: string): LocalAgentEvent {
  return { type: "done", ok: false, error, errorCode: code, resultText: null, inputTokens: null, outputTokens: null };
}

/** Error text that means the CLI is not logged in, for every harness. The reference for the desktop app's Rust port. */
const LOGIN_NEEDLES = [
  "not logged in",
  "/login",
  "auth login",
  "codex login",
  "invalid api key",
  "authentication_error",
  "oauth token has expired",
  "please log in",
  "401 unauthorized",
  "missing bearer",
  "token_expired",
  "refresh token",
  "please set an auth method",
  "gemini_api_key",
];

/** `harness_not_logged_in` when an error reads like a login problem. */
export function errorCode(error: string): string {
  const text = error.toLowerCase();
  return LOGIN_NEEDLES.some((needle) => text.includes(needle)) ? CODE_NOT_LOGGED_IN : CODE_FAILED;
}
