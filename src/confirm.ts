import { createInterface } from "node:readline";
import { CliError, ExitCode, stripControl } from "./errors.js";
import type { Runtime } from "./context.js";

export interface ConfirmOptions {
  /** `--yes` was passed: go ahead without asking. */
  yes?: boolean;
  /** The question, without "[y/N]". For example "Delete note abc?". */
  question: string;
  /** The command to suggest with `--yes`, for example "nocal notes delete abc". */
  command: string;
}

/**
 * Ask before a destructive action.
 *
 * - `--yes`: go ahead.
 * - stdin and stderr are terminals: ask "<question> [y/N]" on stderr. Only
 *   "y" or "yes" goes ahead; anything else throws `cancelled` (exit 1).
 * - Otherwise (a script, a pipe, an agent): throw `confirmation_required`
 *   (exit 2). Nothing is sent to the API.
 */
export async function confirmAction(runtime: Runtime, options: ConfirmOptions): Promise<void> {
  if (options.yes) return;
  const stdinIsTTY = Boolean((runtime.stdin as { isTTY?: boolean }).isTTY);
  if (!stdinIsTTY || !runtime.stderr.isTTY) {
    throw new CliError(`${stripControl(options.question)} Pass --yes to confirm: ${stripControl(options.command)} --yes`, {
      code: "confirmation_required",
      exitCode: ExitCode.Usage,
    });
  }
  const answer = await ask(runtime, `${stripControl(options.question)} [y/N] `);
  if (!/^(y|yes)$/i.test(answer.trim())) {
    throw new CliError("Cancelled. Nothing was changed.", { code: "cancelled", exitCode: ExitCode.Error });
  }
}

function ask(runtime: Runtime, prompt: string): Promise<string> {
  runtime.stderr.write(prompt);
  const rl = createInterface({ input: runtime.stdin, terminal: false });
  return new Promise((resolve) => {
    let done = false;
    const finish = (line: string) => {
      if (done) return;
      done = true;
      rl.close();
      resolve(line);
    };
    rl.once("line", finish);
    rl.once("close", () => finish(""));
  });
}
