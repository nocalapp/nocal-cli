/**
 * The always-on companion, one way per OS: a LaunchAgent on macOS, a systemd
 * user service on Linux and a Scheduled Task on Windows. Every call this file
 * makes to launchctl, systemctl, schtasks, netstat or taskkill goes through
 * `exec`, so tests pass a fake and never touch the real ones.
 */
import { realpathSync } from "node:fs";
import { access, mkdir, readFile, rm } from "node:fs/promises";
import { dirname } from "node:path";
import type { Env } from "../config.js";
import type { Host } from "../context.js";
import { writePrivateText } from "../private-file.js";
import { installMethod } from "../update.js";
import { LAUNCH_AGENT_LABEL, buildPlist, guiDomain, loadLaunchAgent, logPath, plistPath, restartLaunchAgent, unloadLaunchAgent } from "./launchagent.js";
import { buildScript, buildTaskXml, listenerPids, scriptPath, taskLogPath, TASK_NAME, taskUser, taskXmlPath, utf16 } from "./schtasks.js";
import { SYSTEMD_UNIT, buildUnit, systemdLogPath, unitPath } from "./systemd.js";

/** How the companion stays on. Public contract (the `service` field): add values only. */
export type ServiceKind = "launch_agent" | "systemd" | "scheduled_task";

/** Runs a program (never through a shell) and gives its exit code and output. */
export type Exec = (command: string, args: readonly string[]) => Promise<{ code: number; stdout: string; stderr: string }>;

/**
 * The flag every service file passes to `agent serve`. With it, a clean exit
 * (0) means "another nocal companion already has the port", so the service
 * manager does not start it again and again.
 */
export const SERVICE_FLAG = "--service";

/**
 * The command that runs this nocal again, for the service: the binary
 * alone, or node and the CLI's script. Refuses a one-off run (npx, pnpm dlx,
 * yarn dlx, bunx): its cache can be deleted, and then the companion would stop
 * starting.
 */
export function selfCommand(host: Pick<Host, "execPath" | "scriptPath">): string[] {
  const method = installMethod(host);
  if (method === "npx") {
    throw new Error("This nocal runs from the npx cache. Install it first (`npm install -g @nocal/cli`), then run `nocal agent install`.");
  }
  if (method === "binary") return [host.execPath];
  if (!host.scriptPath) throw new Error("Could not tell where the nocal CLI is installed.");
  return [host.execPath, host.scriptPath];
}

export interface ServiceSpec {
  /** The full command: node and the CLI's script (or the binary), then `agent serve ...`. */
  programArguments: readonly string[];
  /** Environment for the companion, such as PATH and NOCAL_CONFIG_DIR. */
  env: Readonly<Record<string, string>>;
}

export interface ServiceDeps {
  home: string;
  env: Env;
  uid: number;
  exec: Exec;
  /** True when the nocal companion answers on 127.0.0.1:`port`. Windows uses it before it stops a process. */
  isCompanion: (port: number) => Promise<boolean>;
}

export interface Service {
  kind: ServiceKind;
  /** The LaunchAgent label, the systemd unit or the task name. */
  name: string;
  /** The file that defines the service: the plist, the unit or the task's script. */
  file: string;
  log: string;
  /** Write the files, register the service and start it (or restart it). Throws with a message for the person. */
  install(spec: ServiceSpec): Promise<void>;
  /** Stop the service and remove its files. True when it was registered or its file was there. */
  uninstall(): Promise<boolean>;
  /** True when the OS knows the service. */
  registered(): Promise<boolean>;
  /** Stop the running companion and start it again, for example after `nocal update`. Throws when it fails. */
  restart(): Promise<void>;
  /**
   * Windows only: stop the running companion and leave it stopped, so its
   * program file can be removed. `restart()` starts it again.
   */
  stop?(): Promise<void>;
}

/** No systemd user session: containers, WSL1 and some minimal systems. Install fails with this. */
export class NoSystemdError extends Error {}

const exists = (file: string) =>
  access(file).then(
    () => true,
    () => false,
  );

/** The `--port` the service file passes to `agent serve`, or undefined. */
export async function installedPort(file: string): Promise<number | undefined> {
  const text = await serviceText(file);
  if (text === undefined) return undefined;
  const match = /--port(?:<\/string>\s*<string>|"*\s+"*)(\d{4,5})\b/.exec(text);
  return match ? Number(match[1]) : undefined;
}

/** The service file as text. The Windows script is UTF-16 with a byte order mark. */
async function serviceText(file: string): Promise<string | undefined> {
  const bytes = await readFile(file).catch(() => undefined);
  if (!bytes) return undefined;
  return bytes[0] === 0xff && bytes[1] === 0xfe ? bytes.subarray(2).toString("utf16le") : bytes.toString("utf8");
}

