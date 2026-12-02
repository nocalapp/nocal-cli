import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import type { CommandModule } from "../src/commands/types.js";
import type { Host } from "../src/context.js";
import { CHECK_EVERY, commandWord, due, noticeSkip, noticeText, type NoticeRun } from "../src/update.js";
import { VERSION } from "../src/version.js";
import { fakeRuntime, mockFetch } from "./helpers.js";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

/** A command that only prints a line, plus an `update` stand-in. */
const hello: CommandModule = (program) => {
  program.command("hello").action(() => undefined);
  program.command("update").action(() => undefined);
};

const host = (scriptPath = "/$bunfs/root/nocal"): Host => ({
  execPath: "/home/a/.local/bin/nocal",
  scriptPath,
  argv0: "nocal",
  platform: "linux",
  arch: "x64",
  home: "/nonexistent",
  run: async () => ({ code: -1, stdout: "" }),
});

/** A site that answers after `delayMs`, and stops when the request is aborted. */
function slowSite(version: string, delayMs: number) {
  return mockFetch(
    (_url, init) =>
      new Promise<Response>((resolve, reject) => {
        const timer = setTimeout(() => resolve(new Response(`${version}\n`)), delayMs);
        init.signal?.addEventListener("abort", () => {
          clearTimeout(timer);
          reject(new DOMException("aborted", "AbortError"));
        });
      }),
  );
}

function setup(fetchFn: ReturnType<typeof mockFetch>, env: Record<string, string> = {}, scriptPath?: string) {
  const dir = mkdtempSync(join(tmpdir(), "nocal-notice-"));
  dirs.push(dir);
  const t = fakeRuntime({
    tty: true,
    fetch: fetchFn as unknown as typeof fetch,
    host: host(scriptPath),
    updateNotice: true,
    env: { NOCAL_CONFIG_DIR: dir, NO_COLOR: "1", ...env },
  });
  return { ...t, dir, cache: join(dir, "update-check.json") };
}

const NOTICE = `\n! nocal 9.0.0 is out (you have ${VERSION}). Run: nocal update\n`;

