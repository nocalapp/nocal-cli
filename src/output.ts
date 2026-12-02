import { CliError, ExitCode, stripControl } from "./errors.js";

export type OutputMode = "json" | "human";

export interface OutStream {
  write(chunk: string): unknown;
  isTTY?: boolean;
}

/**
 * Pick the output mode. `--json` always wins. Then the profile's `output`
 * setting (`json`, `text`, or `auto`). With `auto` or no setting, a terminal
 * gets human text and anything else (a pipe, a file, an agent) gets JSON.
 */
export function resolveOutputMode(options: { json?: boolean; isTTY?: boolean; preference?: "json" | "text" | "auto" }): OutputMode {
  if (options.json) return "json";
  if (options.preference === "json") return "json";
  if (options.preference === "text") return "human";
  return options.isTTY ? "human" : "json";
}

/** Results go to stdout. Errors and notes go to stderr. */
export class Output {
  constructor(
    readonly mode: OutputMode,
    private readonly stdout: OutStream,
    private readonly stderr: OutStream,
  ) {}

  /** Print a command result: JSON in JSON mode, `human(data)` otherwise. */
  result<T>(data: T, human: (data: T) => string): void {
    if (this.mode === "json") {
      this.json(data);
    } else {
      this.stdout.write(ensureNewline(human(data)));
    }
  }

  /** Print a JSON value to stdout. Pretty on a terminal, one compact line otherwise. */
  json(data: unknown): void {
    const text = this.stdout.isTTY ? JSON.stringify(data, null, 2) : JSON.stringify(data);
    this.stdout.write(`${text}\n`);
  }

  /** Print raw text to stdout. */
  raw(text: string): void {
    this.stdout.write(ensureNewline(text));
  }

  /** Print a progress note or hint to stderr. Never parsed by scripts. */
  note(message: string): void {
    this.stderr.write(ensureNewline(message));
  }

  /** Print an error to stderr: `{"error":{...}}` in JSON mode, `error: ...` otherwise. */
  error(err: unknown): void {
    const cli = toCliError(err);
    if (this.mode === "json") {
      // Public contract: `code` and `message` are always there; `status`
      // and `details` only when they apply. New fields may be added.
      const payload: Record<string, unknown> = { code: cli.code, message: cli.message };
      if (cli.status !== undefined) payload.status = cli.status;
      if (cli.details !== undefined) payload.details = cli.details;
      for (const [key, value] of Object.entries(cli.fields ?? {})) if (!(key in payload)) payload[key] = value;
      this.stderr.write(`${JSON.stringify({ error: payload })}\n`);
    } else {
      this.stderr.write(`error: ${stripControl(cli.message)}\n`);
    }
  }
}

export function toCliError(err: unknown): CliError {
  if (err instanceof CliError) return err;
  const message = err instanceof Error ? err.message : String(err);
  return new CliError(message, { code: "error", exitCode: ExitCode.Error, cause: err });
}

function ensureNewline(text: string): string {
  return text.endsWith("\n") ? text : `${text}\n`;
}
