import { readFile } from "node:fs/promises";
import { basename } from "node:path";
import { Command, Option } from "commander";
import { buildBody, parseField } from "../body.js";
import type { CommandModule } from "../commands/types.js";
import { confirmAction } from "../confirm.js";
import type { CommandContext } from "../context.js";
import { writeDownload } from "../download.js";
import { apiError, CliError, ExitCode, sanitizeBody, stripControl, usageError } from "../errors.js";
import { BLOCKED_COMMANDS, COMMAND_SPECS, NOUN_DESCRIPTIONS, REMOVED_COMMANDS } from "../generated/commands.js";
import type { ApiRequest } from "../http.js";
import { readTextInput } from "../input.js";
import { collect } from "../options.js";
import {
  addPageOptions,
  beforeQuery,
  listText,
  pageQuery,
  toBeforeListOutput,
  toPageListOutput,
  type ListOutput,
  type PageOptions,
} from "../paging.js";
import { LONG_TIMEOUT_SECONDS } from "../config.js";
import { fillPath } from "../request.js";
import type { BlockedCommandSpec, BlockedReason, CommandSpec, FieldSpec, RemovedCommandSpec, ValueType } from "./types.js";

/**
 * Generated commands: one per operation the manifest maps to a `command`.
 *
 * Each `CommandSpec` (from `src/generated/commands.ts`) becomes a Commander
 * command. Path parameters are positional arguments, query parameters and
 * top-level body fields are flags, and the response is printed by the JSON
 * rules in `printResult`. A generated verb joins an existing curated noun:
 * `notes` keeps its curated `list`, `get`, `create` and `edit`, and gains
 * the generated `delete`, `recent` and `trash list`.
 *
 * Register this module after every curated module (see `src/cli.ts`). A
 * generated command that would replace an existing command is a bug in the
 * manifest: `buildProgram` throws, and the tests catch it.
 */
export const specCommands: CommandModule = (program, ctx) => {
  registerSpecCommands(program, ctx, COMMAND_SPECS, NOUN_DESCRIPTIONS, { blocked: BLOCKED_COMMANDS, removed: REMOVED_COMMANDS });
};

/** `--json` output of an empty (204) response. Public contract: add fields only. */
export interface OkOutput {
  ok: true;
  [pathParam: string]: unknown;
}

export interface StubCommands {
  blocked?: readonly BlockedCommandSpec[];
  removed?: readonly RemovedCommandSpec[];
}

export function registerSpecCommands(
  program: Command,
  ctx: CommandContext,
  specs: readonly CommandSpec[],
  nouns: Readonly<Record<string, string>> = {},
  stubs: StubCommands = {},
): void {
  for (const spec of specs) {
    const parent = groupFor(program, spec.command.slice(0, -1), nouns, false);
    const name = spec.command[spec.command.length - 1]!;
    if (parent.commands.some((c) => c.name() === name || c.aliases().includes(name))) {
      throw new Error(`Generated command "${spec.command.join(" ")}" (${spec.operationId}) clashes with an existing command.`);
    }
    addSpecCommand(parent, ctx, spec);
  }
  // Reserved and removed names come last, as hidden commands, so they never
  // take a name a real command has.
  for (const stub of stubs.blocked ?? []) {
    addStub(program, nouns, stub.command, `Not available yet (${stub.reason})`, () => notAvailableYet(stub));
  }
  for (const stub of stubs.removed ?? []) {
    addStub(program, nouns, stub.command, "Removed", () => commandRemoved(stub));
  }
}

/** Why a blocked command cannot run yet, by the manifest's reason. */
const BLOCKED_REASONS: Record<BlockedReason, string> = {
  no_oauth_scope: "the nocal API does not open it to apps such as the CLI yet",
  not_in_cli_cap: "the CLI's login cannot ask for the permission it needs yet",
  knox_only: "only nocal's own apps can call it",
};

