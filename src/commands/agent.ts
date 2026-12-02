import { mkdir, readFile, rm } from "node:fs/promises";
import { delimiter, dirname, join } from "node:path";
import type { Command } from "commander";
import { detect, searchDirs, whichIn } from "../agent/detect.js";
import {
  LAUNCH_AGENT_LABEL,
  buildPlist,
  loadLaunchAgent,
  logPath,
  plistPath,
  selfCommand,
  unloadLaunchAgent,
} from "../agent/launchagent.js";
import { DEFAULT_ALLOWED_ORIGINS, DEFAULT_COMPANION_PORT, PRODUCTION_APP_ORIGIN, parseOrigin } from "../agent/origins.js";
import { PAIR_CODE_TTL_MS, newPairCode, pairUrl, readState, revokeAll } from "../agent/pairing.js";
import { stopLeftoverRuns } from "../agent/runner.js";
import { startCompanion } from "../agent/server.js";
import { HARNESS_PROGRAMS } from "../agent/types.js";
import { agentRun } from "../agent-run.js";
import { configDir } from "../config.js";
import { agentRuntime, nodeHost, type AgentRuntime, type CommandContext, type GlobalOptions, type Host } from "../context.js";
import { CliError, ExitCode, usageError } from "../errors.js";
import { collect } from "../options.js";
import { ensurePrivateDir, writePrivateText } from "../private-file.js";
import { agentNotAllowed } from "../update.js";
import { VERSION } from "../version.js";
import type { CommandModule } from "./types.js";

/** `nocal agent serve --json` output, printed once when it listens. Public contract: add fields only. */
export interface AgentServeOutput {
  url: string;
  port: number;
  allowed_origins: string[];
  /** The web app link that pairs a browser, or null when it was not made. */
  pair_url: string | null;
}

/** `nocal agent install --json` output. Public contract: add fields only. */
export interface AgentInstallOutput {
  installed: boolean;
  label: string;
  plist: string;
  log: string;
  port: number;
  /** True when the companion answered after it was loaded. */
  running: boolean;
  pair_url: string | null;
}

/** `nocal agent uninstall --json` output. Public contract: add fields only. */
export interface AgentUninstallOutput {
  /** True when a LaunchAgent was loaded or its plist was there. */
  uninstalled: boolean;
  plist: string;
  /** How many paired web pages were removed (0 with --keep-pairing). */
  pairings_removed: number;
}

/** `nocal agent unpair --json` output. Public contract: add fields only. */
export interface AgentUnpairOutput {
  /** How many paired web pages were removed. */
  pairings_removed: number;
}

/** `nocal agent pair --json` output. Public contract: add fields only. */
export interface AgentPairOutput {
  pair_url: string;
  /** When the code stops working (ISO 8601). */
  expires_at: string;
}

interface ServeFlags {
  port?: string;
  appUrl?: string;
  allowOrigin?: string[];
  open?: boolean;
}

function parsePort(value: string | undefined): number {
  if (value === undefined) return DEFAULT_COMPANION_PORT;
  if (!/^\d+$/.test(value) || Number(value) < 1024 || Number(value) > 65535) {
    throw usageError(`--port must be a number from 1024 to 65535: ${value}`);
  }
  return Number(value);
}

/** The web app to pair with: `--app-url`, else the production web app. */
function appOrigin(flags: ServeFlags): string {
  return flags.appUrl ? parseOrigin(flags.appUrl, "--app-url") : PRODUCTION_APP_ORIGIN;
}

function allowedOrigins(flags: ServeFlags): string[] {
  const extra = (flags.allowOrigin ?? []).map((o) => parseOrigin(o, "--allow-origin"));
  return [...new Set([...DEFAULT_ALLOWED_ORIGINS, appOrigin(flags), ...extra])];
}

function addServeOptions(command: Command): Command {
  return command
    .option("--port <port>", `Port on 127.0.0.1 (default ${DEFAULT_COMPANION_PORT})`)
    .option("--app-url <url>", `The nocal web app to pair with (default ${PRODUCTION_APP_ORIGIN})`)
    .option("--allow-origin <origin>", "Another web origin that may use the companion (repeatable)", collect)
    .option("--no-open", "Print the pair link instead of opening the browser");
}

async function makePairUrl(ctx: CommandContext, flags: ServeFlags, port: number): Promise<{ url: string; expiresAt: number }> {
  const now = ctx.runtime.now();
  const code = await newPairCode(configDir(ctx.runtime.env), now);
  return { url: pairUrl(appOrigin(flags), port, code), expiresAt: now + PAIR_CODE_TTL_MS };
}

async function openPair(ctx: CommandContext, url: string, open: boolean): Promise<void> {
  if (open && (await ctx.runtime.openBrowser(url))) {
    ctx.output().note("Opened nocal in your browser to pair it.");
    return;
  }
  ctx.output().note(`Open this link in your browser to pair nocal (it works once, for 10 minutes):\n  ${url}`);
}

