import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { gzipSync } from "node:zlib";
import { afterEach, describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import type { Host } from "../src/context.js";
import {
  allowedDownload,
  buildName,
  installMethod,
  isProgram,
  newer,
  dirOnPath,
  gunzipBuild,
  npmGlobalBin,
  parseVersionOutput,
  ranFile,
  sha256Hex,
  sumFor,
} from "../src/update.js";
import { buildPlist } from "../src/agent/launchagent.js";
import { buildScript, scriptPath, utf16 } from "../src/agent/schtasks.js";
import { programIn, serviceRuns } from "../src/agent/service.js";
import { buildUnit, unitPath } from "../src/agent/systemd.js";
import { updateCommand } from "../src/commands/update.js";
import { VERSION } from "../src/version.js";
import { fakeRuntime, mockFetch } from "./helpers.js";

const SITE = "https://nocal.app";
const NEXT = "9.0.0";

const dirs: string[] = [];
function scratch(): string {
  const dir = mkdtempSync(join(tmpdir(), "nocal-update-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of dirs.splice(0)) {
    try {
      chmodSync(dir, 0o755);
    } catch {
      // Gone already.
    }
    rmSync(dir, { recursive: true, force: true });
  }
});

/** Bytes that look like a Linux program and say which version they are. */
function program(version: string): Uint8Array {
  const bytes = new Uint8Array(2000);
  bytes.set([0x7f, 0x45, 0x4c, 0x46]);
  bytes.set(new TextEncoder().encode(`VERSION=${version};`), 10);
  return bytes;
}

/** A host whose `run` reads the version out of the file, like running `--version` would. */
function fakeHost(execPath: string, overrides: Partial<Host> = {}): Host & { runs: string[][] } {
  const runs: string[][] = [];
  return {
    execPath,
    scriptPath: "/$bunfs/root/nocal",
    argv0: execPath,
    platform: "linux",
    arch: "x64",
    home: "/nonexistent/home",
    runs,
    async run(file, args) {
      runs.push([file, ...args]);
      const text = readFileSync(file, "latin1");
      const version = /VERSION=([^;]*);/.exec(text)?.[1];
      return version === undefined ? { code: -1, stdout: "" } : { code: 0, stdout: `${version}\n` };
    },
    ...overrides,
  };
}

interface SiteFiles {
  version?: string;
  build?: Uint8Array;
  /** The bytes at /cli/nocal-linux-x64.gz. Without it, that path is a 404. */
  gz?: Uint8Array;
  /** A status for /cli/nocal-linux-x64.gz other than 200 or 404. */
  gzStatus?: number;
  sums?: string;
}

function siteFetch(files: SiteFiles) {
  return mockFetch((url, init) => {
    expect(new Headers(init.headers).get("x-nocal-cli")).toBe(VERSION);
    if (url.pathname === "/cli/version") return new Response(`${files.version ?? NEXT}\n`);
    if (url.pathname === "/cli/nocal-linux-x64.gz") {
      if (files.gzStatus) return new Response("busy", { status: files.gzStatus });
      return files.gz ? new Response(files.gz) : new Response("no", { status: 404 });
    }
    if (url.pathname === "/cli/nocal-linux-x64") return files.build ? new Response(files.build) : new Response("no", { status: 404 });
    if (url.pathname === "/cli/SHA256SUMS") return files.sums !== undefined ? new Response(files.sums) : new Response("no", { status: 404 });
    return new Response("Not found", { status: 404 });
  });
}

function binarySetup(files: SiteFiles, hostOverrides: Partial<Host> = {}) {
  const dir = scratch();
  const exe = join(dir, "nocal");
  writeFileSync(exe, program(VERSION), { mode: 0o755 });
  const fetch = siteFetch(files);
  const host = fakeHost(exe, hostOverrides);
  const t = fakeRuntime({ fetch: fetch as unknown as typeof globalThis.fetch, host, env: { NOCAL_CONFIG_DIR: join(dir, "cfg"), NO_COLOR: "1" } });
  return { ...t, dir, exe, fetch, host };
}

const SERVE = ["agent", "serve", "--service", "--no-open", "--port", "47821"];

function writeService(file: string, text: string | Uint8Array) {
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, text);
}

