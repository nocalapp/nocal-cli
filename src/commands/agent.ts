import { randomBytes } from "node:crypto";
import { join } from "node:path";
import { Option, type Command } from "commander";
import { detect, locateHarness, searchDirs } from "../agent/detect.js";
import { DEFAULT_ALLOWED_ORIGINS, DEFAULT_COMPANION_PORT, PRODUCTION_APP_ORIGIN, parseOrigin } from "../agent/origins.js";
import { PAIR_CODE_TTL_MS, expectedPairProof, newPairCode, pairUrl, readState, revokeAll } from "../agent/pairing.js";
import { stopLeftoverRuns } from "../agent/runner.js";
import { listEngines, testEngine } from "./ask.js";
import {
  NoSystemdError,
  SERVICE_FLAG,
  SERVICE_NAMES,
  installedPort,
  nodeVersionManager,
  selfCommand,
  serviceFor,
  type Service,
  type ServiceKind,
} from "../agent/service.js";
import { startCompanion } from "../agent/server.js";
import { agentRun } from "../agent-run.js";
import { configDir } from "../config.js";
import { agentRuntime, nodeHost, type AgentRuntime, type CommandContext, type GlobalOptions, type Host } from "../context.js";
import { CliError, ExitCode, stripControl, usageError } from "../errors.js";
import { isRecord } from "../json.js";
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
  /** Always true: the OS now starts the companion at login. */
  registered: boolean;
  /** How it stays on: `launch_agent`, `systemd` or `scheduled_task`. */
  service: ServiceKind;
  /** The LaunchAgent label, the systemd unit or the Scheduled Task's name. */
  service_name: string;
  /** The file that defines it: the plist, the systemd unit or the task's script. */
  service_file: string;
  log_file: string;
  port: number;
  /** True when this nocal's companion answered on the port, with the pair-code proof. */
  running: boolean;
  pair_url: string;
  /** The Node version manager that owns the stored Node path (`nvm`, `fnm`, `volta`, `asdf`, `mise`), or null. */
  node_version_manager: string | null;
}

/** `nocal agent uninstall --json` output. Public contract: add fields only. */
export interface AgentUninstallOutput {
  /** True when the service was registered or its file was there. */
  was_registered: boolean;
  service: ServiceKind;
  service_name: string;
  service_file: string;
  /** How many paired browsers were removed (0 with --keep-pairing). */
  pairings_removed: number;
}

/** `nocal agent status --json` output. Public contract: add fields only. */
export interface AgentStatusOutput {
  /** True when the OS starts the companion at login (`nocal agent install`). */
  registered: boolean;
  /** How it stays on here, or null on a system with no always-on service. */
  service: ServiceKind | null;
  service_name: string | null;
  service_file: string | null;
  log_file: string | null;
  /** True when a nocal companion answers on the port. */
  running: boolean;
  url: string;
  port: number;
  /** The version of the companion that answered, or null. */
  version: string | null;
  /** True when at least one browser is paired. */
  paired: boolean;
  /** How many browsers are paired. */
  pairings: number;
}

