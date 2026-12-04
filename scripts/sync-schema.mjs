#!/usr/bin/env node
// Vendor the nocal API's OpenAPI schema into schema/nocal-api.json.
//
// Usage: node scripts/sync-schema.mjs <version> [file | url]
//
// <version> is the API release tag, such as v4.3.0. The schema's
// info.version must match it, so the vendored copy is always a released
// API. The source defaults to the live API's schema. After a sync, run
// `node scripts/generate-commands.mjs` and map any new operation in manifest/.

import { readFile, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const target = resolve(repoRoot, "schema/nocal-api.json");
const DEFAULT_SOURCE = "https://api.nocal.app/api/schema/?format=json";

function fail(message) {
  console.error(`sync:schema: ${message}`);
  process.exit(1);
}

const [tag, source = DEFAULT_SOURCE] = process.argv.slice(2);
if (!tag || !/^v?\d+\.\d+\.\d+$/.test(tag)) fail("pass the API release tag, such as v4.3.0");
const version = tag.replace(/^v/, "");

let text;
if (/^https?:\/\//.test(source)) {
  const response = await fetch(source, { headers: { Accept: "application/json" } });
  if (!response.ok) fail(`${source} returned HTTP ${response.status}`);
  text = await response.text();
} else {
  text = await readFile(resolve(source), "utf8");
}

let schema;
try {
  schema = JSON.parse(text);
} catch {
  fail(`${source} is not JSON. Ask the API for ?format=json, or convert the YAML first.`);
}
if (typeof schema?.openapi !== "string" || typeof schema?.paths !== "object") fail(`${source} is not an OpenAPI schema`);
if (schema.info?.version !== version) {
  fail(`${source} is version ${schema.info?.version ?? "(none)"}, not ${version}. Vendor only a released schema.`);
}

await writeFile(target, `${JSON.stringify(schema, null, 2)}\n`);
console.log(`sync:schema: wrote ${target} (schema version ${version})`);
console.log("Next: node scripts/generate-commands.mjs, then map any new operation in manifest/.");
