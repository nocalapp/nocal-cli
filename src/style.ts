import type { Env } from "./config.js";
import type { OutStream } from "./output.js";

/**
 * How words look on one stream: the marks and colours that `nocal setup`,
 * `nocal update` and the update notice use.
 *
 * At a terminal a pen is rich: a mark opens a result (`✓`, `!`, `✗`), a
 * question starts with `›`, and a command to run shows as `  $ command`.
 * Through a pipe it is plain: the same words, no marks, no colours.
 * `NO_COLOR` and `TERM=dumb` turn the colours off and keep the marks.
 */
export class Pen {
  constructor(
    /** Marks and the terminal layout: on when the stream is a terminal. */
    readonly rich: boolean,
    /** Colours, bold and dim: on at a terminal, off with NO_COLOR or TERM=dumb. */
    readonly color: boolean,
  ) {}

  static readonly PLAIN = new Pen(false, false);
  static readonly RICH = new Pen(true, true);

  /** The pen for a stream. */
  static for(stream: OutStream, env: Env): Pen {
    const rich = Boolean(stream.isTTY);
    const noColor = Boolean(env.NO_COLOR) || env.TERM === "dumb";
    return new Pen(rich, rich && !noColor);
  }

  private paint(code: string, text: string): string {
    return this.color && text ? `\x1b[${code}m${text}\x1b[0m` : text;
  }
  bold(text: string): string {
    return this.paint("1", text);
  }
  dim(text: string): string {
    return this.paint("2", text);
  }
  cyan(text: string): string {
    return this.paint("36", text);
  }

  private marked(code: string, mark: string, text: string): string {
    return this.rich ? `${this.paint(code, mark)} ${text}` : text;
  }
  /** A step that worked: `✓ text`. */
  ok(text: string): string {
    return this.marked("32", "✓", text);
  }
  /** Something to take care with: `! text`. */
  caution(text: string): string {
    return this.marked("33", "!", text);
  }
  /** A failure: `✗ text`. */
  fail(text: string): string {
    return this.marked("31", "✗", text);
  }
  /** The mark that opens a question: `›`. */
  prompt(): string {
    return this.paint("36", "›");
  }
  /** A command to run: `  $ command`. */
  cmd(command: string): string {
    return this.rich ? `  ${this.dim("$")} ${command}` : `  ${command}`;
  }
  /** A fact that comes second: dim, under the line it belongs to. */
  note(text: string): string {
    return this.rich ? `  ${this.dim(text)}` : text;
  }
  /** The heading that opens a flow, and the dim line under it. */
  title(text: string, under: string): string {
    return this.rich ? `${this.bold("■")} ${this.bold(text)}\n${this.dim(under)}` : `${text}\n${under}`;
  }
}