/** The `not_available_yet` error of a reserved command: the reason and the fallback. */
export function notAvailableYet(stub: BlockedCommandSpec): CliError {
  const route = `nocal api ${stub.method} ${stub.path.replace(/\{([^}]+)\}/g, "<$1>")}`;
  return new CliError(
    `nocal ${stub.command.join(" ")} is not available yet: ${BLOCKED_REASONS[stub.reason]}. For now, use the nocal app, or \`${route}\` with a first-party token (see \`nocal login --help\`).`,
    { code: "not_available_yet", exitCode: ExitCode.Usage, fields: { reason: stub.reason } },
  );
}

function commandRemoved(stub: RemovedCommandSpec): CliError {
  return new CliError(`nocal ${stub.command.join(" ")} was removed. ${stub.message}`, {
    code: "command_removed",
    exitCode: ExitCode.Usage,
  });
}

/** A hidden command that takes any arguments and fails with `error`. Skipped when the name is taken. */
function addStub(program: Command, nouns: Readonly<Record<string, string>>, words: string[], summary: string, error: () => CliError): void {
  const parent = groupFor(program, words.slice(0, -1), nouns, true);
  const name = words[words.length - 1]!;
  if (parent.commands.some((c) => c.name() === name || c.aliases().includes(name))) return;
  parent
    .command(name, { hidden: true })
    .description(summary)
    .argument("[args...]")
    .allowUnknownOption()
    .allowExcessArguments()
    .action(() => {
      throw error();
    });
}

/**
 * Find or create the command group for `words`, such as `["notes", "trash"]`.
 * A group made only for hidden stubs is hidden too. A real command that
 * joins it later shows it again.
 */
function groupFor(program: Command, words: string[], nouns: Readonly<Record<string, string>>, hidden: boolean): Command {
  let current = program;
  for (let i = 0; i < words.length; i++) {
    const word = words[i]!;
    const key = words.slice(0, i + 1).join(" ");
    let next = current.commands.find((c) => c.name() === word);
    if (!next) {
      next = current.command(word, { hidden }).description(nouns[key] ?? `${key} commands`);
    } else if (next.commands.length === 0 && (next as unknown as { _actionHandler?: unknown })._actionHandler) {
      throw new Error(`"${key}" is a command, so generated commands cannot go under it.`);
    } else if (!hidden) {
      (next as unknown as { _hidden: boolean })._hidden = false;
    }
    current = next;
  }
  return current;
}

/** Flags that take scalar values and become one Commander option each. */
function isFlagField(field: FieldSpec): boolean {
  if (field.type === "object") return false;
  if (field.type === "array") return field.itemType !== undefined && !["object", "array", "file"].includes(field.itemType);
  return true;
}

/**
 * An optional boolean is a switch: `--x` sends true, `--no-x` sends false,
 * and neither sends nothing (so a PATCH leaves the field as it is). A
 * required boolean takes `<true|false>`.
 */
export function isSwitch(field: FieldSpec): boolean {
  return field.type === "boolean" && !field.required;
}

/** The Commander options for one field: one, or two for a switch (`--x` and `--no-x`). */
function optionsFor(field: FieldSpec, from: "query" | "body"): Option[] {
  const isArray = field.type === "array";
  const scalar: ValueType = isArray ? (field.itemType ?? "string") : field.type;
  const parts: string[] = [];
  if (field.description) parts.push(field.description);
  if (field.required) parts.push("Required.");
  if (isArray) parts.push("Repeat for more than one.");
  if (from === "body" && field.nullable && field.type !== "boolean") parts.push("Pass null to send JSON null.");
  if (from === "query" && !field.description) parts.push(`Query parameter ${field.name}.`);
  const help = parts.join(" ") || `The ${field.name} field.`;
  if (isSwitch(field)) {
    const no = field.nullable && from === "body" ? `Send ${field.name}=false. (Leave both out to keep it as it is.)` : `Send ${field.name}=false.`;
    return [new Option(`--${field.flag}`, `${help} Sends true.`), new Option(`--no-${field.flag}`, no)];
  }
  const placeholder = scalar === "boolean" ? "true|false" : field.type === "file" ? "path" : "value";
  const option = new Option(`--${field.flag} <${placeholder}>`, help);
  const values = field.enum ?? (scalar === "boolean" ? ["true", "false"] : undefined);
  if (values) option.choices(field.nullable && from === "body" && !isArray ? [...values, "null"] : values);
  if (isArray) option.argParser(collect);
  return [option];
}

