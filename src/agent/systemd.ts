/**
 * Keeps the companion always on, on Linux, as a systemd user service: it
 * starts when the user logs in (WantedBy=default.target), systemd restarts
 * it when it fails (Restart=on-failure, at most 5 times in 5 minutes), and it
 * logs to ~/.local/state/nocal/nocal-agent.log.
 */
import { join } from "node:path";
import type { Env } from "../config.js";

export const SYSTEMD_UNIT = "nocal-agent.service";

/** `$XDG_CONFIG_HOME/systemd/user/nocal-agent.service`, else under ~/.config. */
export function unitPath(home: string, env: Env): string {
  return join(env.XDG_CONFIG_HOME || join(home, ".config"), "systemd", "user", SYSTEMD_UNIT);
}

/** `$XDG_STATE_HOME/nocal/nocal-agent.log`, else under ~/.local/state. */
export function systemdLogPath(home: string, env: Env): string {
  return join(env.XDG_STATE_HOME || join(home, ".local", "state"), "nocal", "nocal-agent.log");
}

function noNewline(value: string): string {
  if (/[\r\n\0]/.test(value)) throw new Error(`A value for the systemd unit has a line break: ${JSON.stringify(value)}`);
  return value;
}

/** `%` starts a systemd specifier, so it is doubled everywhere. */
const specifiers = (value: string): string => noNewline(value).replace(/%/g, "%%");

/**
 * One word for ExecStart=, in double quotes. Inside the quotes systemd reads
 * C escapes, expands `%` specifiers and `$VAR`: all are escaped.
 */
export function execWord(value: string): string {
  return `"${specifiers(value).replace(/\\/g, "\\\\").replace(/"/g, '\\"').replace(/\$/g, "$$$$")}"`;
}

/** `Environment="KEY=value"`, quoted and escaped. Environment= does not expand `$`. */
function environmentLine(key: string, value: string): string {
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(key)) throw new Error(`Not an environment variable name: ${key}`);
  return `Environment="${specifiers(`${key}=${value}`).replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
}

export interface UnitOptions {
  /** The full command: node and the CLI's script (or the binary), then `agent serve ...`. */
  programArguments: readonly string[];
  logFile: string;
  env: Readonly<Record<string, string>>;
}

/** The systemd user unit. Every value is quoted and escaped. */
export function buildUnit(options: UnitOptions): string {
  const log = specifiers(options.logFile);
  return [
    "# The nocal agent companion. `nocal agent install` wrote this file;",
    "# `nocal agent uninstall` removes it.",
    "[Unit]",
    "Description=nocal agent companion for the nocal web app",
    // Stop trying after 5 failed starts in 5 minutes, such as when another program holds the port.
    "StartLimitIntervalSec=300",
    "StartLimitBurst=5",
    "",
    "[Service]",
    "Type=simple",
    `ExecStart=${options.programArguments.map(execWord).join(" ")}`,
    ...Object.entries(options.env).map(([k, v]) => environmentLine(k, v)),
    "Restart=on-failure",
    "RestartSec=5",
    `StandardOutput=append:${log}`,
    `StandardError=append:${log}`,
    "",
    "[Install]",
    "WantedBy=default.target",
    "",
  ].join("\n");
}
