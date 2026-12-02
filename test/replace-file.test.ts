import * as fs from "node:fs";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

// Make renameSync and rmSync fail on demand, to test the Windows swap.
const fail = vi.hoisted(() => ({ rename: new Set<string>(), rm: new Set<string>() }));
vi.mock("node:fs", async (load) => {
  const real = await load<typeof import("node:fs")>();
  return {
    ...real,
    renameSync: (from: string, to: string) => {
      if (fail.rename.has(`${from}>${to}`)) throw Object.assign(new Error("EBUSY: resource busy"), { code: "EBUSY" });
      return real.renameSync(from, to);
    },
    rmSync: (file: string, options?: fs.RmOptions) => {
      if (fail.rm.has(file)) throw Object.assign(new Error("EPERM: operation not permitted"), { code: "EPERM" });
      return real.rmSync(file, options);
    },
  };
});

const { replaceFile } = await import("../src/update.js");

const dirs: string[] = [];
afterEach(() => {
  fail.rename.clear();
  fail.rm.clear();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function windowsExe() {
  const dir = mkdtempSync(join(tmpdir(), "nocal-replace-"));
  dirs.push(dir);
  const exe = join(dir, "nocal.exe");
  writeFileSync(exe, "old program");
  return { dir, exe, beside: join(dir, "nocal.new.exe"), old: `${exe}.old` };
}

const NEW = new TextEncoder().encode("new program");
const pass = async () => {};

describe("replaceFile on Windows", () => {
  it("reports update_failed when the last .old can't be removed", async () => {
    const f = windowsExe();
    writeFileSync(f.old, "left from the last update");
    fail.rm.add(f.old);
    await expect(replaceFile(f.exe, NEW, "win32", pass)).rejects.toMatchObject({ code: "update_failed" });
    expect(readFileSync(f.exe, "utf8")).toBe("old program");
    expect(fs.existsSync(f.beside)).toBe(false);
  });

  it("puts the old nocal back when the new one can't move in", async () => {
    const f = windowsExe();
    fail.rename.add(`${f.beside}>${f.exe}`);
    await expect(replaceFile(f.exe, NEW, "win32", pass)).rejects.toMatchObject({ code: "update_failed" });
    expect(readFileSync(f.exe, "utf8")).toBe("old program");
  });

  it("names the .old file when it can't put the old nocal back", async () => {
    const f = windowsExe();
    fail.rename.add(`${f.beside}>${f.exe}`);
    fail.rename.add(`${f.old}>${f.exe}`);
    const error = await replaceFile(f.exe, NEW, "win32", pass).catch((err: unknown) => err);
    expect(error).toMatchObject({ code: "update_failed" });
    expect((error as Error).message).toContain(f.old);
    expect(readFileSync(f.old, "utf8")).toBe("old program");
  });
});
