import { existsSync, mkdtempSync, readFileSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { buildPlist, selfCommand } from "../src/agent/launchagent.js";
import { newPairCode, readState, redeemPairCode } from "../src/agent/pairing.js";
import { main } from "../src/cli.js";
import type { Host } from "../src/context.js";
import { fakeRuntime, jsonResponse, mockFetch } from "./helpers.js";

function setup(overrides: Partial<Host> = {}, env: Record<string, string> = {}) {
  const home = mkdtempSync(join(tmpdir(), "nocal-home-"));
  const config = join(home, ".config", "nocal");
  const exec = vi.fn(async (command: string, args: readonly string[]) => {
    void command;
    return { code: args[0] === "bootout" ? 3 : 0, stdout: "", stderr: "" };
  });
  const opened: string[] = [];
  const fetch = mockFetch((url, init) => {
    expect(url.toString()).toBe("http://127.0.0.1:47821/v1/status");
    expect((init.headers as Record<string, string>).Origin).toBe("https://go.nocal.app");
    return jsonResponse(200, { companion: "nocal", paired: false });
  });
  const { runtime, stdout, stderr } = fakeRuntime({
    env: { NOCAL_CONFIG_DIR: config, PATH: "/opt/homebrew/bin:/usr/bin:/bin", ...env },
    fetch: fetch as unknown as typeof globalThis.fetch,
    openBrowser: async (url) => {
      opened.push(url);
      return true;
    },
    host: {
      execPath: "/usr/local/bin/node",
      scriptPath: "/Users/me/nocal-cli/dist/index.js",
      argv0: "nocal",
      platform: "darwin",
      arch: "arm64",
      home,
      run: async () => ({ code: 0, stdout: "" }),
      ...overrides,
    },
    agent: { uid: 501, exec, untilStopped: async () => undefined },
  });
  return { runtime, stdout, stderr, home, config, exec, opened, fetch };
}

describe("buildPlist", () => {
  it("writes an always-on LaunchAgent with every value escaped", () => {
    const plist = buildPlist({
      programArguments: ["/usr/local/bin/node", "/a&b/<x>.js", "agent", "serve"],
      logFile: "/Users/me/Library/Logs/nocal-agent.log",
      env: { PATH: "/usr/bin" },
    });
    expect(plist).toContain("<string>app.nocal.agent</string>");
    expect(plist).toContain("<string>/a&amp;b/&lt;x&gt;.js</string>");
    expect(plist).toMatch(/<key>RunAtLoad<\/key>\s*<true\/>/);
    expect(plist).toMatch(/<key>KeepAlive<\/key>\s*<true\/>/);
    expect(plist).toContain("<key>StandardErrorPath</key>\n  <string>/Users/me/Library/Logs/nocal-agent.log</string>");
    expect(plist).toContain("<key>PATH</key>\n    <string>/usr/bin</string>");
  });

  it("runs this nocal again: node and its script, or the binary alone", () => {
    expect(selfCommand({ execPath: "/usr/local/bin/node", scriptPath: "/x/dist/index.js" })).toEqual(["/usr/local/bin/node", "/x/dist/index.js"]);
    expect(selfCommand({ execPath: "/Users/me/.local/bin/nocal", scriptPath: "/$bunfs/root/nocal" })).toEqual(["/Users/me/.local/bin/nocal"]);
  });

  it("refuses an npx cache path", () => {
    expect(() =>
      selfCommand({ execPath: "/usr/local/bin/node", scriptPath: "/Users/me/.npm/_npx/0abc/node_modules/@nocal/cli/dist/index.js" }),
    ).toThrow(/npm install -g/);
  });
});

describe("nocal agent install", () => {
  it("writes the plist, loads it with launchctl, and opens the pair link", async () => {
    const t = setup();
    expect(await main(["agent", "install", "--json"], t.runtime)).toBe(0);
    const plistFile = join(t.home, "Library", "LaunchAgents", "app.nocal.agent.plist");
    const plist = readFileSync(plistFile, "utf8");
    expect(plist).toContain("<string>/usr/local/bin/node</string>\n    <string>/Users/me/nocal-cli/dist/index.js</string>\n    <string>agent</string>\n    <string>serve</string>\n    <string>--no-open</string>\n    <string>--port</string>\n    <string>47821</string>");
    expect(plist).toContain(`<key>NOCAL_CONFIG_DIR</key>\n    <string>${t.config}</string>`);
    expect(statSync(plistFile).mode & 0o777).toBe(0o600);
    expect(t.exec.mock.calls).toEqual([
      ["launchctl", ["bootout", "gui/501/app.nocal.agent"]],
      ["launchctl", ["bootstrap", "gui/501", plistFile]],
    ]);
    const out = JSON.parse(t.stdout.text) as Record<string, unknown>;
    expect(out).toMatchObject({ installed: true, label: "app.nocal.agent", port: 47821, running: true });
    expect(out.log).toBe(join(t.home, "Library", "Logs", "nocal-agent.log"));
    expect(t.opened).toEqual([out.pair_url]);
    expect(String(out.pair_url)).toMatch(/^https:\/\/go\.nocal\.app\/#nocal-agent-pair=[\w-]+&nocal-agent-port=47821$/);
    expect((await readState(t.config)).pending).not.toBeNull();
  });

  it("passes the dev app URL and extra origins to serve", async () => {
    const t = setup();
    t.fetch.mockImplementation(async () => jsonResponse(200, {}));
    expect(await main(["agent", "install", "--json", "--no-open", "--app-url", "http://localhost:5175", "--allow-origin", "https://x.nocal.app"], t.runtime)).toBe(0);
    const plist = readFileSync(join(t.home, "Library", "LaunchAgents", "app.nocal.agent.plist"), "utf8");
    expect(plist).toContain("<string>--app-url</string>\n    <string>http://localhost:5175</string>");
    expect(plist).toContain("<string>--allow-origin</string>\n    <string>https://x.nocal.app</string>");
    expect(t.opened).toEqual([]);
    expect(t.stderr.text).toContain("http://localhost:5175/#nocal-agent-pair=");
  });

  it("passes the profile on, so the companion uses its settings", async () => {
    const t = setup({}, { NOCAL_PROFILE: "work" });
    t.fetch.mockImplementation(async () => jsonResponse(200, {}));
    expect(await main(["agent", "install", "--json", "--no-open", "--api-url", "https://api.example.test"], t.runtime)).toBe(0);
    const plist = readFileSync(join(t.home, "Library", "LaunchAgents", "app.nocal.agent.plist"), "utf8");
    expect(plist).toContain("<string>--api-url</string>\n    <string>https://api.example.test</string>\n    <string>--profile</string>\n    <string>work</string>\n    <string>agent</string>");
  });

  it("leaves out --profile for the default profile", async () => {
    const t = setup();
    t.fetch.mockImplementation(async () => jsonResponse(200, {}));
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect(readFileSync(join(t.home, "Library", "LaunchAgents", "app.nocal.agent.plist"), "utf8")).not.toContain("--profile");
  });

  it("refuses to install from the npx cache", async () => {
    const t = setup({ scriptPath: "/Users/me/.npm/_npx/0abc/node_modules/@nocal/cli/dist/index.js" });
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(1);
    expect(JSON.parse(t.stderr.text)).toMatchObject({ error: { code: "install_failed" } });
    expect(t.exec).not.toHaveBeenCalled();
  });

  it.each(["install", "uninstall"])("refuses an AI agent's run (agent %s)", async (command) => {
    const t = setup({}, { CLAUDECODE: "1" });
    expect(await main(["agent", command, "--json", "--no-open"].slice(0, command === "install" ? 4 : 3), t.runtime)).toBe(2);
    expect(JSON.parse(t.stderr.text)).toMatchObject({ error: { code: "agent_not_allowed" } });
    expect(t.exec).not.toHaveBeenCalled();
    expect(existsSync(join(t.home, "Library", "LaunchAgents", "app.nocal.agent.plist"))).toBe(false);
  });

  it("lets a person run it with NOCAL_AGENT=0", async () => {
    const t = setup({}, { CLAUDECODE: "1", NOCAL_AGENT: "0" });
    t.fetch.mockImplementation(async () => jsonResponse(200, {}));
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
  });

  it("fails clearly when launchctl refuses", async () => {
    const t = setup();
    t.exec.mockImplementation(async (_c: string, args: readonly string[]) =>
      args[0] === "bootstrap" ? { code: 5, stdout: "", stderr: "Bootstrap failed: 5: Input/output error" } : { code: 0, stdout: "", stderr: "" },
    );
    expect(await main(["agent", "install", "--json"], t.runtime)).toBe(1);
    expect(JSON.parse(t.stderr.text)).toMatchObject({ error: { code: "install_failed" } });
  });

  it("falls back to serve off macOS", async () => {
    const t = setup({ platform: "linux" });
    expect(await main(["agent", "install", "--json", "--no-open", "--port", "5194"], t.runtime)).toBe(0);
    expect(t.exec).not.toHaveBeenCalled();
    expect(t.stderr.text).toContain("macOS only");
    expect(JSON.parse(t.stdout.text)).toMatchObject({ url: "http://127.0.0.1:5194", port: 5194, pair_url: null });
  });
});

describe("nocal agent uninstall", () => {
  it("unloads and removes the LaunchAgent", async () => {
    const t = setup();
    t.fetch.mockImplementation(async () => jsonResponse(200, {}));
    await main(["agent", "install", "--json", "--no-open"], t.runtime);
    t.exec.mockClear();
    t.exec.mockImplementation(async () => ({ code: 0, stdout: "", stderr: "" }));
    t.stdout.chunks.length = 0;
    expect(await main(["agent", "uninstall", "--json"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls).toEqual([["launchctl", ["bootout", "gui/501/app.nocal.agent"]]]);
    expect(existsSync(join(t.home, "Library", "LaunchAgents", "app.nocal.agent.plist"))).toBe(false);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ uninstalled: true, pairings_removed: 0 });
  });

  it("removes the pairings, unless asked to keep them", async () => {
    const t = setup();
    const pairOnce = async () => redeemPairCode(t.config, await newPairCode(t.config, 0), "https://go.nocal.app", 1);
    await pairOnce();
    expect(await main(["agent", "uninstall", "--json", "--keep-pairing"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ pairings_removed: 0 });
    expect((await readState(t.config)).tokens).toHaveLength(1);
    t.stdout.chunks.length = 0;
    expect(await main(["agent", "uninstall", "--json"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ pairings_removed: 1 });
    expect(await readState(t.config)).toEqual({ version: 1, tokens: [], pending: null });
  });

  it("says so when nothing was installed", async () => {
    const t = setup();
    expect(await main(["agent", "uninstall"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ uninstalled: false });
  });
});

describe("nocal agent serve and pair", () => {
  it("serves on the port, and opens the pair link on the first start", async () => {
    const t = setup();
    expect(await main(["agent", "serve", "--json", "--port", "5195"], t.runtime)).toBe(0);
    const out = JSON.parse(t.stdout.text) as { pair_url: string; allowed_origins: string[] };
    // The dev server is not allowed unless asked for.
    expect(out.allowed_origins).toEqual(["https://go.nocal.app"]);
    expect(out.pair_url).toMatch(/nocal-agent-port=5195/);
    expect(t.opened).toEqual([out.pair_url]);
  });

  it("puts run folders in the private config folder", async () => {
    const t = setup();
    expect(await main(["agent", "serve", "--json", "--no-open", "--port", "5195"], t.runtime)).toBe(0);
    const info = statSync(join(t.config, "agent-runs"));
    expect(info.isDirectory()).toBe(true);
    expect(info.mode & 0o777).toBe(0o700);
  });

  it("allows the dev server only when asked", async () => {
    const t = setup();
    expect(await main(["agent", "serve", "--json", "--no-open", "--port", "5195", "--app-url", "http://localhost:5175"], t.runtime)).toBe(0);
    expect((JSON.parse(t.stdout.text) as { allowed_origins: string[] }).allowed_origins).toEqual([
      "https://go.nocal.app",
      "http://localhost:5175",
    ]);
  });

  it("unpairs every web page", async () => {
    const t = setup();
    await redeemPairCode(t.config, await newPairCode(t.config, 0), "https://go.nocal.app", 1);
    await newPairCode(t.config, 0);
    expect(await main(["agent", "unpair", "--json"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toEqual({ pairings_removed: 1 });
    expect(await readState(t.config)).toEqual({ version: 1, tokens: [], pending: null });
  });

  it("refuses a bad port", async () => {
    const t = setup();
    expect(await main(["agent", "serve", "--port", "80"], t.runtime)).toBe(2);
  });

  it("makes a new pair link", async () => {
    const t = setup();
    expect(await main(["agent", "pair", "--json", "--no-open"], t.runtime)).toBe(0);
    const out = JSON.parse(t.stdout.text) as { pair_url: string; expires_at: string };
    expect(out.pair_url).toMatch(/^https:\/\/go\.nocal\.app\/#nocal-agent-pair=/);
    expect(out.expires_at).toBe(new Date(1_000_000 + 10 * 60 * 1000).toISOString());
  });
});