function addSpecCommand(parent: Command, ctx: CommandContext, spec: CommandSpec): void {
  const name = spec.command[spec.command.length - 1]!;
  const command = parent.command(name).summary(spec.summary).description(spec.description || spec.summary);
  for (const param of spec.pathParams) command.argument(`<${param.name}>`, param.description ?? `The ${param.name}`);

  const optionFields: Array<{ option: Option; field: FieldSpec; from: "query" | "body" }> = [];
  for (const field of spec.query) {
    const options = optionsFor(field.type === "object" ? { ...field, type: "string" } : field, "query");
    for (const option of options) command.addOption(option);
    optionFields.push({ option: options[0]!, field, from: "query" });
  }

  const kind = spec.response.kind;
  if (kind === "page" || kind === "before") addPageOptions(command, "Items", spec.maxLimit);

  const body = spec.body;
  const inputOnlyFields: FieldSpec[] = [];
  if (body && !body.inputOnly) {
    for (const field of body.fields) {
      if (!isFlagField(field)) {
        inputOnlyFields.push(field);
        continue;
      }
      const options = optionsFor(field, "body");
      for (const option of options) command.addOption(option);
      optionFields.push({ option: options[0]!, field, from: "body" });
    }
  }
  if (body?.contentType === "json") {
    command
      .addOption(new Option("-F, --field <key=value>", "Add a typed body field (true, false, null and integers become JSON). key[]=value builds a list").argParser(collect))
      .addOption(new Option("-f, --raw-field <key=value>", "Add a string body field").argParser(collect))
      .option("--input <file>", 'Read the JSON body from a file, or "-" for stdin. Flags and fields are added on top');
  }
  if (kind === "binary") command.option("--output <file>", 'Write the file here, or "-" for stdout. Required');
  if (spec.destructive) command.option("--yes", "Do it without asking. Scripts must pass it");

  command.addHelpText("after", helpFooter(spec, inputOnlyFields));

  command.action(async (...args: unknown[]) => {
    const self = args[args.length - 1] as Command;
    const opts = self.opts<Record<string, unknown>>();
    const positional = args.slice(0, spec.pathParams.length) as string[];
    await runSpec(ctx, spec, positional, opts, optionFields);
  });
}

/** The flag of the spec's preview field, such as `dry-run`. */
function previewFlagName(spec: CommandSpec): string | undefined {
  return [...spec.query, ...(spec.body?.fields ?? [])].find((f) => f.name === spec.previewFlag)?.flag;
}

function usageLine(spec: CommandSpec): string {
  return ["nocal", ...spec.command, ...spec.pathParams.map((p) => `<${p.name}>`)].join(" ");
}

function helpFooter(spec: CommandSpec, inputOnlyFields: FieldSpec[]): string {
  const lines = ["", `API: ${spec.method} ${spec.path} (${spec.operationId})`, `Needs scope: ${spec.scopes.join(" ")}`];
  if (spec.destructive) {
    const preview = spec.previewFlag ? previewFlagName(spec) : undefined;
    lines.push(
      `Asks before it runs. In a script, pass --yes, or it exits 2 (confirmation_required).${preview ? ` With --${preview} it only previews, so it does not ask.` : ""}`,
    );
  }
  if (spec.fixedQuery) lines.push(`Always sends ${Object.entries(spec.fixedQuery).map(([k, v]) => `${k}=${v}`).join(", ")}.`);
  if (spec.response.kind === "binary" || spec.body?.contentType === "multipart") {
    lines.push(`Waits up to ${LONG_TIMEOUT_SECONDS / 60} minutes for the file, or NOCAL_TIMEOUT seconds when that is longer.`);
  }
  if (inputOnlyFields.length > 0) {
    lines.push(`Send with -F or --input: ${inputOnlyFields.map((f) => `${f.name} (${f.type}${f.required ? ", required" : ""})`).join(", ")}`);
  }
  if (spec.body?.inputOnly) lines.push("The body is too nested for flags. Send it with --input <file>.");
  const output: Record<CommandSpec["response"]["kind"], string> = {
    json: "Output: the API's JSON object.",
    page: 'Output: {"items":[...],"next":<cursor or null>,"count":<total>}. Pass next back with --cursor.',
    before: 'Output: {"items":[...],"next":<cursor or null>}. Pass next back with --cursor.',
    array: 'Output: {"items":[...],"next":null}.',
    empty: 'Output: {"ok":true} plus the ids from the path.',
    binary: 'Output: the file goes to --output; prints {"path","bytes"}.',
  };
  lines.push(output[spec.response.kind]);
  const required = [...spec.query, ...(spec.body?.fields ?? [])]
    .filter((f) => f.required && isFlagField(f) && !spec.body?.inputOnly)
    .map((f) => ` --${f.flag} <${f.type === "boolean" ? "true|false" : f.flag}>`)
    .join("");
  const extra = (spec.destructive ? " --yes" : "") + (spec.response.kind === "binary" ? " --output <file>" : "");
  lines.push("", "Example:", `  ${usageLine(spec)}${required}${extra}`);
  return lines.join("\n");
}