/** The text of one quoted ExecStart= word: `\x` is x, `$$` is $, `%%` is %. */
function unitWord(word: string): string {
  let out = "";
  for (let i = 0; i < word.length; i++) {
    const c = word[i]!;
    const next = word[i + 1];
    if (c === "\\" && next !== undefined) {
      out += next;
      i++;
    } else if ((c === "$" || c === "%") && next === c) {
      out += c;
      i++;
    } else {
      out += c;
    }
  }
  return out;
}

const XML_TEXT: Record<string, string> = { "&lt;": "<", "&gt;": ">", "&quot;": '"', "&apos;": "'", "&amp;": "&" };

/**
 * The command a service file starts, as `nocal agent install` wrote it:
 * the plist's ProgramArguments, the unit's ExecStart= words, or the words
 * the Windows script runs. Empty when the text has none.
 */
export function programIn(text: string, kind: ServiceKind): string[] {
  if (kind === "launch_agent") {
    const array = /<key>ProgramArguments<\/key>\s*<array>([\s\S]*?)<\/array>/.exec(text)?.[1] ?? "";
    return [...array.matchAll(/<string>([^<]*)<\/string>/g)].map((m) => m[1]!.replace(/&(?:lt|gt|quot|apos|amp);/g, (e) => XML_TEXT[e]!));
  }
  if (kind === "systemd") {
    const line = text.split(/\r?\n/).find((l) => l.startsWith("ExecStart=")) ?? "";
    return [...line.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map((m) => unitWord(m[1]!));
  }
  const literal = /sh\.Run\("((?:[^"]|"")*)", 0, True\)/.exec(text)?.[1];
  if (literal === undefined) return [];
  const line = literal.replace(/""/g, '"');
  const prefix = 'cmd.exe /d /s /c "';
  if (!line.startsWith(prefix)) return [];
  const words = line.slice(prefix.length).split(" >> ")[0]!;
  return [...words.matchAll(/"([^"]*)"/g)].map((m) => m[1]!);
}

function realFile(file: string): string | undefined {
  try {
    return realpathSync(file);
  } catch {
    return undefined;
  }
}

/**
 * True when the service starts `file`: the binary, or node with the CLI's
 * script as its next word. Another nocal's companion shares the service's
 * name, so `nocal update` restarts the companion only when this is true.
 */
export async function serviceRuns(service: Pick<Service, "file" | "kind">, file: string): Promise<boolean> {
  const own = realFile(file);
  const text = own === undefined ? undefined : await serviceText(service.file);
  if (text === undefined) return false;
  return programIn(text, service.kind)
    .slice(0, 2)
    .some((word) => word !== "" && realFile(word) === own);
}

const why = (r: { code: number; stdout: string; stderr: string }) => (r.stderr || r.stdout).trim() || `exit ${r.code}`;

function launchAgent(d: ServiceDeps): Service {
  const file = plistPath(d.home);
  const log = logPath(d.home);
  return {
    kind: "launch_agent",
    name: LAUNCH_AGENT_LABEL,
    file,
    log,
    async install(spec) {
      await mkdir(dirname(log), { recursive: true });
      await writePrivateText(file, buildPlist({ programArguments: spec.programArguments, logFile: log, env: spec.env }));
      await loadLaunchAgent(d.exec, d.uid, file);
    },
    async uninstall() {
      const wasLoaded = await unloadLaunchAgent(d.exec, d.uid);
      const hadFile = await exists(file);
      await rm(file, { force: true });
      return wasLoaded || hadFile;
    },
    async registered() {
      return (await d.exec("launchctl", ["print", `${guiDomain(d.uid)}/${LAUNCH_AGENT_LABEL}`])).code === 0;
    },
    async restart() {
      const result = await restartLaunchAgent(d.exec, d.uid);
      if (result.code !== 0) throw new Error(`launchctl kickstart failed: ${why(result)}`);
    },
  };
}

