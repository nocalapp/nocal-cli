import { existsSync, mkdtempSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { buildPlist, unloadLaunchAgent } from "../src/agent/launchagent.js";
import { buildScript, buildTaskXml, cmdWord, listenerPids } from "../src/agent/schtasks.js";
import { installedPort, nodeVersionManager, selfCommand } from "../src/agent/service.js";
import { buildUnit, execWord } from "../src/agent/systemd.js";
import { newPairCode, readState, redeemPairCode, splitPairCode } from "../src/agent/pairing.js";
import { main } from "../src/cli.js";
import type { Host } from "../src/context.js";
import { companionWorld, type World } from "./companion-world.js";
import { fakeRuntime } from "./helpers.js";

const NOW = 1_000_000;

function setup(overrides: Partial<Host> = {}, env: Record<string, string> = {}, start: Partial<World> = {}) {
  const home = mkdtempSync(join(tmpdir(), "nocal-home-"));
  const config = join(home, ".config", "nocal");
  const { world, exec, fetch } = companionWorld(config, NOW, start);
  const opened: string[] = [];
  const { runtime, stdout, stderr } = fakeRuntime({
    env: { NOCAL_CONFIG_DIR: config, PATH: "/opt/homebrew/bin:/usr/bin:/bin", ...env },
    fetch: fetch as unknown as typeof globalThis.fetch,
    now: () => NOW,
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
    agent: { uid: 501, exec, untilStopped: async () => undefined, answerWaitMs: 300 },
  });
  const reset = () => {
    exec.mockClear();
    fetch.mockClear();
    stdout.chunks.length = 0;
    stderr.chunks.length = 0;
  };
  return { runtime, stdout, stderr, home, config, exec, opened, fetch, world, reset };
}

const plistFile = (home: string) => join(home, "Library", "LaunchAgents", "app.nocal.agent.plist");
const pairCodeOf = (url: string) => new URLSearchParams(new URL(url).hash.slice(1)).get("nocal-agent-pair")!;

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
    // Started again only after a failure: a clean exit (another companion has the port) ends it.
    expect(plist).toMatch(/<key>KeepAlive<\/key>\s*<dict>\s*<key>SuccessfulExit<\/key>\s*<false\/>\s*<\/dict>/);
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
  it("writes the plist, loads it with launchctl, checks the companion, and opens the pair link", async () => {
    const t = setup();
    expect(await main(["agent", "install", "--json"], t.runtime)).toBe(0);
    const plist = readFileSync(plistFile(t.home), "utf8");
    expect(plist).toContain(
      "<string>/usr/local/bin/node</string>\n    <string>/Users/me/nocal-cli/dist/index.js</string>\n    <string>agent</string>\n    <string>serve</string>\n    <string>--service</string>\n    <string>--no-open</string>\n    <string>--port</string>\n    <string>47821</string>",
    );
    expect(plist).toContain(`<key>NOCAL_CONFIG_DIR</key>\n    <string>${t.config}</string>`);
    expect(statSync(plistFile(t.home)).mode & 0o777).toBe(0o600);
    expect(t.exec.mock.calls).toEqual([
      ["launchctl", ["bootout", "gui/501/app.nocal.agent"]],
      ["launchctl", ["bootstrap", "gui/501", plistFile(t.home)]],
    ]);
    const out = JSON.parse(t.stdout.text) as Record<string, unknown>;
    expect(out).toEqual({
      registered: true,
      service: "launch_agent",
      service_name: "app.nocal.agent",
      service_file: plistFile(t.home),
      log_file: join(t.home, "Library", "Logs", "nocal-agent.log"),
      port: 47821,
      running: true,
      pair_url: expect.stringMatching(/^https:\/\/go\.nocal\.app\/#nocal-agent-pair=[\w-]{22}\.[\w-]{22}&nocal-agent-port=47821$/),
      node_version_manager: null,
    });
    expect(t.opened).toEqual([out.pair_url]);
    expect((await readState(t.config)).pending).not.toBeNull();
    // Every status call asked for the pair-code proof.
    for (const [url] of t.fetch.mock.calls) expect(String(url)).toMatch(/^http:\/\/127\.0\.0\.1:47821\/v1\/status\?pairNonce=[\w-]{22}$/);
  });

  it("refuses a port another program holds, and registers nothing", async () => {
    for (const listener of ["other", "impostor", "hung"] as const) {
      const t = setup({}, {}, { listener });
      expect(await main(["agent", "install", "--json"], t.runtime)).toBe(1);
      const err = JSON.parse(t.stderr.text) as { error: { code: string; message: string } };
      expect(err.error.code).toBe("port_in_use");
      expect(err.error.message).toContain("not this nocal's agent companion");
      expect(t.exec.mock.calls.filter(([, args]) => args[0] === "bootstrap")).toEqual([]);
      expect(existsSync(plistFile(t.home))).toBe(false);
      expect(t.opened).toEqual([]);
    }
  });

  it("refuses when `nocal agent serve` already runs in a terminal", async () => {
    const t = setup({}, {}, { listener: "ours" });
    expect(await main(["agent", "install", "--json"], t.runtime)).toBe(1);
    const err = JSON.parse(t.stderr.text) as { error: { code: string; message: string } };
    expect(err.error).toMatchObject({ code: "port_in_use", message: expect.stringContaining("Stop it with Ctrl-C") });
    expect(existsSync(plistFile(t.home))).toBe(false);
  });

  it("replaces its own running service", async () => {
    const t = setup();
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    t.reset();
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls.map(([, args]) => args[0])).toEqual(["print", "bootout", "print", "bootstrap"]);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ running: true });
  });

  it("says so, and does not claim it runs, when the companion does not answer", async () => {
    const t = setup({}, {}, { starts: false });
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ registered: true, running: false });
    expect(t.stderr.text).toContain(`The companion did not answer on port 47821 yet. Check its log: ${join(t.home, "Library", "Logs", "nocal-agent.log")}.`);
    expect(t.stderr.text).toContain("run `nocal agent status`");
  });

  it("removes what it registered when something else takes the port as it starts", async () => {
    const t = setup();
    const real = t.exec.getMockImplementation()!;
    t.exec.mockImplementation(async (command, args) => {
      const result = await real(command, args);
      if (args[0] === "bootstrap") t.world.listener = "other";
      return result;
    });
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(1);
    expect(JSON.parse(t.stderr.text).error).toMatchObject({ code: "port_in_use" });
    expect(existsSync(plistFile(t.home))).toBe(false);
    expect(t.world.registered).toBe(false);
  });

  it("passes the dev app URL and extra origins to serve", async () => {
    const t = setup();
    expect(await main(["agent", "install", "--json", "--no-open", "--app-url", "http://localhost:5175", "--allow-origin", "https://x.nocal.app"], t.runtime)).toBe(0);
    const plist = readFileSync(plistFile(t.home), "utf8");
    expect(plist).toContain("<string>--app-url</string>\n    <string>http://localhost:5175</string>");
    expect(plist).toContain("<string>--allow-origin</string>\n    <string>https://x.nocal.app</string>");
    expect(t.opened).toEqual([]);
    expect(t.stderr.text).toContain("http://localhost:5175/#nocal-agent-pair=");
  });

  it("passes the profile on, so the companion uses its settings", async () => {
    const t = setup({}, { NOCAL_PROFILE: "work" });
    expect(await main(["agent", "install", "--json", "--no-open", "--api-url", "https://api.example.test"], t.runtime)).toBe(0);
    expect(readFileSync(plistFile(t.home), "utf8")).toContain(
      "<string>--api-url</string>\n    <string>https://api.example.test</string>\n    <string>--profile</string>\n    <string>work</string>\n    <string>agent</string>",
    );
  });

  it("leaves out --profile for the default profile", async () => {
    const t = setup();
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect(readFileSync(plistFile(t.home), "utf8")).not.toContain("--profile");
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
    expect(existsSync(plistFile(t.home))).toBe(false);
  });

  it("lets a person run it with NOCAL_AGENT=0", async () => {
    const t = setup({}, { CLAUDECODE: "1", NOCAL_AGENT: "0" });
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
  });

  it("fails clearly when launchctl refuses, and removes the plist", async () => {
    const t = setup({}, {}, { fail: { "launchctl bootstrap": { code: 5, stderr: "Bootstrap failed: 5: Input/output error" } } });
    expect(await main(["agent", "install", "--json"], t.runtime)).toBe(1);
    const err = JSON.parse(t.stderr.text) as { error: { code: string; message: string } };
    expect(err.error.code).toBe("install_failed");
    expect(err.error.message).toBe(
      "Could not set up the LaunchAgent: launchctl bootstrap failed: Bootstrap failed: 5: Input/output error. Fix that, then run `nocal agent install` again.",
    );
    expect(existsSync(plistFile(t.home))).toBe(false);
  });

  it("fails with install_failed where nocal has no login service, and does not serve", async () => {
    const t = setup({ platform: "freebsd" });
    expect(await main(["agent", "install", "--json", "--no-open", "--port", "5194"], t.runtime)).toBe(1);
    expect(t.exec).not.toHaveBeenCalled();
    expect(t.stdout.text).toBe("");
    expect(JSON.parse(t.stderr.text)).toEqual({
      error: { code: "install_failed", message: "`nocal agent install` works on macOS, Linux and Windows only. Run `nocal agent serve` instead." },
    });
  });
});