const goodSums = (build: Uint8Array) => `${sha256Hex(build)}  nocal-linux-x64\n${"0".repeat(64)}  nocal-macos-arm64\n`;
/** SHA256SUMS of a release from 0.2.3 on: the raw build and its .gz. */
const gzSums = (build: Uint8Array, gz: Uint8Array) => `${goodSums(build)}${sha256Hex(gz)}  nocal-linux-x64.gz\n`;
const paths = (t: { fetch: { mock: { calls: unknown[][] } } }) => t.fetch.mock.calls.map((call) => new URL(String(call[0])).pathname);

describe("nocal update helpers", () => {
  it("names the build for each computer", () => {
    expect(buildName("darwin", "arm64")).toBe("nocal-macos-arm64");
    expect(buildName("darwin", "x64")).toBe("nocal-macos-x64");
    expect(buildName("linux", "x64")).toBe("nocal-linux-x64");
    expect(buildName("linux", "arm64")).toBe("nocal-linux-arm64");
    expect(buildName("win32", "x64")).toBe("nocal-windows-x64.exe");
    expect(buildName("win32", "arm64")).toBeUndefined();
    expect(buildName("freebsd", "x64")).toBeUndefined();
  });

  it("tells a program from a web page", () => {
    expect(isProgram(program("1.0.0"))).toBe(true);
    const macho = new Uint8Array(2000);
    macho.set([0xcf, 0xfa, 0xed, 0xfe]);
    const exe = new Uint8Array(2000);
    exe.set([0x4d, 0x5a]);
    expect(isProgram(macho) && isProgram(exe)).toBe(true);
    expect(isProgram(new TextEncoder().encode("<!doctype html>".padEnd(2000)))).toBe(false);
  });

  it("reads a SHA256SUMS file", () => {
    const a = "a".repeat(64);
    expect(sumFor(`${a}  nocal-macos-arm64\n${"b".repeat(64)} *nocal-linux-x64\n`, "nocal-linux-x64")).toBe("b".repeat(64));
    expect(sumFor(`${a}  nocal-macos-arm64\n`, "nocal-macos-arm64")).toBe(a);
    expect(sumFor(`${a}  nocal-macos-arm64\n`, "nocal-windows-x64.exe")).toBeUndefined();
    expect(sha256Hex(new TextEncoder().encode("abc"))).toBe("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
  });

  it("compares versions as numbers", () => {
    expect(newer("0.10.0", "0.9.0")).toBe(true);
    expect(newer("1.0.0", "0.99.99")).toBe(true);
    expect(newer("0.1.0", "0.1.0")).toBe(false);
    expect(newer("0.1.0", "0.2.0")).toBe(false);
    expect(newer("v0.2.0", "0.1.0")).toBe(true);
    expect(newer("1.0.0", "1.0.0-beta.1")).toBe(true);
    expect(newer("1.0.0-beta.2", "1.0.0-beta.1")).toBe(true);
    expect(newer("1.0.0-beta.1", "1.0.0")).toBe(false);
  });

  it("reads the bare --version output, and the `nocal X` form too", () => {
    expect(parseVersionOutput("nocal 0.2.0\n")).toBe("0.2.0");
    expect(parseVersionOutput("0.1.0\n")).toBe("0.1.0");
    expect(parseVersionOutput("puz 0.2.0")).toBeUndefined();
    expect(parseVersionOutput("")).toBeUndefined();
  });

  it("knows a one-off run: npx on macOS, Linux and Windows, pnpm dlx, yarn dlx and bunx", () => {
    const run = (scriptPath: string) => installMethod({ execPath: "/usr/bin/node", scriptPath });
    expect(run("/Users/ada/.npm/_npx/6913fdfd1ea7a741/node_modules/@nocal/cli/dist/index.js")).toBe("npx");
    expect(run("/home/ada/.npm/_npx/6913fdfd1ea7a741/node_modules/@nocal/cli/dist/index.js")).toBe("npx");
    expect(run("C:\\Users\\ada\\AppData\\Local\\npm-cache\\_npx\\6913fdfd1ea7a741\\node_modules\\@nocal\\cli\\dist\\index.js")).toBe("npx");
    expect(run("/custom-cache/_npx/0a1b2c/node_modules/@nocal/cli/dist/index.js")).toBe("npx");
    expect(run("/Users/ada/Library/Caches/pnpm/dlx/abc123/1700000000-1a2b/node_modules/@nocal/cli/dist/index.js")).toBe("npx");
    expect(run("/tmp/xfs-1a2b3c4d/dlx-4242/node_modules/@nocal/cli/dist/index.js")).toBe("npx");
    expect(run("/tmp/bunx-501-@nocal/cli@latest/node_modules/@nocal/cli/dist/index.js")).toBe("npx");
    // The segment after _npx must be a hex hash.
    expect(run("/home/ada/_npx/not-a-hash/node_modules/@nocal/cli/dist/index.js")).toBe("npm");
    expect(run("/usr/local/lib/node_modules/@nocal/cli/dist/index.js")).toBe("npm");
  });

  it("finds npm's global bin folder among the PATH entries", () => {
    expect(npmGlobalBin("/opt/npm", "linux")).toBe("/opt/npm/bin");
    expect(npmGlobalBin("C:\\Users\\ada\\AppData\\Roaming\\npm", "win32")).toBe("C:\\Users\\ada\\AppData\\Roaming\\npm");
    expect(dirOnPath("/opt/npm/bin", "/usr/bin:/opt/npm/bin/", "linux")).toBe(true);
    expect(dirOnPath("/opt/npm/bin", "/usr/bin:/opt/npm/bin/../bin", "linux")).toBe(true);
    expect(dirOnPath("/opt/npm/bin", "/usr/bin:/opt/npm", "linux")).toBe(false);
    expect(dirOnPath("C:\\Users\\Ada\\AppData\\Roaming\\npm", "C:\\Windows;c:/users/ada/appdata/roaming/npm\\", "win32")).toBe(true);
    expect(dirOnPath("C:\\npm", "C:\\Windows", "win32")).toBe(false);
  });

  it("knows an npm install, a binary and a source checkout", () => {
    expect(installMethod({ execPath: "/usr/bin/node", scriptPath: "/usr/lib/node_modules/@nocal/cli/dist/index.js" })).toBe("npm");
    expect(installMethod({ execPath: "C:\\node.exe", scriptPath: "C:\\npm\\node_modules\\@nocal\\cli\\dist\\index.js" })).toBe("npm");
    expect(installMethod({ execPath: "/home/a/.local/bin/nocal", scriptPath: "/$bunfs/root/nocal" })).toBe("binary");
    expect(installMethod({ execPath: "C:\\Programs\\nocal\\nocal.exe", scriptPath: "B:/~BUN/root/nocal" })).toBe("binary");
    expect(installMethod({ execPath: "/usr/bin/node", scriptPath: "/src/nocal-cli/dist/index.js" })).toBe("source");
  });
});

describe("download hosts and the file that ran", () => {
  it("allows https on the site and GitHub's download hosts, and http on loopback only", () => {
    expect(allowedDownload("https://nocal.app/cli/version", SITE)).toBe(true);
    expect(allowedDownload("https://github.com/nocalapp/nocal-cli/releases/download/v9.0.0/x", SITE)).toBe(true);
    expect(allowedDownload("https://objects.githubusercontent.com/x", SITE)).toBe(true);
    expect(allowedDownload("https://release-assets.githubusercontent.com/x", SITE)).toBe(true);
    expect(allowedDownload("https://mirror.example.com/x", "https://mirror.example.com")).toBe(true);
    expect(allowedDownload("https://evil.example.com/x", SITE)).toBe(false);
    expect(allowedDownload("http://github.com/x", SITE)).toBe(false);
    expect(allowedDownload("http://127.0.0.1:4321/x", SITE)).toBe(true);
    expect(allowedDownload("http://localhost:4321/x", SITE)).toBe(true);
    expect(allowedDownload("ftp://nocal.app/x", SITE)).toBe(false);
  });

  it("trusts argv0 only when its name starts with nocal", () => {
    expect(ranFile({ argv0: "bun", execPath: "/opt/nocal/nocal", platform: "linux" }, "/usr/bin")).toBe("/opt/nocal/nocal");
    expect(ranFile({ argv0: "/x/bun", execPath: "/opt/nocal/nocal", platform: "linux" }, undefined)).toBe("/opt/nocal/nocal");
    expect(ranFile({ argv0: "/x/nocal", execPath: "/opt/nocal/nocal", platform: "linux" }, undefined)).toBe("/x/nocal");
  });
});

describe("nocal update (binary)", () => {
  it("says so when this is the newest", async () => {
    const t = binarySetup({ version: VERSION });
    expect(await main(["update"], { ...t.runtime, stdout: Object.assign(t.stdout, { isTTY: true }) }, { modules: [updateCommand] })).toBe(0);
    expect(t.stdout.text).toBe(`✓ nocal ${VERSION} is the newest.\n`);
    expect(t.fetch).toHaveBeenCalledTimes(1);
    expect(JSON.parse(readFileSync(join(t.dir, "cfg", "update-check.json"), "utf8")).newest).toBe(VERSION);
  });

  it("puts a newer build in place after it checks it and runs it", async () => {
    const build = program(`nocal ${NEXT}`);
    const t = binarySetup({ build, sums: goodSums(build) });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
    expect(JSON.parse(t.stdout.text)).toEqual({ version: NEXT, was: VERSION, updated: true, method: "binary" });
    expect(readFileSync(t.exe)).toEqual(Buffer.from(build));
    expect(t.host.runs).toEqual([[`${t.exe}.new`, "--version"]]);
    expect(existsSync(`${t.exe}.new`)).toBe(false);
  });

  it("prints the update line at a terminal", async () => {
    const build = program(NEXT);
    const t = binarySetup({ build, sums: goodSums(build) });
    t.stdout.isTTY = true;
    expect(await main(["update"], t.runtime, { modules: [updateCommand] })).toBe(0);
    expect(t.stdout.text).toBe(`✓ Updated nocal from ${VERSION} to ${NEXT}.\n`);
  });

  it("changes nothing when the checksum does not match", async () => {
    const build = program(NEXT);
    const t = binarySetup({ build, sums: `${"f".repeat(64)}  nocal-linux-x64\n` });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.code).toBe("update_failed");
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/does not match its SHA256SUMS/);
    expect(readFileSync(t.exe)).toEqual(Buffer.from(program(VERSION)));
    expect(t.host.runs).toEqual([]);
  });

  it("changes nothing when there is no checksum for the build", async () => {
    const build = program(NEXT);
    const t = binarySetup({ build });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/no checksum/);
    expect(readFileSync(t.exe)).toEqual(Buffer.from(program(VERSION)));
  });

  it("changes nothing when the new build reports another version", async () => {
    const build = program("nocal 8.0.0");
    const t = binarySetup({ build, sums: goodSums(build) });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/did not run as it should/);
    expect(readFileSync(t.exe)).toEqual(Buffer.from(program(VERSION)));
    expect(existsSync(`${t.exe}.new`)).toBe(false);
  });

  it("changes nothing when the new build does not run", async () => {
    const build = program(NEXT);
    const t = binarySetup({ build, sums: goodSums(build) }, { run: async () => ({ code: -1, stdout: "" }) });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/did not run on this computer/);
    expect(readFileSync(t.exe)).toEqual(Buffer.from(program(VERSION)));
  });

  it("refuses a page that is not a program", async () => {
    const t = binarySetup({ build: new TextEncoder().encode("<!doctype html>".padEnd(5000)), sums: "" });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/did not send a nocal program/);
  });

  it("says so when the site has no build for this computer", async () => {
    const t = binarySetup({});
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/no nocal build for this computer \(nocal-linux-x64\)/);
  });

  it("refuses a symlinked nocal before it downloads anything", async () => {
    const t = binarySetup({});
    const link = join(t.dir, "nocal-link");
    symlinkSync(t.exe, link);
    const runtime = { ...t.runtime, host: { ...t.host, argv0: link } };
    expect(await main(["update", "--json"], runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/is a link to .*Update it there instead/);
    expect(t.fetch).not.toHaveBeenCalled();
  });

  it("finds a bare command name on PATH and refuses it when it is a link", async () => {
    const t = binarySetup({});
    const bin = join(t.dir, "bin");
    const { mkdirSync } = await import("node:fs");
    mkdirSync(bin);
    symlinkSync(t.exe, join(bin, "nocal"));
    const runtime = { ...t.runtime, env: { ...t.runtime.env, PATH: bin }, host: { ...t.host, argv0: "nocal" } };
    expect(await main(["update", "--json"], runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/is a link to/);
  });

  it.skipIf(process.getuid?.() === 0)("refuses a read-only nocal", async () => {
    const t = binarySetup({});
    chmodSync(t.exe, 0o555);
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/can't be written/);
    expect(t.fetch).not.toHaveBeenCalled();
  });

  it("on Windows, moves the running nocal.exe to .old and writes nocal.new.exe", async () => {
    const dir = scratch();
    const exe = join(dir, "nocal.exe");
    writeFileSync(exe, program(VERSION));
    writeFileSync(`${exe}.old`, "left from the last update");
    const build = program(NEXT);
    const fetch = mockFetch((url) => {
      if (url.pathname === "/cli/version") return new Response(NEXT);
      if (url.pathname === "/cli/nocal-windows-x64.exe") return new Response(build);
      if (url.pathname === "/cli/SHA256SUMS") return new Response(`${sha256Hex(build)}  nocal-windows-x64.exe\n`);
      return new Response("", { status: 404 });
    });
    const host = fakeHost(exe, { platform: "win32", arch: "x64" });
    const t = fakeRuntime({ fetch: fetch as unknown as typeof globalThis.fetch, host, env: { NOCAL_CONFIG_DIR: join(dir, "cfg") } });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
    expect(host.runs).toEqual([[join(dir, "nocal.new.exe"), "--version"]]);
    expect(readFileSync(exe)).toEqual(Buffer.from(build));
    expect(readFileSync(`${exe}.old`)).toEqual(Buffer.from(program(VERSION)));
  });

  it("on Windows, stops the companion before it removes nocal.exe.old, and starts it again", async () => {
    const dir = scratch();
    const exe = join(dir, "nocal.exe");
    writeFileSync(exe, program(VERSION));
    writeFileSync(`${exe}.old`, "left from the last update");
    const build = program(NEXT);
    const fetch = mockFetch((url) => {
      if (url.pathname === "/cli/version") return new Response(NEXT);
      if (url.pathname === "/cli/nocal-windows-x64.exe") return new Response(build);
      if (url.pathname === "/cli/SHA256SUMS") return new Response(`${sha256Hex(build)}  nocal-windows-x64.exe\n`);
      return new Response("", { status: 404 });
    });
    const calls: string[] = [];
    const exec = async (command: string, args: readonly string[]) => {
      calls.push(`${command} ${args[0]}${args[0] === "/End" ? ` old=${(readFileSync(`${exe}.old`, "latin1").startsWith("left") ? "left" : "nocal")}` : ""}`);
      return { code: 0, stdout: "", stderr: "" };
    };
    const host = fakeHost(exe, { platform: "win32", arch: "x64", home: dir });
    const env = { NOCAL_CONFIG_DIR: join(dir, "cfg"), USERNAME: "me" };
    writeService(scriptPath(dir, env), utf16(buildScript({ programArguments: [exe, ...SERVE], logFile: join(dir, "log"), env: {} })));
    const t = fakeRuntime({
      fetch: fetch as unknown as typeof globalThis.fetch,
      host,
      env,
      agent: { uid: 0, exec, untilStopped: async () => undefined, answerWaitMs: 0 },
    });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
    // Stopped while the last update's nocal.exe.old was still there, then started again from the new nocal.exe.
    expect(calls).toEqual(["schtasks /Query", "schtasks /End old=left", "schtasks /End old=nocal", "schtasks /Run"]);
    expect(readFileSync(exe)).toEqual(Buffer.from(build));
    expect(t.stderr.text).toContain("Restarted the nocal agent companion, so it runs the new nocal.");
  });

  it("restarts a registered companion after an update, and only notes a failure", async () => {
    for (const restart of [0, 1]) {
      const build = program(NEXT);
      const t = binarySetup({ build, sums: goodSums(build) }, { home: scratch() });
      writeService(unitPath(t.host.home, {}), buildUnit({ programArguments: [t.exe, ...SERVE], logFile: "/l", env: {} }));
      const calls: string[][] = [];
      t.runtime.agent = {
        uid: 0,
        exec: async (command, args) => {
          calls.push([command, ...args]);
          return { code: args[1] === "restart" ? restart : 0, stdout: "", stderr: restart ? "no bus" : "" };
        },
        untilStopped: async () => undefined,
        answerWaitMs: 0,
      };
      expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
      expect(calls).toEqual([
        ["systemctl", "--user", "is-enabled", "nocal-agent.service"],
        // A start limit hit earlier would block the restart.
        ["systemctl", "--user", "reset-failed", "nocal-agent.service"],
        ["systemctl", "--user", "restart", "nocal-agent.service"],
      ]);
      expect(JSON.parse(t.stdout.text)).toMatchObject({ updated: true });
      expect(t.stderr.text).toContain(
        restart ? "Could not restart the nocal agent companion: " : "Restarted the nocal agent companion, so it runs the new nocal.",
      );
    }
  });

  it("leaves alone a companion that runs another nocal, and never asks the service manager about it", async () => {
    for (const other of ["/opt/other/nocal", null]) {
      const build = program(NEXT);
      const t = binarySetup({ build, sums: goodSums(build) }, { home: scratch() });
      const otherExe = join(t.dir, "other-nocal");
      writeFileSync(otherExe, program(VERSION));
      // A unit for another binary, or no unit at all (a companion registered from another HOME).
      if (other) writeService(unitPath(t.host.home, {}), buildUnit({ programArguments: [otherExe, ...SERVE], logFile: "/l", env: {} }));
      const calls: string[][] = [];
      t.runtime.agent = {
        uid: 0,
        exec: async (command, args) => {
          calls.push([command, ...args]);
          return { code: 0, stdout: "", stderr: "" };
        },
        untilStopped: async () => undefined,
        answerWaitMs: 0,
      };
      expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
      expect(JSON.parse(t.stdout.text)).toMatchObject({ updated: true });
      expect(calls).toEqual([]);
      expect(t.stderr.text).toBe("");
    }
  });

  it("reads the program from each kind of service file", async () => {
    const dir = scratch();
    const odd = join(dir, 'a "b" $c %d \\e & <f>');
    writeFileSync(odd, "x");
    const args = [odd, "agent", "serve"];
    expect(programIn(buildPlist({ programArguments: args, logFile: "/l", env: { A: "1" } }), "launch_agent")).toEqual(args);
    expect(programIn(buildUnit({ programArguments: args, logFile: "/l", env: { A: "1" } }), "systemd")).toEqual(args);
    const plain = [join(dir, "nocal.exe"), "agent", "serve"];
    expect(programIn(buildScript({ programArguments: plain, logFile: "C:\\l", env: { A: "1" } }), "scheduled_task")).toEqual(plain);
    expect(programIn("", "systemd")).toEqual([]);
    expect(programIn("no run here", "scheduled_task")).toEqual([]);

    // Node and the CLI's script: the script is the second word.
    const script = join(dir, "index.js");
    writeFileSync(script, "x");
    const unit = join(dir, "unit");
    writeFileSync(unit, buildUnit({ programArguments: ["/usr/bin/node", script, "agent"], logFile: "/l", env: {} }));
    expect(await serviceRuns({ file: unit, kind: "systemd" }, script)).toBe(true);
    // A link to the same file counts; another file does not, nor does a missing service file.
    symlinkSync(script, join(dir, "link.js"));
    expect(await serviceRuns({ file: unit, kind: "systemd" }, join(dir, "link.js"))).toBe(true);
    expect(await serviceRuns({ file: unit, kind: "systemd" }, odd)).toBe(false);
    expect(await serviceRuns({ file: join(dir, "none"), kind: "systemd" }, script)).toBe(false);
    // Only the first two words: an argument that names the file is not the program.
    writeFileSync(unit, buildUnit({ programArguments: ["/usr/bin/node", "/x.js", script], logFile: "/l", env: {} }));
    expect(await serviceRuns({ file: unit, kind: "systemd" }, script)).toBe(false);
  });

  it("uses NOCAL_UPDATE_SITE and refuses plain http to another host", async () => {
    const build = program(NEXT);
    const t = binarySetup({ build, sums: goodSums(build) });
    t.runtime.env.NOCAL_UPDATE_SITE = "http://localhost:4321/";
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
    expect(t.fetch.mock.calls[0]![0].toString()).toBe("http://localhost:4321/cli/version");
    const u = binarySetup({});
    u.runtime.env.NOCAL_UPDATE_SITE = "http://example.com";
    expect(await main(["update", "--json"], u.runtime, { modules: [updateCommand] })).toBe(2);
    expect(u.fetch).not.toHaveBeenCalled();
  });

  it("updates the real file when a bun binary reports argv0 as bun", async () => {
    const build = program(NEXT);
    const t = binarySetup({ build, sums: goodSums(build) });
    // A `bun` on PATH that is a link must not stop the update: argv0 "bun" is not this nocal.
    const bin = join(t.dir, "bin");
    const { mkdirSync } = await import("node:fs");
    mkdirSync(bin);
    symlinkSync(t.exe, join(bin, "bun"));
    const runtime = { ...t.runtime, env: { ...t.runtime.env, PATH: bin }, host: { ...t.host, argv0: "bun" } };
    expect(await main(["update", "--json"], runtime, { modules: [updateCommand] })).toBe(0);
    expect(readFileSync(t.exe)).toEqual(Buffer.from(build));
  });

  it("refuses a download that a redirect sent to another host", async () => {
    const build = program(NEXT);
    const t = binarySetup({ build, sums: goodSums(build) });
    const site = t.runtime.fetch;
    t.runtime.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      const reply = await site(input, init);
      if (!String(input).endsWith("/cli/nocal-linux-x64")) return reply;
      Object.defineProperty(reply, "url", { value: "https://evil.example.com/nocal" });
      return reply;
    }) as typeof fetch;
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    const error = JSON.parse(t.stderr.text).error;
    expect(error.code).toBe("update_failed");
    expect(error.message).toContain("https://evil.example.com/nocal, which is not a nocal download host");
    expect(readFileSync(t.exe)).toEqual(Buffer.from(program(VERSION)));
  });

  it("removes a stale nocal.new first, and never writes through a link there", async () => {
    const build = program(NEXT);
    const t = binarySetup({ build, sums: goodSums(build) });
    const target = join(t.dir, "elsewhere");
    writeFileSync(target, "keep me");
    symlinkSync(target, `${t.exe}.new`);
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
    expect(readFileSync(target, "utf8")).toBe("keep me");
    expect(readFileSync(t.exe)).toEqual(Buffer.from(build));
  });

  it("exits 5 when the site can't be reached", async () => {
    const t = binarySetup({});
    t.runtime.fetch = mockFetch(() => {
      throw new TypeError("fetch failed");
    }) as unknown as typeof fetch;
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(5);
    expect(JSON.parse(t.stderr.text).error.code).toBe("network_error");
  });
});