function systemd(d: ServiceDeps): Service {
  const file = unitPath(d.home, d.env);
  const log = systemdLogPath(d.home, d.env);
  const systemctl = (...args: string[]) => d.exec("systemctl", ["--user", ...args]);
  return {
    kind: "systemd",
    name: SYSTEMD_UNIT,
    file,
    log,
    async install(spec) {
      // Is there a systemd user session to register with?
      const session = await systemctl("show-environment");
      if (session.code !== 0) {
        throw new NoSystemdError(
          `There is no systemd user session here (${why(session)}), so the companion can't start at login. This is common in containers and WSL1. Run \`nocal agent serve\` instead, and keep that terminal open.`,
        );
      }
      const replacing = await exists(file);
      const unit = buildUnit({ programArguments: spec.programArguments, logFile: log, env: spec.env });
      await mkdir(dirname(log), { recursive: true });
      await writePrivateText(file, unit);
      // Clear a start limit hit earlier (StartLimitBurst), or systemd refuses to start it for 5 minutes.
      await systemctl("reset-failed", SYSTEMD_UNIT);
      for (const args of [["daemon-reload"], ["enable", "--now", SYSTEMD_UNIT], ...(replacing ? [["restart", SYSTEMD_UNIT]] : [])]) {
        const result = await systemctl(...args);
        if (result.code !== 0) throw new Error(`systemctl --user ${args.join(" ")} failed: ${why(result)}`);
      }
    },
    async uninstall() {
      const disabled = (await systemctl("disable", "--now", SYSTEMD_UNIT)).code === 0;
      const hadFile = await exists(file);
      await rm(file, { force: true });
      if (hadFile) await systemctl("daemon-reload");
      return disabled || hadFile;
    },
    async registered() {
      return (await systemctl("is-enabled", SYSTEMD_UNIT)).code === 0;
    },
    async restart() {
      await systemctl("reset-failed", SYSTEMD_UNIT);
      const result = await systemctl("restart", SYSTEMD_UNIT);
      if (result.code !== 0) throw new Error(`systemctl --user restart failed: ${why(result)}`);
    },
  };
}

function scheduledTask(d: ServiceDeps): Service {
  const file = scriptPath(d.home, d.env);
  const xmlFile = taskXmlPath(d.home, d.env);
  const log = taskLogPath(d.home, d.env);
  const schtasks = (...args: string[]) => d.exec("schtasks", args);

  /**
   * End the task, then stop the companion it started. Ending the task stops
   * wscript, not the program it runs, so find the process on the port and
   * stop it, but only when the nocal companion answers there.
   */
  async function stop(): Promise<void> {
    const port = await installedPort(file);
    await schtasks("/End", "/TN", TASK_NAME);
    if (port === undefined || !(await d.isCompanion(port))) return;
    const netstat = await d.exec("netstat", ["-ano", "-p", "TCP"]);
    for (const pid of listenerPids(netstat.stdout, port)) await d.exec("taskkill", ["/PID", String(pid), "/T", "/F"]);
  }

  return {
    kind: "scheduled_task",
    name: TASK_NAME,
    file,
    log,
    async install(spec) {
      const user = taskUser(d.env);
      const script = buildScript({ programArguments: spec.programArguments, logFile: log, env: spec.env });
      const task = buildTaskXml({ user, script: file });
      if (await exists(file)) await stop();
      await writePrivateText(file, utf16(script));
      await writePrivateText(xmlFile, utf16(task));
      const created = await schtasks("/Create", "/XML", xmlFile, "/TN", TASK_NAME, "/F");
      if (created.code !== 0) throw new Error(`schtasks /Create failed: ${why(created)}`);
      const started = await schtasks("/Run", "/TN", TASK_NAME);
      if (started.code !== 0) throw new Error(`schtasks /Run failed: ${why(started)}`);
    },
    async uninstall() {
      const hadFile = await exists(file);
      await stop();
      const deleted = (await schtasks("/Delete", "/TN", TASK_NAME, "/F")).code === 0;
      await rm(file, { force: true });
      await rm(xmlFile, { force: true });
      return deleted || hadFile;
    },
    async registered() {
      return (await schtasks("/Query", "/TN", TASK_NAME)).code === 0;
    },
    async restart() {
      await stop();
      const started = await schtasks("/Run", "/TN", TASK_NAME);
      if (started.code !== 0) throw new Error(`schtasks /Run failed: ${why(started)}`);
    },
    stop,
  };
}

/** The always-on service for this OS, or null where nocal has none. */
export function serviceFor(platform: NodeJS.Platform, deps: ServiceDeps): Service | null {
  if (platform === "darwin") return launchAgent(deps);
  if (platform === "linux") return systemd(deps);
  if (platform === "win32") return scheduledTask(deps);
  return null;
}

/** Names for people. */
export const SERVICE_NAMES: Readonly<Record<ServiceKind, string>> = {
  launch_agent: "LaunchAgent",
  systemd: "systemd user service",
  scheduled_task: "Scheduled Task",
};

/**
 * The Node version manager that owns `path`, or null. A service that runs a
 * Node from one of these breaks when the person switches or removes that
 * Node version.
 */
export function nodeVersionManager(path: string): string | null {
  const p = path.replace(/\\/g, "/");
  if (/\/\.nvm\/versions\/|\/nvm\/v\d/i.test(p)) return "nvm";
  if (/\/fnm\/node-versions\/|fnm_multishells|\/\.fnm\//i.test(p)) return "fnm";
  if (/\/\.volta\/tools\//i.test(p)) return "volta";
  if (/\/\.asdf\/installs\//i.test(p)) return "asdf";
  if (/\/mise\/installs\//i.test(p)) return "mise";
  return null;
}
