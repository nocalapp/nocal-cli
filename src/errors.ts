/**
 * Exit codes are part of the public contract. Add new codes; never change
 * the meaning of an existing one.
 */
export const ExitCode = {
  /** The command worked. */
  Ok: 0,
  /** An unexpected error. */
  Error: 1,
  /** Bad arguments or flags. */
  Usage: 2,
  /** Not logged in, the login failed, or the API rejected the credentials (HTTP 401). */
  Auth: 3,
  /** The API answered with an error status (4xx or 5xx, except 401). */
  Api: 4,
  /** The CLI could not reach the API or the auth server. */
  Network: 5,
  /**
   * A write was refused because the data changed since it was read (HTTP 409
   * content_conflict, error code `conflict`), or because it would overwrite
   * text (error code `weekly_note_exists`).
   */
  Conflict: 6,
} as const;

export type ExitCodeValue = (typeof ExitCode)[keyof typeof ExitCode];

/** Machine-readable error codes. Part of the JSON error contract. */
export type ErrorCode =
  | "error"
  | "usage"
  | "auth_required"
  | "auth_failed"
  | "auth_expired"
  | "login_timeout"
  | "api_error"
  | "network_error"
  | "conflict"
  | "weekly_note_exists"
  | "approve_requires_nocal"
  | "insufficient_scope"
  | "not_available_to_apps"
  | "organization_required"
  /** A destructive command ran without a terminal and without `--yes`. Nothing was sent. Exit 2. */
  | "confirmation_required"
  /** The person answered no at a confirm prompt. Nothing was sent. Exit 1. */
  | "cancelled"
  /** A reserved command the CLI cannot run yet (the API or the CLI's login does not allow it). Nothing was sent. Exit 2. */
  | "not_available_yet"
  /** A command that was removed. The message names what to use instead. Nothing was sent. Exit 2. */
  | "command_removed"
  /** An AI agent ran `nocal update`, `nocal setup --yes`, or `nocal agent install` or `uninstall`. Only a person runs those. Nothing was changed. Exit 2. */
  | "agent_not_allowed"
  /** `nocal update` could not check or put the new nocal in place (no build, a bad checksum, a link, a new build that did not run). Nothing was changed. Exit 1. */
  | "update_failed"
  /**
   * Another program holds the companion's port: `nocal agent serve` could not
   * listen, or `install`, `pair` or `setup` found a listener that is not this
   * nocal's companion (it failed the pair-code proof). Nothing was registered. Exit 1.
   */
  | "port_in_use"
  /**
   * `nocal agent install` (or `setup --agent`) could not set up the service:
   * launchctl, systemctl or schtasks failed, Linux has no systemd user
   * session, this OS has no service, or nocal runs from the npx cache.
   * Anything it registered was removed. Exit 1.
   */
  | "install_failed"
  /** `nocal ask`: the coding-agent CLI is not installed, or nocal can't start it. The message names the fix. Exit 1. */
  | "harness_missing"
  /** `nocal ask`: the coding-agent CLI is not logged in. The message names the fix. Exit 1. */
  | "harness_not_logged_in"
  /** `nocal ask`: the coding-agent CLI failed or stopped without an answer. Exit 1. */
  | "harness_failed"
  /** `nocal ask`: the run passed its time limit. Exit 1. */
  | "budget_exceeded"
  /** `nocal ask`: the run was stopped (Ctrl-C, or a stop from another device). Exit 1. */
  | "run_cancelled"
  /** `nocal ask`: the API keeps agent runs for Full Access or a paid team seat (HTTP 402). Exit 4. */
  | "agent_runs_not_entitled"
  /** `nocal ask`: another agent run is still running (HTTP 409). The error has its `run_id`. Exit 4. */
  | "run_in_progress"
  /** Too many requests (HTTP 429), from any command. Try again later. Exit 4. */
  | "rate_limited"
  /** `nocal ask --continue` or `--conversation`: the conversation can't be continued. Start a fresh ask. Exit 4. */
  | "invalid_previous_run_id"
  /** `nocal ask --conversation` or `nocal conversations get`: no conversation has that id. Exit 4. */
  | "conversation_not_found";

