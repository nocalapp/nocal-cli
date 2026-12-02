import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { buildProgram } from "../src/cli.js";
import { main } from "../src/cli.js";
import { BLOCKED_COMMANDS, COMMAND_SPECS, SCHEMA_VERSION } from "../src/generated/commands.js";
import { isApproveRoute } from "../src/guard.js";
import { fakeRuntime } from "./helpers.js";

// The drift check. The schema, the manifest and the generated files must
// agree. When the API adds an operation, this fails until the manifest maps
// it. When the API opens a blocked operation to the CLI's scopes, this fails
// until the manifest unblocks it.

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const schema = JSON.parse(readFileSync(join(ROOT, "schema/nocal-api.json"), "utf8")) as {
  info: { version: string };
  paths: Record<string, Record<string, { operationId: string; tags?: string[] }>>;
};

interface Entry {
  command?: string;
  curated?: string;
  exclude?: string;
  blocked?: string;
}
const manifest = new Map<string, Entry>();
for (const file of readdirSync(join(ROOT, "manifest")).filter((f) => f.endsWith(".json") && !f.startsWith("_"))) {
  const { $nouns: _nouns, ...entries } = JSON.parse(readFileSync(join(ROOT, "manifest", file), "utf8")) as Record<string, Entry>;
  for (const [id, entry] of Object.entries(entries)) manifest.set(id, entry);
}

const METHODS = ["get", "post", "put", "patch", "delete"];
const operations = Object.entries(schema.paths).flatMap(([path, item]) =>
  Object.entries(item)
    .filter(([method]) => METHODS.includes(method))
    .map(([method, op]) => ({ path, method, id: op.operationId })),
);

describe("drift: schema, manifest and generated commands", () => {
  it("the generator's own check passes (every operation mapped, outputs up to date)", () => {
    // Throws with the generator's message when it fails.
    execFileSync(process.execPath, [join(ROOT, "scripts/generate-commands.mjs"), "--check"], { stdio: "pipe" });
  });

  it("every schema operation is in the manifest, and every manifest entry is in the schema", () => {
    const ids = new Set(operations.map((o) => o.id));
    expect(operations.filter((o) => !manifest.has(o.id))).toEqual([]);
    expect([...manifest.keys()].filter((id) => !ids.has(id))).toEqual([]);
  });

  it("src/generated/api.ts comes from the vendored schema version", () => {
    const header = readFileSync(join(ROOT, "src/generated/api.ts"), "utf8").split("\n", 1)[0];
    // Run `npm run generate` after `npm run sync:schema` to fix this.
    expect(header).toBe(`// nocal API schema version: ${schema.info.version}`);
  });

  const apiCheck = (schemaPath: string) =>
    spawnSync(process.execPath, [join(ROOT, "scripts/generate-api.mjs"), "--check", schemaPath], { encoding: "utf8" });

  it("src/generated/api.ts matches the types built from the vendored schema", () => {
    const result = apiCheck(join(ROOT, "schema/nocal-api.json"));
    expect(result.stderr).toContain("ok");
    expect(result.status).toBe(0);
  }, 60_000);

  it("the api.ts check fails on a changed schema property with the same version", () => {
    const changed = JSON.parse(readFileSync(join(ROOT, "schema/nocal-api.json"), "utf8")) as {
      components: { schemas: Record<string, { properties?: Record<string, unknown> }> };
    };
    const [name, target] = Object.entries(changed.components.schemas).find(([, s]) => s.properties)!;
    target.properties!.drift_probe_field = { type: "string" };
    const dir = mkdtempSync(join(tmpdir(), "nocal-api-drift-"));
    try {
      const path = join(dir, "schema.json");
      writeFileSync(path, JSON.stringify(changed));
      const result = apiCheck(path);
      expect(result.status, `${name} gained a property`).toBe(1);
      expect(result.stderr).toMatch(/does not match/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }, 60_000);

  it("generated commands come from the vendored schema version", () => {
    expect(SCHEMA_VERSION).toBe(schema.info.version);
    for (const spec of COMMAND_SPECS) expect(manifest.get(spec.operationId)?.command).toBe(spec.command.join(" "));
  });

  it("the guard refuses exactly the operations the manifest marks decides_proposal", () => {
    const fill = (path: string) => path.replace(/\{[^}]+\}/g, "x1");
    const refused = operations.filter((o) => isApproveRoute(fill(o.path))).map((o) => o.id).sort();
    const deciding = [...manifest.entries()].filter(([, e]) => e.exclude === "decides_proposal").map(([id]) => id).sort();
    expect(refused).toEqual(deciding);
    expect(deciding.length).toBeGreaterThanOrEqual(4);
  });

  it("no generated command calls a deciding route", () => {
    for (const spec of COMMAND_SPECS) expect(isApproveRoute(spec.path.replace(/\{[^}]+\}/g, "x1"))).toBe(false);
  });

  it("generated commands fit into the command tree without replacing a curated one", () => {
    const program = buildProgram(fakeRuntime().runtime);
    for (const spec of COMMAND_SPECS) {
      let command = program;
      for (const word of spec.command) {
        const next = command.commands.find((c) => c.name() === word);
        expect(next, spec.command.join(" ")).toBeDefined();
        command = next!;
      }
      expect(command.commands).toEqual([]);
    }
  });

  it("every manifest entry is mapped one way", () => {
    for (const [id, entry] of manifest) {
      const kinds = [entry.command, entry.curated, entry.exclude].filter((v) => v !== undefined);
      expect(kinds.length, id).toBe(1);
    }
  });

  it("every blocked entry is a hidden stub that exits 2 with not_available_yet", async () => {
    const blocked = [...manifest.values()].filter((e) => e.blocked !== undefined);
    expect(BLOCKED_COMMANDS.map((b) => b.command.join(" ")).sort()).toEqual(blocked.map((e) => e.command).sort());
    for (const stub of BLOCKED_COMMANDS) {
      const { runtime, stderr } = fakeRuntime({ env: { NOCAL_TOKEN: "t" } });
      expect(await main([...stub.command, "x"], runtime), stub.command.join(" ")).toBe(2);
      expect(JSON.parse(stderr.text).error.code).toBe("not_available_yet");
    }
  });
});

