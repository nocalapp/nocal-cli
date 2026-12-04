//! Keeps the companion always on, on macOS, as a per-user LaunchAgent: it
//! starts at login (RunAtLoad), launchd starts it again when it fails
//! (KeepAlive with SuccessfulExit false), and it logs to
//! ~/Library/Logs/nocal-agent.log. Port of `src/agent/launchagent.ts`.

use super::service::{ExecResult, why};
use super::xml::xml_escape as xml;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const LAUNCH_AGENT_LABEL: &str = "app.nocal.agent";
pub const LOG_FILE_NAME: &str = "nocal-agent.log";

pub fn plist_path(home: &Path) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCH_AGENT_LABEL}.plist"))
}

pub fn log_path(home: &Path) -> PathBuf {
    home.join("Library").join("Logs").join(LOG_FILE_NAME)
}

/// The LaunchAgent plist. Every value is XML-escaped. launchd starts the
/// companion again only when it fails: a clean exit (another companion
/// already has the port) ends it.
pub fn build_plist(
    program_arguments: &[String],
    log_file: &str,
    env: &[(String, String)],
) -> String {
    let args = program_arguments
        .iter()
        .map(|a| format!("    <string>{}</string>", xml(a)))
        .collect::<Vec<_>>()
        .join("\n");
    let env = env
        .iter()
        .map(|(k, v)| format!("    <key>{}</key>\n    <string>{}</string>", xml(k), xml(v)))
        .collect::<Vec<_>>()
        .join("\n");
    let log = xml(log_file);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCH_AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{args}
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
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
  <key>EnvironmentVariables</key>
  <dict>
{env}
  </dict>
</dict>
</plist>
"#
    )
}

/// `gui/<uid>`: the logged-in user's launchd domain.
pub fn gui_domain(uid: u32) -> String {
    format!("gui/{uid}")
}

fn target(uid: u32) -> String {
    format!("{}/{LAUNCH_AGENT_LABEL}", gui_domain(uid))
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

/// How long `bootout` may take to finish.
const BOOTOUT_WAIT: Duration = Duration::from_secs(5);

/// Unloads the LaunchAgent and waits until launchd has let it go (5 s at
/// most). `bootout` can return before the job is gone, and a `bootstrap` too
/// soon after fails with exit 5 or 37. Returns whether one was loaded.
pub fn unload_launch_agent(
    exec: &(impl Fn(&str, &[String]) -> ExecResult + ?Sized),
    uid: u32,
    sleep: fn(Duration),
) -> bool {
    let result = exec("launchctl", &strings(&["bootout", &target(uid)]));
    if result.code != 0 {
        return false;
    }
    let deadline = Instant::now() + BOOTOUT_WAIT;
    while exec("launchctl", &strings(&["print", &target(uid)])).code == 0
        && Instant::now() < deadline
    {
        sleep(Duration::from_millis(100));
    }
    true
}

/// Loads (or reloads) the LaunchAgent at `plist`. Errs with launchctl's message when it fails.
pub fn load_launch_agent(
    exec: &(impl Fn(&str, &[String]) -> ExecResult + ?Sized),
    uid: u32,
    plist: &Path,
    sleep: fn(Duration),
) -> Result<(), String> {
    // Unload an older copy first; it is fine when none is loaded.
    unload_launch_agent(exec, uid, sleep);
    let result = exec(
        "launchctl",
        &[
            "bootstrap".to_string(),
            gui_domain(uid),
            plist.display().to_string(),
        ],
    );
    if result.code != 0 {
        return Err(format!("launchctl bootstrap failed: {}", why(&result)));
    }
    Ok(())
}

/// Stops the running companion and starts it again (`kickstart -k`).
pub fn restart_launch_agent(
    exec: &(impl Fn(&str, &[String]) -> ExecResult + ?Sized),
    uid: u32,
) -> ExecResult {
    exec("launchctl", &strings(&["kickstart", "-k", &target(uid)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn plist_escapes_every_value() {
        let plist = build_plist(
            &strings(&["/usr/local/bin/node", "/a&b/<x>.js", "agent", "serve"]),
            "/Users/me/Library/Logs/nocal-agent.log",
            &[("PATH".into(), "/usr/bin".into())],
        );
        assert!(plist.contains("<string>app.nocal.agent</string>"));
        assert!(plist.contains("<string>/a&amp;b/&lt;x&gt;.js</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n  <true/>"));
        assert!(plist.contains(
            "<key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>"
        ));
        assert!(plist.contains(
            "<key>StandardErrorPath</key>\n  <string>/Users/me/Library/Logs/nocal-agent.log</string>"
        ));
        assert!(plist.contains("<key>PATH</key>\n    <string>/usr/bin</string>"));
        assert!(plist.ends_with("</plist>\n"));
    }

    #[test]
    fn bootout_waits_until_launchd_lets_go() {
        let calls: Mutex<Vec<String>> = Mutex::default();
        let prints = Mutex::new(0);
        let exec = |_c: &str, args: &[String]| {
            calls.lock().unwrap().push(args[0].clone());
            let mut code = 0;
            if args[0] == "print" {
                let mut p = prints.lock().unwrap();
                *p += 1;
                code = if *p < 3 { 0 } else { 113 };
            }
            ExecResult {
                code,
                stdout: String::new(),
                stderr: String::new(),
            }
        };
        assert!(unload_launch_agent(&exec, 501, |_| {}));
        assert_eq!(
            *calls.lock().unwrap(),
            ["bootout", "print", "print", "print"]
        );
    }
}
