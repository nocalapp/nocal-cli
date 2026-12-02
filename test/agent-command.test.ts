import { existsSync, mkdtempSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { buildPlist, selfCommand } from "../src/agent/launchagent.js";
import { buildScript, buildTaskXml, cmdWord, listenerPids } from "../src/agent/schtasks.js";
import { installedPort, nodeVersionManager } from "../src/agent/service.js";
import { buildUnit, execWord } from "../src/agent/systemd.js";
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
    t.fetch.mockImplementation(async () => jsonResponse(200, { companion: "nocal" }));
    expect(await main(["agent", "install", "--json", "--no-open", "--app-url", "http://localhost:5175", "--allow-origin", "https://x.nocal.app"], t.runtime)).toBe(0);
    const plist = readFileSync(join(t.home, "Library", "LaunchAgents", "app.nocal.agent.plist"), "utf8");
    expect(plist).toContain("<string>--app-url</string>\n    <string>http://localhost:5175</string>");
    expect(plist).toContain("<string>--allow-origin</string>\n    <string>https://x.nocal.app</string>");
    expect(t.opened).toEqual([]);
    expect(t.stderr.text).toContain("http://localhost:5175/#nocal-agent-pair=");
  });

  it("passes the profile on, so the companion uses its settings", async () => {
    const t = setup({}, { NOCAL_PROFILE: "work" });
    t.fetch.mockImplementation(async () => jsonResponse(200, { companion: "nocal" }));
    expect(await main(["agent", "install", "--json", "--no-open", "--api-url", "https://api.example.test"], t.runtime)).toBe(0);
    const plist = readFileSync(join(t.home, "Library", "LaunchAgents", "app.nocal.agent.plist"), "utf8");
    expect(plist).toContain("<string>--api-url</string>\n    <string>https://api.example.test</string>\n    <string>--profile</string>\n    <string>work</string>\n    <string>agent</string>");
  });

  it("leaves out --profile for the default profile", async () => {
    const t = setup();
    t.fetch.mockImplementation(async () => jsonResponse(200, { companion: "nocal" }));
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
    t.fetch.mockImplementation(async () => jsonResponse(200, { companion: "nocal" }));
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

  it("falls back to serve where nocal has no login service", async () => {
    const t = setup({ platform: "freebsd" });
    expect(await main(["agent", "install", "--json", "--no-open", "--port", "5194"], t.runtime)).toBe(0);
    expect(t.exec).not.toHaveBeenCalled();
    expect(t.stderr.text).toContain("works on macOS, Linux and Windows");
    expect(JSON.parse(t.stdout.text)).toMatchObject({ url: "http://127.0.0.1:5194", port: 5194, pair_url: null });
  });
});

