//! The always-on companion, one way per OS: a LaunchAgent on macOS, a systemd
//! user service on Linux and a Scheduled Task on Windows. Every call this
//! file makes to launchctl, systemctl, schtasks, netstat or taskkill goes
//! through `exec`, so tests pass a fake and never touch the real ones.

use super::launchagent::{
    LAUNCH_AGENT_LABEL, build_plist, gui_domain, load_launch_agent, log_path, plist_path,
    restart_launch_agent, unload_launch_agent,
};
use super::schtasks::{
    TASK_NAME, build_script, build_task_xml, listener_pids, script_path, task_log_path, task_user,
    task_xml_path, utf16,
};
use super::systemd::{SYSTEMD_UNIT, build_unit, systemd_log_path, unit_path};
use crate::config::Env;
use crate::private_file::write_private_text;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A finished program: its exit code and output.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExecResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a program (never through a shell) and gives its exit code and output.
pub type ExecFn = dyn Fn(&str, &[String]) -> ExecResult + Send + Sync;

/// How long [`real_exec`] lets a program run.
const EXEC_TIMEOUT: Duration = Duration::from_secs(30);

/// The real [`ExecFn`], with a 30 s timeout and no
/// window on Windows. A program that does not start, ends on a signal or
/// runs past the timeout (it is killed) gives code 1.
pub fn real_exec(command: &str, args: &[String]) -> ExecResult {
    exec_with(command, args, &[], EXEC_TIMEOUT)
}

/// [`real_exec`] with extra environment variables and its own timeout.
pub fn exec_with(
    command: &str,
    args: &[String],
    env: &[(&str, &std::ffi::OsStr)],
    timeout: Duration,
) -> ExecResult {
    let mut cmd = Command::new(command);
    for (key, value) in env {
        cmd.env(key, value);
    }
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(_) => {
            return ExecResult {
                code: 1,
                ..ExecResult::default()
            };
        }
    };
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = read(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = read(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + timeout;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(1),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break 1;
            }
        }
    };
    ExecResult {
        code,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    }
}

/// `(stderr || stdout).trim() || "exit <code>"`: why a program failed.
pub fn why(result: &ExecResult) -> String {
    let text = if result.stderr.is_empty() {
        &result.stdout
    } else {
        &result.stderr
    };
    let text = text.trim();
    if text.is_empty() {
        format!("exit {}", result.code)
    } else {
        text.to_string()
    }
}

/// How the companion stays on. Public contract (the `service` field): add values only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceKind {
    LaunchAgent,
    Systemd,
    ScheduledTask,
}

impl ServiceKind {
    /// The `service` field value.
    pub fn as_str(self) -> &'static str {
        match self {
            ServiceKind::LaunchAgent => "launch_agent",
            ServiceKind::Systemd => "systemd",
            ServiceKind::ScheduledTask => "scheduled_task",
        }
    }

    /// The name for people.
    pub fn display_name(self) -> &'static str {
        match self {
            ServiceKind::LaunchAgent => "LaunchAgent",
            ServiceKind::Systemd => "systemd user service",
            ServiceKind::ScheduledTask => "Scheduled Task",
        }
    }
}

/// The flag every service file passes to `agent serve`. With it, a clean
/// exit (0) means "another nocal companion already has the port", so the
/// service manager does not start it again and again.
pub const SERVICE_FLAG: &str = "--service";

pub struct ServiceSpec {
    /// The full command: the binary, then `agent serve ...`.
    pub program_arguments: Vec<String>,
    /// Environment for the companion, such as PATH and NOCAL_CONFIG_DIR, in order.
    pub env: Vec<(String, String)>,
}

pub struct ServiceDeps {
    pub home: PathBuf,
    pub env: Env,
    pub uid: u32,
    pub exec: Box<ExecFn>,
    /// True when the nocal companion answers on 127.0.0.1:`port`. Windows
    /// uses it before it stops a process.
    pub is_companion: Box<dyn Fn(u16) -> bool + Send + Sync>,
    /// Waits between launchctl checks. `std::thread::sleep` for real use.
    pub sleep: fn(Duration),
}

/// Why install, uninstall, restart or stop failed. The text is for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    /// No systemd user session: containers, WSL1 and some minimal systems.
    NoSystemd(String),
    Other(String),
}

