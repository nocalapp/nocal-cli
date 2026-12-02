/**
 * Keeps the companion always on, on macOS, as a per-user LaunchAgent: it
 * starts at login (RunAtLoad), launchd restarts it if it exits (KeepAlive),
 * and it logs to ~/Library/Logs/nocal-agent.log.
 */
import { join } from "node:path";
import type { Host } from "../context.js";
import { installMethod } from "../update.js";

export const LAUNCH_AGENT_LABEL = "app.nocal.agent";
export const LOG_FILE_NAME = "nocal-agent.log";

export function plistPath(home: string): string {
  return join(home, "Library", "LaunchAgents", `${LAUNCH_AGENT_LABEL}.plist`);
}

export function logPath(home: string): string {
  return join(home, "Library", "Logs", LOG_FILE_NAME);
}

const xml = (text: string): string =>
  text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&apos;");

export interface PlistOptions {
  /** The full command: node, the CLI's script, then `agent serve ...`. */
  programArguments: readonly string[];
  logFile: string;
  /** Environment for the companion, such as PATH and NOCAL_CONFIG_DIR. */
  env: Readonly<Record<string, string>>;
}

/** The LaunchAgent plist. Every value is XML-escaped. */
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
  <true/>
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

export type Exec = (command: string, args: readonly string[]) => Promise<{ code: number; stdout: string; stderr: string }>;

/** `gui/<uid>`: the logged-in user's launchd domain. */
export function guiDomain(uid: number): string {
  return `gui/${uid}`;
}

/** Loads (or reloads) the LaunchAgent at `plist`. Throws with launchctl's message when it fails. */
export async function loadLaunchAgent(exec: Exec, uid: number, plist: string): Promise<void> {
  // Unload an older copy first; it is fine when none is loaded.
  await exec("launchctl", ["bootout", `${guiDomain(uid)}/${LAUNCH_AGENT_LABEL}`]);
  const result = await exec("launchctl", ["bootstrap", guiDomain(uid), plist]);
  if (result.code !== 0) {
    throw new Error(`launchctl bootstrap failed: ${(result.stderr || result.stdout).trim() || `exit ${result.code}`}`);
  }
}

/** Unloads the LaunchAgent. Returns whether one was loaded. */
export async function unloadLaunchAgent(exec: Exec, uid: number): Promise<boolean> {
  const result = await exec("launchctl", ["bootout", `${guiDomain(uid)}/${LAUNCH_AGENT_LABEL}`]);
  return result.code === 0;
}

/**
 * The command that runs this nocal again, for the LaunchAgent: the binary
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