/** Convert a flag value to its JSON type. Throws a usage error for a bad value. */
function convert(value: string, type: ValueType, flag: string): unknown {
  switch (type) {
    case "integer":
      if (!/^-?\d+$/.test(value)) throw usageError(`--${flag} must be a whole number.`);
      return Number(value);
    case "number": {
      const n = Number(value);
      if (value.trim() === "" || !Number.isFinite(n)) throw usageError(`--${flag} must be a number.`);
      return n;
    }
    case "boolean":
      return value === "true";
    default:
      return value;
  }
}

function fieldValue(field: FieldSpec, raw: unknown, from: "query" | "body"): unknown {
  if (typeof raw === "boolean") return raw; // a switch
  if (from === "body" && field.nullable && raw === "null") return null;
  if (field.type === "array") {
    const items = (raw as string[]).map((v) => convert(v, field.itemType ?? "string", field.flag));
    return items;
  }
  return convert(String(raw), field.type, field.flag);
}

async function runSpec(
  ctx: CommandContext,
  spec: CommandSpec,
  positional: string[],
  opts: Record<string, unknown>,
  optionFields: Array<{ option: Option; field: FieldSpec; from: "query" | "body" }>,
): Promise<void> {
  const pathValues: Record<string, string> = {};
  spec.pathParams.forEach((p, i) => (pathValues[p.name] = positional[i]!));
  const path = fillPath(spec.path, pathValues);
  const kind = spec.response.kind;

  const output = typeof opts.output === "string" ? opts.output : undefined;
  if (kind === "binary" && output === undefined) throw usageError('Pass --output <file> (or "-" for stdout).');

  // Query.
  const query: Array<[string, string]> = [];
  const bodyFlags: Array<[string, unknown]> = [];
  for (const { option, field, from } of optionFields) {
    const raw = opts[option.attributeName()];
    if (raw === undefined) {
      if (field.required && from === "query") throw usageError(`--${field.flag} is required.`);
      continue;
    }
    const value = fieldValue(field, raw, from);
    if (from === "query") {
      for (const item of Array.isArray(value) ? value : [value]) query.push([field.name, String(item)]);
    } else {
      bodyFlags.push([field.name, value]);
    }
  }
  for (const [name, value] of Object.entries(spec.fixedQuery ?? {})) query.push([name, value]);
  let before: ReturnType<typeof beforeQuery> | undefined;
  let pageQ: ReturnType<typeof pageQuery> | undefined;
  if (kind === "page") {
    pageQ = pageQuery(opts as PageOptions, spec.maxLimit);
    if (pageQ.per_page !== undefined) query.push(["per_page", String(pageQ.per_page)]);
    if (pageQ.page !== undefined) query.push(["page", String(pageQ.page)]);
  } else if (kind === "before") {
    before = beforeQuery(opts as PageOptions, spec.maxLimit);
    if (before.limit !== undefined) query.push(["limit", String(before.limit)]);
    if (before.before !== undefined) query.push(["before", before.before]);
  }

  // Ask before reading stdin, so a script without --yes fails at once. A
  // preview (such as notes clean --dry-run) changes nothing, so it does not ask.
  const preview =
    spec.previewFlag !== undefined &&
    (bodyFlags.some(([name, value]) => name === spec.previewFlag && value === true) ||
      query.some(([name, value]) => name === spec.previewFlag && value === "true"));
  if (spec.destructive && !preview) {
    const commandLine = ["nocal", ...spec.command, ...positional].join(" ");
    const question = spec.confirm
      ? spec.confirm.replace(/<([^>]+)>/g, (whole, name: string) => pathValues[name] ?? whole)
      : `${spec.summary.replace(/[.!?]$/, "")}: ${commandLine}?`;
    await confirmAction(ctx.runtime, { yes: opts.yes === true, question, command: commandLine });
  }

  // Body.
  const request: ApiRequest = { method: spec.method, path, query };
  if (spec.body?.contentType === "json") {
    request.json = await jsonBody(ctx, spec, opts, bodyFlags);
  } else if (spec.body?.contentType === "multipart") {
    request.form = await multipartBody(spec, bodyFlags);
  }
  if (kind === "binary") {
    request.binary = true;
    request.stream = true;
  }
  if (kind === "binary" || spec.body?.contentType === "multipart") request.long = true;

  const api = ctx.api();
  const response = await api.request(request);
  if (!response.ok) throw await api.errorFor(response);

  const out = ctx.output();
  if (kind === "binary" && response.data === undefined && (response.stream !== undefined || response.bytes !== undefined)) {
    await writeDownload(ctx.runtime.stdout, out, output!, response);
    return;
  }

  if (response.data === undefined) {
    if (response.text) {
      throw apiError(
        `Expected JSON from ${response.url} but got content type ${response.contentType || "(none)"} (HTTP ${response.status}).`,
        response.status,
      );
    }
    const ok: OkOutput = { ok: true, ...pathValues };
    out.result(ok, () => "Done.");
    return;
  }
  printResult(ctx, spec, response.data, { page: pageQ ?? {}, before: before ?? {} });
}

