import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable } from "node:stream";
import { afterEach, describe, expect, it, vi } from "vitest";
import { main } from "../src/cli.js";
import { completionCommand } from "../src/commands/completion.js";
import type { LoginOutput } from "../src/commands/login.js";
import { SKILL_RECORD, TRY_IT, browserLikely, completionPlan, makeSetupCommand, shellPath } from "../src/commands/setup.js";
import type { Host } from "../src/context.js";
import { SKILL_FILES } from "../src/skill-files.js";
import { VERSION } from "../src/version.js";
import type { HarnessId } from "../src/agent/types.js";
import { companionWorld, type World } from "./companion-world.js";
import { API, fakeRuntime } from "./helpers.js";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const SIGNED_IN: LoginOutput = {
  logged_in: true,
  api_url: API,
  user: { id: 1, email: "ada@example.com", login_email: "ada@example.com", first_name: "Ada", last_name: "L", calendar_accounts: [] } as never,
};

/** A fake person at a terminal: these answers, one per line. */
function setup(
  options: {
    answers?: string[];
    tty?: boolean;
    env?: Record<string, string>;
    claude?: boolean;
    platform?: NodeJS.Platform;
    host?: Partial<Host>;
    /** The coding-agent CLIs setup finds on PATH. Default: none. */
    harnesses?: HarnessId[];
    /** True when the companion's LaunchAgent is loaded and answering already. */
    registered?: boolean;
    /** The port in that LaunchAgent. Default: 47821. */
    registeredPort?: number;
    /** The rest of the fake service manager and port. */
    world?: Partial<World>;
  } = {},
) {
  const home = mkdtempSync(join(tmpdir(), "nocal-setup-"));
  dirs.push(home);
  if (options.claude !== false) mkdirSync(join(home, ".claude"));
  const host: Host = {
    execPath: "/x/nocal",
    scriptPath: "/$bunfs/root/nocal",
    argv0: "nocal",
    platform: options.platform ?? "darwin",
    arch: "arm64",
    home,
    run: async () => ({ code: 0, stdout: "" }),
    ...options.host,
  };
  const tty = options.tty ?? true;
  const stdin = Object.assign(Readable.from((options.answers ?? []).map((a) => `${a}\n`)), { isTTY: tty });
  const config = join(home, ".config", "nocal");
  if (options.registered) {
    mkdirSync(join(home, "Library", "LaunchAgents"), { recursive: true });
    writeFileSync(
      join(home, "Library", "LaunchAgents", "app.nocal.agent.plist"),
      `<string>agent</string>\n<string>serve</string>\n<string>--service</string>\n<string>--port</string>\n<string>${options.registeredPort ?? 47821}</string>\n`,
    );
  }
  const { world, exec, fetch } = companionWorld(config, 1_000_000, { registered: options.registered ?? false, listener: options.registered ? "ours" : "none", ...options.world });
  const opened: string[] = [];
  const t = fakeRuntime({
    tty,
    stdin,
    host,
    env: { SHELL: "/bin/zsh", NO_COLOR: "1", NOCAL_CONFIG_DIR: config, ...options.env },
    agent: { uid: 501, exec, untilStopped: async () => undefined, answerWaitMs: 300 },
    fetch: fetch as unknown as typeof globalThis.fetch,
    openBrowser: async (url) => {
      opened.push(url);
      return true;
    },
  });
  const harnesses = vi.fn(async () => options.harnesses ?? []);
  const login = vi.fn(async () => {
    await t.store.set(API, { access_token: "tok", token_type: "Bearer", user: { id: 1, login_email: "ada@example.com" } });
    return SIGNED_IN;
  });
  const modules = [makeSetupCommand({ login, harnesses }), completionCommand];
  return { ...t, home, world, login, exec, opened, harnesses, run: (argv: string[]) => main(argv, t.runtime, { modules }) };
}

