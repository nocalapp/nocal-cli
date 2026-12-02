import { readdirSync, readFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import type { Command } from "commander";
import { describe, expect, it } from "vitest";
import { buildProgram } from "../src/cli.js";
import { fakeRuntime } from "./helpers.js";

// Keeps skills/nocal honest: the frontmatter follows the Agent Skills format,
// and every `nocal ...` command and flag in the skill files exists.

const SKILL_DIR = join(dirname(fileURLToPath(import.meta.url)), "..", "skills", "nocal");
const SKILL_FILES = readdirSync(SKILL_DIR).filter((f) => f.endsWith(".md"));

/** The simple `key: value` frontmatter of a skill. Throws on YAML it does not handle. */
function frontmatter(text: string): Record<string, string> {
  const match = /^---\n([\s\S]*?)\n---\n/.exec(text.replace(/\r\n/g, "\n"));
  if (!match) throw new Error("no frontmatter");
  const fields: Record<string, string> = {};
  for (const line of match[1]!.split("\n")) {
    const kv = /^([a-z][\w-]*):\s*(.*)$/.exec(line);
    if (!kv) continue;
    let value = kv[2]!.trim();
    if (/^[>|]/.test(value)) throw new Error(`${kv[1]}: block scalars are not supported; use one line`);
    const quoted = /^(["'])(.*)\1$/.exec(value);
    if (quoted) value = quoted[2]!;
    fields[kv[1]!] = value;
  }
  return fields;
}

/** The code in a Markdown file: fenced blocks (``` or ~~~) and inline code spans. */
function codeOf(text: string): { blocks: string[]; spans: string[] } {
  const blocks: string[] = [];
  const prose = text.replace(/\r\n/g, "\n").replace(/^(```|~~~)[^\n]*\n([\s\S]*?)^\1[ \t]*$/gm, (_, _fence, block: string) => {
    blocks.push(block);
    return "";
  });
  const spans = [...prose.matchAll(/`([^`\n]+)`/g)].map((m) => m[1]!);
  return { blocks, spans };
}

/** Drop a shell `#` comment: a `#` at the start or after a space, outside quotes. */
function stripComment(line: string): string {
  let quote = "";
  for (let i = 0; i < line.length; i++) {
    const ch = line[i]!;
    if (quote) {
      if (ch === quote) quote = "";
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === "#" && (i === 0 || /\s/.test(line[i - 1]!))) {
      return line.slice(0, i);
    }
  }
  return line;
}

/** Each `nocal ...` call, up to the end of the line, a pipe, `;`, `&&`, `||` or `)`. */
function invocations(code: { blocks: string[]; spans: string[] }): string[] {
  const lines = [
    ...code.blocks.flatMap((block) => block.replace(/\\\n/g, " ").split("\n").map(stripComment)),
    ...code.spans,
  ];
  const calls: string[] = [];
  for (const line of lines) {
    for (const m of line.matchAll(/(?<![\w./-])nocal[ \t]+([^\n|;&)]*)/g)) calls.push(m[1]!.trim().replace(/[ \t]+/g, " "));
  }
  return calls;
}

function flagsOf(command: Command): Set<string> {
  const flags = new Set<string>(["--help", "-h"]);
  for (const option of command.options) {
    if (option.long) flags.add(option.long);
    if (option.short) flags.add(option.short);
  }
  return flags;
}

function allFlags(command: Command): Set<string> {
  const flags = flagsOf(command);
  for (const sub of command.commands) for (const flag of allFlags(sub)) flags.add(flag);
  return flags;
}

const program = buildProgram(fakeRuntime().runtime);
const globalFlags = flagsOf(program);
const anyFlag = allFlags(program);
/** Global flags that take a value, such as `--api-url <url>`. */
const globalValueFlags = new Set(
  program.options.filter((o) => o.required || o.optional).flatMap((o) => [o.long, o.short].filter((f): f is string => !!f)),
);
const FLAG = /(?<![\w-])(--?[a-zA-Z][\w-]*)/g;

/** Every `nocal` command, subcommand or flag in the Markdown that the CLI does not have. */
function problemsIn(markdown: string): string[] {
  const problems: string[] = [];
  const code = codeOf(markdown);

  for (const call of invocations(code)) {
    const words = call.split(/[ \t]+/).filter(Boolean);
    // Skip global flags (and their values) before the command name.
    let i = 0;
    while (words[i]?.startsWith("-")) {
      const flag = words[i]!.split("=")[0]!;
      if (!globalFlags.has(flag)) problems.push(`unknown global flag ${flag} in: nocal ${call}`);
      i += globalValueFlags.has(flag) && !words[i]!.includes("=") ? 2 : 1;
    }
    const name = words[i];
    if (!name || name === "help" || !/^[a-z]/.test(name)) continue; // `nocal <command> --help`
    const top = program.commands.find((c) => c.name() === name);
    if (!top) {
      problems.push(`unknown command: nocal ${name}`);
      continue;
    }
    let command: Command = top;
    // Walk down command groups, such as `notes trash empty`.
    let depth = i + 1;
    let unknown = false;
    while (command.commands.length > 0) {
      const word = words[depth];
      const sub: Command | undefined = command.commands.find((c) => c.name() === word);
      if (!sub) {
        problems.push(`unknown subcommand: nocal ${words.slice(i, depth + 1).join(" ")}`.trim());
        unknown = true;
        break;
      }
      command = sub;
      depth++;
    }
    if (unknown) continue;
    const allowed = new Set([...globalFlags, ...flagsOf(command)]);
    for (const m of words.slice(i).join(" ").matchAll(FLAG)) {
      if (!allowed.has(m[1]!)) problems.push(`unknown flag ${m[1]} in: nocal ${call}`);
    }
  }

  // A bare flag in prose, such as `--include-cancelled` or `--limit 5`.
  for (const span of code.spans) {
    const flag = /^(--?[a-zA-Z][\w-]*)/.exec(span)?.[1];
    if (flag && !anyFlag.has(flag)) problems.push(`unknown flag ${flag} in: ${span}`);
  }
  return problems;
}

describe("skills/nocal", () => {
  it("SKILL.md has Agent Skills frontmatter", () => {
    const meta = frontmatter(readFileSync(join(SKILL_DIR, "SKILL.md"), "utf8"));
    expect(meta.name).toBe(basename(SKILL_DIR));
    expect(meta.name).toMatch(/^[a-z0-9]+(-[a-z0-9]+)*$/);
    expect(meta.name!.length).toBeLessThanOrEqual(64);
    expect(meta.description).toBeTruthy();
    expect(meta.description!.length).toBeLessThanOrEqual(1024);
  });

  it.each(SKILL_FILES)("%s names only real commands and flags", (file) => {
    const markdown = readFileSync(join(SKILL_DIR, file), "utf8");
    expect(invocations(codeOf(markdown)).length).toBeGreaterThan(0);
    expect(problemsIn(markdown)).toEqual([]);
  });
});

describe("the skill checks", () => {
  it("catch a made-up command, subcommand or flag", () => {
    const markdown = [
      "Run `nocal notes archive <id>` and `nocal reminders list`.",
      "```sh",
      "nocal notes list --bogus --json | jq .",
      "nocal events list --from 2026-10-09 --to 2026-10-09 --limit 5  # --not-a-flag in a comment",
      "```",
    ].join("\n");
    expect(problemsIn(markdown)).toEqual([
      "unknown flag --bogus in: nocal notes list --bogus --json",
      "unknown subcommand: nocal notes archive",
      "unknown command: nocal reminders",
    ]);
  });

  it("catch a renamed flag named alone in prose", () => {
    expect(problemsIn("Pass `--include-cancelled` to see cancelled events.")).toEqual([]);
    expect(problemsIn("Pass `--include-canceled` to see cancelled events.")).toEqual([
      "unknown flag --include-canceled in: --include-canceled",
    ]);
  });

  it("look past global flags to the command", () => {
    expect(problemsIn("`nocal --json notes bogus`")).toEqual(["unknown subcommand: nocal notes bogus"]);
    expect(problemsIn("`nocal --api-url http://localhost:8000 --json notes list --limit 5`")).toEqual([]);
    expect(problemsIn("`nocal --api-url=http://localhost:8000 notes list`")).toEqual([]);
    expect(problemsIn("`nocal --bogus notes list`")).toEqual(["unknown global flag --bogus in: nocal --bogus notes list"]);
  });

  it("split calls on && || and ;, join continuations, and read ~~~ fences", () => {
    const markdown = [
      "~~~sh",
      "nocal whoami --json && nocal notes nope; nocal events list \\",
      "  --from 2026-10-09 --to 2026-10-09 --nope || nocal help notes",
      "~~~",
    ].join("\n");
    expect(problemsIn(markdown)).toEqual([
      "unknown subcommand: nocal notes nope",
      "unknown flag --nope in: nocal events list --from 2026-10-09 --to 2026-10-09 --nope",
    ]);
  });

  it("parse quoted frontmatter and CRLF, and reject block scalars", () => {
    expect(frontmatter('---\r\nname: "nocal"\r\ndescription: \'Use it.\'\r\n---\r\nBody')).toEqual({
      name: "nocal",
      description: "Use it.",
    });
    expect(() => frontmatter("---\nname: nocal\ndescription: >\n  Folded.\n---\n")).toThrow(/block scalars/);
  });
});