async function serve(ctx: CommandContext, flags: ServeFlags, agent: AgentRuntime): Promise<void> {
  const port = parsePort(flags.port);
  const origins = allowedOrigins(flags);
  const dir = configDir(ctx.runtime.env);
  // In the user's own config folder (0700), never the shared /tmp.
  const runsDir = join(dir, "agent-runs");
  await ensurePrivateDir(runsDir);
  const stopped = stopLeftoverRuns(runsDir);
  const log = (line: string) => ctx.output().note(`[${new Date(ctx.runtime.now()).toISOString()}] ${line}`);
  if (stopped > 0) log(`stopped ${stopped} leftover run(s)`);

  const locate = async (harness: keyof typeof HARNESS_PROGRAMS) => {
    const dirs = await searchDirs(ctx.runtime.env as NodeJS.ProcessEnv);
    const program = whichIn(HARNESS_PROGRAMS[harness], dirs);
    return program ? { program, pathEnv: dirs.join(delimiter) } : null;
  };
  let companion;
  try {
    companion = await startCompanion({
      port,
      configDir: dir,
      allowedOrigins: new Set(origins),
      apiUrls: [ctx.endpoints().apiUrl],
      runsDir,
      version: VERSION,
      detect: () => detect({ dirs: () => searchDirs(ctx.runtime.env as NodeJS.ProcessEnv) }),
      locate,
      now: ctx.runtime.now,
      log,
    });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "EADDRINUSE") {
      throw new CliError(
        `Port ${port} is in use. The companion may already run in the background (\`nocal agent install\`). Pass --port to use another port.`,
        { code: "port_in_use", exitCode: ExitCode.Error },
      );
    }
    throw error;
  }

  // Pair on the first start, so `nocal agent serve` alone is enough.
  let pair: string | null = null;
  const paired = (await readState(dir)).tokens.length > 0;
  if (!paired && flags.open !== false) pair = (await makePairUrl(ctx, flags, companion.port)).url;

  const url = `http://127.0.0.1:${companion.port}`;
  const result: AgentServeOutput = { url, port: companion.port, allowed_origins: origins, pair_url: pair };
  ctx.output().result(result, (r) => `nocal agent companion listening on ${r.url}\nAllowed pages: ${r.allowed_origins.join(", ")}\nPress Ctrl-C to stop.`);
  if (pair) await openPair(ctx, pair, true);

  await agent.untilStopped();
  log("stopping");
  await companion.close();
}

/** Waits until the companion answers its status route, up to `limitMs`. */
async function waitForCompanion(ctx: CommandContext, port: number, origin: string, limitMs = 10_000): Promise<boolean> {
  const deadline = Date.now() + limitMs;
  for (;;) {
    try {
      const res = await ctx.runtime.fetch(`http://127.0.0.1:${port}/v1/status`, { headers: { Origin: origin } });
      if (res.ok) return true;
    } catch {
      // Not up yet.
    }
    if (Date.now() >= deadline) return false;
    await new Promise((r) => setTimeout(r, 250));
  }
}

async function install(ctx: CommandContext, flags: ServeFlags, agent: AgentRuntime, host: Host, program: Command): Promise<void> {
  // It changes what starts at login, so only the person runs it.
  const marker = agentRun(ctx.runtime.env);
  if (marker) throw agentNotAllowed("nocal agent install", marker);
  if (host.platform !== "darwin") {
    ctx.output().note("`nocal agent install` works on macOS only for now. Running `nocal agent serve` in this terminal instead.");
    return serve(ctx, flags, agent);
  }
  const port = parsePort(flags.port);
  const origins = allowedOrigins(flags);
  let args: string[];
  try {
    args = selfCommand(host);
  } catch (error) {
    throw new CliError((error as Error).message, { code: "install_failed", exitCode: ExitCode.Error });
  }

  const globals = program.opts<GlobalOptions>();
  if (globals.apiUrl) args.push("--api-url", ctx.endpoints().apiUrl);
  // The companion uses this profile's settings (its api_url), like this command.
  const profile = ctx.settings().profile;
  if (globals.profile !== undefined || ctx.runtime.env.NOCAL_PROFILE) args.push("--profile", profile);
  args.push("agent", "serve", "--no-open", "--port", String(port));
  if (flags.appUrl) args.push("--app-url", appOrigin(flags));
  for (const origin of origins) if (!DEFAULT_ALLOWED_ORIGINS.includes(origin) && origin !== appOrigin(flags)) args.push("--allow-origin", origin);

  const env: Record<string, string> = {
    // The PATH of the shell that ran install, so the companion finds the
    // same CLIs. It also reads the login shell's PATH itself.
    PATH: ctx.runtime.env.PATH || "/usr/bin:/bin:/usr/sbin:/sbin",
  };
  for (const key of ["NOCAL_CONFIG_DIR", "NOCAL_API_URL", "XDG_CONFIG_HOME"]) {
    const value = ctx.runtime.env[key];
    if (value) env[key] = value;
  }

  const plist = plistPath(host.home);
  const log = logPath(host.home);
  await mkdir(dirname(plist), { recursive: true });
  await mkdir(dirname(log), { recursive: true });
  await writePrivateText(plist, buildPlist({ programArguments: args, logFile: log, env }));
  try {
    await loadLaunchAgent(agent.exec, agent.uid, plist);
  } catch (error) {
    throw new CliError(`${(error as Error).message}. The plist is at ${plist}.`, { code: "install_failed", exitCode: ExitCode.Error });
  }

  const running = await waitForCompanion(ctx, port, appOrigin(flags));
  const pair = await makePairUrl(ctx, flags, port);
  const result: AgentInstallOutput = { installed: true, label: LAUNCH_AGENT_LABEL, plist, log, port, running, pair_url: pair.url };
  ctx.output().result(result, (r) =>
    [
      `Installed the nocal agent companion. It starts at login and stays on.`,
      `  LaunchAgent: ${r.plist}`,
      `  Log: ${r.log}`,
      r.running ? `  Listening on http://127.0.0.1:${r.port}` : `  It did not answer yet. Check the log.`,
    ].join("\n"),
  );
  await openPair(ctx, pair.url, flags.open !== false);
}