/** `nocal agent unpair --json` output. Public contract: add fields only. */
export interface AgentUnpairOutput {
  /** How many paired browsers were removed. */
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
  /** Hidden: a service file started it (see SERVICE_FLAG). */
  service?: boolean;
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

const portInUse = (message: string) => new CliError(message, { code: "port_in_use", exitCode: ExitCode.Error });

const someoneElse = (port: number) =>
  portInUse(
    `Another program is using port ${port}, and it is not this nocal's agent companion. Close that program, or pick a free port with --port.`,
  );

interface Pair {
  code: string;
  url: string;
  expiresAt: number;
}

async function newPair(ctx: CommandContext, flags: ServeFlags, port: number): Promise<Pair> {
  const now = ctx.runtime.now();
  const code = await newPairCode(configDir(ctx.runtime.env), now);
  return { code, url: pairUrl(appOrigin(flags), port, code), expiresAt: now + PAIR_CODE_TTL_MS };
}

async function openPair(ctx: CommandContext, url: string, open: boolean): Promise<void> {
  if (open && (await ctx.runtime.openBrowser(url))) {
    ctx.output().note("Opened nocal in your browser to pair it.");
    return;
  }
  ctx.output().note(`Open this link in your browser to pair nocal (it works once, for 10 minutes):\n  ${url}`);
}

/** `GET /v1/status` on the port, as the web app. Null when nothing answers. */
/**
 * GET /v1/status on `port`. Null when nothing listens; `hung` when something
 * took the connection but did not answer in time.
 */
async function getStatus(
  ctx: CommandContext,
  port: number,
  query = "",
): Promise<{ ok: boolean; body: Record<string, unknown>; hung?: true } | null> {
  try {
    const res = await ctx.runtime.fetch(`http://127.0.0.1:${port}/v1/status${query}`, {
      headers: { Origin: PRODUCTION_APP_ORIGIN },
      signal: AbortSignal.timeout(2_000),
    });
    const body: unknown = await res.json().catch(() => null);
    return { ok: res.ok, body: isRecord(body) ? body : {} };
  } catch (error) {
    if (error instanceof Error && error.name === "TimeoutError") return { ok: false, body: {}, hung: true };
    return null;
  }
}

/** The version of the nocal companion on `port`, or null when none answers. */
async function probeCompanion(ctx: CommandContext, port: number): Promise<string | null> {
  const status = await getStatus(ctx, port);
  if (!status?.ok || status.body.companion !== "nocal") return null;
  return typeof status.body.version === "string" ? stripControl(status.body.version) : "";
}

/**
 * Who listens on `port`, checked the way the web app checks before it sends
 * a pair code: `ours` only when the listener proves it holds pair code
 * `code` (`pairProofs`, see pairing.ts). `other` when something else answers,
 * or holds the connection without an answer; `none` when nothing listens.
 */
export async function checkListener(ctx: CommandContext, port: number, code: string): Promise<"ours" | "other" | "none"> {
  const nonce = randomBytes(16).toString("base64url");
  const status = await getStatus(ctx, port, `?pairNonce=${nonce}`);
  if (!status) return "none";
  const want = expectedPairProof(code, nonce);
  const proofs = status.body.pairProofs;
  return status.ok && status.body.companion === "nocal" && want !== null && Array.isArray(proofs) && proofs.includes(want) ? "ours" : "other";
}

/** Checks the listener until something answers, up to `limitMs`. */
async function waitForListener(ctx: CommandContext, port: number, code: string, limitMs = 10_000): Promise<"ours" | "other" | "none"> {
  const deadline = Date.now() + limitMs;
  for (;;) {
    const who = await checkListener(ctx, port, code);
    if (who !== "none" || Date.now() >= deadline) return who;
    await new Promise((r) => setTimeout(r, 250));
  }
}

async function serve(ctx: CommandContext, flags: ServeFlags, agent: AgentRuntime): Promise<void> {
  const port = parsePort(flags.port);
  const origins = allowedOrigins(flags);
  const dir = configDir(ctx.runtime.env);
  // In the user's own config folder (0700), never the shared /tmp.
  const runsDir = join(dir, "agent-runs");
  await ensurePrivateDir(runsDir);
  const log = (line: string) => ctx.output().note(`[${new Date(ctx.runtime.now()).toISOString()}] ${line}`);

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
      locate: (harness) => locateHarness(harness, ctx.runtime.env as NodeJS.ProcessEnv),
      now: ctx.runtime.now,
      log,
    });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "EADDRINUSE") throw error;
    // Under a service, a nocal companion on the port (such as `nocal agent
    // serve` in a terminal) is not a failure: exit 0, so the service manager
    // does not start this one again and again.
    if (flags.service && (await probeCompanion(ctx, port)) !== null) {
      log(`another nocal agent companion already listens on port ${port}; this one exits`);
      return;
    }
    throw portInUse(
      `Port ${port} is in use. If the companion already runs in the background, see \`nocal agent status\`. Otherwise pick a free port with --port.`,
    );
  }
  // Only after the port is ours: a second companion that lost the port must
  // not stop the first one's runs. Nothing runs yet (this is synchronous).
  const stopped = stopLeftoverRuns(runsDir);
  if (stopped > 0) log(`stopped ${stopped} leftover run(s)`);

  // Pair on the first start, so `nocal agent serve` alone is enough.
  let pair: string | null = null;
  const paired = (await readState(dir)).tokens.length > 0;
  if (!paired && flags.open !== false && !flags.service) pair = (await newPair(ctx, flags, companion.port)).url;

  const url = `http://127.0.0.1:${companion.port}`;
  const result: AgentServeOutput = { url, port: companion.port, allowed_origins: origins, pair_url: pair };
  ctx.output().result(result, (r) => `nocal agent companion listening on ${r.url}\nAllowed pages: ${r.allowed_origins.join(", ")}\nPress Ctrl-C to stop.`);
  if (pair) await openPair(ctx, pair, true);

  await agent.untilStopped();
  log("stopping");
  await companion.close();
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
  /** A warning for the person, or null. */
  warning: string | null;
}

