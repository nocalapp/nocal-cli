import { delimiter, join } from "node:path";
import type { Command } from "commander";
import { detect, localLocateOptions, searchDirs } from "../agent/detect.js";
import { locateProgram } from "../agent/program.js";
import { selfCommand } from "../agent/launchagent.js";
import { DEFAULT_ALLOWED_ORIGINS, DEFAULT_COMPANION_PORT, PRODUCTION_APP_ORIGIN, parseOrigin } from "../agent/origins.js";
import { PAIR_CODE_TTL_MS, newPairCode, pairUrl, readState, revokeAll } from "../agent/pairing.js";
import { stopLeftoverRuns } from "../agent/runner.js";
import { NoSystemdError, SERVICE_NAMES, installedPort, nodeVersionManager, serviceFor, type Service, type ServiceKind } from "../agent/service.js";
import { startCompanion } from "../agent/server.js";
import { HARNESS_PROGRAMS } from "../agent/types.js";
import { agentRun } from "../agent-run.js";
import { configDir } from "../config.js";
import { agentRuntime, nodeHost, type AgentRuntime, type CommandContext, type GlobalOptions, type Host } from "../context.js";
import { CliError, ExitCode, stripControl, usageError } from "../errors.js";
import { collect } from "../options.js";
import { ensurePrivateDir } from "../private-file.js";
import { Pen } from "../style.js";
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
  /** The LaunchAgent label, the systemd unit or the Scheduled Task's name. */
  label: string;
  /** The LaunchAgent plist on macOS; null on Linux and Windows (see `service_file`). */
  plist: string | null;
  log: string;
  port: number;
  /** True when the companion answered after it was loaded. */
  running: boolean;
  pair_url: string | null;
  /** How it stays on: `launchagent`, `systemd` or `scheduled_task`. */
  service: ServiceKind;
  /** The file that defines it: the plist, the systemd unit or the task's script. */
  service_file: string;
  /** The Node version manager that owns the stored Node path (`nvm`, `fnm`, `Volta`, `asdf`, `mise`), or null. */
  node_version_manager: string | null;
}

/** `nocal agent uninstall --json` output. Public contract: add fields only. */
export interface AgentUninstallOutput {
  /** True when the service was registered or its file was there. */
  uninstalled: boolean;
  /** The LaunchAgent plist on macOS; null on Linux and Windows (see `service_file`). */
  plist: string | null;
  /** How many paired web pages were removed (0 with --keep-pairing). */
  pairings_removed: number;
  service: ServiceKind;
  service_file: string;
}

