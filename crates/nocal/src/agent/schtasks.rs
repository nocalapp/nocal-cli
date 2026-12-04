//! Keeps the companion always on, on Windows, as a per-user Scheduled Task
//! (no admin): it starts at logon and runs a small VBScript with wscript.exe,
//! so no console window shows. The script runs the companion hidden and
//! starts it again 10 seconds after it fails. Its log is
//! %LOCALAPPDATA%\nocal\nocal-agent.log. Port of `src/agent/schtasks.ts`.

use super::systemd::is_env_name;
use super::xml::xml_escape as xml;
use crate::config::{Env, env_value};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const TASK_NAME: &str = "nocal agent";

/// The folder for the task's files: %LOCALAPPDATA%\nocal, else under the home folder.
pub fn task_dir(home: &Path, env: &Env) -> PathBuf {
    env_value(env, "LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Local"))
        .join("nocal")
}

/// The task definition `schtasks /Create /XML` reads.
pub fn task_xml_path(home: &Path, env: &Env) -> PathBuf {
    task_dir(home, env).join("nocal-agent-task.xml")
}

/// The script the task runs.
pub fn script_path(home: &Path, env: &Env) -> PathBuf {
    task_dir(home, env).join("nocal-agent.vbs")
}

pub fn task_log_path(home: &Path, env: &Env) -> PathBuf {
    task_dir(home, env).join("nocal-agent.log")
}

/// `DOMAIN\user` for the logon trigger, so it fires for this user only
/// (other users would need admin).
pub fn task_user(env: &Env) -> Result<String, String> {
    let Some(user) = env_value(env, "USERNAME") else {
        return Err("USERNAME is not set, so the task cannot name your account.".to_string());
    };
    Ok(match env_value(env, "USERDOMAIN") {
        Some(domain) => format!("{domain}\\{user}"),
        None => user.to_string(),
    })
}

fn refused(value: &str) -> String {
    format!(
        "Can't put this value in the Windows task: {}",
        crate::js::stringify(&Value::String(value.to_string()))
    )
}

/// One word of the cmd.exe line, in double quotes. cmd expands `%VAR%` even
/// inside quotes, and a path or URL never needs `"`, `%` or a line break, so
/// those are refused.
pub fn cmd_word(value: &str) -> Result<String, String> {
    if value.contains(['"', '%', '\r', '\n', '\0']) {
        return Err(refused(value));
    }
    Ok(format!("\"{value}\""))
}

/// A VBScript string literal: `"` is doubled.
fn vbs_string(value: &str) -> Result<String, String> {
    if value.contains(['\r', '\n', '\0']) {
        return Err(refused(value));
    }
    Ok(format!("\"{}\"", value.replace('"', "\"\"")))
}

/// The VBScript: set the env, then run the companion with no window
/// (`Run ..., 0, True` waits for it). A clean exit (0) ends the loop; a
/// failure starts it again after 10 seconds, like launchd's KeepAlive.
pub fn build_script(
    program_arguments: &[String],
    log_file: &str,
    env: &[(String, String)],
) -> Result<String, String> {
    // `cmd /s /c ""prog" args >> "log" 2>&1"`: /s strips the outer quotes only.
    let words = program_arguments
        .iter()
        .map(|a| cmd_word(a))
        .collect::<Result<Vec<_>, _>>()?;
    let line = format!(
        "cmd.exe /d /s /c \"{} >> {} 2>&1\"",
        words.join(" "),
        cmd_word(log_file)?
    );
    let mut lines: Vec<String> = [
        "' The nocal agent companion. `nocal agent install` wrote this file;",
        "' `nocal agent uninstall` removes it.",
        "Option Explicit",
        "Dim sh, env, code",
        "Set sh = CreateObject(\"WScript.Shell\")",
        "Set env = sh.Environment(\"Process\")",
    ]
    .map(String::from)
    .to_vec();
    for (k, v) in env {
        if !is_env_name(k) {
            return Err(format!("Not an environment variable name: {k}"));
        }
        lines.push(format!("env({}) = {}", vbs_string(k)?, vbs_string(v)?));
    }
    lines.push("Do".to_string());
    lines.push(format!("  code = sh.Run({}, 0, True)", vbs_string(&line)?));
    for l in [
        "  If code = 0 Then Exit Do",
        "  WScript.Sleep 10000",
        "Loop",
        "",
    ] {
        lines.push(l.to_string());
    }
    Ok(lines.join("\r\n"))
}

/// The task: at this user's logon (`user` is `DOMAIN\user`, see
/// [`task_user`]), with the user's normal rights (LeastPrivilege), no time
/// limit (the default stops a task after 3 days), on battery too, one copy
/// at a time, and restarted every minute if it fails to start. `script` is
/// the VBScript the task runs.
pub fn build_task_xml(user: &str, script: &str) -> Result<String, String> {
    let user = xml(user);
    let arguments = xml(&cmd_word(script)?);
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>The nocal agent companion: lets the nocal web app use Claude Code, Codex or Gemini CLI on this computer.</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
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
      <Arguments>//B //Nologo {arguments}</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    ))
}