describe("surface lock (manifest/_surface.json)", () => {
  const locked = JSON.parse(readFileSync(join(ROOT, "manifest/_surface.json"), "utf8")) as Record<string, Record<string, unknown>>;

  /** Run the generator's --check against a changed copy of the surface file. */
  function checkWith(change: (surface: Record<string, Record<string, unknown>>) => void): { ok: boolean; stderr: string } {
    const dir = mkdtempSync(join(tmpdir(), "nocal-surface-"));
    try {
      const copy = structuredClone(locked);
      change(copy);
      const file = join(dir, "_surface.json");
      writeFileSync(file, JSON.stringify(copy, null, 2));
      const result = spawnSync(process.execPath, [join(ROOT, "scripts/generate-commands.mjs"), "--check"], {
        env: { ...process.env, NOCAL_SURFACE_FILE: file },
        encoding: "utf8",
      });
      return { ok: result.status === 0, stderr: result.stderr };
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }

  const flagsOf = (s: Record<string, Record<string, unknown>>, name: string) => s[name]!.flags as Record<string, Record<string, unknown>>;

  it("locks every generated command", () => {
    const names = Object.keys(locked).filter((k) => !k.startsWith("$") && locked[k]!.removed === undefined);
    expect(names.sort()).toEqual(COMMAND_SPECS.map((s) => s.command.join(" ")).sort());
  });

  it("fails when a command loses a flag", () => {
    const r = checkWith((s) => (flagsOf(s, "folders get").gone = { type: "string" }));
    expect(r.ok).toBe(false);
    expect(r.stderr).toContain('"folders get": lost --gone');
  });

  it("fails when a flag changes type, becomes required or loses a value", () => {
    const r = checkWith((s) => {
      flagsOf(s, "folders get")["include-trash"] = { type: "string" };
      flagsOf(s, "folders create").name = { type: "string" };
      flagsOf(s, "notes import")["duplicate-strategy"] = { type: "string", enum: ["new", "update", "skip"] };
    });
    expect(r.ok).toBe(false);
    expect(r.stderr).toContain("--include-trash changed type from string to switch");
    expect(r.stderr).toContain("--name became required");
    expect(r.stderr).toContain("--duplicate-strategy lost the values skip");
  });

  it("fails when a shipped free-text flag gains a fixed list of values", () => {
    // run.ts enforces an enum with .choices(), so a value an old script sends could stop working.
    const r = checkWith((s) => (flagsOf(s, "notes import")["duplicate-strategy"] = { type: "string" }));
    expect(r.ok).toBe(false);
    expect(r.stderr).toMatch(/--duplicate-strategy now takes only /);
  });

  it("fails when the response kind, the arguments or the empty output keys change", () => {
    const r = checkWith((s) => {
      s["runs list"]!.response = "page";
      s["runs get"]!.args = [];
      s["notes delete"]!.emptyKeys = ["ok", "id", "deleted"];
    });
    expect(r.ok).toBe(false);
    expect(r.stderr).toContain('"runs list": its response changed from page to before');
    expect(r.stderr).toContain('"runs get": its arguments changed');
    expect(r.stderr).toContain("lost the key deleted");
  });

  it("fails when a shipped command disappears, unless it has a removed tombstone", () => {
    const gone = checkWith((s) => (s["folders frob"] = { args: [], flags: {}, response: "json" }));
    expect(gone.ok).toBe(false);
    expect(gone.stderr).toContain('"folders frob" shipped');
    const tombstone = checkWith((s) => (s["folders frob"] = { removed: "Use nocal folders get." }));
    // Allowed: only the written files are now stale (the stub is new).
    expect(tombstone.stderr).not.toContain("shipped");
    expect(tombstone.stderr).toContain("stale output");
  });

  it("allows additions: a command or flag missing from the lock only makes it stale", () => {
    const r = checkWith((s) => {
      delete s["labels list"];
      delete flagsOf(s, "folders get")["include-trash"];
    });
    expect(r.ok).toBe(false);
    expect(r.stderr).toContain("stale output");
    expect(r.stderr).not.toMatch(/lost|shipped/);
  });
});