describe("nocal setup at a terminal", () => {
  it("asks up to four questions (the rc line counts), saves each answer, and ends with Try it", async () => {
    const t = setup({ answers: ["y", "y", "y", "y"] });
    expect(await t.run(["setup"])).toBe(0);
    const text = t.stdout.text;
    expect(text).toContain("■ Set up nocal\nUp to four questions. Each one says what Enter does.");
    expect(text).toContain("Sign in\nOpens nocal in your browser. Press Enter to sign in, or type n to skip.\n› ✓ Signed in as ada@example.com.");
    expect(text).toContain("✓ Wrote ~/.zfunc/_nocal.");
    expect(text).toContain('Add this line to ~/.zshrc?\n  $ fpath+=("$HOME/.zfunc"); autoload -Uz compinit && compinit');
    expect(text).toContain("✓ Added it to ~/.zshrc.");
    expect(text).toContain("✓ Installed the nocal skill in ~/.claude/skills/nocal.");
    expect(text).toContain("Skills for Codex and Gemini CLI come later.");
    expect(text.trimEnd().endsWith(`Try it\n${TRY_IT.map((c) => `  $ ${c}`).join("\n")}`)).toBe(true);
    expect(t.login).toHaveBeenCalledTimes(1);
    expect(readFileSync(join(t.home, ".zfunc", "_nocal"), "utf8")).toMatch(/^#compdef nocal/);
    expect(readFileSync(join(t.home, ".zshrc"), "utf8")).toBe('\n# nocal tab completion\nfpath+=("$HOME/.zfunc"); autoload -Uz compinit && compinit\n');
    for (const [name, body] of Object.entries(SKILL_FILES)) {
      expect(readFileSync(join(t.home, ".claude", "skills", "nocal", name), "utf8")).toBe(body);
    }
  });

  it("Enter signs in and skips the other questions", async () => {
    const t = setup({ answers: ["", "", ""] });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.login).toHaveBeenCalledTimes(1);
    expect(existsSync(join(t.home, ".zfunc"))).toBe(false);
    expect(existsSync(join(t.home, ".claude", "skills"))).toBe(false);
    expect(t.stdout.text).toContain("Try it");
  });

  it("n skips signing in and says how to sign in later", async () => {
    const t = setup({ answers: ["n", "", ""] });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.login).not.toHaveBeenCalled();
    expect(t.stdout.text).toContain("Sign in later with: nocal login");
  });

  it("asks again after an answer that is not y, n or Enter", async () => {
    const t = setup({ answers: ["maybe", "y", "", ""] });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toContain("› Press Enter for yes, or type n to skip.\n› ✓ Signed in");
  });

  it("stops asking at the end of input (Ctrl-D) and keeps what was saved", async () => {
    const t = setup({ answers: ["", "y"] });
    expect(await t.run(["setup"])).toBe(0);
    expect(existsSync(join(t.home, ".zfunc", "_nocal"))).toBe(true);
    expect(existsSync(join(t.home, ".zshrc"))).toBe(false);
    expect(t.stdout.text).toContain("Try it");
  });

  it("says you are signed in already, and skips what is up to date", async () => {
    const t = setup({ answers: [] });
    await t.store.set(API, { access_token: "tok", token_type: "Bearer", user: { id: 1, login_email: "ada@example.com" } });
    // First run writes the completion and the skill.
    expect(await t.run(["setup", "--yes"])).toBe(0);
    writeFileSync(join(t.home, ".zshrc"), "export X=1\nfpath+=(~/.zfunc)\n");
    t.stdout.chunks.length = 0;
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toContain("Nothing to ask: you are set up.");
    expect(t.stdout.text).toContain("✓ You are signed in as ada@example.com.");
    expect(t.stdout.text).toContain("✓ Tab completion for zsh is up to date.");
    expect(t.stdout.text).toContain("✓ The nocal skill for Claude Code is up to date.");
    expect(t.login).not.toHaveBeenCalled();
  });

  it("with no browser (SSH), says how to sign in with a token", async () => {
    const t = setup({ answers: ["", ""], env: { SSH_CONNECTION: "1 2 3 4" } });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toContain("Up to three questions.");
    expect(t.stdout.text).toContain("! No browser here, so sign in with a token:\n  $ nocal login --with-token < token.txt");
    expect(t.login).not.toHaveBeenCalled();
  });

  it("gives the exact count when the rc line is asked whatever the answer", async () => {
    const t = setup({ answers: ["", "", ""], env: { SSH_CONNECTION: "1 2 3 4" } });
    mkdirSync(join(t.home, ".zfunc"), { recursive: true });
    writeFileSync(join(t.home, ".zfunc", "_nocal"), "#compdef nocal\n# old\n");
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toContain("Three questions.");
    expect(t.stdout.text).not.toContain("Up to");
    expect(t.stdout.text).toContain("Add this line to ~/.zshrc?");
  });

  it("a failed sign-in does not end the setup", async () => {
    const t = setup({ answers: ["y", "", ""] });
    t.login.mockRejectedValueOnce(new Error("The login timed out."));
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toContain("✗ The login timed out.\n  Sign in later with: nocal login");
    expect(t.stdout.text).toContain("Tab completion");
  });

  it("leaves a linked skill folder alone", async () => {
    const t = setup({ answers: ["", ""] });
    const elsewhere = join(t.home, "repo-skill");
    mkdirSync(elsewhere);
    mkdirSync(join(t.home, ".claude", "skills"));
    symlinkSync(elsewhere, join(t.home, ".claude", "skills", "nocal"));
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toMatch(/~\/\.claude\/skills\/nocal is a link to .*repo-skill\. Left it as it is\./);
    expect(existsSync(join(elsewhere, "SKILL.md"))).toBe(false);
  });

  it("warns that a new skill replaces your edits, and keeps them without a y", async () => {
    const t = setup({ answers: [] });
    await t.store.set(API, { access_token: "tok", token_type: "Bearer", user: { id: 1, login_email: "ada@example.com" } });
    expect(await t.run(["setup", "--yes", "--no-completions"])).toBe(0);
    const skill = join(t.home, ".claude", "skills", "nocal", "SKILL.md");
    writeFileSync(skill, "my own notes\n");
    t.stdout.chunks.length = 0;
    // No answer (end of input): nothing is replaced.
    expect(await t.run(["setup", "--no-completions"])).toBe(0);
    expect(t.stdout.text).toContain("One question.");
    expect(t.stdout.text).toContain("has your own edits. A new nocal skill is ready, and your edits will be replaced. Type y to replace it.");
    expect(readFileSync(skill, "utf8")).toBe("my own notes\n");
  });

  it("--no-completions and --no-skill skip those steps", async () => {
    const t = setup({ answers: [""] });
    expect(await t.run(["setup", "--no-completions", "--no-skill"])).toBe(0);
    expect(t.stdout.text).toContain("One question.");
    expect(t.stdout.text).not.toContain("Tab completion");
    expect(t.stdout.text).not.toContain("Claude Code skill");
  });

  it("uses colours and marks only when the terminal allows them", async () => {
    const t = setup({ answers: ["", "", ""], env: { NO_COLOR: "" } });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toContain("\x1b[1m■\x1b[0m \x1b[1mSet up nocal\x1b[0m");
    expect(t.stdout.text).toContain("\x1b[36m›\x1b[0m");
    const dumb = setup({ answers: ["", "", ""], env: { NO_COLOR: "", TERM: "dumb" } });
    expect(await dumb.run(["setup"])).toBe(0);
    expect(dumb.stdout.text).not.toContain("\x1b[");
    expect(dumb.stdout.text).toContain("› ");
  });
});