/** The install command for the nocal binary, which no Node version manager owns. */
function binaryInstall(platform: NodeJS.Platform): string {
  return platform === "win32"
    ? "In PowerShell: irm https://nocal.app/install.ps1 | iex"
    : "curl -fsSL https://nocal.app/install.sh | sh";
}

/**
 * Registers and starts the always-on service, then checks that this
 * nocal's companion answers. `nocal agent install` and `nocal setup` run it.
 * It makes a new pair code (`output.pair_url`) and prints nothing.
 *
 * It checks the port first, with the pair-code proof. Another program
 * there, or a `nocal agent serve` in a terminal, gives `port_in_use`, and
 * nothing is registered. With `reuse` (setup), a registered companion that
 * answers is kept as it is. When registering fails, it removes what it
 * registered and throws `install_failed`.
 */
export async function installCompanion(
  ctx: CommandContext,
  flags: ServeFlags,
  host: Host,
  service: Service,
  globals: GlobalOptions,
  options: { reuse?: boolean } = {},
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
  args.push("agent", "serve", SERVICE_FLAG, "--no-open", "--port", String(port));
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

  // Who has the port now? Our service's companion is fine (it is replaced);
  // anything else is not.
  const pair = await newPair(ctx, flags, port);
  const before = await checkListener(ctx, port, pair.code);
  const ownService = before === "ours" && (await service.registered()) && (await installedPort(service.file)) === port;
  if (before === "other") throw someoneElse(port);
  if (before === "ours" && !ownService) {
    throw portInUse(
      `A nocal agent companion already runs on port ${port}, outside the ${SERVICE_NAMES[service.kind]} (\`nocal agent serve\` in a terminal). Stop it with Ctrl-C, then run this again.`,
    );
  }

  let running = false;
  if (options.reuse && ownService) {
    running = true;
  } else {
    try {
      await service.install({ programArguments: args, env });
    } catch (error) {
      if (error instanceof NoSystemdError) throw failed(error.message);
      await service.uninstall().catch(() => false);
      const why = (error as Error).message.replace(/\.+$/, "");
      throw failed(`Could not set up the ${SERVICE_NAMES[service.kind]}: ${why}. Fix that, then run \`nocal agent install\` again.`);
    }
    const after = await waitForListener(ctx, port, pair.code, agentRuntime(ctx.runtime.agent).answerWaitMs);
    if (after === "other") {
      // Something took the port while the service started.
      await service.uninstall().catch(() => false);
      throw someoneElse(port);
    }
    running = after === "ours";
  }

  const output: AgentInstallOutput = {
    registered: true,
    service: service.kind,
    service_name: service.name,
    service_file: service.file,
    log_file: service.log,
    port,
    running,
    pair_url: pair.url,
    node_version_manager: manager,
  };
  const warning = manager
    ? `nocal runs here from a Node.js that ${manager} manages (${host.execPath}). The background service keeps that path, so switching or removing that Node version can stop it from starting. The nocal binary avoids this. ${binaryInstall(host.platform)}`
    : null;
  return { output, warning };
}

