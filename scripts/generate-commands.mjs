// Generate the spec commands from the vendored API schema and the manifest.
//
// Usage:
//   npm run generate:commands            Write src/generated/commands.ts, spec/commands.json,
//                                        skills/nocal/generated.md and manifest/_surface.json.
//   npm run generate:commands -- --check Fail if the manifest is wrong, a command lost part of its
//                                        surface, or the written files are stale.
//   npm run generate:commands -- --init  Add every unmapped operation to its manifest file with a default entry.
//
// Inputs: schema/nocal-api.json (see scripts/sync-schema.mjs) and manifest/*.json.
// Each manifest file holds the operations of one schema tag. Every operation
// in the schema appears in exactly one entry. See manifest/README.md.
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { RESERVED_FLAGS } from "./reserved-flags.mjs";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const SCHEMA_PATH = join(repoRoot, "schema/nocal-api.json");
const MANIFEST_DIR = join(repoRoot, "manifest");
const CONFIG_PATH = join(MANIFEST_DIR, "_config.json");
const COMMANDS_OUT = join(repoRoot, "src/generated/commands.ts");
const SKILL_OUT = join(repoRoot, "skills/nocal/generated.md");
// The same specs as data, for the Rust CLI (crates/nocal embeds it).
const SPEC_JSON_OUT = join(repoRoot, "spec/commands.json");
// Tests point this at a changed copy to check the surface lock.
const SURFACE_PATH = process.env.NOCAL_SURFACE_FILE ? resolve(process.env.NOCAL_SURFACE_FILE) : join(MANIFEST_DIR, "_surface.json");

const METHODS = ["get", "post", "put", "patch", "delete"];
const EXCLUDE_REASONS = new Set([
  "internal",
  "auth_plumbing",
  "payment",
  "device",
  "desktop_only",
  "app_only",
  "alias",
  "growth",
  "decides_proposal",
  "credential_mint",
  "put_twin",
]);
const BLOCKED_REASONS = new Set(["no_oauth_scope", "not_in_cli_cap", "knox_only"]);
const ENTRY_KEYS = new Set([
  "command",
  "curated",
  "exclude",
  "blocked",
  "note",
  "destructive",
  "columns",
  "body",
  "flags",
  "query",
  "fixedQuery",
  "maxLimit",
  "summary",
  "description",
  "confirm",
  "previewFlag",
]);

const args = new Set(process.argv.slice(2));
const CHECK = args.has("--check");
const INIT = args.has("--init");

const errors = [];
const fail = (message) => errors.push(message);
function exitOnErrors() {
  if (errors.length === 0) return;
  console.error(`generate:commands: ${errors.length} problem(s):`);
  for (const e of errors) console.error(`  - ${e}`);
  process.exit(1);
}

const schema = JSON.parse(readFileSync(SCHEMA_PATH, "utf8"));
const config = JSON.parse(readFileSync(CONFIG_PATH, "utf8"));
const cliScopes = new Set(config.cliScopes);
const version = String(schema.info?.version ?? "").replace(/[^\w.+-]/g, "");
if (!version) fail("schema/nocal-api.json has no info.version");

// ---------------------------------------------------------------------------
// Schema helpers

function resolveRef(node) {
  let current = node;
  for (let i = 0; current && current.$ref && i < 20; i++) {
    const name = current.$ref.split("/").pop();
    current = schema.components?.schemas?.[name];
  }
  return current ?? {};
}

/** allOf with one item is how spectacular wraps a $ref with a description. */
function unwrap(node) {
  const resolved = resolveRef(node);
  if (Array.isArray(resolved.allOf) && resolved.allOf.length === 1) {
    return { ...resolveRef(resolved.allOf[0]), ...omit(resolved, ["allOf"]) };
  }
  return resolved;
}

function omit(object, keys) {
  return Object.fromEntries(Object.entries(object).filter(([k]) => !keys.includes(k)));
}

const ENTITIES = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " " };

/** Decode the HTML entities spectacular leaves in a description, such as `&lt;`. */
function decodeEntities(text) {
  return String(text ?? "").replace(/&(#x[0-9a-f]+|#\d+|[a-z]+);/gi, (whole, name) => {
    if (name[0] === "#") {
      const code = name[1] === "x" || name[1] === "X" ? parseInt(name.slice(2), 16) : parseInt(name.slice(1), 10);
      return Number.isFinite(code) && code > 0 && code < 0x110000 ? String.fromCodePoint(code) : whole;
    }
    return ENTITIES[name.toLowerCase()] ?? whole;
  });
}