describe("nocal setup without a terminal", () => {
  it("prints the commands to run, as text and as JSON", async () => {
    const t = setup({ tty: false });
    expect(await t.run(["setup"])).toBe(0);
    expect(JSON.parse(t.stdout.text)).toEqual({
      asked: false,
      run: ["nocal login", "nocal setup --yes"],
      signed_in: false,
      completions: null,
      skill: null,
      installed: false,
      agent_companion: false,
    });
    const text = setup({ tty: false });
    text.stdout.isTTY = true;
    expect(await text.run(["setup"])).toBe(0);
    expect(text.stdout.text).toContain("Setup asks questions, so it needs a terminal. Here, run these:\n  nocal login");
    expect(text.login).not.toHaveBeenCalled();
  });

  it("does not ask with --json, in CI or in an agent's run", async () => {
    for (const [argv, env] of [
      [["setup", "--json"], {}],
      [["setup"], { CI: "1" }],
      [["setup"], { CLAUDECODE: "1" }],
    ] as Array<[string[], Record<string, string>]>) {
      const t = setup({ answers: ["y", "y", "y"], env });
      expect(await t.run(argv)).toBe(0);
      expect(t.stdout.text).not.toContain("Set up nocal");
      expect(t.login).not.toHaveBeenCalled();
    }
  });

  it("names the token login when there is no browser", async () => {
    const t = setup({ tty: false, platform: "linux" });
    expect(await t.run(["setup", "--json"])).toBe(0);
    expect(JSON.parse(t.stdout.text).run).toEqual(["nocal login --with-token < token.txt", "nocal setup --yes"]);
  });

  it("--yes does every step without asking, and never edits an rc file", async () => {
    const t = setup({ tty: false });
    expect(await t.run(["setup", "--yes"])).toBe(0);
    const out = JSON.parse(t.stdout.text);
    expect(out).toEqual({
      asked: false,
      run: [],
      signed_in: true,
      completions: join(t.home, ".zfunc", "_nocal"),
      skill: join(t.home, ".claude", "skills", "nocal"),
      installed: false,
      agent_companion: false,
    });
    expect(t.login).toHaveBeenCalledTimes(1);
    expect(existsSync(join(t.home, ".zshrc"))).toBe(false);
    expect(t.stderr.text).toContain('add this line to ~/.zshrc: fpath+=("$HOME/.zfunc")');
  });

  it("refuses --yes for an AI agent, and names the variable", async () => {
    const t = setup({ tty: false, env: { NOCAL_AGENT: "1" } });
    expect(await t.run(["setup", "--yes"])).toBe(2);
    const error = JSON.parse(t.stderr.text).error;
    expect(error.code).toBe("agent_not_allowed");
    expect(error.message).toContain("(NOCAL_AGENT is set)");
    expect(existsSync(join(t.home, ".zfunc"))).toBe(false);
  });

  it("NOCAL_AGENT=0 wins over the other agent variables", async () => {
    const t = setup({ tty: false, env: { NOCAL_AGENT: "0", CLAUDECODE: "1" } });
    expect(await t.run(["setup", "--yes", "--no-completions", "--no-skill"])).toBe(0);
  });

  it("--yes in CI does not sign in, and says so", async () => {
    const t = setup({ tty: false, env: { CI: "true" } });
    expect(await t.run(["setup", "--yes"])).toBe(0);
    expect(t.login).not.toHaveBeenCalled();
    expect(JSON.parse(t.stdout.text).signed_in).toBe(false);
    expect(t.stderr.text).toContain("CI is set, so setup did not sign in.");
  });

  it("--yes records a hash per file, and leaves a skill you edited", async () => {
    const t = setup({ tty: false });
    const dir = join(t.home, ".claude", "skills", "nocal");
    expect(await t.run(["setup", "--yes", "--no-completions"])).toBe(0);
    const record = JSON.parse(readFileSync(join(dir, SKILL_RECORD), "utf8"));
    expect(Object.keys(record.files).sort()).toEqual(Object.keys(SKILL_FILES).sort());

    // An edited skill: the files no longer match the record.
    writeFileSync(join(dir, "SKILL.md"), "my own notes\n");
    t.stdout.chunks.length = 0;
    t.stderr.chunks.length = 0;
    expect(await t.run(["setup", "--yes", "--no-completions"])).toBe(0);
    expect(JSON.parse(t.stdout.text).skill).toBeNull();
    expect(t.stderr.text).toContain("~/.claude/skills/nocal has your own edits. Left it as it is.");
    expect(readFileSync(join(dir, "SKILL.md"), "utf8")).toBe("my own notes\n");
  });

  it("--yes updates a skill whose recorded files all match, per file or with the single hash", async () => {
    const { createHash } = await import("node:crypto");
    const sha = (text: string) => createHash("sha256").update(text).digest("hex");
    // An unedited skill from an older setup, with a file this nocal no longer
    // ships: every recorded file matches its hash, so it is safe to update.
    const older = setup({ tty: false });
    const olderDir = join(older.home, ".claude", "skills", "nocal");
    mkdirSync(olderDir, { recursive: true });
    writeFileSync(join(olderDir, "SKILL.md"), "old skill\n");
    writeFileSync(join(olderDir, "retired.md"), "a file from an older skill\n");
    writeFileSync(
      join(olderDir, SKILL_RECORD),
      JSON.stringify({ files: { "SKILL.md": sha("old skill\n"), "retired.md": sha("a file from an older skill\n") } }),
    );
    expect(await older.run(["setup", "--yes", "--no-completions"])).toBe(0);
    expect(JSON.parse(older.stdout.text).skill).toBe(olderDir);
    expect(readFileSync(join(olderDir, "SKILL.md"), "utf8")).toBe(SKILL_FILES["SKILL.md"]);

    // The single-hash record reads too.
    const single = setup({ tty: false });
    const singleDir = join(single.home, ".claude", "skills", "nocal");
    mkdirSync(singleDir, { recursive: true });
    for (const name of Object.keys(SKILL_FILES)) writeFileSync(join(singleDir, name), name === "SKILL.md" ? "old skill\n" : (SKILL_FILES[name] ?? ""));
    const joined = createHash("sha256");
    for (const name of Object.keys(SKILL_FILES).sort()) joined.update(`${name}\0${readFileSync(join(singleDir, name), "utf8")}\0`);
    writeFileSync(join(singleDir, SKILL_RECORD), JSON.stringify({ sha256: joined.digest("hex") }));
    expect(await single.run(["setup", "--yes", "--no-completions"])).toBe(0);
    expect(JSON.parse(single.stdout.text).skill).toBe(singleDir);
  });
});