/** `nocal agent status --json` output. Public contract: add fields only. */
export interface AgentStatusOutput {
  /** True when the OS starts the companion at login (`nocal agent install`). */
  registered: boolean;
  /** How it stays on here, or null on a system with no always-on service. */
  service: ServiceKind | null;
  service_file: string | null;
  /** True when the nocal companion answers on the port. */
  running: boolean;
  url: string;
  port: number;
  /** The version of the companion that answered, or null. */
  version: string | null;
  /** True when at least one web page is paired. */
  paired: boolean;
  /** How many web pages are paired. */
  pairings: number;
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

export interface ServeFlags {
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
    const found = locateProgram(HARNESS_PROGRAMS[harness], dirs, localLocateOptions(ctx.runtime.env as NodeJS.ProcessEnv));
    if (!found) return null;
    if (!found.ok) return { unrunnable: found.why };
    return { program: found.launch.program, args: found.launch.args, pathEnv: dirs.join(delimiter) };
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

/** The version of the nocal companion on `port`, or null when none answers. */
async function probeCompanion(ctx: CommandContext, port: number): Promise<string | null> {
  try {
    const res = await ctx.runtime.fetch(`http://127.0.0.1:${port}/v1/status`, {
      headers: { Origin: PRODUCTION_APP_ORIGIN },
      signal: AbortSignal.timeout(2_000),
    });
    if (!res.ok) return null;
    const body = (await res.json().catch(() => ({}))) as { companion?: unknown; version?: unknown };
    if (body.companion !== "nocal") return null;
    return typeof body.version === "string" ? stripControl(body.version) : "";
  } catch {
    return null;
  }
}

/** Waits until the companion answers its status route, up to `limitMs`. */
async function waitForCompanion(ctx: CommandContext, port: number, limitMs = 10_000): Promise<boolean> {
  const deadline = Date.now() + limitMs;
  for (;;) {
    if ((await probeCompanion(ctx, port)) !== null) return true;
    if (Date.now() >= deadline) return false;
    await new Promise((r) => setTimeout(r, 250));
  }
}

/** The always-on service for this OS, or null. */
export function companionService(ctx: CommandContext, agent: AgentRuntime, host: Host): Service | null {
  return serviceFor(host.platform, {
    home: host.home,
    env: ctx.runtime.env,
    uid: agent.uid,
    exec: agent.exec,
    isCompanion: async (port) => (await probeCompanion(ctx, port)) !== null,
  });
}

/** What `installCompanion` did. */
export interface CompanionInstalled {
  output: AgentInstallOutput;
  /** The one-time pair link to open. */
  pairUrl: string;
  /** A warning for the person, or null. */
  warning: string | null;
}

/**
 * Write and start the always-on service, then make a pair link. `nocal agent
 * install` and `nocal setup` both run it. It prints nothing. Throws
 * `install_failed` when the service can't be set up.
 */
export async function installCompanion(
  ctx: CommandContext,
  flags: ServeFlags,
  agent: AgentRuntime,
  host: Host,
  service: Service,
  globals: GlobalOptions,
): Promise<CompanionInstalled> {
  const port = parsePort(flags.port);
  const origins = allowedOrigins(flags);
  const failed = (message: string) => new CliError(message, { code: "install_failed", exitCode: ExitCode.Error });
  let args: string[];
  try {
    args = selfCommand(host);
  } catch (error) {
    throw failed((error as Error).message);
  }
  const manager = args.map(nodeVersionManager).find((m) => m !== null) ?? null;

  if (globals.apiUrl) args.push("--api-url", ctx.endpoints().apiUrl);
  // The companion uses this profile's settings (its api_url), like this command.
  const profile = ctx.settings().profile;
  if (globals.profile !== undefined || ctx.runtime.env.NOCAL_PROFILE) args.push("--profile", profile);
  args.push("agent", "serve", "--no-open", "--port", String(port));
  if (flags.appUrl) args.push("--app-url", appOrigin(flags));
  for (const origin of origins) if (!DEFAULT_ALLOWED_ORIGINS.includes(origin) && origin !== appOrigin(flags)) args.push("--allow-origin", origin);

  const env: Record<string, string> = {};
  // On macOS and Linux the service starts with a short PATH, so it gets the
  // PATH of the shell that ran install, to find the same CLIs. Windows tasks
  // get the user's own PATH at logon, which stays current.
  if (host.platform !== "win32") env.PATH = ctx.runtime.env.PATH || "/usr/bin:/bin:/usr/sbin:/sbin";
  for (const key of ["NOCAL_CONFIG_DIR", "NOCAL_API_URL", "XDG_CONFIG_HOME"]) {
    const value = ctx.runtime.env[key];
    if (value) env[key] = value;
  }

  try {
    await service.install({ programArguments: args, env });
  } catch (error) {
    if (error instanceof NoSystemdError) throw failed(error.message);
    throw failed(`${(error as Error).message}. The service file is at ${service.file}.`);
  }

  const running = await waitForCompanion(ctx, port);
  const pair = await makePairUrl(ctx, flags, port);
  const output: AgentInstallOutput = {
    installed: true,
    label: service.label,
    plist: service.kind === "launchagent" ? service.file : null,
    log: service.log,
    port,
    running,
    pair_url: pair.url,
    service: service.kind,
    service_file: service.file,
    node_version_manager: manager,
  };
  const warning = manager
    ? `nocal runs here from a Node.js that ${manager} manages (${host.execPath}). The background service keeps that path, so switching or removing that Node version can stop it from starting. The nocal binary from the install script avoids this: curl -fsSL https://nocal.app/install.sh | sh`
    : null;
  return { output, pairUrl: pair.url, warning };
}

async function install(ctx: CommandContext, flags: ServeFlags, agent: AgentRuntime, host: Host, program: Command): Promise<void> {
  // It changes what starts at login, so only the person runs it.
  const marker = agentRun(ctx.runtime.env);
  if (marker) throw agentNotAllowed("nocal agent install", marker);
  const service = companionService(ctx, agent, host);
  if (!service) {
    ctx.output().note("`nocal agent install` works on macOS, Linux and Windows. Running `nocal agent serve` in this terminal instead.");
    return serve(ctx, flags, agent);
  }
  const done = await installCompanion(ctx, flags, agent, host, service, program.opts<GlobalOptions>());
  if (done.warning) ctx.output().note(Pen.for(ctx.runtime.stderr, ctx.runtime.env).caution(done.warning));
  ctx.output().result(done.output, (r) =>
    [
      `Installed the nocal agent companion. It starts at login and stays on.`,
      `  ${SERVICE_NAMES[r.service]}: ${r.service_file}`,
      `  Log: ${r.log}`,
      r.running ? `  Listening on http://127.0.0.1:${r.port}` : `  It did not answer yet. Check the log.`,
    ].join("\n"),
  );
  await openPair(ctx, done.pairUrl, flags.open !== false);
}

async function uninstall(ctx: CommandContext, agent: AgentRuntime, host: Host, flags: { keepPairing?: boolean }): Promise<void> {
  const marker = agentRun(ctx.runtime.env);
  if (marker) throw agentNotAllowed("nocal agent uninstall", marker);
  const service = companionService(ctx, agent, host);
  if (!service) throw usageError("`nocal agent uninstall` works on macOS, Linux and Windows. Stop `nocal agent serve` with Ctrl-C.");
  const was = await service.uninstall();
  const removed = flags.keepPairing ? 0 : await revokeAll(configDir(ctx.runtime.env));
  const result: AgentUninstallOutput = {
    uninstalled: was,
    plist: service.kind === "launchagent" ? service.file : null,
    pairings_removed: removed,
    service: service.kind,
    service_file: service.file,
  };
  ctx.output().result(result, (r) =>
    [
      r.uninstalled ? "Removed the nocal agent companion. It no longer starts at login." : "The nocal agent companion was not installed.",
      flags.keepPairing ? "Kept the paired web pages." : `Removed ${r.pairings_removed} paired web page(s).`,
    ].join("\n"),
  );
}

/** Is the always-on companion set up here? False where the OS has no service. */
export async function companionRegistered(ctx: CommandContext, agent: AgentRuntime, host: Host): Promise<boolean> {
  const service = companionService(ctx, agent, host);
  return service ? service.registered() : false;
}

async function status(ctx: CommandContext, agent: AgentRuntime, host: Host, flags: { port?: string }): Promise<void> {
  const service = companionService(ctx, agent, host);
  const registered = service ? await service.registered() : false;
  // The port the service runs on, unless --port names another.
  const port = flags.port !== undefined ? parsePort(flags.port) : ((service && (await installedPort(service.file))) ?? DEFAULT_COMPANION_PORT);
  const version = await probeCompanion(ctx, port);
  const tokens = (await readState(configDir(ctx.runtime.env))).tokens.length;
  const result: AgentStatusOutput = {
    registered,
    service: service?.kind ?? null,
    service_file: service?.file ?? null,
    running: version !== null,
    url: `http://127.0.0.1:${port}`,
    port,
    version: version || null,
    paired: tokens > 0,
    pairings: tokens,
  };
  ctx.output().result(result, (r) =>
    [
      r.registered
        ? `Always on: yes (${SERVICE_NAMES[r.service!]}: ${r.service_file})`
        : `Always on: no. Run \`nocal agent install\` to start it at login.`,
      r.running ? `Running: yes, on ${r.url}${r.version ? ` (nocal ${r.version})` : ""}` : `Running: no, nothing answers on ${r.url}.`,
      r.paired ? `Paired: yes, ${r.pairings} web page(s).` : "Paired: no. Run `nocal agent pair` to pair the web app.",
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
      .description("Keep the companion always on (starts at login on macOS, Linux and Windows), then pair the web app"),
  ).action(async (flags: ServeFlags) => install(ctx, flags, agent(), host(), program));

  group
    .command("uninstall")
    .description("Stop the always-on companion, remove its login service and its pairings")
    .option("--keep-pairing", "Keep the paired web pages")
    .action(async (flags: { keepPairing?: boolean }) => uninstall(ctx, agent(), host(), flags));

  group
    .command("status")
    .description("Show whether the companion starts at login, is running and is paired")
    .option("--port <port>", `The companion's port (default: the installed one, else ${DEFAULT_COMPANION_PORT})`)
    .action(async (flags: { port?: string }) => status(ctx, agent(), host(), flags));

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