describe("nocal update (gzip builds)", () => {
  it("reads a gzip file and refuses bytes that are not gzip", () => {
    const build = program(NEXT);
    expect(gunzipBuild(gzipSync(build))).toEqual(build);
    expect(gunzipBuild(build)).toBeUndefined();
  });

  it("downloads the .gz, checks it, unpacks it and puts it in place", async () => {
    const build = program(NEXT);
    const gz = gzipSync(build, { level: 9 });
    const t = binarySetup({ build, gz, sums: gzSums(build, gz) });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
    expect(JSON.parse(t.stdout.text)).toEqual({ version: NEXT, was: VERSION, updated: true, method: "binary" });
    expect(readFileSync(t.exe)).toEqual(Buffer.from(build));
    expect(t.host.runs).toEqual([[`${t.exe}.new`, "--version"]]);
    expect(paths(t)).toEqual(["/cli/version", "/cli/SHA256SUMS", "/cli/nocal-linux-x64.gz"]);
  });

  it("gets the raw build when SHA256SUMS lists no .gz (a release before 0.2.3)", async () => {
    const build = program(NEXT);
    const t = binarySetup({ build, gz: gzipSync(build), sums: goodSums(build) });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
    expect(readFileSync(t.exe)).toEqual(Buffer.from(build));
    expect(paths(t)).toEqual(["/cli/version", "/cli/SHA256SUMS", "/cli/nocal-linux-x64"]);
  });

  it("gets the raw build when the site has no .gz to serve", async () => {
    const build = program(NEXT);
    const gz = gzipSync(build);
    const t = binarySetup({ build, sums: gzSums(build, gz) });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
    expect(readFileSync(t.exe)).toEqual(Buffer.from(build));
    expect(paths(t)).toEqual(["/cli/version", "/cli/SHA256SUMS", "/cli/nocal-linux-x64.gz", "/cli/nocal-linux-x64"]);
  });

  it("changes nothing when the .gz does not match its checksum", async () => {
    const build = program(NEXT);
    const gz = gzipSync(build);
    const t = binarySetup({ build, gz, sums: gzSums(build, gzipSync(program("other"))) });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/does not match its SHA256SUMS/);
    expect(readFileSync(t.exe)).toEqual(Buffer.from(program(VERSION)));
    expect(t.host.runs).toEqual([]);
  });

  it("gets the checked raw build when the .gz matches but does not unpack to a program", async () => {
    const build = program(NEXT);
    const notGzip = new TextEncoder().encode("<!doctype html>".padEnd(5000));
    const page = gzipSync(new TextEncoder().encode("<!doctype html>".padEnd(5000)));
    for (const gz of [notGzip, page]) {
      const t = binarySetup({ build, gz, sums: gzSums(build, gz) });
      expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
      expect(readFileSync(t.exe)).toEqual(Buffer.from(build));
      expect(paths(t)).toEqual(["/cli/version", "/cli/SHA256SUMS", "/cli/nocal-linux-x64.gz", "/cli/nocal-linux-x64"]);
    }
  });

  it("fails on a .gz server error and does not fall back", async () => {
    const build = program(NEXT);
    const gz = gzipSync(build);
    const t = binarySetup({ build, gz, gzStatus: 503, sums: gzSums(build, gz) });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/HTTP 503/);
    expect(readFileSync(t.exe)).toEqual(Buffer.from(program(VERSION)));
  });
});