async function jsonBody(
  ctx: CommandContext,
  spec: CommandSpec,
  opts: Record<string, unknown>,
  bodyFlags: Array<[string, unknown]>,
): Promise<unknown> {
  const fields: Array<[string, unknown]> = [
    ...((opts.field as string[] | undefined) ?? []).map((f) => parseField(f, true)),
    ...((opts.rawField as string[] | undefined) ?? []).map((f) => parseField(f, false)),
  ];
  let base: unknown;
  if (typeof opts.input === "string") {
    const text = await readTextInput(opts.input, ctx.runtime.stdin, "--input");
    try {
      base = JSON.parse(text);
    } catch {
      throw usageError("--input must be JSON.");
    }
  }
  const extra = { ...buildBody(fields) };
  for (const [name, value] of bodyFlags) {
    if (name in extra) throw usageError(`Field "${name}" is set both by a flag and by -F/-f.`);
    extra[name] = value;
  }
  const hasExtra = Object.keys(extra).length > 0;
  if (base !== undefined && (typeof base !== "object" || base === null || Array.isArray(base))) {
    if (hasExtra) throw usageError("--input is not a JSON object, so flags and -F fields cannot be added to it.");
    return base;
  }
  const body = { ...((base as Record<string, unknown> | undefined) ?? {}), ...extra };
  if (base === undefined && !hasExtra && !spec.body!.required) return undefined;
  for (const field of spec.body!.fields) {
    if (field.required && !(field.name in body)) {
      const how = isFlagField(field) && !spec.body!.inputOnly ? `--${field.flag}` : `-F ${field.name}=... or --input`;
      throw usageError(`The ${field.name} field is required. Pass ${how}.`);
    }
  }
  return body;
}