describe("nocal setup from npx", () => {
  const NPX = "/Users/ada/.npm/_npx/0a1b2c3d4e5f6a7b/node_modules/@nocal/cli/dist/index.js";
  const INSTALL = `npm install -g @nocal/cli@${VERSION}`;

  /**
   * A setup run from npx. PATH always holds npx's own node_modules/.bin with
   * a `nocal` in it, as under real npx. `globalOnPath` says whether npm's
   * global bin folder (/opt/npm-global/bin) is on PATH too.
   */
  function npx(
    options: { answers?: string[]; tty?: boolean; installCode?: number; globalOnPath?: boolean; env?: Record<string, string>; platform?: NodeJS.Platform; prefix?: string; path?: string } = {},
  ) {
    const npxBin = mkdtempSync(join(tmpdir(), "nocal-npx-bin-"));
    dirs.push(npxBin);
    writeFileSync(join(npxBin, "nocal"), "#!/bin/sh\n");
    const calls: Array<{ file: string; args: string[]; inherit?: boolean }> = [];
    const run: Host["run"] = async (file, args, opts) => {
      calls.push({ file, args, inherit: opts?.inherit });
      if (args[0] === "install") return { code: options.installCode ?? 0, stdout: "" };
      if (args[0] === "prefix") return { code: 0, stdout: `${options.prefix ?? "/opt/npm-global"}\n` };
      return { code: 0, stdout: "" };
    };
    const path = options.path ?? [npxBin, ...(options.globalOnPath === false ? [] : ["/opt/npm-global/bin"])].join(":");
    const t = setup({
      answers: options.answers,
      tty: options.tty,
      platform: options.platform,
      env: { PATH: path, ...options.env },
      host: { execPath: "/usr/local/bin/node", scriptPath: NPX, run },
    });
    return { ...t, calls };
  }

  it("asks to install first; Enter installs this version, then the rest of setup runs", async () => {
    const t = npx({ answers: ["", "", "y", "", "y"] });
    expect(await t.run(["setup"])).toBe(0);
    const text = t.stdout.text;
    expect(text).toContain("Up to five questions.");
    expect(text).toContain(`Install nocal so you can run it by name?\nRuns ${INSTALL}. Press Enter to install, or type n to skip.`);
    expect(text).toContain(`✓ Installed nocal ${VERSION}.`);
    expect(t.calls[0]).toEqual({ file: "npm", args: ["install", "-g", `@nocal/cli@${VERSION}`], inherit: true });
    expect(t.calls[1]?.args).toEqual(["prefix", "-g"]);
    expect(text).toContain("✓ Wrote ~/.zfunc/_nocal.");
    expect(text).toContain("✓ Installed the nocal skill in ~/.claude/skills/nocal.");
    expect(text).toContain("  $ nocal tasks list");
    expect(text).not.toContain("not on your PATH");
  });

  it("says plainly when npm's bin folder is not on PATH, even with npx's .bin/nocal on PATH", async () => {
    const t = npx({ answers: ["", "", "", "", ""], globalOnPath: false });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toContain("! npm installed nocal in /opt/npm-global/bin, but that folder is not on your PATH, so `nocal` won't run by name.");
    expect(t.stdout.text).toContain('  $ export PATH="/opt/npm-global/bin:$PATH"');
    expect(t.calls.map((c) => c.args[0])).toEqual(["install", "prefix"]);
  });

  it("on Windows, shows the PowerShell user-Path line and the Settings steps, never setx", async () => {
    const t = npx({ answers: ["", ""], platform: "win32", prefix: "C:\\Users\\ada\\AppData\\Roaming\\npm", path: "C:\\Windows;C:\\npx\\.bin" });
    expect(await t.run(["setup"])).toBe(0);
    const text = t.stdout.text;
    expect(text).toContain("but that folder is not on your Path");
    expect(text).toContain(
      "  $ [Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path','User') + ';C:\\Users\\ada\\AppData\\Roaming\\npm', 'User')",
    );
    expect(text).toContain('Edit environment variables for your account');
    expect(text).not.toContain("setx");
  });

  it("n skips the install, prints the command, and skips completion and the skill", async () => {
    const t = npx({ answers: ["n", ""] });
    expect(await t.run(["setup"])).toBe(0);
    const text = t.stdout.text;
    expect(t.calls).toEqual([]);
    expect(text).toContain(`Install it later with:\n  $ ${INSTALL}`);
    expect(text).toContain("Skipping tab completion and the Claude Code skill: they need nocal installed.");
    expect(text).not.toContain("Tab completion\n");
    expect(text).not.toContain("Claude Code skill\n");
    expect(text).toContain("  $ npx @nocal/cli tasks list");
    expect(existsSync(join(t.home, ".zfunc"))).toBe(false);
  });

  it("a failed install (EACCES) prints the command and skips completion and the skill", async () => {
    const t = npx({ answers: ["", ""], installCode: 243 });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toContain("✗ Did not install nocal. npm stopped with exit 243. If it said EACCES");
    expect(t.stdout.text).toContain(`  $ ${INSTALL}`);
    expect(existsSync(join(t.home, ".claude", "skills", "nocal"))).toBe(false);
  });

  it("--yes installs too, without npm's output on stdout", async () => {
    const t = npx({ tty: false });
    expect(await t.run(["setup", "--yes"])).toBe(0);
    const out = JSON.parse(t.stdout.text);
    expect(out).toMatchObject({ installed: true, completions: join(t.home, ".zfunc", "_nocal"), skill: join(t.home, ".claude", "skills", "nocal") });
    expect(t.calls[0]).toEqual({ file: "npm", args: ["install", "-g", `@nocal/cli@${VERSION}`], inherit: false });
  });

  it("--yes with a failed install skips completion and the skill, and says why", async () => {
    const t = npx({ tty: false, installCode: 1 });
    expect(await t.run(["setup", "--yes"])).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ installed: false, completions: null, skill: null });
    expect(t.stderr.text).toContain(`Install it with: ${INSTALL}`);
    expect(existsSync(join(t.home, ".zfunc"))).toBe(false);
  });

  it("without a terminal, lists the npm install first in run", async () => {
    const t = npx({ tty: false });
    expect(await t.run(["setup", "--json"])).toBe(0);
    expect(JSON.parse(t.stdout.text).run).toEqual([INSTALL, "nocal login", "nocal setup --yes"]);
    expect(t.calls).toEqual([]);
  });
});

