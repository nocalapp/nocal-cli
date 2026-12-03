import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { installedHarnesses } from "../src/agent/detect.js";
import { fromShim, locateProgram, shimTarget } from "../src/agent/program.js";

const SHIMS = join(import.meta.dirname, "..", "crates", "nocal-harness", "fixtures", "win-shims");

/** The JavaScript file each npm package's shim launches. */
const ENTRIES = {
  claude: ["@anthropic-ai", "claude-code", "cli.js"],
  codex: ["@openai", "codex", "bin", "codex.js"],
  gemini: ["@google", "gemini-cli", "dist", "index.js"],
} as const;

type Name = keyof typeof ENTRIES;

/**
 * npm's global folder on Windows, as `npm install -g` leaves it: the three
 * shims (`.cmd`, `.ps1` and the extensionless one for Git Bash) beside
 * node_modules. Shims are the real cmd-shim output in crates/nocal-harness/fixtures/win-shims.
 */
function npmDir(names: Name[], options: { entries?: boolean; nodeExe?: boolean; kinds?: string[] } = {}): string {
  const dir = mkdtempSync(join(tmpdir(), "nocal-npm-"));
  for (const name of names) {
    for (const kind of options.kinds ?? [".cmd", ".ps1", ""]) copyFileSync(join(SHIMS, `${name}${kind}`), join(dir, `${name}${kind}`));
    if (options.entries !== false) {
      const entry = join(dir, "node_modules", ...ENTRIES[name]);
      mkdirSync(join(entry, ".."), { recursive: true });
      writeFileSync(entry, "// entry\n");
    }
  }
  if (options.nodeExe) writeFileSync(join(dir, "node.exe"), "");
  return dir;
}

const NODE = (() => {
  const dir = mkdtempSync(join(tmpdir(), "nocal-node-"));
  writeFileSync(join(dir, "node.exe"), "");
  return join(dir, "node.exe");
})();

const WIN = { platform: "win32" as const, pathext: ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC;.CPL", nodePath: NODE };

describe("npm shims on Windows", () => {
  it.each(Object.keys(ENTRIES) as Name[])("starts %s with node and its JavaScript entry, never the shim", (name) => {
    const dir = npmDir([name]);
    const found = locateProgram(name, [dir], WIN);
    expect(found).toEqual({ ok: true, path: join(dir, `${name}.cmd`), launch: { program: NODE, args: [join(dir, "node_modules", ...ENTRIES[name])] } });
  });

  it.each(Object.keys(ENTRIES) as Name[])("reads the PowerShell shim for %s too", (name) => {
    const dir = npmDir([name], { kinds: [".ps1"] });
    const shim = join(dir, `${name}.ps1`);
    expect(shimTarget(shim, readFileSync(shim, "utf8"))).toBe(join(dir, "node_modules", ...ENTRIES[name]));
    expect(locateProgram(name, [dir], WIN)).toMatchObject({ ok: true, path: shim, launch: { program: NODE } });
  });

  it("reads the older npm 6 shim", () => {
    const dir = npmDir(["claude"], { kinds: [] });
    copyFileSync(join(SHIMS, "claude-npm6.cmd"), join(dir, "claude.cmd"));
    expect(locateProgram("claude", [dir], WIN)).toMatchObject({ ok: true, launch: { args: [join(dir, "node_modules", ...ENTRIES.claude)] } });
  });

  it("prefers the node.exe beside the shim", () => {
    const dir = npmDir(["codex"], { nodeExe: true });
    expect(locateProgram("codex", [dir], WIN)).toMatchObject({ ok: true, launch: { program: join(dir, "node.exe") } });
  });

  it("prefers a real .exe anywhere on PATH over a shim", () => {
    const shims = npmDir(["claude"]);
    const native = mkdtempSync(join(tmpdir(), "nocal-native-"));
    writeFileSync(join(native, "claude.exe"), "");
    expect(locateProgram("claude", [shims, native], WIN)).toEqual({
      ok: true,
      path: join(native, "claude.exe"),
      launch: { program: join(native, "claude.exe"), args: [] },
    });
  });

  it("finds node.exe on PATH when none is given", () => {
    const dir = npmDir(["gemini"]);
    const nodeDir = join(NODE, "..");
    expect(locateProgram("gemini", [dir, nodeDir], { platform: "win32" })).toMatchObject({ ok: true, launch: { program: NODE } });
  });

  it("is found but not runnable when the entry is missing", () => {
    const dir = npmDir(["claude"], { entries: false });
    const found = locateProgram("claude", [dir], WIN);
    expect(found).toMatchObject({ ok: false, path: join(dir, "claude.cmd") });
    expect(found && !found.ok && found.why).toMatch(/never starts a CLI through a shell/);
  });

  it("is found but not runnable with no node to run it (a one-file nocal)", () => {
    const dir = npmDir(["claude"]);
    const found = locateProgram("claude", [dir], { platform: "win32", nodePath: "C:\\nocal\\nocal.exe" });
    expect(found).toMatchObject({ ok: false, why: expect.stringMatching(/no node\.exe/) });
  });

  it("refuses a shim that points outside its folder", () => {
    const dir = npmDir([], {});
    writeFileSync(join(dir, "claude.cmd"), '@"%~dp0\\..\\evil.js" %*\r\n');
    writeFileSync(join(dir, "..", "evil.js"), "");
    expect(fromShim(join(dir, "claude.cmd"), NODE)).toMatchObject({ ok: false });
  });

  it("refuses a shim that is not npm's", () => {
    const dir = npmDir([], {});
    writeFileSync(join(dir, "claude.cmd"), "@echo off\r\nC:\\tools\\claude.bat %*\r\n");
    expect(fromShim(join(dir, "claude.cmd"), NODE)).toMatchObject({ ok: false });
  });

  it("never uses the extensionless shell shim on Windows", () => {
    const dir = npmDir(["claude"], { kinds: [""] });
    expect(locateProgram("claude", [dir], WIN)).toBeNull();
  });

  it("counts an installed but unrunnable CLI as installed, for setup's question", () => {
    const dir = npmDir(["claude", "codex"], { entries: false });
    expect(installedHarnesses([dir], { platform: "win32" })).toEqual(["claude_code", "codex"]);
  });
});

describe("programs on macOS and Linux", () => {
  it("runs the executable file directly", () => {
    const dir = mkdtempSync(join(tmpdir(), "nocal-bin-"));
    writeFileSync(join(dir, "claude"), "#!/bin/sh\n", { mode: 0o755 });
    expect(locateProgram("claude", [dir], { platform: "darwin" })).toEqual({ ok: true, path: join(dir, "claude"), launch: { program: join(dir, "claude"), args: [] } });
    expect(locateProgram("codex", [dir], { platform: "linux" })).toBeNull();
  });
});