async function uninstall(ctx: CommandContext, agent: AgentRuntime, host: Host, flags: { keepPairing?: boolean }): Promise<void> {
  const marker = agentRun(ctx.runtime.env);
  if (marker) throw agentNotAllowed("nocal agent uninstall", marker);
  if (host.platform !== "darwin") throw usageError("`nocal agent uninstall` works on macOS only. Stop `nocal agent serve` with Ctrl-C.");
  const plist = plistPath(host.home);
  const wasLoaded = await unloadLaunchAgent(agent.exec, agent.uid);
  const hadFile = await readFile(plist).then(
    () => true,
    () => false,
  );
  await rm(plist, { force: true });
  const removed = flags.keepPairing ? 0 : await revokeAll(configDir(ctx.runtime.env));
  const result: AgentUninstallOutput = { uninstalled: wasLoaded || hadFile, plist, pairings_removed: removed };
  ctx.output().result(result, (r) =>
    [
      r.uninstalled ? "Removed the nocal agent companion. It no longer starts at login." : "The nocal agent companion was not installed.",
      flags.keepPairing ? "Kept the paired web pages." : `Removed ${r.pairings_removed} paired web page(s).`,
    ].join("\n"),
  );
}

async function unpair(ctx: CommandContext): Promise<void> {
  const removed = await revokeAll(configDir(ctx.runtime.env));
  const result: AgentUnpairOutput = { pairings_removed: removed };
  ctx.output().result(result, (r) => `Removed ${r.pairings_removed} paired web page(s). Run \`nocal agent pair\` to pair again.`);
}

async function pair(ctx: CommandContext, flags: ServeFlags): Promise<void> {
  const port = parsePort(flags.port);
  const made = await makePairUrl(ctx, flags, port);
  const result: AgentPairOutput = { pair_url: made.url, expires_at: new Date(made.expiresAt).toISOString() };
  ctx.output().result(result, () => "Made a new pair code. It works once, for 10 minutes.");
  await openPair(ctx, made.url, flags.open !== false);
}

export const agentCommand: CommandModule = (program, ctx) => {
  const agent = () => agentRuntime(ctx.runtime.agent);
  const host = () => ctx.runtime.host ?? nodeHost();
  const group = program
    .command("agent")
    .description("Run nocal's agent through Claude Code, Codex or Gemini CLI on this computer, for the nocal web app");

  addServeOptions(
    group
      .command("serve")
      .description("Run the local agent companion in this terminal (127.0.0.1 only)"),
  ).action(async (flags: ServeFlags) => serve(ctx, flags, agent()));

  addServeOptions(
    group
      .command("install")
      .description("Keep the companion always on (macOS LaunchAgent), then pair the web app"),
  ).action(async (flags: ServeFlags) => install(ctx, flags, agent(), host(), program));

  group
    .command("uninstall")
    .description("Stop the always-on companion, remove its LaunchAgent (macOS) and its pairings")
    .option("--keep-pairing", "Keep the paired web pages")
    .action(async (flags: { keepPairing?: boolean }) => uninstall(ctx, agent(), host(), flags));

  group
    .command("unpair")
    .description("Remove every paired web page and any open pair code")
    .action(async () => unpair(ctx));

  group
    .command("pair")
    .description("Pair the web app with the running companion (opens a one-time link)")
    .option("--port <port>", `The companion's port (default ${DEFAULT_COMPANION_PORT})`)
    .option("--app-url <url>", `The nocal web app to pair (default ${PRODUCTION_APP_ORIGIN})`)
    .option("--no-open", "Print the pair link instead of opening the browser")
    .action(async (flags: ServeFlags) => pair(ctx, flags));
};