describe("nocal setup and the agent companion", () => {
  const PLIST = (home: string) => join(home, "Library", "LaunchAgents", "app.nocal.agent.plist");
  const bootstrapped = (t: { exec: { mock: { calls: unknown[][] } } }) =>
    t.exec.mock.calls.some((c) => c[0] === "launchctl" && (c[1] as string[])[0] === "bootstrap");

  it("asks after the skill when a CLI is installed; Enter sets it up and does not open the browser", async () => {
    const t = setup({ answers: ["", "", "", ""], harnesses: ["claude_code", "codex"] });
    expect(await t.run(["setup"])).toBe(0);
    const text = t.stdout.text;
    // Sign in, tab completion, its rc line, the skill, then the companion.
    expect(text).toContain("Up to five questions.");
    expect(text).toContain("Let the nocal web app use Claude Code and Codex on this computer?\nStarts the nocal agent companion at login");
    expect(text.indexOf("Claude Code skill")).toBeLessThan(text.indexOf("Let the nocal web app"));
    expect(text).toContain("✓ The nocal agent companion is on. It starts at login.");
    expect(text).toContain("To use it from nocal in a browser, run: nocal agent pair");
    expect(readFileSync(PLIST(t.home), "utf8")).toContain("<string>/x/nocal</string>\n    <string>agent</string>\n    <string>serve</string>");
    expect(bootstrapped(t)).toBe(true);
    expect(t.opened).toEqual([]);
  });

  it("n skips it and shows the command", async () => {
    const t = setup({ answers: ["", "", "", "n"], harnesses: ["gemini_cli"] });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toContain("Let the nocal web app use Gemini CLI on this computer?");
    expect(t.stdout.text).toContain("Set it up later with: nocal agent install");
    expect(bootstrapped(t)).toBe(false);
    expect(existsSync(PLIST(t.home))).toBe(false);
  });

  it("does not ask when no CLI is installed", async () => {
    const t = setup({ answers: ["", "", ""] });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).not.toContain("Let the nocal web app");
    expect(t.exec).not.toHaveBeenCalled();
  });

  it("does not ask when the companion is on already: it checks it", async () => {
    const t = setup({ answers: ["", "", ""], harnesses: ["claude_code"], registered: true });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toContain("Up to four questions.");
    expect(t.stdout.text).not.toContain("Let the nocal web app");
    expect(t.stdout.text).toContain("✓ The nocal agent companion is on. It starts at login.");
    expect(t.stdout.text).toContain("To use it from nocal in a browser, run: nocal agent pair");
    // It answered, so it was kept as it is.
    expect(bootstrapped(t)).toBe(false);
    expect(t.opened).toEqual([]);
  });

  it("keeps the port of a companion installed with --port", async () => {
    for (const listener of ["ours", "none"] as const) {
      const t = setup({ answers: ["", "", ""], harnesses: ["claude_code"], registered: true, registeredPort: 5199, world: { listener } });
      expect(await t.run(["setup"])).toBe(0);
      expect(t.opened).toEqual([]);
      for (const [url] of (t.runtime.fetch as unknown as { mock: { calls: unknown[][] } }).mock.calls) expect(String(url)).toMatch(/^http:\/\/127\.0\.0\.1:5199\//);
      if (listener === "none") expect(readFileSync(join(t.home, "Library", "LaunchAgents", "app.nocal.agent.plist"), "utf8")).toContain("<string>--port</string>\n    <string>5199</string>");
    }
  });

  it("starts the companion again when it is registered but does not answer", async () => {
    const t = setup({ answers: ["", "", ""], harnesses: ["claude_code"], registered: true, world: { listener: "none" } });
    expect(await t.run(["setup"])).toBe(0);
    expect(bootstrapped(t)).toBe(true);
    expect(t.stdout.text).toContain("✓ The nocal agent companion is on. It starts at login.");
    expect(t.opened).toEqual([]);
  });

  it("does not claim it is on when it does not answer, and gives the log", async () => {
    const t = setup({ answers: ["", "", "", ""], harnesses: ["claude_code"], world: { starts: false } });
    expect(await t.run(["setup"])).toBe(0);
    const text = t.stdout.text;
    expect(text).not.toContain("The nocal agent companion is on");
    expect(text).toContain(`The companion did not answer on port 47821 yet. Check its log: ${join(t.home, "Library", "Logs", "nocal-agent.log")}.`);
    expect(t.opened).toEqual([]);
  });

  it("does not open the pair link when another program holds the port", async () => {
    const t = setup({ answers: ["", "", "", ""], harnesses: ["claude_code"], world: { listener: "other" } });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).toContain("Did not set up the agent companion: Another program is using port 47821");
    expect(bootstrapped(t)).toBe(false);
    expect(t.opened).toEqual([]);
  });

  it("--no-agent skips it", async () => {
    const t = setup({ answers: ["", "", ""], harnesses: ["claude_code"] });
    expect(await t.run(["setup", "--no-agent"])).toBe(0);
    expect(t.stdout.text).not.toContain("Let the nocal web app");
    expect(t.harnesses).not.toHaveBeenCalled();
  });

  it("does not ask from npx", async () => {
    const t = setup({
      answers: ["n", "", "", ""],
      harnesses: ["claude_code"],
      host: { execPath: "/usr/local/bin/node", scriptPath: "/Users/ada/.npm/_npx/0a1b/node_modules/@nocal/cli/dist/index.js" },
    });
    expect(await t.run(["setup"])).toBe(0);
    expect(t.stdout.text).not.toContain("Let the nocal web app");
    expect(t.exec).not.toHaveBeenCalled();
  });

  it("--agent asks right after sign-in, even with no CLI installed, and says how to get one", async () => {
    const t = setup({ answers: ["y", "", "", ""] });
    expect(await t.run(["setup", "--agent"])).toBe(0);
    const text = t.stdout.text;
    expect(text).toContain("Let the nocal web app use Claude Code, Codex or Gemini CLI on this computer?");
    expect(text.indexOf("Signed in as")).toBeLessThan(text.indexOf("Let the nocal web app"));
    expect(text.indexOf("Let the nocal web app")).toBeLessThan(text.indexOf("Tab completion"));
    expect(text).toContain("Install Claude Code (https://claude.com/claude-code), then press Check again in nocal.");
    expect(bootstrapped(t)).toBe(true);
  });

  it("without a terminal, lists nocal agent install in run", async () => {
    const t = setup({ tty: false, harnesses: ["claude_code"] });
    expect(await t.run(["setup"])).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ run: ["nocal login", "nocal setup --yes", "nocal agent install"], agent_companion: false });
    expect(bootstrapped(t)).toBe(false);
  });

  it("an AI agent's run does not list it", async () => {
    const t = setup({ tty: false, harnesses: ["claude_code"], env: { CLAUDECODE: "1" } });
    expect(await t.run(["setup"])).toBe(0);
    expect((JSON.parse(t.stdout.text) as { run: string[] }).run).not.toContain("nocal agent install");
    expect(t.harnesses).not.toHaveBeenCalled();
  });

  it("--yes does not set it up: it prints the command", async () => {
    const t = setup({ tty: false, harnesses: ["claude_code"] });
    t.store.set(API, { access_token: "tok", token_type: "Bearer" });
    expect(await t.run(["setup", "--yes"])).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ agent_companion: false });
    expect(t.stderr.text).toContain("To let the nocal web app use Claude Code on this computer, run: nocal agent install");
    expect(bootstrapped(t)).toBe(false);
  });

  it("--yes --agent checks a companion that is on already", async () => {
    const t = setup({ tty: false, harnesses: ["claude_code"], registered: true });
    t.store.set(API, { access_token: "tok", token_type: "Bearer" });
    expect(await t.run(["setup", "--yes", "--agent"])).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ agent_companion: true });
    expect(bootstrapped(t)).toBe(false);
    expect(t.opened).toEqual([]);
  });

  it("--yes --agent sets it up and does not open the browser", async () => {
    const t = setup({ tty: false });
    t.store.set(API, { access_token: "tok", token_type: "Bearer" });
    expect(await t.run(["setup", "--yes", "--agent"])).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ agent_companion: true });
    expect(bootstrapped(t)).toBe(true);
    expect(t.opened).toEqual([]);
  });

  it("--yes --agent says so when the install fails, and still finishes", async () => {
    const t = setup({ tty: false });
    t.store.set(API, { access_token: "tok", token_type: "Bearer" });
    t.world.fail["launchctl bootstrap"] = { code: 5, stderr: "no" };
    expect(await t.run(["setup", "--yes", "--agent"])).toBe(0);
    expect(JSON.parse(t.stdout.text)).toMatchObject({ agent_companion: false });
    expect(t.stderr.text).toContain(
      "Did not set up the agent companion: Could not set up the LaunchAgent: launchctl bootstrap failed: no. Fix that, then run `nocal agent install` again.",
    );
  });

  it("an AI agent may not run setup --yes --agent", async () => {
    const t = setup({ tty: false, env: { CLAUDECODE: "1" } });
    expect(await t.run(["setup", "--yes", "--agent"])).toBe(2);
    expect(JSON.parse(t.stderr.text)).toMatchObject({ error: { code: "agent_not_allowed" } });
    expect(t.exec).not.toHaveBeenCalled();
  });
});