describe("nocal update (npm and others)", () => {
  const npmHost = (overrides: Partial<Host> = {}) =>
    fakeHost("/usr/local/bin/node", { scriptPath: "/usr/local/lib/node_modules/@nocal/cli/dist/index.js", ...overrides });

  it("prints the npm command and never touches npm's files", async () => {
    const fetch = siteFetch({});
    const host = npmHost();
    const t = fakeRuntime({ fetch: fetch as unknown as typeof globalThis.fetch, host, env: { NOCAL_CONFIG_DIR: join(scratch(), "cfg"), NO_COLOR: "1" } });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
    expect(JSON.parse(t.stdout.text)).toEqual({ version: NEXT, was: VERSION, updated: false, method: "npm" });
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(host.runs).toEqual([]);
  });

  it("runs npm after a yes at a terminal", async () => {
    const { Readable } = await import("node:stream");
    const runs: Array<[string, string[], unknown]> = [];
    const host = npmHost({
      async run(file, args, options) {
        runs.push([file, args, options]);
        return { code: 0, stdout: "" };
      },
    });
    const stdin = Object.assign(Readable.from(["y\n"]), { isTTY: true });
    const t = fakeRuntime({ tty: true, stdin, fetch: siteFetch({}) as unknown as typeof fetch, host, env: { NOCAL_CONFIG_DIR: join(scratch(), "cfg"), NO_COLOR: "1" } });
    expect(await main(["update"], t.runtime, { modules: [updateCommand] })).toBe(0);
    expect(runs).toEqual([["npm", ["install", "-g", "@nocal/cli@latest"], { inherit: true }]]);
    expect(t.stdout.text).toContain("$ npm install -g @nocal/cli@latest");
    expect(t.stdout.text).toContain(`✓ Updated nocal from ${VERSION} to ${NEXT}.`);
  });

  it("prints the npm command when the person presses Enter", async () => {
    const { Readable } = await import("node:stream");
    const host = npmHost();
    const stdin = Object.assign(Readable.from(["\n"]), { isTTY: true });
    const t = fakeRuntime({ tty: true, stdin, fetch: siteFetch({}) as unknown as typeof fetch, host, env: { NOCAL_CONFIG_DIR: join(scratch(), "cfg"), NO_COLOR: "1" } });
    expect(await main(["update"], t.runtime, { modules: [updateCommand] })).toBe(0);
    expect(host.runs).toEqual([]);
    expect(t.stdout.text).toContain(`! nocal ${NEXT} is out (you have ${VERSION}). This nocal came from npm. Update it with:\n  $ npm install -g @nocal/cli@latest`);
  });

  it("from npx, says to run npx @nocal/cli@latest or install, and replaces nothing", async () => {
    const t = fakeRuntime({ host: fakeHost("/usr/bin/node", { scriptPath: "/Users/ada/.npm/_npx/abc/node_modules/@nocal/cli/dist/index.js" }) });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    const error = JSON.parse(t.stderr.text).error;
    expect(error.code).toBe("update_failed");
    expect(error.message).toContain("npx @nocal/cli@latest");
    expect(error.message).toContain("npm install -g @nocal/cli@latest");
    expect(t.runtime.fetch).not.toHaveBeenCalled();
  });

  it("refuses a source checkout", async () => {
    const t = fakeRuntime({ host: fakeHost("/usr/bin/node", { scriptPath: "/src/nocal-cli/dist/index.js" }) });
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(1);
    expect(JSON.parse(t.stderr.text).error.message).toMatch(/source checkout.*git pull/);
  });

  it.each(["NOCAL_AGENT", "CLAUDECODE", "NOCAL_RUN_TOKEN", "GEMINI_CLI", "CODEX_SANDBOX"])("refuses to run for an AI agent (%s)", async (name) => {
    const t = binarySetup({});
    t.runtime.env[name] = "1";
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(2);
    const error = JSON.parse(t.stderr.text).error;
    expect(error.code).toBe("agent_not_allowed");
    expect(error.message).toContain(`(${name} is set)`);
    expect(t.fetch).not.toHaveBeenCalled();
  });

  it("NOCAL_AGENT=0 is not an agent, and wins over the other variables", async () => {
    const t = binarySetup({ version: VERSION });
    t.runtime.env.NOCAL_AGENT = "0";
    t.runtime.env.CLAUDECODE = "1";
    expect(await main(["update", "--json"], t.runtime, { modules: [updateCommand] })).toBe(0);
  });
});