describe("nocal agent uninstall", () => {
  it("unloads and removes the LaunchAgent", async () => {
    const t = setup();
    t.fetch.mockImplementation(async () => jsonResponse(200, { companion: "nocal" }));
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

describe("the systemd unit", () => {
  it("quotes every word and escapes %, $, quotes and backslashes", () => {
    expect(execWord('/a b/%h/$X/"q"\\z')).toBe('"/a b/%%h/$$X/\\"q\\"\\\\z"');
    const unit = buildUnit({ programArguments: ["/usr/bin/node", "/x/index.js", "agent", "serve"], logFile: "/home/me/.local/state/nocal/nocal-agent.log", env: { PATH: "/usr/bin:/bin" } });
    expect(unit).toContain('ExecStart="/usr/bin/node" "/x/index.js" "agent" "serve"');
    expect(unit).toContain('Environment="PATH=/usr/bin:/bin"');
    expect(unit).toContain("Restart=on-failure");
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
    expect(nodeVersionManager("/Users/me/.volta/tools/image/node/22.1.0/bin/node")).toBe("Volta");
    expect(nodeVersionManager("/Users/me/.asdf/installs/nodejs/22.1.0/bin/node")).toBe("asdf");
    expect(nodeVersionManager("C:\\Users\\me\\AppData\\Roaming\\nvm\\v22.1.0\\node.exe")).toBe("nvm");
    expect(nodeVersionManager("/opt/homebrew/bin/node")).toBeNull();
    expect(nodeVersionManager("/Users/me/.local/bin/nocal")).toBeNull();
  });
});

describe("nocal agent install on Linux", () => {
  const unitFile = (home: string) => join(home, ".config", "systemd", "user", "nocal-agent.service");

  it("writes a systemd user unit, enables it and starts it", async () => {
    const t = setup({ platform: "linux", execPath: "/usr/bin/node", scriptPath: "/usr/lib/node_modules/@nocal/cli/dist/index.js" });
    t.exec.mockImplementation(async () => ({ code: 0, stdout: "", stderr: "" }));
    expect(await main(["agent", "install", "--json", "--no-open", "--profile", "work"], t.runtime)).toBe(0);
    const unit = readFileSync(unitFile(t.home), "utf8");
    expect(unit).toContain('ExecStart="/usr/bin/node" "/usr/lib/node_modules/@nocal/cli/dist/index.js" "--profile" "work" "agent" "serve" "--no-open" "--port" "47821"');
    expect(unit).toContain(`Environment="NOCAL_CONFIG_DIR=${t.config}"`);
    expect(unit).toContain('Environment="PATH=/opt/homebrew/bin:/usr/bin:/bin"');
    expect(statSync(unitFile(t.home)).mode & 0o777).toBe(0o600);
    expect(t.exec.mock.calls).toEqual([
      ["systemctl", ["--user", "show-environment"]],
      ["systemctl", ["--user", "daemon-reload"]],
      ["systemctl", ["--user", "enable", "--now", "nocal-agent.service"]],
    ]);
    const out = JSON.parse(t.stdout.text) as Record<string, unknown>;
    expect(out).toMatchObject({ installed: true, label: "nocal-agent.service", plist: null, service: "systemd", service_file: unitFile(t.home), running: true, node_version_manager: null });
    expect(out.log).toBe(join(t.home, ".local", "state", "nocal", "nocal-agent.log"));
  });

  it("restarts the service when it replaces the unit", async () => {
    const t = setup({ platform: "linux" });
    t.exec.mockImplementation(async () => ({ code: 0, stdout: "", stderr: "" }));
    await main(["agent", "install", "--json", "--no-open"], t.runtime);
    t.exec.mockClear();
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls.at(-1)).toEqual(["systemctl", ["--user", "restart", "nocal-agent.service"]]);
  });

  it("fails with install_failed when there is no systemd user session", async () => {
    const t = setup({ platform: "linux" });
    t.exec.mockImplementation(async () => ({ code: 1, stdout: "", stderr: "Failed to connect to bus: No medium found" }));
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(1);
    const err = JSON.parse(t.stderr.text) as { error: { code: string; message: string } };
    expect(err.error.code).toBe("install_failed");
    expect(err.error.message).toContain("Run `nocal agent serve` instead");
    expect(existsSync(unitFile(t.home))).toBe(false);
  });

  it("warns when the stored Node path belongs to a version manager", async () => {
    const t = setup({ platform: "linux", execPath: "/home/me/.nvm/versions/node/v22.1.0/bin/node", scriptPath: "/home/me/.nvm/versions/node/v22.1.0/lib/node_modules/@nocal/cli/dist/index.js" });
    t.exec.mockImplementation(async () => ({ code: 0, stdout: "", stderr: "" }));
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ node_version_manager: "nvm" });
    expect(t.stderr.text).toContain("a Node.js that nvm manages");
    expect(t.stderr.text).toContain("switching or removing that Node version can stop it from starting");
    expect(t.stderr.text).toContain("install.sh");
  });

  it("uninstall disables the service and removes the unit", async () => {
    const t = setup({ platform: "linux" });
    t.exec.mockImplementation(async () => ({ code: 0, stdout: "", stderr: "" }));
    await main(["agent", "install", "--json", "--no-open"], t.runtime);
    t.exec.mockClear();
    t.stdout.chunks.length = 0;
    expect(await main(["agent", "uninstall", "--json"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls).toEqual([
      ["systemctl", ["--user", "disable", "--now", "nocal-agent.service"]],
      ["systemctl", ["--user", "daemon-reload"]],
    ]);
    expect(existsSync(unitFile(t.home))).toBe(false);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ uninstalled: true, plist: null, service: "systemd" });
  });
});

describe("nocal agent install on Windows", () => {
  function win(env: Record<string, string> = {}) {
    const t = setup({ platform: "win32", execPath: "C:\\Users\\me\\.local\\bin\\nocal.exe", scriptPath: "B:\\~BUN\\root\\nocal" }, { USERNAME: "me", USERDOMAIN: "PC", ...env });
    const local = join(t.home, "AppData", "Local", "nocal");
    return { ...t, script: join(local, "nocal-agent.vbs"), xml: join(local, "nocal-agent-task.xml") };
  }
  const utf16 = (file: string) => readFileSync(file).subarray(2).toString("utf16le");

  it("writes the script and task as UTF-16, creates the task and runs it", async () => {
    const t = win();
    t.exec.mockImplementation(async () => ({ code: 0, stdout: "", stderr: "" }));
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect([...readFileSync(t.script).subarray(0, 2)]).toEqual([0xff, 0xfe]);
    const script = utf16(t.script);
    expect(script).toContain('""C:\\Users\\me\\.local\\bin\\nocal.exe"" ""agent"" ""serve"" ""--no-open"" ""--port"" ""47821""');
    // Windows keeps the user's own PATH.
    expect(script).not.toContain('env("PATH")');
    expect(utf16(t.xml)).toContain("<UserId>PC\\me</UserId>");
    expect(t.exec.mock.calls).toEqual([
      ["schtasks", ["/Create", "/XML", t.xml, "/TN", "nocal agent", "/F"]],
      ["schtasks", ["/Run", "/TN", "nocal agent"]],
    ]);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ label: "nocal agent", plist: null, service: "scheduled_task", service_file: t.script, running: true });
  });

  it("stops the old companion before it replaces the task", async () => {
    const t = win();
    t.exec.mockImplementation(async (command: string) => ({
      code: 0,
      stdout: command === "netstat" ? "  TCP    127.0.0.1:47821        0.0.0.0:0              LISTENING       4242\r\n" : "",
      stderr: "",
    }));
    await main(["agent", "install", "--json", "--no-open"], t.runtime);
    t.exec.mockClear();
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls.slice(0, 3)).toEqual([
      ["schtasks", ["/End", "/TN", "nocal agent"]],
      ["netstat", ["-ano", "-p", "TCP"]],
      ["taskkill", ["/PID", "4242", "/T", "/F"]],
    ]);
  });

  it("does not stop a program that is not the companion", async () => {
    const t = win();
    t.exec.mockImplementation(async () => ({ code: 0, stdout: "  TCP    127.0.0.1:47821        0.0.0.0:0              LISTENING       4242\r\n", stderr: "" }));
    await main(["agent", "install", "--json", "--no-open"], t.runtime);
    t.fetch.mockImplementation(async () => jsonResponse(200, { other: true }));
    t.exec.mockClear();
    t.stdout.chunks.length = 0;
    expect(await main(["agent", "uninstall", "--json"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls.map((c) => c[0])).toEqual(["schtasks", "schtasks"]);
    expect(existsSync(t.script)).toBe(false);
    expect(existsSync(t.xml)).toBe(false);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ uninstalled: true, service: "scheduled_task" });
  });

  it("fails with install_failed when schtasks refuses", async () => {
    const t = win();
    t.exec.mockImplementation(async (_c: string, args: readonly string[]) => ({ code: args[0] === "/Create" ? 1 : 0, stdout: "", stderr: "ERROR: Access is denied." }));
    expect(await main(["agent", "install", "--json", "--no-open"], t.runtime)).toBe(1);
    expect(JSON.parse(t.stderr.text)).toMatchObject({ error: { code: "install_failed" } });
    expect(JSON.parse(t.stderr.text).error.message).toContain("Access is denied");
  });
});

