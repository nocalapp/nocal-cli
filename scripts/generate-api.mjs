// Generate REST types from the nocal API OpenAPI schema.
//
// Usage: npm run generate:api -- [--check] <path/to/schema.yaml | https://.../schema/>
// With no argument, the script reads the path or URL in NOCAL_API_SCHEMA,
// else the vendored schema/nocal-api.json (see scripts/sync-schema.mjs).
//
// --check writes nothing. It builds the types into a temp file and exits 1
// when src/generated/api.ts differs, so stale types fail even when the
// schema version did not change. test/drift.test.ts runs it.
//
// The generated file starts with the schema's info.version, so a diff shows
// which API release the types came from.
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const outPath = resolve(repoRoot, "src/generated/api.ts");
const args = process.argv.slice(2);
const check = args.includes("--check");
const arg = args.find((a) => a !== "--check") ?? process.env.NOCAL_API_SCHEMA ?? resolve(repoRoot, "schema/nocal-api.json");

function fail(message) {
  console.error(`generate:api: ${message}`);
  process.exit(1);
}

let schemaPath;
let source;
let tempDir;
if (arg && /^https?:\/\//i.test(arg)) {
  // Download once, so the types and the version come from the same bytes.
  source = arg;
  let response;
  try {
    response = await fetch(arg, { headers: { Accept: "application/vnd.oai.openapi, application/yaml, application/json" } });
  } catch (err) {
    fail(`could not fetch ${arg}: ${err.message}`);
  }
  if (!response.ok) fail(`${arg} answered HTTP ${response.status}`);
  const text = await response.text();
  tempDir = mkdtempSync(join(tmpdir(), "nocal-schema-"));
  process.on("exit", () => rmSync(tempDir, { recursive: true, force: true }));
  const isJson = /json/i.test(response.headers.get("content-type") ?? "") || text.trimStart().startsWith("{");
  schemaPath = join(tempDir, isJson ? "schema.json" : "schema.yaml");
  writeFileSync(schemaPath, text);
} else {
  if (!arg) fail("pass a path to the nocal API OpenAPI schema, or an http(s) URL: npm run generate:api -- <path or URL> (or set NOCAL_API_SCHEMA)");
  schemaPath = resolve(arg);
  source = schemaPath;
  if (!existsSync(schemaPath) || !statSync(schemaPath).isFile()) {
    console.error(`generate:api: schema file not found: ${schemaPath}`);
    fail("pass a path to the nocal API OpenAPI schema, or an http(s) URL: npm run generate:api -- <path or URL>");
  }
}

/** Find info.version without a YAML parser: JSON first, then a YAML `info:` block. */
function schemaVersion(text) {
  try {
    const version = JSON.parse(text)?.info?.version;
    if (typeof version === "string") return version;
  } catch {
    // Not JSON; try YAML below.
  }
  const info = text.match(/^info:\s*\n((?:[ \t]+.*\n?)*)/m);
  const version = info?.[1].match(/^[ \t]+version:[ \t]*['"]?([^'"\n]+?)['"]?[ \t]*$/m);
  return version?.[1];
}

{
  // Keep only version characters, so the schema cannot inject code into the header.
  const version = schemaVersion(readFileSync(schemaPath, "utf8"))?.replace(/[^\w.+-]/g, "");
  if (!version) fail(`could not find info.version in ${source}`);

  const bin = resolve(repoRoot, "node_modules/.bin/openapi-typescript");
  let target = outPath;
  if (check) {
    const checkDir = mkdtempSync(join(tmpdir(), "nocal-api-check-"));
    process.on("exit", () => rmSync(checkDir, { recursive: true, force: true }));
    target = join(checkDir, "api.ts");
  }
  const result = spawnSync(bin, [schemaPath, "--output", target], { stdio: check ? "pipe" : "inherit" });
  if (result.error) fail(`could not run openapi-typescript: ${result.error.message}`);
  if (result.status !== 0) {
    console.error(`generate:api: openapi-typescript failed with exit code ${result.status}`);
    process.exit(result.status ?? 1);
  }

  const header = `// nocal API schema version: ${version}\n`;
  const built = header + readFileSync(target, "utf8");
  if (check) {
    const current = existsSync(outPath) ? readFileSync(outPath, "utf8") : "";
    if (current !== built) fail(`src/generated/api.ts does not match ${source}. Run \`npm run generate\`.`);
    console.error(`generate:api: ok (schema version ${version})`);
    process.exit(0);
  }
  writeFileSync(outPath, built);
  console.error(`generate:api: wrote ${outPath} from ${source} (schema version ${version})`);
}