describe("setup helpers", () => {
  it("puts each shell's completion in its usual place", () => {
    expect(completionPlan({ SHELL: "/bin/zsh" }, "/h", "darwin")).toMatchObject({ file: "/h/.zfunc/_nocal", rc: { file: "/h/.zshrc" } });
    expect(completionPlan({ SHELL: "/bin/zsh", ZDOTDIR: "/z" }, "/h", "darwin")?.rc?.file).toBe("/z/.zshrc");
    expect(completionPlan({ SHELL: "/bin/bash" }, "/h", "linux")).toMatchObject({
      file: "/h/.local/share/bash-completion/completions/nocal",
      rc: { file: "/h/.bashrc", line: 'source "$HOME/.local/share/bash-completion/completions/nocal"' },
    });
    // macOS Terminal opens login shells, which read ~/.bash_profile.
    expect(completionPlan({ SHELL: "/bin/bash" }, "/h", "darwin")?.rc?.file).toBe("/h/.bash_profile");
    expect(completionPlan({ SHELL: "/usr/bin/fish" }, "/h", "linux")).toEqual({
      shell: "fish",
      file: "/h/.config/fish/completions/nocal.fish",
      rc: null,
    });
    expect(completionPlan({ SHELL: "/bin/tcsh" }, "/h", "linux")).toBeUndefined();
    expect(completionPlan({}, "C:\\Users\\a", "win32")).toBeUndefined();
  });

  it("quotes the bash rc line so the shell never runs part of the path", () => {
    expect(shellPath("/h/x/nocal", "/h")).toBe('"$HOME/x/nocal"');
    expect(shellPath("/data/nocal", "/h")).toBe('"/data/nocal"');
    expect(shellPath("/data/it's/nocal", "/h")).toBe(`"/data/it's/nocal"`);
    for (const bad of ['"', "$", "`", "\\", "\n", "\t"]) expect(shellPath(`/h/a${bad}b`, "/h")).toBe(`'/h/a${bad}b'`);
    expect(shellPath("/h/a$b'c", "/h")).toBe("'/h/a$b'\\''c'");

    const dir = mkdtempSync(join(tmpdir(), "nocal-rc-"));
    try {
      const marker = join(dir, "ran");
      const data = `${dir}/x"$(touch ${marker})"\`$(touch ${marker})\`'q'\\`;
      const line = completionPlan({ SHELL: "/bin/bash", XDG_DATA_HOME: data }, "/h", "linux")!.rc!.line;
      expect(line).toBe(`source ${shellPath(`${data}/bash-completion/completions/nocal`, "/h")}`);
      expect(line.startsWith("source '")).toBe(true);
      if (process.platform !== "win32") {
        // bash reads the word as the path itself and runs nothing.
        const said = execFileSync("bash", ["-c", `source() { printf %s "$1"; }; ${line}`], { encoding: "utf8" });
        expect(said).toBe(`${data}/bash-completion/completions/nocal`);
        expect(existsSync(marker)).toBe(false);
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
    // The zsh line is fixed text, and fish needs no rc line.
    expect(completionPlan({ SHELL: "zsh", ZDOTDIR: '/z"$(id)' }, '/h"$(id)', "linux")?.rc?.line).toBe(
      'fpath+=("$HOME/.zfunc"); autoload -Uz compinit && compinit',
    );
    expect(completionPlan({ SHELL: "fish", XDG_CONFIG_HOME: "/c$(id)" }, "/h", "linux")?.rc).toBeNull();
  });

  it("knows when a browser can reach the login server", () => {
    expect(browserLikely({}, "darwin")).toBe(true);
    expect(browserLikely({ SSH_TTY: "/dev/ttys001" }, "darwin")).toBe(false);
    expect(browserLikely({}, "linux")).toBe(false);
    expect(browserLikely({ DISPLAY: ":0" }, "linux")).toBe(true);
    expect(browserLikely({}, "win32")).toBe(true);
  });
});