describe("the update notice", () => {
  it("prints after the command when a newer nocal is out, and saves the answer", async () => {
    const t = setup(slowSite("9.0.0", 10));
    expect(await main(["hello"], t.runtime, { modules: [hello] })).toBe(0);
    expect(t.stderr.text).toBe(NOTICE);
    const fetchCall = t.runtime.fetch as unknown as ReturnType<typeof mockFetch>;
    expect(fetchCall.mock.calls[0]![0].toString()).toBe("https://nocal.app/cli/version");
    const headers = new Headers((fetchCall.mock.calls[0]![1] as RequestInit).headers);
    expect(headers.get("x-nocal-cli")).toBe(VERSION);
    expect(JSON.parse(readFileSync(t.cache, "utf8"))).toEqual({ checked: 1000, newest: "9.0.0" });
  });

  it("names the npm command for an npm install", async () => {
    const t = setup(slowSite("9.0.0", 1), {}, "/usr/lib/node_modules/@nocal/cli/dist/index.js");
    expect(await main(["hello"], t.runtime, { modules: [hello] })).toBe(0);
    expect(t.stderr.text).toBe(`\n! nocal 9.0.0 is out (you have ${VERSION}). Run: npm install -g @nocal/cli@latest\n`);
  });

  it("says nothing when this is the newest", async () => {
    const t = setup(slowSite(VERSION, 1));
    expect(await main(["hello"], t.runtime, { modules: [hello] })).toBe(0);
    expect(t.stderr.text).toBe("");
  });

  it("waits 300 ms at most for a slow site, and still counts the check", async () => {
    const t = setup(slowSite("9.0.0", 5_000));
    const started = Date.now();
    expect(await main(["hello"], t.runtime, { modules: [hello] })).toBe(0);
    const took = Date.now() - started;
    expect(took).toBeGreaterThanOrEqual(250);
    expect(took).toBeLessThan(1_500);
    expect(t.stderr.text).toBe("");
    expect(JSON.parse(readFileSync(t.cache, "utf8"))).toEqual({ checked: 1000, newest: "" });
  });

  it("uses the cached answer for 4 hours, then asks again", async () => {
    const fetchFn = slowSite("9.0.1", 1);
    const t = setup(fetchFn);
    writeFileSync(t.cache, JSON.stringify({ checked: 1000 - 60, newest: "9.0.0" }));
    expect(await main(["hello"], t.runtime, { modules: [hello] })).toBe(0);
    expect(fetchFn).not.toHaveBeenCalled();
    expect(t.stderr.text).toBe(NOTICE);

    writeFileSync(t.cache, JSON.stringify({ checked: 1000 - CHECK_EVERY, newest: "9.0.0" }));
    t.stderr.chunks.length = 0;
    expect(await main(["hello"], t.runtime, { modules: [hello] })).toBe(0);
    expect(fetchFn).toHaveBeenCalledTimes(1);
    expect(t.stderr.text).toBe(`\n! nocal 9.0.1 is out (you have ${VERSION}). Run: nocal update\n`);
  });

  it("never fails a command: a site that is down, a bad answer, a broken cache", async () => {
    const down = setup(
      mockFetch(() => {
        throw new TypeError("fetch failed");
      }),
    );
    writeFileSync(down.cache, "{not json");
    expect(await main(["hello"], down.runtime, { modules: [hello] })).toBe(0);
    expect(down.stderr.text).toBe("");
    const page = setup(mockFetch(() => new Response("<html>")));
    expect(await main(["hello"], page.runtime, { modules: [hello] })).toBe(0);
    expect(page.stderr.text).toBe("");
    const badSite = setup(slowSite("9.0.0", 1), { NOCAL_UPDATE_SITE: "not a url" });
    expect(await main(["hello"], badSite.runtime, { modules: [hello] })).toBe(0);
    expect(badSite.stderr.text).toBe("");
  });

  it("prints after a command that failed too", async () => {
    const t = setup(slowSite("9.0.0", 1));
    expect(await main(["nope"], t.runtime, { modules: [hello] })).toBe(2);
    expect(t.stderr.text).toMatch(/Unknown command 'nope'/);
    expect(t.stderr.text.endsWith(NOTICE)).toBe(true);
  });

  const off: Array<[string, Record<string, string>, string[], { stdout?: boolean; stderr?: boolean }]> = [
    ["NOCAL_NO_UPDATE_CHECK=1", { NOCAL_NO_UPDATE_CHECK: "1" }, ["hello"], {}],
    ["CI", { CI: "true" }, ["hello"], {}],
    ["--json", {}, ["hello", "--json"], {}],
    ["stdout is not a terminal", {}, ["hello"], { stdout: false }],
    ["stderr is not a terminal", {}, ["hello"], { stderr: false }],
    ["an agent (NOCAL_AGENT)", { NOCAL_AGENT: "1" }, ["hello"], {}],
    ["an agent (CLAUDECODE)", { CLAUDECODE: "1" }, ["hello"], {}],
    ["the update command", {}, ["update"], {}],
    ["the update command after a global flag", {}, ["--profile", "work", "update"], {}],
  ];
  it.each(off)("is off for %s", async (_name, env, argv, tty) => {
    const fetchFn = slowSite("9.0.0", 1);
    const t = setup(fetchFn, env);
    writeFileSync(t.cache, JSON.stringify({ checked: 1000, newest: "9.0.0" }));
    if (tty.stdout === false) t.stdout.isTTY = false;
    if (tty.stderr === false) t.stderr.isTTY = false;
    await main(argv, t.runtime, { modules: [hello] });
    expect(fetchFn).not.toHaveBeenCalled();
    expect(t.stderr.text).not.toContain("is out");
  });

  it("is off for a source checkout and in tests (no updateNotice)", async () => {
    const fetchFn = slowSite("9.0.0", 1);
    const src = setup(fetchFn, {}, "/src/nocal-cli/dist/index.js");
    src.runtime.host = { ...src.runtime.host!, execPath: "/usr/bin/node" };
    await main(["hello"], src.runtime, { modules: [hello] });
    const plain = setup(fetchFn);
    plain.runtime.updateNotice = false;
    await main(["hello"], plain.runtime, { modules: [hello] });
    expect(fetchFn).not.toHaveBeenCalled();
  });

  it("NOCAL_NO_UPDATE_CHECK=0 keeps it on", () => {
    const run: NoticeRun = { env: { NOCAL_NO_UPDATE_CHECK: "0" }, command: "notes", json: false, stdoutTTY: true, stderrTTY: true };
    expect(noticeSkip(run)).toBeUndefined();
    expect(noticeSkip({ ...run, env: { CI: "" } })).toBeUndefined();
  });

  it("asks every 4 hours, and again when the clock went back", () => {
    expect(due({ checked: 0, newest: "" }, 1_000_000)).toBe(true);
    const last = { checked: 1_000_000, newest: "1.0.0" };
    expect(due(last, 1_000_000 + CHECK_EVERY - 1)).toBe(false);
    expect(due(last, 1_000_000 + CHECK_EVERY)).toBe(true);
    expect(due(last, 999_000)).toBe(true);
  });

  it("finds the command word after global flags", () => {
    expect(commandWord(["--api-url", "http://x", "--profile", "w", "update"])).toBe("update");
    expect(commandWord(["--json", "notes", "list"])).toBe("notes");
    expect(commandWord([])).toBeUndefined();
  });

  it("names both versions, and nothing for a non-version", () => {
    expect(noticeText("0.3.0", "0.2.0", "binary")).toBe("nocal 0.3.0 is out (you have 0.2.0). Run: nocal update");
    expect(noticeText("0.2.0", "0.2.0", "binary")).toBeUndefined();
    expect(noticeText("<html>", "0.2.0", "binary")).toBeUndefined();
  });
});