/** The caution when the companion did not answer after install. */
export function notAnswering(output: Pick<AgentInstallOutput, "port" | "log_file">): string {
  return `The companion did not answer on port ${output.port} yet. Check its log: ${output.log_file}. If another program uses that port, run \`nocal agent status\`.`;
}

async function install(ctx: CommandContext, flags: ServeFlags, agent: AgentRuntime, host: Host, program: Command): Promise<void> {
  // It changes what starts at login, so only the person runs it.
  const marker = agentRun(ctx.runtime.env);
  if (marker) throw agentNotAllowed("nocal agent install", marker);
  const service = companionService(ctx, agent, host);
  if (!service) {
    throw new CliError("`nocal agent install` works on macOS, Linux and Windows only. Run `nocal agent serve` instead.", {
      code: "install_failed",
      exitCode: ExitCode.Error,
    });
  }
  const done = await installCompanion(ctx, flags, host, service, program.opts<GlobalOptions>());
  const pen = Pen.for(ctx.runtime.stderr, ctx.runtime.env);
  if (done.warning) ctx.output().note(pen.caution(done.warning));
  ctx.output().result(done.output, (r) =>
    [
      r.running ? "Installed the nocal agent companion. It starts at login and stays on." : "Registered the nocal agent companion to start at login.",
      `  ${SERVICE_NAMES[r.service]}: ${r.service_file}`,
      `  Log: ${r.log_file}`,
      ...(r.running ? [`  Listening on http://127.0.0.1:${r.port}`] : []),
    ].join("\n"),
  );
  if (!done.output.running) ctx.output().note(pen.caution(notAnswering(done.output)));
  await openPair(ctx, done.output.pair_url, flags.open !== false);
}

async function uninstall(ctx: CommandContext, agent: AgentRuntime, host: Host, flags: { keepPairing?: boolean }): Promise<void> {
  const marker = agentRun(ctx.runtime.env);
  if (marker) throw agentNotAllowed("nocal agent uninstall", marker);
  const service = companionService(ctx, agent, host);
  if (!service) throw usageError("`nocal agent uninstall` works on macOS, Linux and Windows. Stop `nocal agent serve` with Ctrl-C.");
  const was = await service.uninstall();
  const removed = flags.keepPairing ? 0 : await revokeAll(configDir(ctx.runtime.env));
  const result: AgentUninstallOutput = {
    was_registered: was,
    service: service.kind,
    service_name: service.name,
    service_file: service.file,
    pairings_removed: removed,
  };
  ctx.output().result(result, (r) =>
    [
      r.was_registered ? "Removed the nocal agent companion. It no longer starts at login." : "The nocal agent companion was not registered.",
      flags.keepPairing ? "Kept the paired browsers." : `Removed ${r.pairings_removed} paired browser(s).`,
    ].join("\n"),
  );
}

/** The registered always-on service, or null. */
export async function registeredService(ctx: CommandContext, agent: AgentRuntime, host: Host): Promise<Service | null> {
  const service = companionService(ctx, agent, host);
  return service && (await service.registered()) ? service : null;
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
    service_name: service?.name ?? null,
    service_file: service?.file ?? null,
    log_file: service?.log ?? null,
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
        : "Always on: no. Run `nocal agent install` to start it at login.",
      r.running
        ? `Running: yes, on ${r.url}${r.version ? ` (nocal ${r.version})` : ""}`
        : r.registered
          ? `Running: no, nothing answers on ${r.url}. Check the log: ${r.log_file}`
          : `Running: no, nothing answers on ${r.url}.`,
      r.paired
        ? `Paired: ${r.pairings} browser(s). To connect another browser: nocal agent pair`
        : "Paired: no. To connect a browser: nocal agent pair",
    ].join("\n"),
  );
}