export interface CliErrorOptions {
  code: ErrorCode;
  exitCode: ExitCodeValue;
  /** HTTP status, when the error came from an HTTP response. */
  status?: number;
  /** The API's error body, when there was one. Printed as `details` in JSON mode. */
  details?: unknown;
  /** More fields for the JSON error object, such as `current_last_modified`. */
  fields?: Record<string, unknown>;
  cause?: unknown;
}

/** An error the CLI expects. `main` prints it and exits with `exitCode`. */
export class CliError extends Error {
  readonly code: ErrorCode;
  readonly exitCode: ExitCodeValue;
  readonly status?: number;
  readonly details?: unknown;
  readonly fields?: Record<string, unknown>;

  constructor(message: string, options: CliErrorOptions) {
    super(message, options.cause === undefined ? undefined : { cause: options.cause });
    this.name = "CliError";
    this.code = options.code;
    this.exitCode = options.exitCode;
    if (options.status !== undefined) this.status = options.status;
    if (options.details !== undefined) this.details = options.details;
    if (options.fields !== undefined) this.fields = options.fields;
  }
}

/**
 * The same error with a new message. Keeps the code, exit code, status,
 * details and extra fields, and sets the old error as the cause.
 */
export function withMessage(err: CliError, message: string): CliError {
  return new CliError(message, {
    code: err.code,
    exitCode: err.exitCode,
    ...(err.status !== undefined ? { status: err.status } : {}),
    ...(err.details !== undefined ? { details: err.details } : {}),
    ...(err.fields !== undefined ? { fields: err.fields } : {}),
    cause: err,
  });
}

/** Exit with a code without printing anything more. */
export class SilentExit extends Error {
  constructor(readonly exitCode: number = ExitCode.Error) {
    super(`exit ${exitCode}`);
    this.name = "SilentExit";
  }
}

export function usageError(message: string): CliError {
  return new CliError(message, { code: "usage", exitCode: ExitCode.Usage });
}

export function authError(
  message: string,
  code: "auth_required" | "auth_failed" | "auth_expired" | "login_timeout" = "auth_required",
  status?: number,
): CliError {
  return new CliError(message, { code, exitCode: ExitCode.Auth, status });
}

export function networkError(url: string, cause: unknown): CliError {
  if (isRedirectRefused(cause)) {
    return new CliError("The auth server answered with a redirect, which nocal does not follow.", {
      code: "network_error",
      exitCode: ExitCode.Network,
      cause,
    });
  }
  if (isTimeout(cause)) {
    return new CliError(`Timed out waiting for ${url}. Set NOCAL_TIMEOUT (seconds) to wait longer.`, {
      code: "network_error",
      exitCode: ExitCode.Network,
      cause,
    });
  }
  // fetch() hides the real reason (ECONNREFUSED, ENOTFOUND) in `cause`.
  const inner = cause instanceof Error ? (cause.cause as { code?: string; message?: string } | undefined) : undefined;
  const base = cause instanceof Error ? cause.message : String(cause);
  const reason = inner?.code ?? inner?.message ? `${base} (${inner?.code ?? inner?.message})` : base;
  return new CliError(`Could not reach ${url}: ${reason}`, {
    code: "network_error",
    exitCode: ExitCode.Network,
    cause,
  });
}

/** fetch() with `redirect: "error"` fails with a cause of "unexpected redirect". */
function isRedirectRefused(err: unknown): boolean {
  const inner = err instanceof Error ? err.cause : undefined;
  return inner instanceof Error && /unexpected redirect/i.test(inner.message);
}

/** `AbortSignal.timeout()` aborts with a DOMException named TimeoutError. */
function isTimeout(err: unknown): boolean {
  return err instanceof Error && (err.name === "TimeoutError" || err.name === "AbortError");
}

