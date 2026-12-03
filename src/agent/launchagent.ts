/**
 * Keeps the companion always on, on macOS, as a per-user LaunchAgent: it
 * starts at login (RunAtLoad), launchd starts it again when it fails
 * (KeepAlive with SuccessfulExit false), and it logs to
 * ~/Library/Logs/nocal-agent.log.
 */
import { join } from "node:path";
import type { Exec } from "./service.js";
import { xmlEscape as xml } from "./xml.js";

export const LAUNCH_AGENT_LABEL = "app.nocal.agent";
export const LOG_FILE_NAME = "nocal-agent.log";

export function plistPath(home: string): string {
  return join(home, "Library", "LaunchAgents", `${LAUNCH_AGENT_LABEL}.plist`);
}

export function logPath(home: string): string {
  return join(home, "Library", "Logs", LOG_FILE_NAME);
}

export interface PlistOptions {
  /** The full command: node, the CLI's script, then `agent serve ...`. */
  programArguments: readonly string[];
  logFile: string;
  /** Environment for the companion, such as PATH and NOCAL_CONFIG_DIR. */
  env: Readonly<Record<string, string>>;
}

/**
 * The LaunchAgent plist. Every value is XML-escaped. launchd starts the
 * companion again only when it fails: a clean exit (another companion
 * already has the port) ends it.
 */
export function buildPlist(options: PlistOptions): string {
  const args = options.programArguments.map((a) => `    <string>${xml(a)}</string>`).join("\n");
  const env = Object.entries(options.env)
    .map(([k, v]) => `    <key>${xml(k)}</key>\n    <string>${xml(v)}</string>`)
    .join("\n");
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${LAUNCH_AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
${args}
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>ProcessType</key>
  <string>Background</string>
  <key>StandardOutPath</key>
  <string>${xml(options.logFile)}</string>
  <key>StandardErrorPath</key>
  <string>${xml(options.logFile)}</string>
  <key>EnvironmentVariables</key>
  <dict>
${env}
  </dict>
</dict>
</plist>
`;
}

/** `gui/<uid>`: the logged-in user's launchd domain. */
export function guiDomain(uid: number): string {
  return `gui/${uid}`;
}

const target = (uid: number) => `${guiDomain(uid)}/${LAUNCH_AGENT_LABEL}`;

const defaultSleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** How long `bootout` may take to finish. */
const BOOTOUT_WAIT_MS = 5_000;

/**
 * Unloads the LaunchAgent and waits until launchd has let it go (5 s at
 * most). `bootout` can return before the job is gone, and a `bootstrap` too
 * soon after fails with exit 5 or 37. Returns whether one was loaded.
 */
export async function unloadLaunchAgent(exec: Exec, uid: number, sleep = defaultSleep): Promise<boolean> {
  const result = await exec("launchctl", ["bootout", target(uid)]);
  if (result.code !== 0) return false;
  const deadline = Date.now() + BOOTOUT_WAIT_MS;
  while ((await exec("launchctl", ["print", target(uid)])).code === 0 && Date.now() < deadline) await sleep(100);
  return true;
}

/** Loads (or reloads) the LaunchAgent at `plist`. Throws with launchctl's message when it fails. */
export async function loadLaunchAgent(exec: Exec, uid: number, plist: string): Promise<void> {
  // Unload an older copy first; it is fine when none is loaded.
  await unloadLaunchAgent(exec, uid);
  const result = await exec("launchctl", ["bootstrap", guiDomain(uid), plist]);
  if (result.code !== 0) {
    throw new Error(`launchctl bootstrap failed: ${(result.stderr || result.stdout).trim() || `exit ${result.code}`}`);
  }
}

/** Stops the running companion and starts it again (`kickstart -k`). */
export async function restartLaunchAgent(exec: Exec, uid: number): Promise<{ code: number; stdout: string; stderr: string }> {
  return exec("launchctl", ["kickstart", "-k", target(uid)]);
}