/**
 * Drop a leading route such as "`GET /agent/runs/<id>/`: " or
 * "`GET`/`PUT /agent/context/`: ". The help shows the route in its footer.
 */
function stripLeadingRoute(text) {
  const stripped = text.replace(/^(?:`[^`\n]*`[\s/]*)+:\s*/, "");
  return stripped === text ? text : stripped.charAt(0).toUpperCase() + stripped.slice(1);
}

/** One line of help text: no control characters, collapsed spaces. */
function oneLine(text) {
  return decodeEntities(text)
    .replace(/[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]/g, " ")
    .replace(/``/g, "`")
    .replace(/\s+/g, " ")
    .trim();
}

/** Multi-line help text: keep newlines, drop other control characters. */
function cleanText(text) {
  return decodeEntities(text)
    .replace(/\r\n/g, "\n")
    .replace(/[\u0000-\u0009\u000b-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]/g, " ")
    .replace(/``/g, "`")
    .replace(/[ \t]+\n/g, "\n")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}

/** The first sentence, at most 100 characters. */
function firstSentence(text) {
  const line = oneLine(text);
  const match = /^(.+?[.!?])(\s|$)/.exec(line);
  let sentence = match ? match[1] : line;
  if (sentence.length > 100) sentence = `${sentence.slice(0, 97).trimEnd()}...`;
  return sentence;
}

function kebab(name) {
  return name.replace(/_/g, "-").replace(/([a-z0-9])([A-Z])/g, "$1-$2").toLowerCase();
}

/** The value type of a schema node, for flag parsing. */
function valueType(node) {
  const s = unwrap(node);
  if (Array.isArray(s.enum)) return "string";
  if (s.type === "integer") return "integer";
  if (s.type === "number") return "number";
  if (s.type === "boolean") return "boolean";
  if (s.type === "array") return "array";
  if (s.type === "object" || s.properties || s.oneOf || s.anyOf || s.additionalProperties) return "object";
  return "string";
}

function enumOf(node) {
  const s = unwrap(node);
  const values = Array.isArray(s.enum) ? s.enum.filter((v) => v !== null && v !== "") : undefined;
  return values && values.length > 0 ? values.map(String) : undefined;
}

function itemTypeOf(node) {
  const s = unwrap(node);
  return s.type === "array" ? valueType(s.items ?? {}) : undefined;
}

// ---------------------------------------------------------------------------
// Operations

const operations = [];
for (const [path, item] of Object.entries(schema.paths ?? {})) {
  for (const method of METHODS) {
    const op = item[method];
    if (!op) continue;
    operations.push({ path, method, op, tag: op.tags?.[0] ?? path.split("/")[1] });
  }
}
const byId = new Map(operations.map((o) => [o.op.operationId, o]));
if (byId.size !== operations.length) fail("the schema has duplicate operationIds");

/** The response kind of an operation: how the runtime reads and prints the body. */
function responseKind(entry) {
  const { op } = entry;
  const success = Object.entries(op.responses ?? {}).filter(([code]) => /^2/.test(code));
  if (success.length === 0) return { kind: "empty" };
  const queryNames = new Set((op.parameters ?? []).filter((p) => p.in === "query").map((p) => p.name));
  for (const [, response] of success) {
    const content = response.content ?? {};
    const types = Object.keys(content);
    if (types.some((t) => t.includes("event-stream"))) return { kind: "stream" };
    if (types.some((t) => t === "application/zip" || t === "application/octet-stream")) return { kind: "binary" };
    const json = content["application/json"];
    if (!json) continue;
    const body = unwrap(json.schema ?? {});
    if (body.type === "array") return { kind: "array" };
    const props = body.properties ?? {};
    if (props.results && props.next && queryNames.has("page")) return { kind: "page" };
    if (props.has_more && queryNames.has("before")) {
      const arrays = Object.entries(props).filter(([, v]) => unwrap(v).type === "array");
      if (arrays.length === 1) return { kind: "before", itemsKey: arrays[0][0] };
    }
    return { kind: "json" };
  }
  return { kind: "empty" };
}

function pathParams(entry) {
  const names = [...entry.path.matchAll(/\{([^}]+)\}/g)].map((m) => m[1]);
  const params = entry.op.parameters ?? [];
  return names.map((name) => {
    const p = params.find((x) => x.in === "path" && x.name === name) ?? {};
    return { name, description: oneLine(p.description) || undefined };
  });
}

