/**
 * Keeps the companion always on, on Windows, as a per-user Scheduled Task
 * (no admin): it starts at logon and runs a small VBScript with wscript.exe,
 * so no console window shows. The script runs the companion hidden and starts
 * it again 10 seconds after it fails. Its log is
 * %LOCALAPPDATA%\nocal\nocal-agent.log.
 */
import { join } from "node:path";
import type { Env } from "../config.js";

export const TASK_NAME = "nocal agent";

/** The folder for the task's files: %LOCALAPPDATA%\nocal, else under the home folder. */
export function taskDir(home: string, env: Env): string {
  return join(env.LOCALAPPDATA || join(home, "AppData", "Local"), "nocal");
}

/** The task definition `schtasks /Create /XML` reads. */
export function taskXmlPath(home: string, env: Env): string {
  return join(taskDir(home, env), "nocal-agent-task.xml");
}

/** The script the task runs. */
export function scriptPath(home: string, env: Env): string {
  return join(taskDir(home, env), "nocal-agent.vbs");
}

export function taskLogPath(home: string, env: Env): string {
  return join(taskDir(home, env), "nocal-agent.log");
}

/** `DOMAIN\user` for the logon trigger, so it fires for this user only (other users would need admin). */
export function taskUser(env: Env): string {
  const user = env.USERNAME;
  if (!user) throw new Error("USERNAME is not set, so the task cannot name your account.");
  return env.USERDOMAIN ? `${env.USERDOMAIN}\\${user}` : user;
}

const xml = (text: string): string =>
  text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&apos;");

/**
 * One word of the cmd.exe line, in double quotes. cmd expands `%VAR%` even
 * inside quotes, and a path or URL never needs `"`, `%` or a line break, so
 * those are refused.
 */
export function cmdWord(value: string): string {
  if (/["%\r\n\0]/.test(value)) throw new Error(`Can't put this value in the Windows task: ${JSON.stringify(value)}`);
  return `"${value}"`;
}

/** A VBScript string literal: `"` is doubled. */
const vbsString = (value: string): string => {
  if (/[\r\n\0]/.test(value)) throw new Error(`Can't put this value in the Windows task: ${JSON.stringify(value)}`);
  return `"${value.replace(/"/g, '""')}"`;
};

export interface ScriptOptions {
  /** The full command: node and the CLI's script (or nocal.exe), then `agent serve ...`. */
  programArguments: readonly string[];
  logFile: string;
  env: Readonly<Record<string, string>>;
}

/**
 * The VBScript: set the env, then run the companion with no window
 * (`Run ..., 0, True` waits for it). A clean exit (0) ends the loop; a
 * failure starts it again after 10 seconds, like launchd's KeepAlive.
 */
export function buildScript(options: ScriptOptions): string {
  // `cmd /s /c ""prog" args >> "log" 2>&1"`: /s strips the outer quotes only.
  const line = `cmd.exe /d /s /c "${options.programArguments.map(cmdWord).join(" ")} >> ${cmdWord(options.logFile)} 2>&1"`;
  const env = Object.entries(options.env).map(([k, v]) => {
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(k)) throw new Error(`Not an environment variable name: ${k}`);
    return `env(${vbsString(k)}) = ${vbsString(v)}`;
  });
  return [
    "' The nocal agent companion. `nocal agent install` wrote this file;",
    "' `nocal agent uninstall` removes it.",
    "Option Explicit",
    "Dim sh, env, code",
    'Set sh = CreateObject("WScript.Shell")',
    'Set env = sh.Environment("Process")',
    ...env,
    "Do",
    `  code = sh.Run(${vbsString(line)}, 0, True)`,
    "  If code = 0 Then Exit Do",
    "  WScript.Sleep 10000",
    "Loop",
    "",
  ].join("\r\n");
}

export interface TaskOptions {
  /** `DOMAIN\user`: see taskUser(). */
  user: string;
  /** The VBScript the task runs. */
  script: string;
}

/**
 * The task: at this user's logon, with the user's normal rights
 * (LeastPrivilege), no time limit (the default stops a task after 3 days),
 * on battery too, one copy at a time, and restarted every minute if it
 * fails to start.
 */
export function buildTaskXml(options: TaskOptions): string {
  const user = xml(options.user);
  return `<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>The nocal agent companion: lets the nocal web app use Claude Code, Codex or Gemini CLI on this computer.</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>${user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>${user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>999</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>wscript.exe</Command>
      <Arguments>//B //Nologo ${xml(cmdWord(options.script))}</Arguments>
    </Exec>
  </Actions>
</Task>
`;
}

/** UTF-16 LE with a byte order mark: what schtasks and wscript read for any user name or path. */
export function utf16(text: string): Uint8Array {
  return Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(text, "utf16le")]);
}

/** The process ids that listen on 127.0.0.1:`port`, from `netstat -ano -p TCP`. */
export function listenerPids(netstat: string, port: number): number[] {
  const pids = new Set<number>();
  for (const line of netstat.split(/\r?\n/)) {
    const cols = line.trim().split(/\s+/);
    // Proto, Local Address, Foreign Address, State, PID. The state word is
    // translated on other Windows languages; a listener's foreign address is 0.0.0.0:0.
    if (cols.length < 5 || cols[0] !== "TCP" || cols[2] !== "0.0.0.0:0") continue;
    if (cols[1] !== `127.0.0.1:${port}`) continue;
    const pid = Number(cols[4]);
    if (Number.isInteger(pid) && pid > 0) pids.add(pid);
  }
  return [...pids];
}
