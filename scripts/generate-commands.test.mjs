// Tests for scripts/generate-commands.mjs: the drift check and the surface
// lock. Run with `node --test scripts/`. CI runs them.
//
// The drift check: the schema, the manifest and the generated files must
// agree. When the API adds an operation, the generator fails until the
// manifest maps it. When the API opens a blocked operation to the CLI's
// scopes, it fails until the manifest unblocks it.
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const GENERATOR = join(ROOT, "scripts/generate-commands.mjs");
const readJson = (path) => JSON.parse(readFileSync(join(ROOT, path), "utf8"));

const schema = readJson("schema/nocal-api.json");
const spec = readJson("spec/commands.json");

const manifest = new Map();
for (const file of readdirSync(join(ROOT, "manifest")).filter((f) => f.endsWith(".json") && !f.startsWith("_"))) {
  const { $nouns: _nouns, ...entries } = readJson(`manifest/${file}`);
  for (const [id, entry] of Object.entries(entries)) manifest.set(id, entry);
}

const METHODS = ["get", "post", "put", "patch", "delete"];
const operations = Object.entries(schema.paths).flatMap(([path, item]) =>
  Object.entries(item)
    .filter(([method]) => METHODS.includes(method))
    .map(([method, op]) => ({ path, method, id: op.operationId })),
);

/** Run the generator's --check, with extra env. */
function check(env = {}) {
  const result = spawnSync(process.execPath, [GENERATOR, "--check"], { env: { ...process.env, ...env }, encoding: "utf8" });
  return { ok: result.status === 0, stderr: result.stderr };
}

describe("drift: schema, manifest and generated commands", () => {
  it("the generator's own check passes (every operation mapped, outputs up to date)", () => {
    const r = check();
    assert.ok(r.ok, r.stderr);
  });

  it("every schema operation is in the manifest, and every manifest entry is in the schema", () => {
    const ids = new Set(operations.map((o) => o.id));
    assert.deepEqual(operations.filter((o) => !manifest.has(o.id)), []);
    assert.deepEqual([...manifest.keys()].filter((id) => !ids.has(id)), []);
  });

  it("generated commands come from the vendored schema version", () => {
    assert.equal(spec.schemaVersion, schema.info.version);
    for (const s of spec.commands) assert.equal(manifest.get(s.operationId)?.command, s.command.join(" "));
  });

  it("every manifest entry is mapped one way", () => {
    for (const [id, entry] of manifest) {
      const kinds = [entry.command, entry.curated, entry.exclude].filter((v) => v !== undefined);
      assert.equal(kinds.length, 1, id);
    }
  });

  it("every blocked entry is a stub in spec/commands.json", () => {
    const blocked = [...manifest.values()].filter((e) => e.blocked !== undefined).map((e) => e.command);
    assert.deepEqual(spec.blocked.map((b) => b.command.join(" ")).sort(), blocked.sort());
  });
});

describe("surface lock (manifest/_surface.json)", () => {
  const locked = readJson("manifest/_surface.json");

  /** Run the generator's --check against a changed copy of the surface file. */
  function checkWith(change) {
    const dir = mkdtempSync(join(tmpdir(), "nocal-surface-"));
    try {
      const copy = structuredClone(locked);
      change(copy);
      const file = join(dir, "_surface.json");
      writeFileSync(file, JSON.stringify(copy, null, 2));
      return check({ NOCAL_SURFACE_FILE: file });
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }

  const flagsOf = (s, name) => s[name].flags;

  it("locks every generated command", () => {
    const names = Object.keys(locked).filter((k) => !k.startsWith("$") && locked[k].removed === undefined);
    assert.deepEqual(names.sort(), spec.commands.map((s) => s.command.join(" ")).sort());
  });

  it("fails when a command loses a flag", () => {
    const r = checkWith((s) => (flagsOf(s, "folders get").gone = { type: "string" }));
    assert.equal(r.ok, false);
    assert.match(r.stderr, /"folders get": lost --gone/);
  });

  it("fails when a flag changes type, becomes required or loses a value", () => {
    const r = checkWith((s) => {
      flagsOf(s, "folders get")["include-trash"] = { type: "string" };
      flagsOf(s, "folders create").name = { type: "string" };
      flagsOf(s, "notes import")["duplicate-strategy"] = { type: "string", enum: ["new", "update", "skip"] };
    });
    assert.equal(r.ok, false);
    assert.ok(r.stderr.includes("--include-trash changed type from string to switch"), r.stderr);
    assert.ok(r.stderr.includes("--name became required"), r.stderr);
    assert.ok(r.stderr.includes("--duplicate-strategy lost the values skip"), r.stderr);
  });

  it("fails when a shipped free-text flag gains a fixed list of values", () => {
    // The CLI enforces an enum, so a value an old script sends could stop working.
    const r = checkWith((s) => (flagsOf(s, "notes import")["duplicate-strategy"] = { type: "string" }));
    assert.equal(r.ok, false);
    assert.match(r.stderr, /--duplicate-strategy now takes only /);
  });

  it("fails when the response kind, the arguments or the empty output keys change", () => {
    const r = checkWith((s) => {
      s["runs list"].response = "page";
      s["runs get"].args = [];
      s["notes delete"].emptyKeys = ["ok", "id", "deleted"];
    });
    assert.equal(r.ok, false);
    assert.ok(r.stderr.includes('"runs list": its response changed from page to before'), r.stderr);
    assert.ok(r.stderr.includes('"runs get": its arguments changed'), r.stderr);
    assert.ok(r.stderr.includes("lost the key deleted"), r.stderr);
  });

  it("fails when a shipped command disappears, unless it has a removed tombstone", () => {
    const gone = checkWith((s) => (s["folders frob"] = { args: [], flags: {}, response: "json" }));
    assert.equal(gone.ok, false);
    assert.ok(gone.stderr.includes('"folders frob" shipped'), gone.stderr);
    const tombstone = checkWith((s) => (s["folders frob"] = { removed: "Use nocal folders get." }));
    // Allowed: only the written files are now stale (the stub is new).
    assert.ok(!tombstone.stderr.includes("shipped"), tombstone.stderr);
    assert.ok(tombstone.stderr.includes("stale output"), tombstone.stderr);
  });

  it("allows additions: a command or flag missing from the lock only makes it stale", () => {
    const r = checkWith((s) => {
      delete s["labels list"];
      delete flagsOf(s, "folders get")["include-trash"];
    });
    assert.equal(r.ok, false);
    assert.ok(r.stderr.includes("stale output"), r.stderr);
    assert.doesNotMatch(r.stderr, /lost|shipped/);
  });
});