function queryParams(entry, kind, flagOverrides, allowed) {
  const skip = kind === "page" ? new Set(["page", "per_page"]) : kind === "before" ? new Set(["before", "limit"]) : new Set();
  const known = new Set((entry.op.parameters ?? []).filter((p) => p.in === "query").map((p) => p.name));
  for (const name of allowed ?? []) if (!known.has(name)) fail(`${entry.op.operationId}: "query" lists ${name}, which is not a query parameter`);
  return (entry.op.parameters ?? [])
    .filter((p) => p.in === "query" && !skip.has(p.name) && (allowed === undefined || allowed.includes(p.name)))
    .map((p) => {
      const type = valueType(p.schema ?? {});
      const param = {
        name: p.name,
        flag: flagOverrides[p.name] ?? kebab(p.name),
        type: type === "object" ? "string" : type,
        required: Boolean(p.required),
      };
      const values = enumOf(p.schema ?? {}) ?? (type === "array" ? enumOf(unwrap(p.schema).items ?? {}) : undefined);
      if (values) param.enum = values;
      if (type === "array") param.itemType = itemTypeOf(p.schema) ?? "string";
      const description = oneLine(p.description);
      if (description) param.description = description;
      return param;
    });
}

function bodySpec(entry, manifestEntry, flagOverrides) {
  const content = entry.op.requestBody?.content;
  if (!content || manifestEntry.body === "none") return null;
  const required = Boolean(entry.op.requestBody.required);
  const contentType = content["application/json"] ? "json" : content["multipart/form-data"] ? "multipart" : null;
  if (!contentType) {
    fail(`${entry.op.operationId}: request body type ${Object.keys(content).join(", ")} is not supported`);
    return null;
  }
  const node = unwrap(content[contentType === "json" ? "application/json" : "multipart/form-data"].schema ?? {});
  const inputOnly = manifestEntry.body === "input";
  const props = node.type === "object" || node.properties ? (node.properties ?? {}) : null;
  const spec = { contentType, required, inputOnly: inputOnly || (contentType === "json" && props === null), fields: [] };
  if (props === null) return spec;
  const requiredFields = new Set(node.required ?? []);
  for (const [name, raw] of Object.entries(props)) {
    const prop = unwrap(raw);
    if (prop.readOnly) continue;
    const isFile = contentType === "multipart" && prop.format === "binary";
    const type = isFile ? "file" : valueType(prop);
    const field = { name, flag: flagOverrides[name] ?? kebab(name), type, required: requiredFields.has(name) };
    const values = enumOf(prop);
    if (values) field.enum = values;
    if (type === "array") field.itemType = itemTypeOf(prop) ?? "string";
    if (prop.nullable) field.nullable = true;
    const description = oneLine(prop.description ?? raw.description);
    if (description) field.description = description;
    spec.fields.push(field);
  }
  return spec;
}

// ---------------------------------------------------------------------------
// Default command names (for --init only; the manifest pins the real names)