/** Map an HTTP error status to a CliError. 401 is an auth error; 429 is `rate_limited`; the rest are API errors. */
export function httpStatusError(status: number, message: string, details?: unknown): CliError {
  if (status === 401) return new CliError(message, { code: "auth_required", exitCode: ExitCode.Auth, status, details });
  if (status === 429) return new CliError(message, { code: "rate_limited", exitCode: ExitCode.Api, status, details });
  return new CliError(message, { code: "api_error", exitCode: ExitCode.Api, status, details });
}

/**
 * One API error. From a drf-standardized-errors body
 * (`{"type","errors":[{code, detail, attr, details}]}`), or from a flat agent
 * error body (`{"error_code","message",...}`), read as `code` = `error_code`,
 * `detail` = `message` (or `error_code` when there is no message) and
 * `details` = the other fields. This is the one place that reads the flat
 * shape.
 */
export interface ApiErrorItem {
  code?: unknown;
  detail?: unknown;
  attr?: unknown;
  details?: unknown;
}

/**
 * The first error of an API error body, or undefined. Reads both shapes: the
 * drf-standardized `errors` list, and the flat agent body with `error_code`.
 */
export function firstApiError(body: unknown): ApiErrorItem | undefined {
  if (typeof body !== "object" || body === null || Array.isArray(body)) return undefined;
  const errors = (body as { errors?: unknown }).errors;
  const first: unknown = Array.isArray(errors) ? errors[0] : undefined;
  if (typeof first === "object" && first !== null) return first as ApiErrorItem;
  const { error_code, message, ...rest } = body as Record<string, unknown>;
  if (typeof error_code !== "string") return undefined;
  // With no usable message, the code is the best text there is.
  return { code: error_code, detail: typeof message === "string" ? message : error_code, details: rest };
}

/**
 * Turn an API error into a `conflict` error when it is an HTTP 409 with error
 * code `content_conflict`. Returns undefined for any other error.
 *
 * `message` gets the note's current `last_modified_date` (with control
 * characters removed, for the message only), or null if the API did not send
 * it. The JSON error has the raw value as `current_last_modified`.
 */
export function toConflictError(err: unknown, message: (current: string | null) => string): CliError | undefined {
  if (!(err instanceof CliError) || err.status !== 409) return undefined;
  const item = firstApiError(err.details);
  if (item?.code !== "content_conflict") return undefined;
  const extra = item.details as { current_last_modified?: unknown } | undefined;
  const current = typeof extra?.current_last_modified === "string" ? extra.current_last_modified : null;
  return conflictError(message(current === null ? null : stripControl(current)), current, err.details);
}

/**
 * The API refused a write because the data changed since it was read (HTTP
 * 409 content_conflict). `currentLastModified` is the value to read again from.
 */
export function conflictError(message: string, currentLastModified: string | null, details?: unknown): CliError {
  return new CliError(message, {
    code: "conflict",
    exitCode: ExitCode.Conflict,
    status: 409,
    details,
    fields: { current_last_modified: currentLastModified },
  });
}

/** An API error that did not come with an error status (for example, a body that is not JSON). */
export function apiError(message: string, status?: number): CliError {
  return new CliError(message, { code: "api_error", exitCode: ExitCode.Api, status });
}

/**
 * Drop control characters (ANSI escapes, newlines) from text a server or a
 * callback sent, so it cannot paint or rewrite the terminal.
 */
export function stripControl(text: string): string;
export function stripControl(text: string | undefined): string | undefined;
export function stripControl(text: string | undefined): string | undefined {
  return text
    ?.replace(/[\t\n\r]/g, " ")
    .replace(UNSAFE, "");
}

// C0/C1 controls, line and paragraph separators, and bidi overrides and
// isolates, which can reorder what the terminal shows.
const UNSAFE = /[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]/g;
// The same, but keeps tab and newline.
const UNSAFE_IN_BODY = /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]/g;

/**
 * Make a multi-line text body (a note, a description) safe to print on a
 * terminal. Keeps tabs and newlines; drops every other control character,
 * line and paragraph separators, and bidi overrides and isolates. Use it in
 * human output only: JSON output stays as the API sent it.
 */
export function sanitizeBody(text: string): string {
  return text.replace(UNSAFE_IN_BODY, "");
}