/// UTF-16 LE with a byte order mark: what schtasks and wscript read for any
/// user name or path.
pub fn utf16(text: &str) -> Vec<u8> {
    let mut out = vec![0xff, 0xfe];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// The process ids that listen on 127.0.0.1:`port`, from `netstat -ano -p TCP`.
pub fn listener_pids(netstat: &str, port: u16) -> Vec<u32> {
    let local = format!("127.0.0.1:{port}");
    let mut pids = Vec::new();
    for line in netstat.split('\n') {
        let cols: Vec<&str> = line.split_whitespace().collect();
        // Proto, Local Address, Foreign Address, State, PID. The state word is
        // translated on other Windows languages; a listener's foreign address is 0.0.0.0:0.
        if cols.len() < 5 || cols[0] != "TCP" || cols[2] != "0.0.0.0:0" || cols[1] != local {
            continue;
        }
        let Some(pid) = crate::js::number(cols[4]) else {
            continue;
        };
        if pid.fract() == 0.0
            && pid > 0.0
            && pid <= u32::MAX as f64
            && !pids.contains(&(pid as u32))
        {
            pids.push(pid as u32);
        }
    }
    pids
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn script_runs_the_companion_hidden_and_again_after_a_failure() {
        let script = build_script(
            &strings(&[
                "C:\\Program Files\\nodejs\\node.exe",
                "C:\\x\\index.js",
                "agent",
                "serve",
                "--port",
                "47821",
            ]),
            "C:\\Users\\me\\AppData\\Local\\nocal\\nocal-agent.log",
            &[("NOCAL_CONFIG_DIR".into(), "C:\\cfg\"q".into())],
        )
        .unwrap();
        assert!(script.contains(r#"env("NOCAL_CONFIG_DIR") = "C:\cfg""q""#));
        assert!(script.contains(r#"code = sh.Run("cmd.exe /d /s /c """"C:\Program Files\nodejs\node.exe"" ""C:\x\index.js"" ""agent"" ""serve"" ""--port"" ""47821"" >> ""C:\Users\me\AppData\Local\nocal\nocal-agent.log"" 2>&1""", 0, True)"#));
        assert!(script.starts_with("' The nocal agent companion."));
        assert!(script.contains("Option Explicit\r\nDim sh, env, code\r\n"));
        assert!(
            script.ends_with("  If code = 0 Then Exit Do\r\n  WScript.Sleep 10000\r\nLoop\r\n")
        );
    }

    #[test]
    fn task_xml_names_the_user_and_escapes_the_script() {
        let task = build_task_xml("PC\\me", "C:\\a&b\\nocal-agent.vbs").unwrap();
        assert!(
            task.starts_with("<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n<Task version=\"1.2\"")
        );
        assert!(task.contains(
            "<LogonTrigger>\n      <Enabled>true</Enabled>\n      <UserId>PC\\me</UserId>"
        ));
        assert!(task.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(task.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(task.contains("<RestartOnFailure>"));
        assert!(task.contains(
            "<Arguments>//B //Nologo &quot;C:\\a&amp;b\\nocal-agent.vbs&quot;</Arguments>"
        ));
        assert!(task.ends_with("</Task>\n"));
        assert!(build_task_xml("me", "C:\\%x%").is_err());
    }

    #[test]
    fn refuses_percent_quotes_and_line_breaks() {
        assert_eq!(
            cmd_word("C:\\%PATH%").unwrap_err(),
            r#"Can't put this value in the Windows task: "C:\\%PATH%""#
        );
        assert!(cmd_word("a\"b").is_err());
        assert!(cmd_word("a\nb").is_err());
        assert_eq!(cmd_word("C:\\a b").unwrap(), "\"C:\\a b\"");
        assert!(build_script(&[], "C:\\l", &[("A".into(), "x\r".into())]).is_err());
        assert_eq!(
            build_script(&[], "C:\\l", &[("A B".into(), "x".into())]).unwrap_err(),
            "Not an environment variable name: A B"
        );
    }

    #[test]
    fn user_and_paths() {
        let mut env = Env::new();
        assert!(task_user(&env).is_err());
        env.insert("USERNAME".into(), "me".into());
        assert_eq!(task_user(&env).unwrap(), "me");
        env.insert("USERDOMAIN".into(), "PC".into());
        assert_eq!(task_user(&env).unwrap(), "PC\\me");
        let home = Path::new("/h");
        assert_eq!(
            script_path(home, &env),
            Path::new("/h/AppData/Local/nocal/nocal-agent.vbs")
        );
        env.insert("LOCALAPPDATA".into(), "/l".into());
        assert_eq!(
            task_xml_path(home, &env),
            Path::new("/l/nocal/nocal-agent-task.xml")
        );
        assert_eq!(
            task_log_path(home, &env),
            Path::new("/l/nocal/nocal-agent.log")
        );
    }

    #[test]
    fn utf16_has_a_byte_order_mark() {
        assert_eq!(utf16("aé"), [0xff, 0xfe, b'a', 0, 0xe9, 0]);
    }

    #[test]
    fn finds_the_listener_in_any_windows_language() {
        let netstat = [
            "  Proto  Local Address          Foreign Address        State           PID",
            "  TCP    127.0.0.1:47821        0.0.0.0:0              ABHÖREN         4242",
            "  TCP    127.0.0.1:47821        127.0.0.1:50000        ESTABLISHED     4242",
            "  TCP    0.0.0.0:47821          0.0.0.0:0              LISTENING       99",
            "  TCP    127.0.0.1:5000         0.0.0.0:0              LISTENING       7",
            "  TCP    127.0.0.1:47821        0.0.0.0:0              LISTENING       4242",
            "  TCP    127.0.0.1:47821        0.0.0.0:0              LISTENING       0",
            "  TCP    127.0.0.1:47821        0.0.0.0:0              LISTENING       12x",
            "  TCP    127.0.0.1:47821        0.0.0.0:0              LISTENING       77",
        ]
        .join("\r\n");
        assert_eq!(listener_pids(&netstat, 47821), [4242, 77]);
    }
}