function defaultCommand(entry) {
  const segments = entry.path.split("/").filter(Boolean);
  const endsWithParam = /^\{.*\}$|:\{/.test(segments[segments.length - 1] ?? "");
  const literals = segments.slice(1).filter((s) => !s.includes("{"));
  const methodsOnPath = Object.keys(schema.paths[entry.path]).filter((m) => METHODS.includes(m));
  const kind = responseKind(entry).kind;
  let words = literals.map(kebab);
  let verb;
  if (entry.method === "get") {
    if (endsWithParam) verb = "get";
    else if (words.length > 0 && methodsOnPath.length === 1) verb = undefined;
    else verb = ["page", "array", "before"].includes(kind) ? "list" : "get";
  } else if (entry.method === "post") {
    if (endsWithParam || words.length === 0 || methodsOnPath.includes("get")) verb = "create";
    else verb = words.pop();
  } else {
    verb = { put: "replace", patch: "update", delete: "delete" }[entry.method];
  }
  const noun = kebab(entry.tag);
  if (words.length > 1) words = [words.join("-")];
  return [noun, ...words, ...(verb ? [verb] : [])].join(" ");
}

function defaultEntry(entry) {
  const scopes = entry.op["x-oauth-scopes"];
  const command = defaultCommand(entry);
  if (!Array.isArray(scopes) || scopes.length === 0) return { command, blocked: "no_oauth_scope" };
  if (!scopes.every((s) => cliScopes.has(s))) return { command, blocked: "not_in_cli_cap" };
  return { command };
}

// ---------------------------------------------------------------------------
// Manifest

const manifestFiles = readdirSync(MANIFEST_DIR).filter((f) => f.endsWith(".json") && !f.startsWith("_"));
/** tag -> { nouns, entries: Map(operationId -> entry) } */
const manifests = new Map();
for (const file of manifestFiles) {
  const tag = file.replace(/\.json$/, "");
  const raw = JSON.parse(readFileSync(join(MANIFEST_DIR, file), "utf8"));
  const { $nouns = {}, ...entries } = raw;
  manifests.set(tag, { nouns: $nouns, entries: new Map(Object.entries(entries)) });
}

if (INIT) {
  for (const entry of operations) {
    const owner = [...manifests.values()].find((m) => m.entries.has(entry.op.operationId));
    if (owner) continue;
    if (!manifests.has(entry.tag)) manifests.set(entry.tag, { nouns: {}, entries: new Map() });
    manifests.get(entry.tag).entries.set(entry.op.operationId, defaultEntry(entry));
  }
  for (const [tag, manifest] of manifests) {
    writeFileSync(join(MANIFEST_DIR, `${tag}.json`), formatManifest(tag, manifest));
  }
  console.error(`generate:commands: wrote ${manifests.size} manifest files`);
}

/** One entry per line, in schema order, so diffs stay small. */
function formatManifest(tag, manifest) {
  const order = new Map(operations.map((o, i) => [o.op.operationId, i]));
  const ids = [...manifest.entries.keys()].sort((a, b) => (order.get(a) ?? 1e9) - (order.get(b) ?? 1e9));
  const lines = [];
  if (Object.keys(manifest.nouns).length > 0) lines.push(`  "$nouns": ${JSON.stringify(manifest.nouns)}`);
  for (const id of ids) lines.push(`  ${JSON.stringify(id)}: ${JSON.stringify(manifest.entries.get(id))}`);
  return `{\n${lines.join(",\n")}\n}\n`;
}

// Validate: each operation in exactly one entry, in its tag's file.
const seen = new Map();
for (const [tag, manifest] of manifests) {
  for (const [id, value] of manifest.entries) {
    if (seen.has(id)) fail(`${id} is in manifest/${seen.get(id)}.json and manifest/${tag}.json`);
    seen.set(id, tag);
    const entry = byId.get(id);
    if (!entry) {
      fail(`manifest/${tag}.json: ${id} is not an operation in the schema (renamed or removed?)`);
      continue;
    }
    if (entry.tag !== tag) fail(`${id} belongs in manifest/${entry.tag}.json (its schema tag), not manifest/${tag}.json`);
    validateEntry(id, value, entry);
  }
}
for (const entry of operations) {
  if (!seen.has(entry.op.operationId)) {
    fail(`${entry.op.operationId} (${entry.method.toUpperCase()} ${entry.path}) is not in manifest/${entry.tag}.json. Run npm run generate:commands -- --init, then pin it, then npm run generate.`);
  }
}

function validateEntry(id, value, entry) {
  const where = `manifest/${entry.tag}.json ${id}`;
  if (typeof value !== "object" || value === null) return fail(`${where}: must be an object`);
  for (const key of Object.keys(value)) if (!ENTRY_KEYS.has(key)) fail(`${where}: unknown key "${key}"`);
  const kinds = ["command", "curated", "exclude"].filter((k) => value[k] !== undefined);
  if (kinds.length !== 1) return fail(`${where}: needs exactly one of command, curated or exclude`);
  if (value.exclude !== undefined && !EXCLUDE_REASONS.has(value.exclude)) fail(`${where}: unknown exclude reason "${value.exclude}"`);
  if (value.blocked !== undefined) {
    if (!BLOCKED_REASONS.has(value.blocked)) fail(`${where}: unknown blocked reason "${value.blocked}"`);
    if (value.command === undefined) fail(`${where}: blocked needs the command it will get`);
  }
  if (value.curated !== undefined && (typeof value.curated !== "string" || !value.curated)) fail(`${where}: curated names the command module`);
  if (value.command !== undefined) {
    const words = String(value.command).split(" ");
    if (words.length < 2 || words.length > 3 || !words.every((w) => /^[a-z][a-z0-9-]*$/.test(w))) {
      fail(`${where}: command "${value.command}" must be 2 or 3 lowercase words`);
    }
  }
  if (value.body !== undefined && value.body !== "input" && value.body !== "none") {
    fail(`${where}: body may be "input" (only --input) or "none" (the schema lists a body the API does not read)`);
  }
  if (value.query !== undefined && !(Array.isArray(value.query) && value.query.every((c) => typeof c === "string"))) {
    fail(`${where}: query must list the query parameters to keep (the schema copies list filters onto some operations)`);
  }
  if (value.maxLimit !== undefined && !(Number.isInteger(value.maxLimit) && value.maxLimit >= 1 && value.maxLimit < 100)) {
    fail(`${where}: maxLimit must be a whole number from 1 to 99 (the API's page size cap)`);
  }
  if (value.columns !== undefined && !(Array.isArray(value.columns) && value.columns.every((c) => typeof c === "string"))) {
    fail(`${where}: columns must be a list of field names`);
  }
  for (const key of ["summary", "description", "confirm"]) {
    if (value[key] !== undefined && (typeof value[key] !== "string" || !value[key].trim())) fail(`${where}: ${key} must be text`);
  }
  if (value.summary !== undefined && (value.summary.includes("\n") || value.summary.length > 100)) {
    fail(`${where}: summary must be one line of at most 100 characters`);
  }
  if (value.fixedQuery !== undefined) {
    const known = new Set((entry.op.parameters ?? []).filter((p) => p.in === "query").map((p) => p.name));
    if (typeof value.fixedQuery !== "object" || value.fixedQuery === null || Array.isArray(value.fixedQuery)) {
      fail(`${where}: fixedQuery maps query parameters to the value the command always sends`);
    } else {
      for (const [name, v] of Object.entries(value.fixedQuery)) {
        if (!known.has(name)) fail(`${where}: fixedQuery names ${name}, which is not a query parameter`);
        if (typeof v !== "string") fail(`${where}: fixedQuery ${name} must be a string`);
        if (value.query === undefined || value.query.includes(name)) fail(`${where}: fixedQuery ${name} needs "query" without it, so it is not also a flag`);
      }
    }
  }
  if (value.previewFlag !== undefined && value.command === undefined) fail(`${where}: previewFlag needs a command`);
  if (value.confirm !== undefined && value.command === undefined) fail(`${where}: confirm needs a command`);
  if (value.exclude === "put_twin") {
    const methods = Object.keys(schema.paths[entry.path] ?? {});
    if (entry.method !== "put" || !methods.includes("patch")) fail(`${where}: put_twin is for a PUT whose path also has a PATCH`);
  }
  // Reachability: a generated command must be callable with the CLI's token,
  // and a blocked one must still be blocked. This is how API scope work shows up.
  const scopes = entry.op["x-oauth-scopes"];
  const reachable = Array.isArray(scopes) && scopes.length > 0 && scopes.every((s) => cliScopes.has(s));
  if (value.command !== undefined && value.blocked === undefined && !reachable) {
    fail(`${where}: needs scopes ${JSON.stringify(scopes ?? null)}, which the CLI token cannot get. Mark it blocked.`);
  }
  if (value.blocked !== undefined && value.blocked !== "knox_only" && reachable) {
    fail(`${where}: is blocked as ${value.blocked}, but the schema now allows it with ${scopes.join(" ")}. Unblock it.`);
  }
}

exitOnErrors();

// ---------------------------------------------------------------------------
// Build the command table

const specs = [];
/** Reserved names: a hidden command that says why it is not available yet. */
const blockedStubs = [];
const nouns = {};
for (const manifest of manifests.values()) Object.assign(nouns, manifest.nouns);
const commandNames = new Map();
for (const entry of operations) {
  const value = manifests.get(entry.tag).entries.get(entry.op.operationId);
  if (value.command === undefined) continue;
  if (commandNames.has(value.command)) fail(`two operations use "${value.command}": ${commandNames.get(value.command)} and ${entry.op.operationId}`);
  commandNames.set(value.command, entry.op.operationId);
  if (value.blocked !== undefined) {
    blockedStubs.push({
      command: value.command.split(" "),
      reason: value.blocked,
      method: entry.method.toUpperCase(),
      path: entry.path,
      operationId: entry.op.operationId,
    });
    continue;
  }

  const id = entry.op.operationId;
  const response = responseKind(entry);
  if (response.kind === "stream") {
    fail(`${id}: streaming responses cannot be generated. Exclude or block it.`);
    continue;
  }
  const flagOverrides = value.flags ?? {};
  const description = value.description !== undefined ? cleanText(value.description) : stripLeadingRoute(cleanText(entry.op.description ?? entry.op.summary ?? ""));
  const spec = {
    operationId: id,
    command: value.command.split(" "),
    method: entry.method.toUpperCase(),
    path: entry.path,
    summary: value.summary ?? (firstSentence(description) || `${entry.method.toUpperCase()} ${entry.path}`),
    description,
    scopes: entry.op["x-oauth-scopes"],
    pathParams: pathParams(entry),
    query: queryParams(entry, response.kind, flagOverrides, value.query),
    body: bodySpec(entry, value, flagOverrides),
    response,
    destructive: value.destructive ?? entry.method === "delete",
  };
  if (value.fixedQuery !== undefined) spec.fixedQuery = value.fixedQuery;
  if (value.confirm !== undefined) {
    if (!spec.destructive) fail(`${id}: confirm needs a destructive command`);
    for (const [, name] of value.confirm.matchAll(/<([^>]+)>/g)) {
      if (!spec.pathParams.some((p) => p.name === name)) fail(`${id}: confirm names <${name}>, which is not a path parameter`);
    }
    spec.confirm = value.confirm;
  }
  if (value.previewFlag !== undefined) {
    const field = [...spec.query, ...(spec.body?.fields ?? [])].find((f) => f.name === value.previewFlag);
    if (!field || field.type !== "boolean" || field.required) fail(`${id}: previewFlag must name an optional boolean field`);
    else if (!spec.destructive) fail(`${id}: previewFlag needs a destructive command`);
    else spec.previewFlag = value.previewFlag;
  }
  if (value.maxLimit !== undefined) {
    if (spec.response.kind !== "page" && spec.response.kind !== "before") fail(`${entry.op.operationId}: maxLimit needs a paged list`);
    spec.maxLimit = value.maxLimit;
  }
  if (value.columns) spec.columns = value.columns;

  // Flag clashes: with the runtime's own flags, and with each other.
  const used = new Map();
  const reserved = new Set(RESERVED_FLAGS);
  for (const f of [...spec.query.map((q) => ({ ...q, from: "query" })), ...(spec.body?.fields ?? []).map((b) => ({ ...b, from: "body" }))]) {
    if (spec.body?.inputOnly && f.from === "body") continue;
    const names = isSwitch(f) ? [f.flag, `no-${f.flag}`] : [f.flag];
    for (const flag of names) {
      if (reserved.has(flag)) fail(`${id}: ${f.from} field "${f.name}" would be --${flag}, which the CLI uses. Rename it with "flags": {"${f.name}": "..."}.`);
      if (used.has(flag)) fail(`${id}: --${flag} is both ${used.get(flag)} and ${f.from} field "${f.name}". Rename one with "flags".`);
      used.set(flag, `${f.from} field "${f.name}"`);
    }
  }
  specs.push(spec);
}
exitOnErrors();

// ---------------------------------------------------------------------------
// Surface lock (manifest/_surface.json)
//
// Each generated command's public surface: its arguments, its flags with
// their types, its response kind and the keys of its empty output. Once a
// command ships, a later schema or manifest change may add to it, never take
// away. A command that must go gets a "removed" tombstone, and the CLI keeps
// a stub that exits with a clear error.

/** A switch: an optional boolean, `--x` for true and `--no-x` for false. */
function isSwitch(field) {
  return field.type === "boolean" && !field.required;
}

/** Flags that take scalar values (the same rule as `isFlagField` in src/spec/run.ts). */
function isFlagField(field) {
  if (field.type === "object") return false;
  if (field.type === "array") return field.itemType !== undefined && !["object", "array", "file"].includes(field.itemType);
  return true;
}

function flagSurface(field, from) {
  const out = { type: isSwitch(field) ? "switch" : field.type === "array" ? `list<${field.itemType ?? "string"}>` : field.type };
  if (field.required) out.required = true;
  if (field.enum) out.enum = [...field.enum];
  if (from === "body" && field.nullable) out.nullable = true;
  return out;
}

function surfaceOf(spec) {
  const flags = {};
  for (const q of spec.query) flags[q.flag] = flagSurface(q.type === "object" ? { ...q, type: "string" } : q, "query");
  const kind = spec.response.kind;
  if (kind === "page" || kind === "before") {
    flags.limit = { type: "integer" };
    flags.cursor = { type: "string" };
  }
  if (spec.body && !spec.body.inputOnly) {
    for (const f of spec.body.fields) if (isFlagField(f)) flags[f.flag] = flagSurface(f, "body");
  }
  if (spec.body?.contentType === "json") {
    flags.field = { type: "list<string>" };
    flags["raw-field"] = { type: "list<string>" };
    flags.input = { type: "string" };
  }
  if (kind === "binary") flags.output = { type: "string", required: true };
  if (spec.destructive) flags.yes = { type: "switch" };
  const entry = { args: spec.pathParams.map((p) => p.name), flags: sortKeys(flags), response: kind };
  if (kind === "empty") entry.emptyKeys = ["ok", ...spec.pathParams.map((p) => p.name)];
  return entry;
}

/** What `now` lost or changed compared with the locked `old`. Additions are fine. */
function surfaceProblems(name, old, now) {
  const problems = [];
  const where = `"${name}"`;
  // Positional arguments: scripts pass them by place, so the count is the
  // contract. Their names show up in an empty output, checked below.
  if ((old.args ?? []).length !== now.args.length) {
    problems.push(`${where}: its arguments changed from <${(old.args ?? []).join("> <")}> to <${now.args.join("> <")}>`);
  }
  if (old.response !== now.response) problems.push(`${where}: its response changed from ${old.response} to ${now.response}`);
  for (const key of old.emptyKeys ?? []) {
    if (!(now.emptyKeys ?? []).includes(key)) problems.push(`${where}: its empty output lost the key ${key}`);
  }
  for (const [flag, before] of Object.entries(old.flags ?? {})) {
    const after = now.flags[flag];
    if (!after) {
      problems.push(`${where}: lost --${flag}`);
      continue;
    }
    if (before.type !== after.type) problems.push(`${where}: --${flag} changed type from ${before.type} to ${after.type}`);
    if (!before.required && after.required) problems.push(`${where}: --${flag} became required`);
    if (before.nullable && !after.nullable) problems.push(`${where}: --${flag} no longer takes null`);
    if (!before.enum && after.enum) problems.push(`${where}: --${flag} now takes only ${after.enum.join(", ")}`);
    if (before.enum && after.enum) {
      const lost = before.enum.filter((v) => !after.enum.includes(v));
      if (lost.length > 0) problems.push(`${where}: --${flag} lost the values ${lost.join(", ")}`);
    }
  }
  return problems;
}

const lockedSurface = existsSync(SURFACE_PATH) ? JSON.parse(readFileSync(SURFACE_PATH, "utf8")) : {};
const { $about: _about, ...locked } = lockedSurface;
const surface = {};
const removedStubs = [];
const generatedNames = new Set(specs.map((s) => s.command.join(" ")));
for (const spec of specs) surface[spec.command.join(" ")] = surfaceOf(spec);
for (const [name, old] of Object.entries(locked)) {
  if (old.removed !== undefined) {
    if (typeof old.removed !== "string" || !old.removed.trim()) fail(`manifest/_surface.json "${name}": removed must say what to use instead`);
    if (generatedNames.has(name) || commandNames.has(name)) fail(`manifest/_surface.json "${name}" is removed, but the manifest maps it again. Pick a new name.`);
    surface[name] = old;
    removedStubs.push({ command: name.split(" "), message: old.removed });
    continue;
  }
  const now = surface[name];
  if (!now) {
    fail(
      `manifest/_surface.json "${name}" shipped, but no generated command has that name now. Restore it, or replace its entry with {"removed": "<what to use instead>"} so the CLI keeps a stub.`,
    );
    continue;
  }
  for (const problem of surfaceProblems(name, old, now)) fail(`manifest/_surface.json ${problem}. Shipped commands may only gain flags.`);
}
exitOnErrors();

const surfaceJson = `{\n${[
  `  "$about": ${JSON.stringify("The locked surface of each generated command. npm run generate adds to it; see manifest/README.md.")}`,
  ...Object.keys(surface)
    .sort()
    .map((name) => `  ${JSON.stringify(name)}: ${JSON.stringify(surface[name])}`),
].join(",\n")}\n}\n`;

// ---------------------------------------------------------------------------
// Write

const header = `// Generated by scripts/generate-commands.mjs from schema/nocal-api.json and manifest/*.json.
// nocal API schema version: ${version}
// Do not edit. Run \`npm run generate\`.
`;
const commandsTs = `${header}import type { BlockedCommandSpec, CommandSpec, RemovedCommandSpec } from "../spec/types.js";

/** The API version of the vendored schema these commands come from. */
export const SCHEMA_VERSION = ${JSON.stringify(version)};

/** Help text for command groups that only generated commands create. */
export const NOUN_DESCRIPTIONS: Readonly<Record<string, string>> = ${JSON.stringify(sortKeys(nouns), null, 2)};

/** One entry per generated command, in schema order. */
export const COMMAND_SPECS: readonly CommandSpec[] = ${JSON.stringify(specs, null, 2)};

/** Reserved names the manifest blocks. Each becomes a hidden command that exits 2 (not_available_yet). */
export const BLOCKED_COMMANDS: readonly BlockedCommandSpec[] = ${JSON.stringify(blockedStubs, null, 2)};

/** Removed commands from manifest/_surface.json. Each becomes a hidden command that exits 2 (command_removed). */
export const REMOVED_COMMANDS: readonly RemovedCommandSpec[] = ${JSON.stringify(removedStubs, null, 2)};
`;

// The Rust CLI reads the same data as JSON. Keep it in step with commandsTs.
const specJson = `${JSON.stringify(
  {
    $about: "Generated by scripts/generate-commands.mjs from schema/nocal-api.json and manifest/*.json. Do not edit. Run npm run generate.",
    schemaVersion: version,
    nouns: sortKeys(nouns),
    commands: specs,
    blocked: blockedStubs,
    removed: removedStubs,
  },
  null,
  2,
)}\n`;

function sortKeys(object) {
  return Object.fromEntries(Object.entries(object).sort(([a], [b]) => a.localeCompare(b)));
}

function usageLine(spec) {
  const positional = spec.pathParams.map((p) => `<${p.name}>`).join(" ");
  return `nocal ${spec.command.join(" ")}${positional ? ` ${positional}` : ""}`;
}

const rows = [...specs]
  .sort((a, b) => a.command.join(" ").localeCompare(b.command.join(" ")))
  .map((s) => `| \`${usageLine(s)}\` | ${s.summary.replace(/\|/g, "\\|").replace(/`/g, "'")} | ${s.scopes.join(" ")} |`);
const skillMd = `<!-- Generated by scripts/generate-commands.mjs. Do not edit. Run \`npm run generate\`. -->
# Generated commands

These commands come from the nocal API schema (version ${version}). Each one
calls one API operation. Run \`nocal <command> --help\` for its flags.

- \`--json\` prints the API response body. A paged list prints
  \`{"items":[...],"next":<cursor or null>}\` (plus \`count\` when the API sends
  it). Pass \`next\` back with \`--cursor\`. An empty response prints \`{"ok":true}\`
  plus the ids from the path.
- Commands that delete or discard data ask first. In a script, pass \`--yes\`.
  Without it, they exit 2 with error code \`confirmation_required\`.
- Body flags take scalar values. Send lists and objects with
  \`-F key[]=value\` or a JSON body with \`--input <file>\` (\`-\` for stdin).

| Command | What it does | Needs scope |
| --- | --- | --- |
${rows.join("\n")}
`;

const outputs = [
  [COMMANDS_OUT, commandsTs],
  [SPEC_JSON_OUT, specJson],
  [SKILL_OUT, skillMd],
  [SURFACE_PATH, surfaceJson],
];
if (CHECK) {
  const stale = outputs.filter(([path, text]) => !existsSync(path) || readFileSync(path, "utf8") !== text).map(([p]) => p);
  if (stale.length > 0) {
    console.error(`generate:commands: stale output: ${stale.join(", ")}. Run npm run generate.`);
    process.exit(1);
  }
  console.error(`generate:commands: ok (${specs.length} generated commands, schema ${version})`);
} else {
  mkdirSync(dirname(SPEC_JSON_OUT), { recursive: true });
  for (const [path, text] of outputs) writeFileSync(path, text);
  console.error(`generate:commands: wrote ${specs.length} generated commands from schema ${version}`);
}