async function unpair(ctx: CommandContext): Promise<void> {
  const removed = await revokeAll(configDir(ctx.runtime.env));
  const result: AgentUnpairOutput = { pairings_removed: removed };
  ctx.output().result(result, (r) => `Removed ${r.pairings_removed} paired browser(s). Run \`nocal agent pair\` to pair again.`);
}

async function pair(ctx: CommandContext, flags: ServeFlags): Promise<void> {
  const port = parsePort(flags.port);
  const made = await newPair(ctx, flags, port);
  // The check the web app makes before it sends the code.
  const who = await checkListener(ctx, port, made.code);
  if (who === "other") throw someoneElse(port);
  const result: AgentPairOutput = { pair_url: made.url, expires_at: new Date(made.expiresAt).toISOString() };
  ctx.output().result(result, () => "Made a new pair code. It works once, for 10 minutes.");
  if (who === "none") {
    ctx.output().note(
      Pen.for(ctx.runtime.stderr, ctx.runtime.env).caution(
        `Nothing answers on port ${port}. Start the companion (\`nocal agent install\`), then open this link to pair:\n  ${made.url}`,
      ),
    );
    return;
  }
  await openPair(ctx, made.url, flags.open !== false);
}

export const agentCommand: CommandModule = (program, ctx) => {
  const agent = () => agentRuntime(ctx.runtime.agent);
  const host = () => ctx.runtime.host ?? nodeHost();
  const group = program
    .command("agent")
    .description("Run nocal's agent through Claude Code, Codex or Gemini CLI on this computer: the companion for the nocal web app, and the engines `nocal ask` uses");

  addServeOptions(
    group
      .command("serve")
      .description("Run the local agent companion in this terminal (127.0.0.1 only)"),
  )
    .addOption(new Option(SERVICE_FLAG, "Started by the login service").hideHelp())
    .action(async (flags: ServeFlags) => serve(ctx, flags, agent()));

  addServeOptions(
    group
      .command("install")
      .description("Keep the companion always on (starts at login on macOS, Linux and Windows), then pair the web app"),
  ).action(async (flags: ServeFlags) => install(ctx, flags, agent(), host(), program));

  group
    .command("uninstall")
    .description("Stop the always-on companion, remove its login service and its pairings")
    .option("--keep-pairing", "Keep the paired browsers")
    .action(async (flags: { keepPairing?: boolean }) => uninstall(ctx, agent(), host(), flags));

  group
    .command("status")
    .description("Show whether the companion starts at login, is running and is paired")
    .option("--port <port>", `The companion's port (default: the installed one, else ${DEFAULT_COMPANION_PORT})`)
    .action(async (flags: { port?: string }) => status(ctx, agent(), host(), flags));

  group
    .command("unpair")
    .description("Remove every paired browser and any open pair code")
    .action(async () => unpair(ctx));

  group
    .command("pair")
    .description("Pair the web app with the running companion (opens a one-time link)")
    .option("--port <port>", `The companion's port (default ${DEFAULT_COMPANION_PORT})`)
    .option("--app-url <url>", `The nocal web app to pair (default ${PRODUCTION_APP_ORIGIN})`)
    .option("--no-open", "Print the pair link instead of opening the browser")
    .action(async (flags: ServeFlags) => pair(ctx, flags));

  group
    .command("engines")
    .description("List the engines `nocal ask` can use (Claude Code, Codex, Gemini CLI): installed, logged in, ready, and their models")
    .option("--engine <name>", "Only this engine: claude, codex or gemini")
    .action(async (flags: { engine?: string }) => listEngines(ctx, flags));

  group
    .command("test")
    .description("Check that an engine runs headless: one tiny prompt, one small model call; never calls nocal")
    .option("--engine <name>", "The engine: claude, codex or gemini (default: the first ready one)")
    .option("--model <name>", "The model the engine uses (default: its own)")
    .action(async (flags: { engine?: string; model?: string }) => testEngine(ctx, flags));
};
