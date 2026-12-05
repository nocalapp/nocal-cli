//! The Allow prompt: a native dialog on this computer that asks the user
//! to let a web page use the companion (`POST /v1/pair/prompt`).
//!
//! The page's origin is never put into script source. On macOS it is an
//! argument to the AppleScript `on run argv` handler; on Windows it is an
//! environment variable PowerShell reads; on Linux it is one argument to
//! zenity or kdialog (with markup escaped, as both read rich text).
//!
//! The server only talks to the [`Prompter`] trait, so tests use a fake
//! and never show a real dialog.

use super::service::exec_with;
use std::time::Duration;

pub const PROMPT_TITLE: &str = "nocal";
pub const ALLOW_LABEL: &str = "Allow";
pub const DENY_LABEL: &str = "Don't Allow";
/// How long the prompt stays open. No answer counts as Don't Allow.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(60);

/// The question, with the page's origin.
pub fn prompt_text(origin: &str) -> String {
    format!(
        "Allow {origin} to run Claude Code, Codex and Gemini CLI on this computer through nocal?"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptAnswer {
    Allow,
    /// Don't Allow, closed, or no answer in time.
    Deny,
    /// The dialog could not be shown.
    Unavailable,
}

pub trait Prompter: Send + Sync {
    /// True when this computer can show the prompt now.
    fn available(&self) -> bool;
    /// Shows the prompt and waits up to `timeout` for an answer.
    fn ask(&self, origin: &str, timeout: Duration) -> PromptAnswer;
}

/// The native prompt for this OS.
pub struct NativePrompter;

/// A program gets this much longer than the dialog's own timeout before
/// it is killed.
#[cfg(unix)]
const KILL_GRACE: Duration = Duration::from_secs(5);

#[cfg(target_os = "macos")]
const MAC_SCRIPT: &[&str] = &[
    "on run argv",
    "set theOrigin to item 1 of argv",
    "set theSeconds to (item 2 of argv) as integer",
    "activate",
    "set theText to \"Allow \" & theOrigin & \" to run Claude Code, Codex and Gemini CLI on this computer through nocal?\"",
    "set theAnswer to display dialog theText with title \"nocal\" buttons {\"Don't Allow\", \"Allow\"} default button \"Don't Allow\" with icon caution giving up after theSeconds",
    "if gave up of theAnswer then return \"deny\"",
    "if button returned of theAnswer is \"Allow\" then return \"allow\"",
    "return \"deny\"",
    "end run",
];

/// The answer a script printed: `allow`, `deny`, or nothing (it failed).
#[cfg(any(target_os = "macos", windows, test))]
fn script_answer(stdout: &str) -> PromptAnswer {
    match stdout.trim() {
        "allow" => PromptAnswer::Allow,
        "deny" => PromptAnswer::Deny,
        _ => PromptAnswer::Unavailable,
    }
}

/// Escapes `&`, `<` and `>` for zenity's and kdialog's rich text.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_tool() -> Option<(&'static str, std::path::PathBuf)> {
    use nocal_harness::program::Located;
    for name in ["zenity", "kdialog"] {
        if let Some(Located::Ok { path, .. }) = nocal_harness::which(name) {
            return Some((name, path));
        }
    }
    None
}

#[cfg(all(unix, not(target_os = "macos")))]
fn has_display() -> bool {
    ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

#[cfg(windows)]
const WINDOWS_SCRIPT: &str = "Add-Type -AssemblyName System.Windows.Forms; \
$o = $env:NOCAL_PROMPT_ORIGIN; \
$r = [System.Windows.Forms.MessageBox]::Show(\"Allow $o to run Claude Code, Codex and Gemini CLI on this computer through nocal?\", 'nocal', 'YesNo', 'Warning', 'Button2'); \
if ($r -eq 'Yes') { 'allow' } else { 'deny' }";

impl Prompter for NativePrompter {
    fn available(&self) -> bool {
        #[cfg(any(target_os = "macos", windows))]
        {
            true
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            has_display() && linux_tool().is_some()
        }
        #[cfg(not(any(unix, windows)))]
        {
            false
        }
    }

    #[allow(unused_variables)]
    fn ask(&self, origin: &str, timeout: Duration) -> PromptAnswer {
        #[cfg(target_os = "macos")]
        {
            let mut args: Vec<String> = Vec::new();
            for line in MAC_SCRIPT {
                args.push("-e".into());
                args.push((*line).into());
            }
            // Passed to `on run argv`, never put into the script.
            args.push(origin.to_string());
            args.push(timeout.as_secs().max(1).to_string());
            let done = exec_with("/usr/bin/osascript", &args, &[], timeout + KILL_GRACE);
            script_answer(&done.stdout)
        }
        #[cfg(windows)]
        {
            let args: Vec<String> = [
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                WINDOWS_SCRIPT,
            ]
            .iter()
            .map(|s| s.to_string())
            .collect();
            let origin_value = std::ffi::OsStr::new(origin);
            let started = std::time::Instant::now();
            // A MessageBox has no timeout: the program is killed instead.
            let done = exec_with(
                "powershell.exe",
                &args,
                &[("NOCAL_PROMPT_ORIGIN", origin_value)],
                timeout,
            );
            // Killed at the timeout: no answer, which counts as Don't Allow.
            // An early end with no answer means it could not run.
            if done.stdout.trim().is_empty() && started.elapsed() >= timeout {
                return PromptAnswer::Deny;
            }
            script_answer(&done.stdout)
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let Some((name, path)) = linux_tool().filter(|_| has_display()) else {
                return PromptAnswer::Unavailable;
            };
            let text = escape_markup(&prompt_text(origin));
            let args: Vec<String> = if name == "zenity" {
                vec![
                    "--question".into(),
                    format!("--title={PROMPT_TITLE}"),
                    format!("--text={text}"),
                    format!("--ok-label={ALLOW_LABEL}"),
                    format!("--cancel-label={DENY_LABEL}"),
                    "--default-cancel".into(),
                    "--icon-name=dialog-warning".into(),
                    format!("--timeout={}", timeout.as_secs().max(1)),
                ]
            } else {
                vec![
                    "--title".into(),
                    PROMPT_TITLE.into(),
                    "--yes-label".into(),
                    ALLOW_LABEL.into(),
                    "--no-label".into(),
                    DENY_LABEL.into(),
                    "--warningyesno".into(),
                    text,
                ]
            };
            // kdialog has no timeout: it is killed instead (code 1, Deny).
            let done = exec_with(&path.to_string_lossy(), &args, &[], timeout + KILL_GRACE);
            if done.code == 0 {
                PromptAnswer::Allow
            } else {
                PromptAnswer::Deny
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            PromptAnswer::Unavailable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_parsing() {
        assert_eq!(
            prompt_text("https://go.nocal.app"),
            "Allow https://go.nocal.app to run Claude Code, Codex and Gemini CLI on this computer through nocal?"
        );
        assert_eq!(script_answer("allow\n"), PromptAnswer::Allow);
        assert_eq!(script_answer("deny"), PromptAnswer::Deny);
        assert_eq!(script_answer(""), PromptAnswer::Unavailable);
        assert_eq!(escape_markup("a<b>&c"), "a&lt;b&gt;&amp;c");
    }

    // The origin goes to `on run argv`, never into the script.
    #[cfg(target_os = "macos")]
    #[test]
    fn mac_script_takes_the_origin_as_an_argument() {
        let script = MAC_SCRIPT.join("\n");
        assert!(script.starts_with("on run argv"));
        assert!(script.contains("item 1 of argv"));
        // In front of the browser, even from a background LaunchAgent.
        assert!(script.contains("\nactivate\n"));
        assert!(script.contains("default button \"Don't Allow\""));
    }
}