describe("nocal agent uninstall", () => {
  it("unloads and removes the LaunchAgent", async () => {
    const t = setup();
    await main(["agent", "install", "--json", "--no-open"], t.runtime);
    t.reset();
    expect(await main(["agent", "uninstall", "--json"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls).toEqual([
      ["launchctl", ["bootout", "gui/501/app.nocal.agent"]],
      ["launchctl", ["print", "gui/501/app.nocal.agent"]],
    ]);
    expect(existsSync(plistFile(t.home))).toBe(false);
    expect(JSON.parse(t.stdout.text)).toEqual({
      was_registered: true,
      service: "launch_agent",
      service_name: "app.nocal.agent",
      service_file: plistFile(t.home),
      pairings_removed: 0,
    });
  });

  it("removes the pairings, unless asked to keep them", async () => {
    const t = setup();
    await redeemPairCode(t.config, splitPairCode(await newPairCode(t.config, 0))!.a, "https://go.nocal.app", 1);
    expect(await main(["agent", "uninstall", "--json", "--keep-pairing"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ pairings_removed: 0 });
    expect((await readState(t.config)).tokens).toHaveLength(1);
    t.reset();
    expect(await main(["agent", "uninstall", "--json"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ pairings_removed: 1 });
    expect(await readState(t.config)).toEqual({ version: 1, tokens: [], pending: null });
  });

  it("says so when nothing was registered", async () => {
    const t = setup();
    expect(await main(["agent", "uninstall"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ was_registered: false });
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

  it("makes no pair link when a service started it", async () => {
    const t = setup();
    expect(await main(["agent", "serve", "--json", "--service", "--port", "5195"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ pair_url: null });
    expect(t.opened).toEqual([]);
  });

  it("hides --service from help", async () => {
    const t = setup();
    await main(["agent", "serve", "--help"], t.runtime);
    expect(t.stdout.text).not.toContain("--service");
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
    expect((JSON.parse(t.stdout.text) as { allowed_origins: string[] }).allowed_origins).toEqual(["https://go.nocal.app", "http://localhost:5175"]);
  });

  it("on a taken port: port_in_use in a terminal, a clean exit under a service when a nocal companion has it", async () => {
    const { createServer } = await import("node:http");
    const blocker = createServer();
    await new Promise<void>((r) => blocker.listen(5197, "127.0.0.1", () => r()));
    try {
      const t = setup();
      expect(await main(["agent", "serve", "--json", "--no-open", "--port", "5197"], t.runtime)).toBe(1);
      expect(JSON.parse(t.stderr.text)).toMatchObject({ error: { code: "port_in_use" } });

      // Under the service, with a nocal companion on the port: exit 0, so it is not started again.
      const s = setup({}, {}, { listener: "ours" });
      expect(await main(["agent", "serve", "--json", "--service", "--port", "5197"], s.runtime)).toBe(0);
      expect(s.stderr.text).toContain("another nocal agent companion already listens on port 5197");

      // Under the service, with another program on the port: a failure, so the service manager tries again later.
      const o = setup({}, {}, { listener: "other" });
      expect(await main(["agent", "serve", "--json", "--service", "--port", "5197"], o.runtime)).toBe(1);
    } finally {
      await new Promise<void>((r) => blocker.close(() => r()));
    }
  });

  it("unpairs every browser", async () => {
    const t = setup();
    await redeemPairCode(t.config, splitPairCode(await newPairCode(t.config, 0))!.a, "https://go.nocal.app", 1);
    await newPairCode(t.config, 0);
    expect(await main(["agent", "unpair", "--json"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toEqual({ pairings_removed: 1 });
    expect(await readState(t.config)).toEqual({ version: 1, tokens: [], pending: null });
  });

  it("refuses a bad port", async () => {
    const t = setup();
    expect(await main(["agent", "serve", "--port", "80"], t.runtime)).toBe(2);
  });

  it("makes a new pair link and opens it once the companion proves it holds the code", async () => {
    const t = setup({}, {}, { listener: "ours" });
    expect(await main(["agent", "pair", "--json"], t.runtime)).toBe(0);
    const out = JSON.parse(t.stdout.text) as { pair_url: string; expires_at: string };
    expect(out.pair_url).toMatch(/^https:\/\/go\.nocal\.app\/#nocal-agent-pair=[\w-]{22}\.[\w-]{22}&nocal-agent-port=47821$/);
    expect(out.expires_at).toBe(new Date(NOW + 10 * 60 * 1000).toISOString());
    expect(t.opened).toEqual([out.pair_url]);
    // The code in the link is the open one.
    const { a } = splitPairCode(pairCodeOf(out.pair_url))!;
    expect((await redeemPairCode(t.config, a, "https://go.nocal.app", NOW)).ok).toBe(true);
  });

  it("does not open the link when another program holds the port", async () => {
    for (const listener of ["other", "impostor", "hung"] as const) {
      const t = setup({}, {}, { listener });
      expect(await main(["agent", "pair", "--json"], t.runtime)).toBe(1);
      expect(JSON.parse(t.stderr.text)).toMatchObject({ error: { code: "port_in_use" } });
      expect(t.opened).toEqual([]);
    }
  });

  it("prints the link without opening it when nothing answers", async () => {
    const t = setup();
    expect(await main(["agent", "pair", "--json"], t.runtime)).toBe(0);
    expect(t.opened).toEqual([]);
    expect(t.stderr.text).toContain("Nothing answers on port 47821. Start the companion (`nocal agent install`)");
  });
});

describe("the systemd unit", () => {
  it("quotes every word and escapes %, $, quotes and backslashes", () => {
    expect(execWord('/a b/%h/$X/"q"\\z')).toBe('"/a b/%%h/$$X/\\"q\\"\\\\z"');
    const unit = buildUnit({ programArguments: ["/usr/bin/node", "/x/index.js", "agent", "serve"], logFile: "/home/me/.local/state/nocal/nocal-agent.log", env: { PATH: "/usr/bin:/bin" } });
    expect(unit).toContain('ExecStart="/usr/bin/node" "/x/index.js" "agent" "serve"');
    expect(unit).toContain('Environment="PATH=/usr/bin:/bin"');
    expect(unit).toContain("Restart=on-failure");
    expect(unit).toMatch(/\[Unit\][^[]*StartLimitIntervalSec=300\nStartLimitBurst=5/);
    expect(unit).toContain("WantedBy=default.target");
    expect(unit).toContain("StandardOutput=append:/home/me/.local/state/nocal/nocal-agent.log");
  });

  it("refuses a line break", () => {
    expect(() => buildUnit({ programArguments: ["/x\nExecStartPre=/bin/evil"], logFile: "/l", env: {} })).toThrow(/line break/);
  });
});

describe("the Windows task", () => {
  it("runs the companion hidden through wscript, and starts it again after a failure", () => {
    const script = buildScript({
      programArguments: ["C:\\Program Files\\nodejs\\node.exe", "C:\\x\\index.js", "agent", "serve", "--port", "47821"],
      logFile: "C:\\Users\\me\\AppData\\Local\\nocal\\nocal-agent.log",
      env: { NOCAL_CONFIG_DIR: "C:\\cfg" },
    });
    expect(script).toContain('env("NOCAL_CONFIG_DIR") = "C:\\cfg"');
    expect(script).toContain(
      'code = sh.Run("cmd.exe /d /s /c """"C:\\Program Files\\nodejs\\node.exe"" ""C:\\x\\index.js"" ""agent"" ""serve"" ""--port"" ""47821"" >> ""C:\\Users\\me\\AppData\\Local\\nocal\\nocal-agent.log"" 2>&1""", 0, True)',
    );
    expect(script).toContain("If code = 0 Then Exit Do");
    expect(script).toContain("WScript.Sleep 10000");
    const task = buildTaskXml({ user: "PC\\me", script: "C:\\a&b\\nocal-agent.vbs" });
    expect(task).toMatch(/<LogonTrigger>\s*<Enabled>true<\/Enabled>\s*<UserId>PC\\me<\/UserId>/);
    expect(task).toContain("<RunLevel>LeastPrivilege</RunLevel>");
    expect(task).toContain("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>");
    expect(task).toContain("<RestartOnFailure>");
    expect(task).toContain("<Arguments>//B //Nologo &quot;C:\\a&amp;b\\nocal-agent.vbs&quot;</Arguments>");
  });

  it("refuses % and quotes, which cmd would read", () => {
    expect(() => cmdWord("C:\\%PATH%")).toThrow();
    expect(() => cmdWord('a"b')).toThrow();
  });

  it("finds the process that listens on the port, in any Windows language", () => {
    const netstat = [
      "  Proto  Local Address          Foreign Address        State           PID",
      "  TCP    127.0.0.1:47821        0.0.0.0:0              ABHÖREN         4242",
      "  TCP    127.0.0.1:47821        127.0.0.1:50000        ESTABLISHED     4242",
      "  TCP    0.0.0.0:47821          0.0.0.0:0              LISTENING       99",
      "  TCP    127.0.0.1:5000         0.0.0.0:0              LISTENING       7",
    ].join("\r\n");
    expect(listenerPids(netstat, 47821)).toEqual([4242]);
  });
});

describe("service helpers", () => {
  it("reads the installed port from a plist, a unit or a UTF-16 script", () => {
    const dir = mkdtempSync(join(tmpdir(), "nocal-port-"));
    const plist = join(dir, "a.plist");
    writeFileSync(plist, buildPlist({ programArguments: ["/n", "agent", "serve", "--port", "5190"], logFile: "/l", env: {} }));
    const unit = join(dir, "a.service");
    writeFileSync(unit, buildUnit({ programArguments: ["/n", "--port", "5191"], logFile: "/l", env: {} }));
    const vbs = join(dir, "a.vbs");
    const text = buildScript({ programArguments: ["C:\\n.exe", "--port", "5192"], logFile: "C:\\l", env: {} });
    writeFileSync(vbs, Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(text, "utf16le")]));
    return Promise.all([installedPort(plist), installedPort(unit), installedPort(vbs), installedPort(join(dir, "none"))]).then((ports) =>
      expect(ports).toEqual([5190, 5191, 5192, undefined]),
    );
  });

  it("names the Node version manager that owns a path", () => {
    expect(nodeVersionManager("/Users/me/.nvm/versions/node/v22.1.0/bin/node")).toBe("nvm");
    expect(nodeVersionManager("/Users/me/.local/share/fnm/node-versions/v22.1.0/installation/bin/node")).toBe("fnm");
    expect(nodeVersionManager("/run/user/1000/fnm_multishells/123_456/bin/node")).toBe("fnm");
    expect(nodeVersionManager("/Users/me/.volta/tools/image/node/22.1.0/bin/node")).toBe("volta");
    expect(nodeVersionManager("/Users/me/.asdf/installs/nodejs/22.1.0/bin/node")).toBe("asdf");
    expect(nodeVersionManager("C:\\Users\\me\\AppData\\Roaming\\nvm\\v22.1.0\\node.exe")).toBe("nvm");
    expect(nodeVersionManager("/opt/homebrew/bin/node")).toBeNull();
    expect(nodeVersionManager("/Users/me/.local/bin/nocal")).toBeNull();
  });
});

describe("launchctl bootout", () => {
  it("waits until launchd has let the job go, so bootstrap does not race it", async () => {
    let prints = 0;
    const calls: string[] = [];
    const exec = async (_c: string, args: readonly string[]) => {
      calls.push(args[0]!);
      if (args[0] === "print") return { code: ++prints < 3 ? 0 : 113, stdout: "", stderr: "" };
      return { code: 0, stdout: "", stderr: "" };
    };
    expect(await unloadLaunchAgent(exec, 501, async () => undefined)).toBe(true);
    expect(calls).toEqual(["bootout", "print", "print", "print"]);
  });
});

describe("nocal agent install on Linux", () => {
  const unitFile = (home: string) => join(home, ".config", "systemd", "user", "nocal-agent.service");

  it("writes a systemd user unit, enables it and starts it", async () => {
    const t = setup({ platform: "linux", execPath: "/usr/bin/node", scriptPath: "/usr/lib/node_modules/@nocal/cli/dist/index.js" });
    expect(await main(["agent", "install", "--json", "--no-open", "--profile", "work"], t.runtime)).toBe(0);
    const unit = readFileSync(unitFile(t.home), "utf8");
    expect(unit).toContain(
      'ExecStart="/usr/bin/node" "/usr/lib/node_modules/@nocal/cli/dist/index.js" "--profile" "work" "agent" "serve" "--service" "--no-open" "--port" "47821"',
    );
    expect(unit).toContain(`Environment="NOCAL_CONFIG_DIR=${t.config}"`);
    expect(unit).toContain('Environment="PATH=/opt/homebrew/bin:/usr/bin:/bin"');
    expect(statSync(unitFile(t.home)).mode & 0o777).toBe(0o600);
    expect(t.exec.mock.calls).toEqual([
      ["systemctl", ["--user", "show-environment"]],
      ["systemctl", ["--user", "reset-failed", "nocal-agent.service"]],
      ["systemctl", ["--user", "daemon-reload"]],
      ["systemctl", ["--user", "enable", "--now", "nocal-agent.service"]],
    ]);
    expect(JSON.parse(t.stdout.text)).toEqual({
      registered: true,
      service: "systemd",
      service_name: "nocal-agent.service",
      service_file: unitFile(t.home),
      log_file: join(t.home, ".local", "state", "nocal", "nocal-agent.log"),
      port: 47821,
      running: true,
      pair_url: expect.any(String),
      node_version_manager: null,
    });
  });

  it("clears a start limit hit before it starts the service again", async () => {
    const t = setup({ platform: "linux" });
    await main(["agent", "install", "--json", "--no-open"], t.runtime);
    t.reset();
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    const verbs = t.exec.mock.calls.map(([, args]) => args[1]);
    expect(verbs.indexOf("reset-failed")).toBeGreaterThan(-1);
    expect(verbs.indexOf("reset-failed")).toBeLessThan(verbs.indexOf("enable"));
    expect(verbs.indexOf("reset-failed")).toBeLessThan(verbs.indexOf("restart"));
  });

  it("restarts the service when it replaces the unit", async () => {
    const t = setup({ platform: "linux" });
    await main(["agent", "install", "--json", "--no-open"], t.runtime);
    t.reset();
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls.at(-1)).toEqual(["systemctl", ["--user", "restart", "nocal-agent.service"]]);
  });

  it("fails with install_failed when there is no systemd user session", async () => {
    const t = setup({ platform: "linux" }, {}, { fail: { "systemctl show-environment": { code: 1, stderr: "Failed to connect to bus: No medium found" } } });
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(1);
    const err = JSON.parse(t.stderr.text) as { error: { code: string; message: string } };
    expect(err.error.code).toBe("install_failed");
    expect(err.error.message).toContain("Run `nocal agent serve` instead");
    expect(existsSync(unitFile(t.home))).toBe(false);
  });

  it("warns when the stored Node path belongs to a version manager", async () => {
    const t = setup({ platform: "linux", execPath: "/home/me/.nvm/versions/node/v22.1.0/bin/node", scriptPath: "/home/me/.nvm/versions/node/v22.1.0/lib/node_modules/@nocal/cli/dist/index.js" });
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ node_version_manager: "nvm" });
    expect(t.stderr.text).toContain("a Node.js that nvm manages");
    expect(t.stderr.text).toContain("switching or removing that Node version can stop it from starting");
    expect(t.stderr.text).toContain("curl -fsSL https://nocal.app/install.sh | sh");
  });

  it("uninstall disables the service and removes the unit", async () => {
    const t = setup({ platform: "linux" });
    await main(["agent", "install", "--json", "--no-open"], t.runtime);
    t.reset();
    expect(await main(["agent", "uninstall", "--json"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls).toEqual([
      ["systemctl", ["--user", "disable", "--now", "nocal-agent.service"]],
      ["systemctl", ["--user", "daemon-reload"]],
    ]);
    expect(existsSync(unitFile(t.home))).toBe(false);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ was_registered: true, service: "systemd" });
  });
});

describe("nocal agent install on Windows", () => {
  function win(env: Record<string, string> = {}, start: Partial<World> = {}) {
    const t = setup({ platform: "win32", execPath: "C:\\Users\\me\\.local\\bin\\nocal.exe", scriptPath: "B:\\~BUN\\root\\nocal" }, { USERNAME: "me", USERDOMAIN: "PC", ...env }, start);
    const local = join(t.home, "AppData", "Local", "nocal");
    return { ...t, script: join(local, "nocal-agent.vbs"), xml: join(local, "nocal-agent-task.xml") };
  }
  const utf16 = (file: string) => readFileSync(file).subarray(2).toString("utf16le");

  it("writes the script and task as UTF-16, creates the task and runs it", async () => {
    const t = win();
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect([...readFileSync(t.script).subarray(0, 2)]).toEqual([0xff, 0xfe]);
    const script = utf16(t.script);
    expect(script).toContain('""C:\\Users\\me\\.local\\bin\\nocal.exe"" ""agent"" ""serve"" ""--service"" ""--no-open"" ""--port"" ""47821""');
    // Windows keeps the user's own PATH.
    expect(script).not.toContain('env("PATH")');
    expect(utf16(t.xml)).toContain("<UserId>PC\\me</UserId>");
    expect(t.exec.mock.calls).toEqual([
      ["schtasks", ["/Create", "/XML", t.xml, "/TN", "nocal agent", "/F"]],
      ["schtasks", ["/Run", "/TN", "nocal agent"]],
    ]);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ service_name: "nocal agent", service: "scheduled_task", service_file: t.script, running: true });
  });

  it("stops the old companion before it replaces the task", async () => {
    const t = win();
    await main(["agent", "install", "--json", "--no-open"], t.runtime);
    t.reset();
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls).toEqual([
      ["schtasks", ["/Query", "/TN", "nocal agent"]],
      ["schtasks", ["/End", "/TN", "nocal agent"]],
      ["netstat", ["-ano", "-p", "TCP"]],
      ["taskkill", ["/PID", "4242", "/T", "/F"]],
      ["schtasks", ["/Create", "/XML", t.xml, "/TN", "nocal agent", "/F"]],
      ["schtasks", ["/Run", "/TN", "nocal agent"]],
    ]);
  });

  it("does not stop a program that is not the companion", async () => {
    const t = win();
    await main(["agent", "install", "--json", "--no-open"], t.runtime);
    t.world.listener = "other";
    t.reset();
    expect(await main(["agent", "uninstall", "--json"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls.map((c) => c[1][0])).toEqual(["/End", "/Delete"]);
    expect(existsSync(t.script)).toBe(false);
    expect(existsSync(t.xml)).toBe(false);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ was_registered: true, service: "scheduled_task" });
  });

  it("fails with install_failed when schtasks refuses, and deletes the task", async () => {
    const t = win({}, { fail: { "schtasks /Create": { code: 1, stderr: "ERROR: Access is denied." } } });
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(1);
    const err = JSON.parse(t.stderr.text) as { error: { code: string; message: string } };
    expect(err.error.code).toBe("install_failed");
    expect(err.error.message).toBe("Could not set up the Scheduled Task: schtasks /Create failed: ERROR: Access is denied. Fix that, then run `nocal agent install` again.");
    expect(t.exec.mock.calls.at(-1)?.[1]).toEqual(["/Delete", "/TN", "nocal agent", "/F"]);
    expect(existsSync(t.script)).toBe(false);
  });

  it("gives the PowerShell install command in the version manager warning", async () => {
    const t = setup(
      { platform: "win32", execPath: "C:\\Users\\me\\AppData\\Roaming\\nvm\\v22.1.0\\node.exe", scriptPath: "C:\\Users\\me\\AppData\\Roaming\\nvm\\v22.1.0\\node_modules\\@nocal\\cli\\dist\\index.js" },
      { USERNAME: "me" },
    );
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect(t.stderr.text).toContain("In PowerShell: irm https://nocal.app/install.ps1 | iex");
    expect(t.stderr.text).not.toContain("install.sh");
  });
});

describe("nocal agent status", () => {
  it("reports registered, running and paired, on the installed port", async () => {
    const t = setup();
    await main(["agent", "install", "--json", "--no-open", "--port", "5196"], t.runtime);
    await redeemPairCode(t.config, splitPairCode(await newPairCode(t.config, 0))!.a, "https://go.nocal.app", 1);
    t.reset();
    expect(await main(["agent", "status", "--json"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toEqual({
      registered: true,
      service: "launch_agent",
      service_name: "app.nocal.agent",
      service_file: plistFile(t.home),
      log_file: join(t.home, "Library", "Logs", "nocal-agent.log"),
      running: true,
      url: "http://127.0.0.1:5196",
      port: 5196,
      version: "0.1.0",
      paired: true,
      pairings: 1,
    });
    expect(t.exec).toHaveBeenCalledWith("launchctl", ["print", "gui/501/app.nocal.agent"]);
    expect(String(t.fetch.mock.calls[0]?.[0])).toBe("http://127.0.0.1:5196/v1/status");
  });

  it("says what to run when nothing is set up", async () => {
    const t = setup();
    t.stdout.isTTY = true;
    expect(await main(["agent", "status"], t.runtime)).toBe(0);
    expect(t.stdout.text).toBe(
      "Always on: no. Run `nocal agent install` to start it at login.\nRunning: no, nothing answers on http://127.0.0.1:47821.\nPaired: no. To connect a browser: nocal agent pair\n",
    );
  });

  it("gives the log when it is registered but does not answer, and how to connect another browser", async () => {
    const t = setup({}, {}, { registered: true });
    await redeemPairCode(t.config, splitPairCode(await newPairCode(t.config, 0))!.a, "https://go.nocal.app", 1);
    t.stdout.isTTY = true;
    expect(await main(["agent", "status"], t.runtime)).toBe(0);
    expect(t.stdout.text).toContain(`Running: no, nothing answers on http://127.0.0.1:47821. Check the log: ${join(t.home, "Library", "Logs", "nocal-agent.log")}\n`);
    expect(t.stdout.text).toContain("Paired: 1 browser(s). To connect another browser: nocal agent pair\n");
  });

  it("checks systemd on Linux, and an AI agent may run it", async () => {
    const t = setup({ platform: "linux" }, { CLAUDECODE: "1" }, { listener: "ours" });
    expect(await main(["agent", "status", "--json"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls).toEqual([["systemctl", ["--user", "is-enabled", "nocal-agent.service"]]]);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ registered: false, service: "systemd", running: true, version: "0.1.0" });
  });
});