impl ServiceError {
    pub fn message(&self) -> &str {
        match self {
            ServiceError::NoSystemd(m) | ServiceError::Other(m) => m,
        }
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ServiceError {}

impl From<String> for ServiceError {
    fn from(message: String) -> Self {
        ServiceError::Other(message)
    }
}

impl From<crate::errors::CliError> for ServiceError {
    fn from(err: crate::errors::CliError) -> Self {
        ServiceError::Other(err.message)
    }
}

impl From<std::io::Error> for ServiceError {
    fn from(err: std::io::Error) -> Self {
        ServiceError::Other(err.to_string())
    }
}

/// The always-on service for one OS.
pub struct Service {
    pub kind: ServiceKind,
    /// The LaunchAgent label, the systemd unit or the task name.
    pub name: &'static str,
    /// The file that defines the service: the plist, the unit or the task's script.
    pub file: PathBuf,
    pub log: PathBuf,
    /// Windows only: the task definition next to the script.
    xml_file: PathBuf,
    deps: ServiceDeps,
}

/// The always-on service for `platform` (`darwin`, `linux` or `win32`, as
/// [`platform`] gives), or `None` where nocal has none.
pub fn service_for(platform: &str, deps: ServiceDeps) -> Option<Service> {
    let (kind, name, file, log, xml_file) = match platform {
        "darwin" => (
            ServiceKind::LaunchAgent,
            LAUNCH_AGENT_LABEL,
            plist_path(&deps.home),
            log_path(&deps.home),
            PathBuf::new(),
        ),
        "linux" => (
            ServiceKind::Systemd,
            SYSTEMD_UNIT,
            unit_path(&deps.home, &deps.env),
            systemd_log_path(&deps.home, &deps.env),
            PathBuf::new(),
        ),
        "win32" => (
            ServiceKind::ScheduledTask,
            TASK_NAME,
            script_path(&deps.home, &deps.env),
            task_log_path(&deps.home, &deps.env),
            task_xml_path(&deps.home, &deps.env),
        ),
        _ => return None,
    };
    Some(Service {
        kind,
        name,
        file,
        log,
        xml_file,
        deps,
    })
}

/// This OS as Node's `process.platform` names it: `darwin`, `linux`,
/// `win32`, or Rust's own name for any other.
pub fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

/// `rm -f`: a missing file is fine.
fn remove(file: &Path) -> Result<(), ServiceError> {
    match std::fs::remove_file(file) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

fn make_parent(file: &Path) -> Result<(), ServiceError> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

impl Service {
    fn exec(&self, command: &str, args: &[&str]) -> ExecResult {
        (self.deps.exec)(command, &strings(args))
    }

    fn launch_target(&self) -> String {
        format!("{}/{LAUNCH_AGENT_LABEL}", gui_domain(self.deps.uid))
    }

    /// Write the files, register the service and start it (or restart it).
    pub fn install(&self, spec: &ServiceSpec) -> Result<(), ServiceError> {
        match self.kind {
            ServiceKind::LaunchAgent => {
                make_parent(&self.log)?;
                let log = self.log.display().to_string();
                let plist = build_plist(&spec.program_arguments, &log, &spec.env);
                write_private_text(&self.file, plist.as_bytes())?;
                load_launch_agent(&*self.deps.exec, self.deps.uid, &self.file, self.deps.sleep)?;
                Ok(())
            }
            ServiceKind::Systemd => {
                // Is there a systemd user session to register with?
                let session = self.exec("systemctl", &["--user", "show-environment"]);
                if session.code != 0 {
                    return Err(ServiceError::NoSystemd(format!(
                        "There is no systemd user session here ({}), so the companion can't start at login. This is common in containers and WSL1. Run `nocal agent serve` instead, and keep that terminal open.",
                        why(&session)
                    )));
                }
                let replacing = self.file.exists();
                let log = self.log.display().to_string();
                let unit = build_unit(&spec.program_arguments, &log, &spec.env)?;
                make_parent(&self.log)?;
                write_private_text(&self.file, unit.as_bytes())?;
                // Clear a start limit hit earlier (StartLimitBurst), or systemd refuses to start it for 5 minutes.
                self.exec("systemctl", &["--user", "reset-failed", SYSTEMD_UNIT]);
                let mut steps: Vec<&[&str]> =
                    vec![&["daemon-reload"], &["enable", "--now", SYSTEMD_UNIT]];
                if replacing {
                    steps.push(&["restart", SYSTEMD_UNIT]);
                }
                for args in steps {
                    let mut full = vec!["--user"];
                    full.extend_from_slice(args);
                    let result = self.exec("systemctl", &full);
                    if result.code != 0 {
                        return Err(ServiceError::Other(format!(
                            "systemctl --user {} failed: {}",
                            args.join(" "),
                            why(&result)
                        )));
                    }
                }
                Ok(())
            }
            ServiceKind::ScheduledTask => {
                let user = task_user(&self.deps.env)?;
                let log = self.log.display().to_string();
                let script = build_script(&spec.program_arguments, &log, &spec.env)?;
                let task = build_task_xml(&user, &self.file.display().to_string())?;
                if self.file.exists() {
                    self.stop()?;
                }
                write_private_text(&self.file, &utf16(&script))?;
                write_private_text(&self.xml_file, &utf16(&task))?;
                let xml_file = self.xml_file.display().to_string();
                let created = self.exec(
                    "schtasks",
                    &["/Create", "/XML", &xml_file, "/TN", TASK_NAME, "/F"],
                );
                if created.code != 0 {
                    return Err(ServiceError::Other(format!(
                        "schtasks /Create failed: {}",
                        why(&created)
                    )));
                }
                self.run_task()
            }
        }
    }

    fn run_task(&self) -> Result<(), ServiceError> {
        let started = self.exec("schtasks", &["/Run", "/TN", TASK_NAME]);
        if started.code != 0 {
            return Err(ServiceError::Other(format!(
                "schtasks /Run failed: {}",
                why(&started)
            )));
        }
        Ok(())
    }

    /// Stop the service and remove its files. True when it was registered or
    /// its file was there.
    pub fn uninstall(&self) -> Result<bool, ServiceError> {
        match self.kind {
            ServiceKind::LaunchAgent => {
                let was_loaded =
                    unload_launch_agent(&*self.deps.exec, self.deps.uid, self.deps.sleep);
                let had_file = self.file.exists();
                remove(&self.file)?;
                Ok(was_loaded || had_file)
            }
            ServiceKind::Systemd => {
                let disabled = self
                    .exec("systemctl", &["--user", "disable", "--now", SYSTEMD_UNIT])
                    .code
                    == 0;
                let had_file = self.file.exists();
                remove(&self.file)?;
                if had_file {
                    self.exec("systemctl", &["--user", "daemon-reload"]);
                }
                Ok(disabled || had_file)
            }
            ServiceKind::ScheduledTask => {
                let had_file = self.file.exists();
                self.stop()?;
                let deleted = self
                    .exec("schtasks", &["/Delete", "/TN", TASK_NAME, "/F"])
                    .code
                    == 0;
                remove(&self.file)?;
                remove(&self.xml_file)?;
                Ok(deleted || had_file)
            }
        }
    }

    /// True when the OS knows the service.
    pub fn registered(&self) -> bool {
        match self.kind {
            ServiceKind::LaunchAgent => {
                self.exec("launchctl", &["print", &self.launch_target()])
                    .code
                    == 0
            }
            ServiceKind::Systemd => {
                self.exec("systemctl", &["--user", "is-enabled", SYSTEMD_UNIT])
                    .code
                    == 0
            }
            ServiceKind::ScheduledTask => {
                self.exec("schtasks", &["/Query", "/TN", TASK_NAME]).code == 0
            }
        }
    }

    /// Stop the running companion and start it again, for example after
    /// `nocal update`.
    pub fn restart(&self) -> Result<(), ServiceError> {
        match self.kind {
            ServiceKind::LaunchAgent => {
                let result = restart_launch_agent(&*self.deps.exec, self.deps.uid);
                if result.code != 0 {
                    return Err(ServiceError::Other(format!(
                        "launchctl kickstart failed: {}",
                        why(&result)
                    )));
                }
                Ok(())
            }
            ServiceKind::Systemd => {
                self.exec("systemctl", &["--user", "reset-failed", SYSTEMD_UNIT]);
                let result = self.exec("systemctl", &["--user", "restart", SYSTEMD_UNIT]);
                if result.code != 0 {
                    return Err(ServiceError::Other(format!(
                        "systemctl --user restart failed: {}",
                        why(&result)
                    )));
                }
                Ok(())
            }
            ServiceKind::ScheduledTask => {
                self.stop()?;
                self.run_task()
            }
        }
    }

    /// True when [`Service::stop`] does something: Windows only.
    pub fn can_stop(&self) -> bool {
        self.kind == ServiceKind::ScheduledTask
    }

    /// Windows only (a no-op elsewhere): stop the running companion and leave
    /// it stopped, so its program file can be removed. [`Service::restart`]
    /// starts it again. Ending the task stops wscript, not the program it
    /// runs, so this finds the process on the port and stops it, but only
    /// when the nocal companion answers there.
    pub fn stop(&self) -> Result<(), ServiceError> {
        if !self.can_stop() {
            return Ok(());
        }
        let port = installed_port(&self.file);
        self.exec("schtasks", &["/End", "/TN", TASK_NAME]);
        // A port above 65535 cannot answer.
        let Some(port) = port.and_then(|p| u16::try_from(p).ok()) else {
            return Ok(());
        };
        if !(self.deps.is_companion)(port) {
            return Ok(());
        }
        let netstat = self.exec("netstat", &["-ano", "-p", "TCP"]);
        for pid in listener_pids(&netstat.stdout, port) {
            self.exec("taskkill", &["/PID", &pid.to_string(), "/T", "/F"]);
        }
        Ok(())
    }
}

/// The `--port` the service file passes to `agent serve`, or `None`. The
/// pattern: `/--port(?:<\/string>\s*<string>|"*\s+"*)(\d{4,5})\b/`.
pub fn installed_port(file: &Path) -> Option<u32> {
    port_in(&service_text(file)?)
}

/// The service file as text. The Windows script is UTF-16 with a byte order mark.
fn service_text(file: &Path) -> Option<String> {
    let bytes = std::fs::read(file).ok()?;
    Some(if bytes.starts_with(&[0xff, 0xfe]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// The text of one quoted ExecStart= word: `\x` is x, `$$` is $, `%%` is %.
fn unit_word(word: &str) -> String {
    let mut out = String::new();
    let mut chars = word.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek().copied()) {
            ('\\', Some(next)) => {
                out.push(next);
                chars.next();
            }
            ('$', Some('$')) | ('%', Some('%')) => {
                out.push(c);
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out
}

/// The double-quoted words in `text`. With `escapes`, a backslash quotes
/// the next character (systemd); without, a word ends at the next `"`.
fn quoted_words(text: &str, escapes: bool) -> Vec<String> {
    let mut words = Vec::new();
    let mut chars = text.chars();
    while chars.by_ref().any(|c| c == '"') {
        let mut word = String::new();
        let mut closed = false;
        while let Some(c) = chars.next() {
            if c == '"' {
                closed = true;
                break;
            }
            word.push(c);
            if escapes && c == '\\' {
                match chars.next() {
                    Some(next) => word.push(next),
                    None => break,
                }
            }
        }
        if !closed {
            break;
        }
        words.push(word);
    }
    words
}

fn xml_text(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = [
            ("&lt;", '<'),
            ("&gt;", '>'),
            ("&quot;", '"'),
            ("&apos;", '\''),
            ("&amp;", '&'),
        ]
        .into_iter()
        .find(|(e, _)| rest.starts_with(e));
        match entity {
            Some((e, c)) => {
                out.push(c);
                rest = &rest[e.len()..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The command a service file starts, as `nocal agent install` wrote it:
/// the plist's ProgramArguments, the unit's ExecStart= words, or the words
/// the Windows script runs. Empty when the text has none.
pub fn program_in(text: &str, kind: ServiceKind) -> Vec<String> {
    match kind {
        ServiceKind::LaunchAgent => {
            let Some(at) = text.find("<key>ProgramArguments</key>") else {
                return Vec::new();
            };
            let rest = text[at + "<key>ProgramArguments</key>".len()..].trim_start();
            let Some(rest) = rest.strip_prefix("<array>") else {
                return Vec::new();
            };
            let Some(end) = rest.find("</array>") else {
                return Vec::new();
            };
            let mut words = Vec::new();
            let mut items = &rest[..end];
            while let Some(start) = items.find("<string>") {
                items = &items[start + "<string>".len()..];
                let Some(stop) = items.find("</string>") else {
                    break;
                };
                let word = &items[..stop];
                if !word.contains('<') {
                    words.push(xml_text(word));
                }
                items = &items[stop..];
            }
            words
        }
        ServiceKind::Systemd => text
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .find(|l| l.starts_with("ExecStart="))
            .map(|l| quoted_words(l, true).iter().map(|w| unit_word(w)).collect())
            .unwrap_or_default(),
        ServiceKind::ScheduledTask => {
            // `sh.Run("<literal>", 0, True)`, where `""` in the literal is `"`.
            let Some(at) = text.find("sh.Run(\"") else {
                return Vec::new();
            };
            let mut line = String::new();
            let mut chars = text[at + "sh.Run(\"".len()..].chars().peekable();
            let mut closed = false;
            while let Some(c) = chars.next() {
                if c == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                    } else {
                        closed = true;
                        break;
                    }
                }
                line.push(c);
            }
            let rest: String = chars.collect();
            if !closed || !rest.starts_with(", 0, True)") {
                return Vec::new();
            }
            let Some(words) = line.strip_prefix("cmd.exe /d /s /c \"") else {
                return Vec::new();
            };
            let words = words.split(" >> ").next().unwrap_or("");
            quoted_words(words, false)
        }
    }
}

impl Service {
    /// True when the service starts `file`: the binary, or node with the
    /// CLI's script as its next word. Every nocal on the computer shares
    /// the service's name, so `nocal update` restarts the companion only
    /// when this is true. It reads the service file only: it never asks
    /// the service manager.
    pub fn runs(&self, file: &Path) -> bool {
        let Ok(own) = std::fs::canonicalize(file) else {
            return false;
        };
        let Some(text) = service_text(&self.file) else {
            return false;
        };
        program_in(&text, self.kind)
            .iter()
            .take(2)
            .any(|w| !w.is_empty() && std::fs::canonicalize(w).is_ok_and(|p| p == own))
    }
}

/// JS `\s`: Unicode white space and the byte order mark.
fn js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn port_in(text: &str) -> Option<u32> {
    let mut from = 0;
    while let Some(at) = text[from..].find("--port") {
        let rest = &text[from + at + "--port".len()..];
        // `</string>\s*<string>`, then the digits.
        let plist = rest
            .strip_prefix("</string>")
            .map(|r| r.trim_start_matches(js_space))
            .and_then(|r| r.strip_prefix("<string>"))
            .and_then(port_digits);
        // `"*\s+"*`, then the digits. Greedy is exact here: a digit is never a quote or a space.
        let quoted = || {
            let r = rest.trim_start_matches('"');
            let spaced = r.trim_start_matches(js_space);
            if spaced.len() == r.len() {
                return None;
            }
            port_digits(spaced.trim_start_matches('"'))
        };
        if let Some(port) = plist.or_else(quoted) {
            return Some(port);
        }
        from += at + 1;
    }
    None
}

/// `(\d{4,5})\b` at the start of `text`.
fn port_digits(text: &str) -> Option<u32> {
    let n = text.bytes().take_while(u8::is_ascii_digit).count();
    let next_is_word = text[n..]
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    if (4..=5).contains(&n) && !next_is_word {
        text[..n].parse().ok()
    } else {
        None
    }
}

/// The Node version manager that owns `path`, or `None`. A service that
/// runs a Node from one of these breaks when the person switches or removes
/// that Node version.
pub fn node_version_manager(path: &str) -> Option<&'static str> {
    // ASCII and case-insensitive.
    let p = path.replace('\\', "/").to_ascii_lowercase();
    let nvm_v = p
        .match_indices("/nvm/v")
        .any(|(i, m)| p[i + m.len()..].starts_with(|c: char| c.is_ascii_digit()));
    if p.contains("/.nvm/versions/") || nvm_v {
        Some("nvm")
    } else if p.contains("/fnm/node-versions/")
        || p.contains("fnm_multishells")
        || p.contains("/.fnm/")
    {
        Some("fnm")
    } else if p.contains("/.volta/tools/") {
        Some("volta")
    } else if p.contains("/.asdf/installs/") {
        Some("asdf")
    } else if p.contains("/mise/installs/") {
        Some("mise")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::schtasks::build_script;
    use crate::private_file::random_hex;
    use std::sync::{Arc, Mutex};

    type Calls = Arc<Mutex<Vec<(String, Vec<String>)>>>;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nocal-test-{name}-{}", random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A fake exec: records each call and answers with `answer`.
    fn fake(
        answer: impl Fn(&str, &[String]) -> ExecResult + Send + Sync + 'static,
    ) -> (Box<ExecFn>, Calls) {
        let calls: Calls = Arc::default();
        let record = calls.clone();
        let exec = Box::new(move |c: &str, args: &[String]| {
            record.lock().unwrap().push((c.to_string(), args.to_vec()));
            answer(c, args)
        });
        (exec, calls)
    }

    fn code(code: i32) -> ExecResult {
        ExecResult {
            code,
            ..ExecResult::default()
        }
    }

    fn fail(code: i32, stderr: &str) -> ExecResult {
        ExecResult {
            code,
            stdout: String::new(),
            stderr: stderr.to_string(),
        }
    }

    fn taken(calls: &Calls) -> Vec<(String, Vec<String>)> {
        std::mem::take(&mut *calls.lock().unwrap())
    }

    fn call(c: &str, args: &[&str]) -> (String, Vec<String>) {
        (c.to_string(), strings(args))
    }

    fn deps(home: &Path, env: &[(&str, &str)], exec: Box<ExecFn>, companion: bool) -> ServiceDeps {
        ServiceDeps {
            home: home.to_path_buf(),
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            uid: 501,
            exec,
            is_companion: Box::new(move |_| companion),
            sleep: |_| {},
        }
    }

    fn spec(args: &[&str], env: &[(&str, &str)]) -> ServiceSpec {
        ServiceSpec {
            program_arguments: strings(args),
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[cfg(unix)]
    fn mode(file: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(file).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn names_and_kinds() {
        assert_eq!(ServiceKind::LaunchAgent.as_str(), "launch_agent");
        assert_eq!(ServiceKind::Systemd.display_name(), "systemd user service");
        assert_eq!(ServiceKind::ScheduledTask.as_str(), "scheduled_task");
        assert_eq!(ServiceKind::ScheduledTask.display_name(), "Scheduled Task");
        assert_eq!(SERVICE_FLAG, "--service");
        let (exec, _) = fake(|_, _| code(0));
        assert!(service_for("freebsd", deps(Path::new("/h"), &[], exec, false)).is_none());
        assert!(["darwin", "linux", "win32"].contains(&platform()) || !platform().is_empty());
    }

    #[test]
    fn launch_agent_install_uninstall_restart() {
        let home = temp_dir("launchagent");
        // Nothing loaded yet: bootout fails, so there is no print wait.
        let loaded = Arc::new(Mutex::new(false));
        let state = loaded.clone();
        let (exec, calls) = fake(move |_, args| {
            let mut loaded = state.lock().unwrap();
            match args[0].as_str() {
                "bootout" if *loaded => {
                    *loaded = false;
                    code(0)
                }
                "bootout" => code(3),
                "print" => code(if *loaded { 0 } else { 113 }),
                "bootstrap" => {
                    *loaded = true;
                    code(0)
                }
                "kickstart" => fail(1, "  no such job \n"),
                _ => code(0),
            }
        });
        let service = service_for("darwin", deps(&home, &[], exec, false)).unwrap();
        assert_eq!(service.kind, ServiceKind::LaunchAgent);
        assert_eq!(service.name, "app.nocal.agent");
        assert_eq!(
            service.file,
            home.join("Library/LaunchAgents/app.nocal.agent.plist")
        );
        assert_eq!(service.log, home.join("Library/Logs/nocal-agent.log"));
        service
            .install(&spec(
                &["/bin/nocal", "agent", "serve", "--port", "47821"],
                &[("NOCAL_CONFIG_DIR", "/cfg")],
            ))
            .unwrap();
        let plist_file = service.file.display().to_string();
        assert_eq!(
            taken(&calls),
            [
                call("launchctl", &["bootout", "gui/501/app.nocal.agent"]),
                call("launchctl", &["bootstrap", "gui/501", &plist_file]),
            ]
        );
        let plist = std::fs::read_to_string(&service.file).unwrap();
        assert!(plist.contains("<string>/bin/nocal</string>\n    <string>agent</string>"));
        assert!(plist.contains("<key>NOCAL_CONFIG_DIR</key>\n    <string>/cfg</string>"));
        assert!(home.join("Library/Logs").is_dir());
        #[cfg(unix)]
        assert_eq!(mode(&service.file), 0o600);
        assert_eq!(installed_port(&service.file), Some(47821));

        assert!(service.registered());
        assert_eq!(
            service.restart().unwrap_err(),
            ServiceError::Other("launchctl kickstart failed: no such job".into())
        );
        taken(&calls);

        assert!(service.uninstall().unwrap());
        assert_eq!(
            taken(&calls),
            [
                call("launchctl", &["bootout", "gui/501/app.nocal.agent"]),
                call("launchctl", &["print", "gui/501/app.nocal.agent"]),
            ]
        );
        assert!(!service.file.exists());
        assert!(!service.uninstall().unwrap());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn launch_agent_bootstrap_failure() {
        let home = temp_dir("launchagent-fail");
        let (exec, _) = fake(|_, args| match args[0].as_str() {
            "bootstrap" => fail(5, "Bootstrap failed: 5: Input/output error\n"),
            "bootout" => code(3),
            _ => code(0),
        });
        let service = service_for("darwin", deps(&home, &[], exec, false)).unwrap();
        let err = service.install(&spec(&["/n"], &[])).unwrap_err();
        assert_eq!(
            err.to_string(),
            "launchctl bootstrap failed: Bootstrap failed: 5: Input/output error"
        );
        let (exec, _) = fake(|_, args| {
            if args[0] == "bootstrap" {
                code(37)
            } else {
                code(3)
            }
        });
        let service = service_for("darwin", deps(&home, &[], exec, false)).unwrap();
        assert_eq!(
            service.install(&spec(&["/n"], &[])).unwrap_err().message(),
            "launchctl bootstrap failed: exit 37"
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn systemd_install_reinstall_uninstall() {
        let home = temp_dir("systemd");
        let (exec, calls) = fake(|_, _| code(0));
        let service = service_for("linux", deps(&home, &[], exec, false)).unwrap();
        assert_eq!(service.name, "nocal-agent.service");
        assert_eq!(
            service.file,
            home.join(".config/systemd/user/nocal-agent.service")
        );
        assert_eq!(service.log, home.join(".local/state/nocal/nocal-agent.log"));
        let s = spec(
            &[
                "/usr/bin/nocal",
                "agent",
                "serve",
                "--service",
                "--port",
                "47821",
            ],
            &[("PATH", "/usr/bin:/bin")],
        );
        service.install(&s).unwrap();
        let unit_line = |verb: &[&str]| {
            let mut args = vec!["--user"];
            args.extend_from_slice(verb);
            call("systemctl", &args)
        };
        assert_eq!(
            taken(&calls),
            [
                unit_line(&["show-environment"]),
                unit_line(&["reset-failed", "nocal-agent.service"]),
                unit_line(&["daemon-reload"]),
                unit_line(&["enable", "--now", "nocal-agent.service"]),
            ]
        );
        let unit = std::fs::read_to_string(&service.file).unwrap();
        assert!(unit.contains(
            r#"ExecStart="/usr/bin/nocal" "agent" "serve" "--service" "--port" "47821""#
        ));
        assert!(unit.contains(r#"Environment="PATH=/usr/bin:/bin""#));
        #[cfg(unix)]
        assert_eq!(mode(&service.file), 0o600);
        assert!(home.join(".local/state/nocal").is_dir());
        assert_eq!(installed_port(&service.file), Some(47821));

        // Replacing the unit restarts the service, after reset-failed.
        service.install(&s).unwrap();
        let again = taken(&calls);
        assert_eq!(
            again.last().unwrap(),
            &unit_line(&["restart", "nocal-agent.service"])
        );
        assert_eq!(
            again[1],
            unit_line(&["reset-failed", "nocal-agent.service"])
        );

        assert!(service.registered());
        assert_eq!(
            taken(&calls),
            [unit_line(&["is-enabled", "nocal-agent.service"])]
        );
        service.restart().unwrap();
        assert_eq!(
            taken(&calls),
            [
                unit_line(&["reset-failed", "nocal-agent.service"]),
                unit_line(&["restart", "nocal-agent.service"]),
            ]
        );

        assert!(service.uninstall().unwrap());
        assert_eq!(
            taken(&calls),
            [
                unit_line(&["disable", "--now", "nocal-agent.service"]),
                unit_line(&["daemon-reload"])
            ]
        );
        assert!(!service.file.exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn systemd_failures() {
        let home = temp_dir("systemd-fail");
        let (exec, calls) = fake(|_, args| match args[1].as_str() {
            "show-environment" => fail(1, "Failed to connect to bus: No medium found"),
            _ => code(0),
        });
        let service = service_for("linux", deps(&home, &[], exec, false)).unwrap();
        let err = service.install(&spec(&["/n"], &[])).unwrap_err();
        assert!(matches!(err, ServiceError::NoSystemd(_)));
        assert_eq!(
            err.message(),
            "There is no systemd user session here (Failed to connect to bus: No medium found), so the companion can't start at login. This is common in containers and WSL1. Run `nocal agent serve` instead, and keep that terminal open."
        );
        assert_eq!(taken(&calls).len(), 1);
        assert!(!service.file.exists());

        let (exec, _) = fake(|_, args| match args[1].as_str() {
            "enable" => fail(1, "Unit is masked."),
            "restart" => ExecResult {
                code: 1,
                stdout: "out\n".into(),
                stderr: String::new(),
            },
            "disable" | "is-enabled" => code(1),
            _ => code(0),
        });
        let service = service_for("linux", deps(&home, &[], exec, false)).unwrap();
        assert_eq!(
            service.install(&spec(&["/n"], &[])).unwrap_err(),
            ServiceError::Other(
                "systemctl --user enable --now nocal-agent.service failed: Unit is masked.".into()
            )
        );
        assert_eq!(
            service.restart().unwrap_err().message(),
            "systemctl --user restart failed: out"
        );
        assert!(!service.registered());
        assert!(service.uninstall().unwrap(), "the unit file was there");
        assert!(!service.uninstall().unwrap());
        assert_eq!(
            service
                .install(&spec(&["/x\ny"], &[]))
                .unwrap_err()
                .message(),
            r#"A value for the systemd unit has a line break: "/x\ny""#
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    fn utf16_text(file: &Path) -> String {
        let bytes = std::fs::read(file).unwrap();
        assert_eq!(&bytes[..2], &[0xff, 0xfe]);
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).unwrap()
    }

    const NETSTAT: &str = "  Proto  Local Address          Foreign Address        State           PID\r\n  TCP    127.0.0.1:47821        0.0.0.0:0              LISTENING       4242\r\n";

    #[test]
    fn scheduled_task_install_reinstall_uninstall() {
        let home = temp_dir("schtasks");
        let (exec, calls) = fake(|c, _| {
            if c == "netstat" {
                ExecResult {
                    code: 0,
                    stdout: NETSTAT.into(),
                    stderr: String::new(),
                }
            } else {
                code(0)
            }
        });
        let env = [("USERNAME", "me"), ("USERDOMAIN", "PC")];
        let service = service_for("win32", deps(&home, &env, exec, true)).unwrap();
        let dir = home.join("AppData").join("Local").join("nocal");
        assert_eq!(service.name, "nocal agent");
        assert_eq!(service.file, dir.join("nocal-agent.vbs"));
        assert_eq!(service.log, dir.join("nocal-agent.log"));
        let s = spec(&["C:\\nocal.exe", "agent", "serve", "--port", "47821"], &[]);
        service.install(&s).unwrap();
        let xml_file = dir.join("nocal-agent-task.xml").display().to_string();
        let create = call(
            "schtasks",
            &["/Create", "/XML", &xml_file, "/TN", "nocal agent", "/F"],
        );
        let run = call("schtasks", &["/Run", "/TN", "nocal agent"]);
        assert_eq!(taken(&calls), [create.clone(), run.clone()]);
        let script = utf16_text(&service.file);
        assert!(script.contains(r#"""C:\nocal.exe"" ""agent"" ""serve"" ""--port"" ""47821"""#));
        assert!(!script.contains("env(\"PATH\")"));
        assert!(utf16_text(&dir.join("nocal-agent-task.xml")).contains("<UserId>PC\\me</UserId>"));
        assert_eq!(installed_port(&service.file), Some(47821));

        // Replacing: stop the old companion first.
        service.install(&s).unwrap();
        let end = call("schtasks", &["/End", "/TN", "nocal agent"]);
        assert_eq!(
            taken(&calls),
            [
                end.clone(),
                call("netstat", &["-ano", "-p", "TCP"]),
                call("taskkill", &["/PID", "4242", "/T", "/F"]),
                create,
                run.clone(),
            ]
        );
        assert!(service.can_stop());
        assert!(service.registered());
        assert_eq!(
            taken(&calls),
            [call("schtasks", &["/Query", "/TN", "nocal agent"])]
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn scheduled_task_leaves_other_programs_alone() {
        let home = temp_dir("schtasks-other");
        let (exec, calls) = fake(|_, _| code(0));
        let env = [("USERNAME", "me")];
        let service = service_for("win32", deps(&home, &env, exec, false)).unwrap();
        service
            .install(&spec(&["C:\\n.exe", "--port", "47821"], &[]))
            .unwrap();
        taken(&calls);
        service.restart().unwrap();
        let verbs = |calls: Vec<(String, Vec<String>)>| {
            calls
                .into_iter()
                .map(|(_, a)| a[0].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(verbs(taken(&calls)), ["/End", "/Run"]);
        assert!(service.uninstall().unwrap());
        assert_eq!(verbs(taken(&calls)), ["/End", "/Delete"]);
        assert!(!service.file.exists());
        assert!(
            !home
                .join("AppData")
                .join("Local")
                .join("nocal")
                .join("nocal-agent-task.xml")
                .exists()
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn scheduled_task_failures() {
        let home = temp_dir("schtasks-fail");
        let (exec, _) = fake(|_, args| match args[0].as_str() {
            "/Create" => fail(1, "ERROR: Access is denied."),
            "/Run" | "/Delete" => code(1),
            _ => code(0),
        });
        let service = service_for("win32", deps(&home, &[], exec, false)).unwrap();
        assert_eq!(
            service
                .install(&spec(&["C:\\n.exe"], &[]))
                .unwrap_err()
                .message(),
            "USERNAME is not set, so the task cannot name your account."
        );
        let (exec2, _) = fake(|_, args| match args[0].as_str() {
            "/Create" => fail(1, "ERROR: Access is denied."),
            "/Run" | "/Delete" => code(1),
            _ => code(0),
        });
        let service =
            service_for("win32", deps(&home, &[("USERNAME", "me")], exec2, false)).unwrap();
        assert_eq!(
            service
                .install(&spec(&["C:\\n.exe"], &[]))
                .unwrap_err()
                .message(),
            "schtasks /Create failed: ERROR: Access is denied."
        );
        assert_eq!(
            service.restart().unwrap_err().message(),
            "schtasks /Run failed: exit 1"
        );
        assert_eq!(
            service
                .install(&spec(&["C:\\%PATH%"], &[]))
                .unwrap_err()
                .message(),
            r#"Can't put this value in the Windows task: "C:\\%PATH%""#
        );
        assert!(service.uninstall().unwrap(), "the script was there");
        assert!(!service.uninstall().unwrap());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn reads_the_installed_port() {
        let dir = temp_dir("port");
        let plist = dir.join("a.plist");
        std::fs::write(
            &plist,
            build_plist(
                &strings(&["/n", "agent", "serve", "--port", "5190"]),
                "/l",
                &[],
            ),
        )
        .unwrap();
        let unit = dir.join("a.service");
        std::fs::write(
            &unit,
            build_unit(&strings(&["/n", "--port", "5191"]), "/l", &[]).unwrap(),
        )
        .unwrap();
        let vbs = dir.join("a.vbs");
        let text = build_script(&strings(&["C:\\n.exe", "--port", "5192"]), "C:\\l", &[]).unwrap();
        std::fs::write(&vbs, utf16(&text)).unwrap();
        assert_eq!(installed_port(&plist), Some(5190));
        assert_eq!(installed_port(&unit), Some(5191));
        assert_eq!(installed_port(&vbs), Some(5192));
        assert_eq!(installed_port(&dir.join("none")), None);
        std::fs::remove_dir_all(dir).unwrap();

        assert_eq!(port_in("--port 123"), None);
        assert_eq!(port_in("--port 123456"), None);
        assert_eq!(port_in("--port 47821x"), None);
        assert_eq!(port_in("--port 99999."), Some(99999));
        assert_eq!(port_in("--port\"47821"), None);
        assert_eq!(port_in("--port x --port 4782"), Some(4782));
        assert_eq!(
            port_in("--port</string>\n    <string>05190</string>"),
            Some(5190)
        );
    }

    #[test]
    fn names_the_node_version_manager() {
        let cases = [
            ("/Users/me/.nvm/versions/node/v22.1.0/bin/node", Some("nvm")),
            (
                "/Users/me/.local/share/fnm/node-versions/v22.1.0/installation/bin/node",
                Some("fnm"),
            ),
            (
                "/run/user/1000/fnm_multishells/123_456/bin/node",
                Some("fnm"),
            ),
            (
                "/Users/me/.volta/tools/image/node/22.1.0/bin/node",
                Some("volta"),
            ),
            (
                "/Users/me/.asdf/installs/nodejs/22.1.0/bin/node",
                Some("asdf"),
            ),
            (
                "/home/me/.local/share/mise/installs/node/22/bin/node",
                Some("mise"),
            ),
            (
                "C:\\Users\\me\\AppData\\Roaming\\nvm\\v22.1.0\\node.exe",
                Some("nvm"),
            ),
            (
                "C:\\Users\\me\\AppData\\Roaming\\NVM\\V22\\node.exe",
                Some("nvm"),
            ),
            ("/x/nvm/vx/node", None),
            ("/opt/homebrew/bin/node", None),
            ("/Users/me/.local/bin/nocal", None),
        ];
        for (path, want) in cases {
            assert_eq!(node_version_manager(path), want, "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn real_exec_runs_without_a_shell() {
        assert_eq!(real_exec("true", &[]).code, 0);
        assert_eq!(real_exec("false", &[]).code, 1);
        let echo = real_exec("echo", &strings(&["a b", "$HOME"]));
        assert_eq!((echo.code, echo.stdout.as_str()), (0, "a b $HOME\n"));
        let sh = real_exec("sh", &strings(&["-c", "echo err >&2; exit 7"]));
        assert_eq!((sh.code, sh.stderr.as_str()), (7, "err\n"));
        assert_eq!(real_exec("/no/such/program", &[]).code, 1);
    }

    #[test]
    fn reads_the_program_from_each_service_file() {
        let dir = temp_dir("program");
        let odd = dir.join("a \"b\" $c %d \\e & <f>").display().to_string();
        let args = strings(&[&odd, "agent", "serve"]);
        let env = vec![("A".to_string(), "1".to_string())];
        assert_eq!(
            program_in(&build_plist(&args, "/l", &env), ServiceKind::LaunchAgent),
            args
        );
        assert_eq!(
            program_in(
                &build_unit(&args, "/l", &env).unwrap(),
                ServiceKind::Systemd
            ),
            args
        );
        let plain = strings(&["C:\\n\\nocal.exe", "agent", "serve"]);
        assert_eq!(
            program_in(
                &build_script(&plain, "C:\\l", &env).unwrap(),
                ServiceKind::ScheduledTask
            ),
            plain
        );
        assert!(program_in("", ServiceKind::Systemd).is_empty());
        assert!(program_in("no run here", ServiceKind::ScheduledTask).is_empty());
        assert!(program_in("<plist/>", ServiceKind::LaunchAgent).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_companion_that_runs_another_nocal_is_left_alone() {
        let home = temp_dir("own-companion");
        let me = home.join("nocal");
        let other = home.join("other-nocal");
        std::fs::write(&me, "me").unwrap();
        std::fs::write(&other, "other").unwrap();
        let unit = unit_path(&home, &Env::new());
        let write_unit = |program: &Path| {
            std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
            let args = strings(&[&program.display().to_string(), "agent", "serve"]);
            std::fs::write(&unit, build_unit(&args, "/l", &[]).unwrap()).unwrap();
        };
        let service = || {
            let (exec, calls) = fake(|_, _| code(0));
            (
                service_for("linux", deps(&home, &[], exec, true)).unwrap(),
                calls,
            )
        };

        // No unit file (a companion from another HOME): the service manager is never asked.
        let (s, calls) = service();
        assert!(crate::commands::update::own_companion(s, &me).is_none());
        assert!(taken(&calls).is_empty());

        // The unit runs another binary.
        write_unit(&other);
        let (s, calls) = service();
        assert!(crate::commands::update::own_companion(s, &me).is_none());
        assert!(taken(&calls).is_empty());

        // The unit runs this binary: then it asks whether it is registered.
        write_unit(&me);
        let (s, calls) = service();
        assert!(crate::commands::update::own_companion(s, &me).is_some());
        assert_eq!(
            taken(&calls),
            vec![call(
                "systemctl",
                &["--user", "is-enabled", "nocal-agent.service"]
            )]
        );

        // A link to this binary counts; node with the script as its second word does too.
        #[cfg(unix)]
        {
            let link = home.join("link");
            std::os::unix::fs::symlink(&me, &link).unwrap();
            let (s, _) = service();
            assert!(s.runs(&link));
            let args = strings(&["/usr/bin/node", &me.display().to_string(), "agent"]);
            std::fs::write(&unit, build_unit(&args, "/l", &[]).unwrap()).unwrap();
            assert!(s.runs(&me));
            // Only the first two words.
            let args = strings(&["/usr/bin/node", "/x.js", &me.display().to_string()]);
            std::fs::write(&unit, build_unit(&args, "/l", &[]).unwrap()).unwrap();
            assert!(!s.runs(&me));
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A companion from the 0.3.x npm build runs
    /// `node .../@nocal/cli/dist/index.js`, which now starts the program in
    /// the platform package: it counts as this nocal's companion.
    #[test]
    fn a_companion_from_the_npm_typescript_build_counts() {
        let home = temp_dir("own-companion-npm");
        let cli = home.join("lib/node_modules/@nocal/cli");
        let me = cli.join("node_modules/@nocal/cli-linux-x64/bin/nocal");
        let forwarder = cli.join("dist/index.js");
        std::fs::create_dir_all(me.parent().unwrap()).unwrap();
        std::fs::create_dir_all(forwarder.parent().unwrap()).unwrap();
        std::fs::write(&me, "me").unwrap();
        std::fs::write(&forwarder, "js").unwrap();
        let unit = unit_path(&home, &Env::new());
        std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
        let args = strings(&[
            "/usr/bin/node",
            &forwarder.display().to_string(),
            "agent",
            "serve",
        ]);
        std::fs::write(&unit, build_unit(&args, "/l", &[]).unwrap()).unwrap();
        let (exec, _) = fake(|_, _| code(0));
        let s = service_for("linux", deps(&home, &[], exec, true)).unwrap();
        assert!(crate::commands::update::own_companion(s, &me).is_some());
        // Another package's dist/index.js does not count.
        let other = home.join("other/node_modules/@nocal/cli-linux-x64/bin/nocal");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, "other").unwrap();
        let (exec, _) = fake(|_, _| code(0));
        let s = service_for("linux", deps(&home, &[], exec, true)).unwrap();
        assert!(crate::commands::update::own_companion(s, &other).is_none());
        let _ = std::fs::remove_dir_all(&home);
    }
}