describe("nocal agent status", () => {
  it("reports registered, running and paired, on the installed port", async () => {
    const t = setup();
    t.fetch.mockImplementation(async () => jsonResponse(200, { companion: "nocal", version: "0.1.0" }));
    await main(["agent", "install", "--json", "--no-open", "--port", "5196"], t.runtime);
    await redeemPairCode(t.config, await newPairCode(t.config, 0), "https://go.nocal.app", 1);
    t.exec.mockImplementation(async () => ({ code: 0, stdout: "", stderr: "" }));
    t.fetch.mockClear();
    t.stdout.chunks.length = 0;
    expect(await main(["agent", "status", "--json"], t.runtime)).toBe(0);
    expect(JSON.parse(t.stdout.text)).toEqual({
      registered: true,
      service: "launchagent",
      service_file: join(t.home, "Library", "LaunchAgents", "app.nocal.agent.plist"),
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
    t.exec.mockImplementation(async () => ({ code: 113, stdout: "", stderr: "" }));
    t.fetch.mockImplementation(async () => {
      throw new TypeError("fetch failed");
    });
    t.stdout.isTTY = true;
    expect(await main(["agent", "status"], t.runtime)).toBe(0);
    expect(t.stdout.text).toBe(
      "Always on: no. Run `nocal agent install` to start it at login.\nRunning: no, nothing answers on http://127.0.0.1:47821.\nPaired: no. Run `nocal agent pair` to pair the web app.\n",
    );
  });

  it("checks systemd on Linux, and an AI agent may run it", async () => {
    const t = setup({ platform: "linux" }, { CLAUDECODE: "1" });
    t.exec.mockImplementation(async () => ({ code: 1, stdout: "", stderr: "" }));
    t.fetch.mockImplementation(async () => jsonResponse(200, { companion: "nocal" }));
    expect(await main(["agent", "status", "--json"], t.runtime)).toBe(0);
    expect(t.exec.mock.calls).toEqual([["systemctl", ["--user", "is-enabled", "nocal-agent.service"]]]);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ registered: false, service: "systemd", running: true, version: null });
  });
});