async function multipartBody(spec: CommandSpec, bodyFlags: Array<[string, unknown]>): Promise<FormData> {
  const form = new FormData();
  const given = new Map(bodyFlags);
  for (const field of spec.body!.fields) {
    const value = given.get(field.name);
    if (value === undefined) {
      if (field.required) throw usageError(`--${field.flag} is required.`);
      continue;
    }
    if (field.type === "file") {
      const path = String(value);
      let bytes: Buffer;
      try {
        bytes = await readFile(path);
      } catch (err) {
        throw usageError(`Could not read --${field.flag} file ${path}: ${(err as Error).message}`);
      }
      form.append(field.name, new Blob([new Uint8Array(bytes)]), basename(path));
    } else {
      for (const item of Array.isArray(value) ? value : [value]) form.append(field.name, String(item));
    }
  }
  return form;
}

/**
 * Print a JSON response by the generated-command JSON rules:
 *
 * - a DRF page: `{items, next, count}`
 * - a before-style page: `{items, next}`
 * - a bare array: `{items, next: null}`
 * - an object: as is
 * - any other value: `{value}`
 */
export function normalizeResult(
  spec: Pick<CommandSpec, "response">,
  data: unknown,
  queries: { page: ReturnType<typeof pageQuery>; before: ReturnType<typeof beforeQuery> },
): unknown {
  const kind = spec.response;
  const record = typeof data === "object" && data !== null && !Array.isArray(data) ? (data as Record<string, unknown>) : undefined;
  if (kind.kind === "page" && record && Array.isArray(record.results)) {
    return toPageListOutput(record as { results: unknown[]; next?: string | null; count?: number | null }, queries.page);
  }
  if (kind.kind === "before" && record && Array.isArray(record[kind.itemsKey])) {
    return toBeforeListOutput(record[kind.itemsKey] as unknown[], record.has_more === true, queries.before);
  }
  if (Array.isArray(data)) return { items: data, next: null };
  if (record) return record;
  return { value: data };
}

function printResult(
  ctx: CommandContext,
  spec: CommandSpec,
  data: unknown,
  queries: { page: ReturnType<typeof pageQuery>; before: ReturnType<typeof beforeQuery> },
): void {
  const result = normalizeResult(spec, data, queries);
  ctx.output().result(result, (value) => toText(spec, value));
}

function isList(value: unknown): value is ListOutput<unknown> {
  const v = value as Partial<ListOutput<unknown>> | null;
  return typeof v === "object" && v !== null && Array.isArray(v.items) && "next" in v;
}

/** The text a generated command prints on a terminal. */
export function toText(spec: Pick<CommandSpec, "columns">, value: unknown): string {
  if (isList(value)) {
    const first = value.items[0];
    const columns = spec.columns ?? defaultColumns(first);
    return listText(value, "No results.", (item) =>
      columns.map((c) => cell((item as Record<string, unknown> | null)?.[c])).join("  "),
    );
  }
  if (typeof value !== "object" || value === null) return cell(value);
  const lines: string[] = [];
  for (const [key, v] of Object.entries(value)) {
    if (typeof v === "string" && v.includes("\n")) {
      lines.push(`${stripControl(key)}:`, ...sanitizeBody(v).split("\n").map((l) => `  ${l}`));
    } else {
      lines.push(`${stripControl(key)}: ${cell(v)}`);
    }
  }
  return lines.length > 0 ? lines.join("\n") : "Done.";
}

const LABEL_KEYS = ["title", "name", "summary", "label", "value", "email", "status", "kind"];

function defaultColumns(item: unknown): string[] {
  if (typeof item !== "object" || item === null) return [];
  const keys = Object.keys(item);
  const label = LABEL_KEYS.find((k) => keys.includes(k));
  if (keys.includes("id")) return label ? ["id", label] : ["id"];
  const scalars = keys.filter((k) => {
    const v = (item as Record<string, unknown>)[k];
    return v === null || typeof v !== "object";
  });
  return scalars.slice(0, 3);
}

function cell(value: unknown): string {
  if (value === null || value === undefined) return "-";
  if (Array.isArray(value)) return `[${value.length} item${value.length === 1 ? "" : "s"}]`;
  if (typeof value === "object") {
    const text = JSON.stringify(value);
    return stripControl(text.length > 80 ? `${text.slice(0, 77)}...` : text);
  }
  return stripControl(String(value));
}
