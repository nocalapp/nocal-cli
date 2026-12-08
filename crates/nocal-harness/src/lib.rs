//! nocal's local agent harness: nocal's agent, run through a coding-agent
//! CLI the user installed and logged in to: Claude Code, Codex or Gemini CLI.
//!
//! The API owns the run. This crate finds the CLI, starts it in the user's
//! home folder with the user's own setup plus nocal's MCP server, turns its
//! output into `LocalAgentEvent`s, passes permission requests to the host
//! and the answers back, and stops it. It is sync and has no runtime: `run`
//! blocks its thread and reports through a callback. See CONTRACT.md.
//!
//! Two programs use it: the nocal desktop app (through its own Tauri glue)
//! and the nocal CLI. `fixtures/harness-golden.json` holds the flags, env,
//! run files and stream parser cases, and `golden_tests.rs` checks this
//! crate against it.

pub mod claude;
pub mod codex;
pub mod gemini;
pub mod program;
pub mod tools;
pub mod workdirs;

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub use tools::{
    Answer, Mode, Rule, Scope, TITLE_FIND, TITLE_READ, TITLE_SEARCH_FILES, TITLE_SUBAGENT,
    TITLE_TODOS, TodoItem, TodoStatus,
};
pub use workdirs::{WorkDir, recent_work_dirs, recent_work_dirs_in};

/// How long one detection command (`--version`, `auth status`) may take.
const CHECK_LIMIT: Duration = Duration::from_secs(15);
/// How long a run that ended waits for the last stdout lines.
const DRAIN_WAIT: Duration = Duration::from_secs(1);
/// Stdout lines read ahead of the run loop.
const STDOUT_QUEUE_LINES: usize = 256;
/// How long a stopped group gets between SIGTERM and SIGKILL.
const KILL_GRACE: Duration = Duration::from_secs(3);
/// How many stderr lines become the error when the CLI fails without a result.
const STDERR_TAIL_LINES: usize = 4;
const PID_FILE: &str = "pid";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Harness {
    ClaudeCode,
    Codex,
    GeminiCli,
}

impl Harness {
    /// Also the order Auto tries them in (`agentEngine.ts`).
    pub const ALL: [Harness; 3] = [Harness::ClaudeCode, Harness::Codex, Harness::GeminiCli];

    pub fn program(self) -> &'static str {
        match self {
            Harness::ClaudeCode => "claude",
            Harness::Codex => "codex",
            Harness::GeminiCli => "gemini",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Harness::ClaudeCode => "Claude Code",
            Harness::Codex => "Codex",
            Harness::GeminiCli => "Gemini CLI",
        }
    }

    /// How to install this CLI.
    pub fn install_fix(self) -> &'static str {
        match self {
            Harness::ClaudeCode => claude::INSTALL_FIX,
            Harness::Codex => codex::INSTALL_FIX,
            Harness::GeminiCli => gemini::INSTALL_FIX,
        }
    }

    /// How to log in to this CLI.
    pub fn login_fix(self) -> &'static str {
        match self {
            Harness::ClaudeCode => claude::LOGIN_FIX,
            Harness::Codex => codex::LOGIN_FIX,
            Harness::GeminiCli => gemini::LOGIN_FIX,
        }
    }

    /// The CLI's arguments for one run in `dir`.
    pub fn args(self, req: &StartRequest, dir: &Path) -> Vec<String> {
        match self {
            Harness::ClaudeCode => claude::args(req, dir),
            Harness::Codex => codex::args(req, dir),
            Harness::GeminiCli => gemini::args(req, dir),
        }
    }

    /// Env vars the run sets, on top of the user's.
    pub fn env(self, req: &StartRequest, dir: &Path) -> Vec<(String, String)> {
        match self {
            Harness::ClaudeCode => claude::ENV
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            Harness::Codex => codex::env(req),
            Harness::GeminiCli => gemini::env(req, dir),
        }
    }

    /// Writes the run's files (mode 0600) into its folder.
    pub fn write_files(self, req: &StartRequest, dir: &Path) -> std::io::Result<()> {
        match self {
            Harness::ClaudeCode => claude::write_files(req, dir),
            Harness::Codex => codex::write_files(req, dir),
            Harness::GeminiCli => gemini::write_files(req, dir),
        }
    }

    /// A new parser for one run, which works in `cwd` (the user's home).
    pub fn parser(self, req: &StartRequest, cwd: &Path) -> Box<dyn StreamParser + Send> {
        match self {
            Harness::ClaudeCode => Box::new(claude::Parser::new_in(req, cwd)),
            Harness::Codex => Box::new(codex::Parser::new(req, cwd)),
            Harness::GeminiCli => Box::new(gemini::Parser::new(req, cwd)),
        }
    }
}

/// Speaks one CLI's stdio protocol: turns its stdout lines into events, and
/// gives the lines to write to its stdin. One per run, so it can keep state.
pub trait StreamParser {
    /// One stdout line as events. Lines that are not JSON give nothing.
    fn line(&mut self, line: &str) -> Vec<LocalAgentEvent>;
    /// The last error the stream named without ending the run. Used when the
    /// CLI exits without a result.
    fn last_error(&self) -> Option<String> {
        None
    }
    /// Lines to write to the CLI's stdin since the last call, the opening
    /// lines first.
    fn take_input(&mut self) -> Vec<String> {
        vec![]
    }
    /// Answers the open permission request `id` (from a `Permission`
    /// event). False when no such request is open.
    fn answer(&mut self, _id: &str, _allow: bool) -> bool {
        false
    }
    /// `answer` with a scope and a deny message. A parser that knows no
    /// more than allow or deny answers with `answer`.
    fn answer_with(&mut self, id: &str, answer: &Answer) -> bool {
        self.answer(id, answer.allow)
    }
    /// Events an answer made (a tool call starts, or ends as denied), since
    /// the last call.
    fn take_events(&mut self) -> Vec<LocalAgentEvent> {
        vec![]
    }
    /// Ends every tool call that started and has not ended (`ok` false,
    /// output `Stopped`). The run calls it once, just before `done`, so
    /// each `ToolStart` gets exactly one `ToolEnd`.
    fn close_steps(&mut self) -> Vec<LocalAgentEvent> {
        vec![]
    }
    /// True once the CLI needs no more input: the run closes its stdin.
    fn input_done(&self) -> bool {
        false
    }
    /// Requests the CLI took back since the last call (the tool call ended
    /// some other way). The run closes them, so a late answer gets false.
    fn take_withdrawn(&mut self) -> Vec<String> {
        vec![]
    }
}

/// The permission requests a parser has open, by the id the host sees.
pub(crate) struct Pending<T> {
    next: u64,
    pub(crate) open: Vec<(String, T)>,
}

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Pending {
            next: 0,
            open: vec![],
        }
    }
}

impl<T> Pending<T> {
    /// Opens a request and gives its id: `p1`, `p2`, ...
    pub(crate) fn add(&mut self, value: T) -> String {
        self.next += 1;
        let id = format!("p{}", self.next);
        self.open.push((id.clone(), value));
        id
    }

    pub(crate) fn take(&mut self, id: &str) -> Option<T> {
        let at = self.open.iter().position(|(k, _)| k == id)?;
        Some(self.open.remove(at).1)
    }

    /// Closes every open request `gone` matches, and gives their ids.
    pub(crate) fn withdraw(&mut self, gone: impl Fn(&T) -> bool) -> Vec<String> {
        let mut ids = vec![];
        self.open.retain(|(id, value)| {
            let keep = !gone(value);
            if !keep {
                ids.push(id.clone());
            }
            keep
        });
        ids
    }
}

/// nocal's MCP server name, in every CLI's config. No `_`: Gemini CLI
/// splits tool names on the first one.
pub const NOCAL_SERVER: &str = "nocal";

/// The titles of `Permission` events.
pub const TITLE_COMMAND: &str = "Run a command";
pub const TITLE_EDIT: &str = "Edit a file";
pub const TITLE_FETCH: &str = "Open a web page";
pub const TITLE_SEARCH: &str = "Search the web";
pub const TITLE_ACCESS: &str = "Allow more access";

/// The title for a tool of another MCP server, or another tool.
pub fn title_use(name: &str) -> String {
    format!("Use {name}")
}

/// The most characters a permission request's `detail` may have. A longer
/// request is denied at once: Allow would approve text nobody saw.
pub const DETAIL_CHARS: usize = 20000;

/// What the model hears when its request is too long to show.
pub const TOO_LONG: &str = "This action is too long to show the user; split it into smaller steps.";

/// True when `detail` can be shown whole.
pub(crate) fn fits(detail: &str) -> bool {
    detail.trim().chars().count() <= DETAIL_CHARS
}

/// A `Permission` event. Check `fits` first: `detail` is never cut.
pub(crate) fn permission(
    id: String,
    tool: &str,
    title: String,
    detail: &str,
    rule: Option<Rule>,
) -> LocalAgentEvent {
    LocalAgentEvent::Permission {
        id,
        tool: tool.to_string(),
        title,
        detail: detail.trim().to_string(),
        rule_label: rule.as_ref().map(Rule::label),
        rule,
    }
}

/// A file change as readable text: the path, then the new text, or each
/// old and new string. Takes Claude Code's and Gemini CLI's input names.
pub(crate) fn edit_detail(input: &serde_json::Value) -> String {
    let text = |k: &str| input[k].as_str();
    let mut out = ["file_path", "notebook_path", "path", "absolute_path"]
        .iter()
        .find_map(|k| text(k))
        .unwrap_or_default()
        .to_string();
    let mut add = |label: &str, body: &str| {
        out.push_str(&format!("\n\n{label}:\n{body}"));
    };
    if let Some(cell) = text("cell_id") {
        add("Cell", cell);
    }
    if let Some(content) = text("content").or_else(|| text("new_source")) {
        add("New text", content);
    }
    let pair = |e: &serde_json::Value| {
        (
            e["old_string"].as_str().map(str::to_string),
            e["new_string"].as_str().map(str::to_string),
        )
    };
    let mut pairs = vec![pair(input)];
    if let Some(edits) = input["edits"].as_array() {
        pairs.extend(edits.iter().map(pair));
    }
    for (old, new) in pairs {
        if let Some(old) = old {
            add("Replace", &old);
        }
        if let Some(new) = new {
            add("With", &new);
        }
    }
    out
}

/// A tool's input as short text: a JSON object's values, else the JSON.
pub(crate) fn args_summary(input: &serde_json::Value) -> String {
    match input {
        serde_json::Value::Object(map) if !map.is_empty() => map
            .iter()
            .map(|(k, v)| match v {
                serde_json::Value::String(s) => format!("{k}: {s}"),
                other => format!("{k}: {other}"),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        serde_json::Value::Object(_) | serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Problem {
    pub text: String,
    /// What to do about it.
    pub fix: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalHarness {
    pub id: Harness,
    pub name: &'static str,
    /// Full path of the CLI, when found.
    pub path: Option<String>,
    pub version: Option<String>,
    /// `None` when the check could not tell.
    pub logged_in: Option<bool>,
    /// The default model the user set in the CLI's own config or env, such
    /// as `opus` or `gpt-6.2-sol`. `None` when none is set or it is not a
    /// plain model name. A run with no model uses it (`RunSetup`).
    pub default_model: Option<String>,
    /// What is wrong, each with a fix. Empty when ready.
    pub problems: Vec<Problem>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartRequest {
    pub run_id: String,
    pub harness: Harness,
    #[serde(default)]
    pub model: Option<String>,
    pub system_prompt: String,
    pub first_message: String,
    pub mcp_url: String,
    pub run_token: String,
    pub budget_seconds: u64,
    /// How much the run asks. Default `ask`.
    #[serde(default)]
    pub mode: Mode,
    /// Rules that run without asking in this run (the conversation's).
    /// A rule this build does not know is dropped.
    #[serde(default, deserialize_with = "tools::lenient_rules")]
    pub allow_rules: Vec<Rule>,
    /// The folder the CLI works in: absolute, an existing folder the user
    /// owns, else the run ends with `bad_work_dir`. None: `RunSetup`'s,
    /// else the user's home folder.
    #[serde(default)]
    pub work_dir: Option<PathBuf>,
    /// The hard cap on the run's time, budget pauses included (unless
    /// `pause_wall_while_waiting`). None: the budget (no extra time for
    /// pauses).
    #[serde(default)]
    pub wall_seconds: Option<u64>,
    /// True: the wall cap also stops while any request is open, as the
    /// budget does, so a run waits for the person without a time limit.
    /// Set it only when the API extends the run token while the run waits
    /// (its start answer's `waiting_extends_run`). Default false.
    #[serde(default)]
    pub pause_wall_while_waiting: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LocalAgentEvent {
    /// The CLI started a session. `model` is the model it reports.
    Started { model: Option<String> },
    /// One assistant text block.
    Text { text: String },
    /// Streamed words of the main agent's current message. The whole
    /// message still comes as `Text` after them.
    TextDelta { text: String },
    /// The coding agent starts one of its own tools (never nocal's). Comes
    /// after the permission answer, when there was an ask.
    ToolStart {
        /// The CLI's id for the call, unique in the run.
        id: String,
        /// The CLI's own tool name.
        tool: String,
        /// A short plain action, as for `Permission`, or `Read a file`,
        /// `Search files`, `Find files`, `Run a subagent`, `Update the
        /// todo list`.
        title: String,
        /// The command, path, pattern, URL or arguments, cut to 2000
        /// characters.
        detail: String,
        /// The id of the subagent call that made this call, else None.
        parent: Option<String>,
    },
    /// The tool call ended. A denied call ends with `ok: false` and the
    /// output `Denied`.
    ToolEnd {
        id: String,
        ok: bool,
        /// The result as text: its last 4000 characters, with a leading
        /// `…` when cut.
        output: String,
        /// A unified diff for a file change when the CLI gives one, cut to
        /// 20000 characters.
        diff: Option<String>,
    },
    /// The agent's todo list or plan, whole, each time it changes.
    Todos { items: Vec<TodoItem> },
    /// The last stderr lines, sent once before `Done` when there are any.
    Stderr { tail: String },
    /// The CLI asks before it uses a tool: a shell command, a file write, a
    /// web request or another MCP server's tool. Answer with
    /// `RunControl::answer(id, allow)`; the run waits until then (or until
    /// it stops, which denies every open request).
    Permission {
        /// Unique in the run: `p1`, `p2`, ...
        id: String,
        /// The CLI's own tool name, such as `Bash` or `mcp__github__create_issue`.
        tool: String,
        /// A short plain action: `Run a command`, `Edit a file`, `Open a web
        /// page`, `Use <server>`.
        title: String,
        /// The full command, the file and its new text, the URL or the
        /// arguments, never cut: a request longer than `DETAIL_CHARS` is
        /// denied without an event.
        detail: String,
        /// What an "Always allow" answer (`Scope::Conversation`) allows
        /// for the rest of the run. None: offer Allow once only.
        #[serde(skip_serializing_if = "Option::is_none")]
        rule: Option<Rule>,
        /// The rule as a button label, such as "Allow `npm test` commands
        /// in this conversation".
        #[serde(skip_serializing_if = "Option::is_none")]
        rule_label: Option<String>,
    },
    /// The run ended. Always the last event.
    Done {
        ok: bool,
        error: Option<String>,
        error_code: Option<String>,
        result_text: Option<String>,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        /// The rules the user allowed for the conversation in this run,
        /// for the host to keep and send with the next run.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        allow_rules: Vec<Rule>,
    },
}

impl LocalAgentEvent {
    /// A `Done` event for a run that failed.
    pub fn failed(error: String, code: &str) -> Self {
        LocalAgentEvent::Done {
            ok: false,
            error: Some(error),
            error_code: Some(code.to_string()),
            result_text: None,
            input_tokens: None,
            output_tokens: None,
            allow_rules: vec![],
        }
    }
}

pub const CODE_STOPPED: &str = "stopped";
pub const CODE_BUDGET: &str = "budget_exceeded";
pub const CODE_FAILED: &str = "harness_failed";
pub const CODE_NOT_LOGGED_IN: &str = "harness_not_logged_in";
pub const CODE_MISSING: &str = "harness_missing";
/// The request's `work_dir` is not an existing folder the user owns.
pub const CODE_BAD_WORK_DIR: &str = "bad_work_dir";

/// Error text that means the CLI is not logged in, for every harness.
const LOGIN_NEEDLES: &[&str] = &[
    "not logged in",
    "/login",
    "auth login",
    "codex login",
    "invalid api key",
    "authentication_error",
    "oauth token has expired",
    "please log in",
    "401 unauthorized",
    "missing bearer",
    "token_expired",
    "refresh token",
    "please set an auth method",
    "gemini_api_key",
];

/// `harness_not_logged_in` when an error reads like a login problem.
pub fn error_code(error: &str) -> &'static str {
    let text = error.to_ascii_lowercase();
    if LOGIN_NEEDLES.iter().any(|needle| text.contains(needle)) {
        CODE_NOT_LOGGED_IN
    } else {
        CODE_FAILED
    }
}

// --- Finding the CLI ---------------------------------------------------------

/// Folders CLIs usually install into. A GUI app opened from Finder starts with
/// a short PATH, so these are searched after the login shell's PATH.
fn extra_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = home
        .map(|h| {
            [
                ".local/bin",
                ".claude/local",
                ".npm-global/bin",
                ".bun/bin",
                ".volta/bin",
            ]
            .iter()
            .map(|d| h.join(d))
            .collect()
        })
        .unwrap_or_default();
    if cfg!(windows) {
        // npm's global folder, where `npm install -g` puts the shims.
        if let Some(appdata) = std::env::var_os("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
    } else {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    dirs
}

/// The user's home folder: `HOME`, else (Windows) `USERPROFILE`.
pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// The login shell's PATH, read once. Empty when it cannot be read.
fn login_shell_path() -> &'static OsString {
    static PATH: OnceLock<OsString> = OnceLock::new();
    PATH.get_or_init(|| {
        // Windows has no login shell; its GUI apps get the full PATH.
        if cfg!(windows) {
            return OsString::new();
        }
        let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
        // A marker, so anything a profile prints before it is skipped.
        let out = output(
            Path::new(&shell),
            &["-lc", "printf '__NOCAL_PATH__%s' \"$PATH\""],
            None,
            Duration::from_secs(5),
        );
        out.and_then(|out| {
            out.stdout
                .split_once("__NOCAL_PATH__")
                .map(|(_, p)| p.trim().into())
        })
        .unwrap_or_default()
    })
}

/// Every folder searched for a CLI, in order, without repeats.
fn search_dirs() -> Vec<PathBuf> {
    let home = home_dir();
    let mut dirs: Vec<PathBuf> = Vec::new();
    let host = std::env::var_os("PATH").unwrap_or_default();
    for list in [login_shell_path().clone(), host] {
        dirs.extend(std::env::split_paths(&list));
    }
    dirs.extend(extra_dirs(home.as_deref()));
    let mut seen = std::collections::HashSet::new();
    // Only absolute folders: a relative entry such as `.` would depend on the
    // folder the app started in.
    dirs.retain(|d| d.is_absolute() && seen.insert(d.clone()));
    dirs
}

/// The PATH a CLI runs with: the same folders it was found in.
pub fn run_path() -> OsString {
    std::env::join_paths(search_dirs()).unwrap_or_default()
}

/// Finds `program` in `dirs` and says how to start it with no shell.
pub fn which_in(program: &str, dirs: &[PathBuf]) -> Option<program::Located> {
    let pathext = std::env::var("PATHEXT").ok();
    program::locate(program, dirs, cfg!(windows), pathext.as_deref())
}

pub fn which(program: &str) -> Option<program::Located> {
    which_in(program, &search_dirs())
}

/// A command that opens no console window on Windows. Every process the
/// host starts goes through this: a GUI app's child gets a new console
/// otherwise, which flashes on screen.
pub(crate) fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// What a finished command printed.
pub struct Output {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a command to the end, or kills it after `limit`. Stdout and stderr
/// are read on threads so a full pipe cannot stall the child.
fn output(
    program: &Path,
    args: &[&str],
    path_env: Option<&OsString>,
    limit: Duration,
) -> Option<Output> {
    let mut command = command(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(path) = path_env {
        command.env("PATH", path);
    }
    let mut child = command.spawn().ok()?;
    let read = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = pipe.read_to_string(&mut text);
            text
        })
    };
    let stdout = read(Box::new(child.stdout.take()?));
    let stderr = read(Box::new(child.stderr.take()?));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    Some(Output {
        success: status.success(),
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// `2.1.333 (Claude Code)` -> `2.1.333`. The first word that starts with a
/// digit, after an optional `v`.
pub fn parse_version(out: &str) -> Option<String> {
    let line = out.lines().find(|l| !l.trim().is_empty())?;
    line.split_whitespace()
        .map(|w| w.trim_start_matches('v'))
        .find(|w| w.starts_with(|c: char| c.is_ascii_digit()))
        .map(str::to_string)
}

/// `claude auth status --json` -> its `loggedIn`.
pub fn parse_logged_in(out: &str) -> Option<bool> {
    let value: serde_json::Value = serde_json::from_str(out.trim()).ok()?;
    value.get("loggedIn")?.as_bool()
}

fn check(harness: Harness) -> LocalHarness {
    let located = which(harness.program());
    let mut found = LocalHarness {
        id: harness,
        name: harness.name(),
        path: located.as_ref().map(|l| l.path().display().to_string()),
        version: None,
        logged_in: None,
        default_model: default_model(harness),
        problems: vec![],
    };
    let launch = match located {
        None => {
            found.problems.push(Problem {
                text: format!("{} is not installed.", harness.name()),
                fix: harness.install_fix().into(),
            });
            return found;
        }
        Some(program::Located::Unrunnable { why, .. }) => {
            found.problems.push(Problem {
                text: format!(
                    "{} is installed, but nocal can't start it: {why}",
                    harness.name()
                ),
                fix: harness.install_fix().into(),
            });
            return found;
        }
        Some(program::Located::Ok { launch, .. }) => launch,
    };
    let path_env = run_path();
    let run = |args: &[&str]| {
        let mut all: Vec<&str> = launch.args.iter().map(String::as_str).collect();
        all.extend_from_slice(args);
        output(&launch.program, &all, Some(&path_env), CHECK_LIMIT)
    };
    found.version = run(&["--version"]).and_then(|out| parse_version(&out.stdout));
    found.logged_in = match harness {
        Harness::ClaudeCode => {
            run(&["auth", "status", "--json"]).and_then(|out| parse_logged_in(&out.stdout))
        }
        Harness::Codex => run(&["login", "status"]).and_then(|out| {
            codex::parse_logged_in(out.success, &format!("{}\n{}", out.stdout, out.stderr))
        }),
        // Gemini CLI has no status command; read its settings and env.
        Harness::GeminiCli => {
            gemini::logged_in(home_dir().as_deref(), &|key| std::env::var(key).ok())
        }
    };
    if found.logged_in == Some(false) {
        found.problems.push(Problem {
            text: format!("{} is not logged in.", harness.name()),
            fix: harness.login_fix().into(),
        });
    }
    found
}

/// Checks one CLI: installed, its version, logged in. It may take a few seconds.
pub fn check_harness(harness: Harness) -> LocalHarness {
    check(harness)
}

/// Checks every CLI, in parallel: each check may take a few seconds.
pub fn detect() -> Vec<LocalHarness> {
    let checks: Vec<_> = Harness::ALL
        .into_iter()
        .map(|h| std::thread::spawn(move || check(h)))
        .collect();
    checks
        .into_iter()
        .zip(Harness::ALL)
        .map(|(c, h)| c.join().unwrap_or_else(|_| check_failed(h)))
        .collect()
}

fn check_failed(harness: Harness) -> LocalHarness {
    LocalHarness {
        id: harness,
        name: harness.name(),
        path: None,
        version: None,
        logged_in: None,
        default_model: None,
        problems: vec![],
    }
}

// --- The user's default model ------------------------------------------------

/// Files bigger than this are not read for a default model.
const CONFIG_READ_LIMIT: u64 = 1024 * 1024;

/// A config file's text. None when it is missing, unreadable or too big.
pub(crate) fn read_small(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > CONFIG_READ_LIMIT {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// An env var's value, trimmed. None when it is unset or blank.
pub(crate) fn set_var(var: &dyn Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    var(key)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// The default model the user chose for `harness`, from the CLI's own env
/// and config. Only reads files; never fails.
pub fn default_model(harness: Harness) -> Option<String> {
    default_model_in(harness, home_dir().as_deref(), &|key| {
        std::env::var(key).ok()
    })
}

/// `default_model` with the home folder and env given (tests).
pub fn default_model_in(
    harness: Harness,
    home: Option<&Path>,
    var: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let model = match harness {
        Harness::ClaudeCode => claude::default_model(home, var),
        Harness::Codex => codex::default_model(home, var),
        Harness::GeminiCli => gemini::default_model(home, var),
    }?;
    let model = model.trim();
    // It reaches the CLI's command line, so only a plain name.
    (!model.is_empty() && safe_model(Some(model))).then(|| model.to_string())
}

// --- Running -----------------------------------------------------------------

/// Where a run happens and with what. Separate from `StartRequest` so tests
/// can point it at a fake CLI.
pub struct RunSetup {
    pub program: program::Launch,
    pub path_env: OsString,
    /// The folder that holds one folder per run, such as the desktop app's
    /// `<app cache dir>/local-agent`. The run's own folder goes inside.
    pub base_dir: PathBuf,
    /// The model for a request that names none: the user's default from
    /// `default_model`, so the run uses the user's choice even where the
    /// CLI would not read it the same way.
    pub default_model: Option<String>,
    /// The folder the CLI works in. None: the user's home folder.
    pub work_dir: Option<PathBuf>,
}

/// The host's handle on one run: stop it, and answer its permission
/// requests. Clone it to another thread; every clone is the same run.
#[derive(Clone, Default)]
pub struct RunControl(Arc<ControlState>);

#[derive(Default)]
struct ControlState {
    cancel: AtomicBool,
    asks: Mutex<Asks>,
}

#[derive(Default)]
struct Asks {
    /// Requests sent to the host and not answered yet.
    open: HashSet<String>,
    /// Answers the run has not passed to the CLI yet.
    answers: Vec<(String, Answer)>,
}

impl RunControl {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stops the run. Every open permission request is denied.
    pub fn cancel(&self) {
        self.0.cancel.store(true, Ordering::SeqCst);
    }

    pub fn is_canceled(&self) -> bool {
        self.0.cancel.load(Ordering::SeqCst)
    }

    /// Answers the permission request `id` from a `Permission` event, for
    /// this request only. False when the run has no such open request:
    /// unknown, answered already, or the run stopped.
    pub fn answer(&self, id: &str, allow: bool) -> bool {
        self.answer_with(id, Answer::once(allow))
    }

    /// `answer` with a scope (`Conversation` also allows the event's
    /// `rule` for the rest of the run) and, for a deny, a message for the
    /// agent.
    pub fn answer_with(&self, id: &str, answer: Answer) -> bool {
        let mut asks = self.0.asks.lock().unwrap();
        if !asks.open.remove(id) {
            return false;
        }
        asks.answers.push((id.to_string(), answer));
        true
    }

    fn open(&self, id: &str) {
        self.0.asks.lock().unwrap().open.insert(id.to_string());
    }

    /// True while the host has a request it has not answered.
    fn waiting(&self) -> bool {
        !self.0.asks.lock().unwrap().open.is_empty()
    }

    /// True while the run has a permission request nobody answered yet.
    /// A host's API reporter sends it as `waiting`.
    pub fn is_waiting(&self) -> bool {
        self.waiting()
    }

    /// The CLI took the request back: a late answer gets false.
    fn withdraw(&self, id: &str) {
        let mut asks = self.0.asks.lock().unwrap();
        asks.open.remove(id);
        asks.answers.retain(|(a, _)| a != id);
    }

    fn take_answers(&self) -> Vec<(String, Answer)> {
        std::mem::take(&mut self.0.asks.lock().unwrap().answers)
    }

    /// Ends every request the CLI still waits on: open ones and answers not
    /// passed on yet. Gives their ids, to deny.
    fn close_all(&self) -> Vec<String> {
        let mut asks = self.0.asks.lock().unwrap();
        let mut ids: Vec<String> = asks.open.drain().collect();
        ids.extend(asks.answers.drain(..).map(|(id, _)| id));
        ids
    }
}

/// The request's model, trimmed. None when it is empty.
pub(crate) fn model_name(req: &StartRequest) -> Option<String> {
    req.model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
}

/// A run id is used as a folder name, so it must be a plain token.
fn safe_run_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A model reaches the CLI's command line, so it must be a plain name, never
/// a flag. The same rule as the companion's `MODEL_RE` in nocal-cli.
fn safe_model(model: Option<&str>) -> bool {
    let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) else {
        return true;
    };
    model.len() <= 64
        && model.starts_with(|c: char| c.is_ascii_alphanumeric())
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:[]-".contains(c))
}

#[cfg(unix)]
pub(crate) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
pub(crate) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// Writes a file only the user can read (mode 0600).
pub(crate) fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

#[derive(Clone, Copy)]
enum Signal {
    Term,
    Kill,
}

/// Signals a whole process group (the CLI and everything it started).
#[cfg(unix)]
fn signal_group(pgid: u32, signal: Signal) {
    let signal = match signal {
        Signal::Term => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
    };
    // SAFETY: killpg only sends a signal; an unknown group gives ESRCH.
    unsafe {
        libc::killpg(pgid as libc::pid_t, signal);
    }
}

/// Windows has no process groups: `taskkill /T` stops the CLI and everything
/// it started. There is no gentle stop, so both signals kill.
#[cfg(windows)]
fn signal_group(pid: u32, _signal: Signal) {
    let _ = command("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(any(unix, windows)))]
fn signal_group(_pgid: u32, _signal: Signal) {}

/// Env vars a run never inherits. `CLAUDECODE` and `CLAUDE_CODE_ENTRYPOINT`
/// are set when the app was started from a Claude Code terminal (a dev
/// build): the CLI would treat this run as nested inside that one. The
/// user's nocal login is not the run's business: it has its run token.
pub const REMOVED_ENV: &[&str] = &["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "NOCAL_TOKEN"];
/// Env vars every run gets. `NOCAL_AGENT` marks a nocal command the CLI runs
/// as an AI agent's: no update notice, no `nocal update`. `NOCAL_AGENT_RUN`
/// marks a command inside one of nocal's own runs, so `nocal ask` refuses
/// (no run starts another).
pub const SET_ENV: &[(&str, &str)] = &[("NOCAL_AGENT", "1"), ("NOCAL_AGENT_RUN", "1")];

/// Last `n` non-empty lines.
fn tail(lines: &[String], n: usize) -> String {
    let kept: Vec<&str> = lines
        .iter()
        .map(|l| l.as_str())
        .filter(|l| !l.trim().is_empty())
        .collect();
    kept[kept.len().saturating_sub(n)..].join("\n")
}

/// The longest run budget the host accepts.
pub const MAX_BUDGET_SECONDS: u64 = 1800;
/// The longest wall cap a run gets, whatever the request says.
pub const MAX_WALL_SECONDS: u64 = 4 * MAX_BUDGET_SECONDS;

/// The wall cap of a run: `wall_seconds`, never under the budget or over
/// `MAX_WALL_SECONDS`. Without `wall_seconds` (an older API or page) it is
/// the budget itself, so the run never outlives the API's run token: the
/// budget clock's pauses then give no extra time.
pub fn wall_seconds(req: &StartRequest) -> u64 {
    match req.wall_seconds {
        Some(wall) => wall.clamp(req.budget_seconds, MAX_WALL_SECONDS.max(req.budget_seconds)),
        None => req.budget_seconds,
    }
}

/// Checks a requested working folder: absolute, an existing folder, and
/// (Unix) owned by this user. Gives the resolved path, or why not.
pub fn check_work_dir(path: &Path) -> Result<PathBuf, String> {
    let bad = |why: &str| Err(format!("{}: {why}", path.display()));
    if !path.is_absolute() {
        return bad("the working folder must be an absolute path.");
    }
    let Ok(real) = std::fs::canonicalize(path) else {
        return bad("the working folder does not exist.");
    };
    let Ok(meta) = std::fs::metadata(&real) else {
        return bad("the working folder can't be read.");
    };
    if !meta.is_dir() {
        return bad("the working folder is not a folder.");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid only reads the process's user id.
        if meta.uid() != unsafe { libc::geteuid() } {
            return bad("the working folder belongs to another user.");
        }
    }
    Ok(real)
}
/// How long the run waits for the stderr reader after the CLI exits. A
/// program the CLI started can hold stderr open; the run does not wait on it.
const STDERR_WAIT: Duration = Duration::from_millis(500);

/// The MCP URL a run may connect to: https, or http on a loopback host, with
/// the path `/mcp` (or `/mcp/`), and no user, query or fragment. The same
/// rule as the nocal companion's `mcpUrlAllowed`, without its API list: the
/// desktop app gets this URL from its own API.
pub fn mcp_url_allowed(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    if url.path() != "/mcp" && url.path() != "/mcp/" {
        return false;
    }
    let loopback = match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    match url.scheme() {
        "https" => true,
        "http" => loopback,
        _ => false,
    }
}

/// Why the run was stopped from outside the CLI.
#[derive(Clone, Copy, PartialEq)]
enum StopReason {
    Stopped,
    Budget,
    /// The wall cap: the budget's pauses included.
    Wall,
}

/// Runs the CLI to the end. Calls `on_event` for each event, ending with
/// exactly one `Done`. `on_event` returns false when nobody listens any more,
/// which stops the run. Stops the process group when `control` is canceled
/// or the budget runs out; a stop denies every open permission request.
/// The run's folder is gone when this returns.
pub fn run(
    req: &StartRequest,
    setup: &RunSetup,
    control: &RunControl,
    mut on_event: impl FnMut(LocalAgentEvent) -> bool,
) {
    let filled;
    let req = match (&setup.default_model, model_name(req)) {
        (Some(model), None) => {
            filled = StartRequest {
                model: Some(model.clone()),
                ..req.clone()
            };
            &filled
        }
        _ => req,
    };
    if !safe_run_id(&req.run_id) {
        on_event(LocalAgentEvent::failed("Bad run id.".into(), CODE_FAILED));
        return;
    }
    if !safe_model(req.model.as_deref()) {
        on_event(LocalAgentEvent::failed(
            "The model must be a plain model name.".into(),
            CODE_FAILED,
        ));
        return;
    }
    if !(1..=MAX_BUDGET_SECONDS).contains(&req.budget_seconds) {
        on_event(LocalAgentEvent::failed(
            format!("The run budget must be 1 to {MAX_BUDGET_SECONDS} s."),
            CODE_FAILED,
        ));
        return;
    }
    if !mcp_url_allowed(&req.mcp_url) {
        on_event(LocalAgentEvent::failed(
            "The MCP URL must be nocal's https or loopback /mcp URL.".into(),
            CODE_FAILED,
        ));
        return;
    }
    let work_dir = match req.work_dir.as_deref().map(check_work_dir) {
        None => None,
        Some(Ok(dir)) => Some(dir),
        Some(Err(why)) => {
            on_event(LocalAgentEvent::failed(why, CODE_BAD_WORK_DIR));
            return;
        }
    };
    let dir = setup.base_dir.join(&req.run_id);
    let result = run_in(req, setup, work_dir, &dir, control, &mut on_event);
    // A late answer finds nothing open.
    control.close_all();
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(error) = result {
        on_event(LocalAgentEvent::failed(
            format!("Could not start {}: {error}", req.harness.name()),
            CODE_FAILED,
        ));
    }
}

/// Writes the parser's stdin lines, and closes stdin once it needs no more.
fn send_input(
    parser: &mut dyn StreamParser,
    stdin: &mpsc::Sender<Option<String>>,
    closed: &mut bool,
) {
    for line in parser.take_input() {
        let _ = stdin.send(Some(line));
    }
    if parser.input_done() && !*closed {
        let _ = stdin.send(None);
        *closed = true;
    }
}

fn run_in(
    req: &StartRequest,
    setup: &RunSetup,
    work_dir: Option<PathBuf>,
    dir: &Path,
    control: &RunControl,
    on_event: &mut impl FnMut(LocalAgentEvent) -> bool,
) -> std::io::Result<()> {
    create_private_dir(dir)?;
    let harness = req.harness;
    harness.write_files(req, dir)?;
    let work_dir = work_dir
        .or_else(|| setup.work_dir.clone())
        .or_else(home_dir)
        .unwrap_or_else(|| dir.to_path_buf());
    let mut parser = harness.parser(req, &work_dir);
    let mut command = command(&setup.program.program);
    command
        .args(&setup.program.args)
        .args(harness.args(req, dir))
        .current_dir(&work_dir)
        .env("PATH", &setup.path_env);
    for key in REMOVED_ENV {
        command.env_remove(key);
    }
    command
        .envs(harness.env(req, dir))
        .envs(SET_ENV.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn()?;
    let pgid = child.id();
    write_private(
        &dir.join(PID_FILE),
        // The third line is the process that owns the run, so a sweep with
        // `keep_live_owner` keeps another live process's run.
        &format!(
            "{pgid}\n{}\n{}\n",
            setup.program.program.display(),
            std::process::id()
        ),
    )?;

    // The protocol's lines, one per line; `None` (or the run's end) closes
    // stdin, so the CLI exits once it has answered.
    let (stdin_tx, stdin_rx) = mpsc::channel::<Option<String>>();
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            while let Ok(Some(line)) = stdin_rx.recv() {
                if stdin
                    .write_all(format!("{line}\n").as_bytes())
                    .and_then(|_| stdin.flush())
                    .is_err()
                {
                    return;
                }
            }
        });
    }
    let mut stdin_closed = false;
    send_input(parser.as_mut(), &stdin_tx, &mut stdin_closed);

    let stderr = child.stderr.take().expect("stderr is piped");
    let stderr_lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let (stderr_done_tx, stderr_done) = mpsc::channel::<()>();
    {
        let stderr_lines = stderr_lines.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let mut lines = stderr_lines.lock().unwrap();
                lines.push(line);
                if lines.len() > 50 {
                    lines.remove(0);
                }
            }
            let _ = stderr_done_tx.send(());
        });
    }
    let stdout = child.stdout.take().expect("stdout is piped");
    // Bounded: a CLI that writes faster than the run reads waits on its
    // pipe, so its output never piles up in memory.
    let (tx, rx) = mpsc::sync_channel::<String>(STDOUT_QUEUE_LINES);
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                return;
            }
        }
    });

    let started = Instant::now();
    let budget = Duration::from_secs(req.budget_seconds);
    // The budget clock stops while the host has a request to answer; the
    // wall cap stops too only with `pause_wall_while_waiting`.
    let mut clock = BudgetClock::new(started, budget);
    let mut wall = BudgetClock::new(started, Duration::from_secs(wall_seconds(req)));
    let mut stop: Option<(StopReason, Instant)> = None;
    let mut killed = false;
    let mut stdout_open = true;
    let mut done: Option<LocalAgentEvent> = None;
    // The rule each open request offers, and the rules the user allowed
    // for the conversation.
    let mut offered: Vec<(String, Rule)> = vec![];
    let mut added: Vec<Rule> = vec![];
    let status: Option<ExitStatus> = loop {
        if stop.is_none() {
            for (id, answer) in control.take_answers() {
                let rule = offered
                    .iter()
                    .position(|(k, _)| *k == id)
                    .map(|at| offered.remove(at).1);
                if parser.answer_with(&id, &answer)
                    && answer.allow
                    && answer.scope == Scope::Conversation
                    && let Some(rule) = rule
                    && !added.contains(&rule)
                {
                    added.push(rule);
                }
            }
            for event in parser.take_events() {
                if !on_event(event) {
                    control.cancel();
                }
            }
            send_input(parser.as_mut(), &stdin_tx, &mut stdin_closed);
            let waiting = control.waiting();
            clock.tick(waiting);
            wall.tick(waiting && req.pause_wall_while_waiting);
            let reason = if control.is_canceled() {
                Some(StopReason::Stopped)
            } else if clock.spent() {
                Some(StopReason::Budget)
            } else if wall.spent() {
                Some(StopReason::Wall)
            } else {
                None
            };
            if let Some(reason) = reason {
                // Every open request is denied before the CLI goes.
                for id in control.close_all() {
                    parser.answer(&id, false);
                }
                for event in parser.take_events() {
                    on_event(event);
                }
                send_input(parser.as_mut(), &stdin_tx, &mut stdin_closed);
                signal_group(pgid, Signal::Term);
                stop = Some((reason, Instant::now()));
            }
        }
        if let Some((_, at)) = stop
            && !killed
            && at.elapsed() >= KILL_GRACE
        {
            signal_group(pgid, Signal::Kill);
            let _ = child.kill();
            killed = true;
        }
        // Normally the run ends when the CLI exits and its output closes. A
        // program it started can keep stdout open; once the CLI was killed,
        // its exit is enough, so the run always ends.
        if (killed || !stdout_open)
            && let Some(status) = child.try_wait()?
        {
            break Some(status);
        }
        // The run ends a little after the kill even if the CLI never
        // reports its exit.
        if let Some((_, at)) = stop
            && at.elapsed() >= KILL_GRACE + Duration::from_secs(1)
        {
            signal_group(pgid, Signal::Kill);
            let _ = child.kill();
            break child.try_wait().ok().flatten();
        }
        if stdout_open {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    let events = parser.line(&line);
                    for id in parser.take_withdrawn() {
                        control.withdraw(&id);
                    }
                    for event in events {
                        match event {
                            // Held back: the stderr tail goes first.
                            LocalAgentEvent::Done { .. } => done = Some(event),
                            // A stopping run asks nobody: denied at once.
                            LocalAgentEvent::Permission { ref id, .. }
                                if stop.is_some() || control.is_canceled() =>
                            {
                                parser.answer(id, false);
                            }
                            LocalAgentEvent::Permission {
                                ref id, ref rule, ..
                            } => {
                                if let Some(rule) = rule {
                                    offered.push((id.clone(), rule.clone()));
                                }
                                // Open before the host sees it, so an answer
                                // that comes at once counts.
                                control.open(id);
                                if !on_event(event) {
                                    control.cancel();
                                }
                            }
                            _ => {
                                if !on_event(event) {
                                    control.cancel();
                                }
                            }
                        }
                    }
                    send_input(parser.as_mut(), &stdin_tx, &mut stdin_closed);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => stdout_open = false,
            }
        } else {
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    // Anything the CLI left running in its group goes too. Windows has no
    // group left once the CLI is gone, and taskkill /T needs the live parent.
    #[cfg(unix)]
    signal_group(pgid, Signal::Term);

    // Lines still queued from stdout count, up to the result. The queue is
    // bounded, so the reader may still hold lines it has not sent: wait for
    // its end (the group is gone, so the pipe ends soon), at most DRAIN_WAIT.
    let drain_until = Instant::now() + DRAIN_WAIT;
    loop {
        let left = drain_until.saturating_duration_since(Instant::now());
        let Ok(line) = rx.recv_timeout(left) else {
            break;
        };
        for event in parser.line(&line) {
            match event {
                LocalAgentEvent::Done { .. } => done = Some(event),
                // The CLI is gone: nobody waits for an answer.
                LocalAgentEvent::Permission { .. } => {}
                _ => {
                    on_event(event);
                }
            }
        }
    }
    drop(stdin_tx);
    let _ = stderr_done.recv_timeout(STDERR_WAIT);
    let lines = stderr_lines.lock().unwrap().clone();
    let stderr_tail = tail(&lines, STDERR_TAIL_LINES);
    if !stderr_tail.is_empty() {
        on_event(LocalAgentEvent::Stderr {
            tail: stderr_tail.clone(),
        });
    }
    let done = match (stop.map(|(reason, _)| reason), done) {
        // A result that arrived before the stop still counts.
        (_, Some(done @ LocalAgentEvent::Done { ok: true, .. })) => done,
        (Some(StopReason::Stopped), _) => LocalAgentEvent::failed("Stopped.".into(), CODE_STOPPED),
        (Some(StopReason::Budget), _) => LocalAgentEvent::failed(
            format!(
                "{} ran past its {} s limit.",
                req.harness.name(),
                req.budget_seconds
            ),
            CODE_BUDGET,
        ),
        (Some(StopReason::Wall), _) => LocalAgentEvent::failed(
            format!(
                "{} ran past its {} s wall limit.",
                req.harness.name(),
                wall_seconds(req)
            ),
            CODE_BUDGET,
        ),
        (None, Some(done)) => done,
        (None, None) => {
            let error = parser
                .last_error()
                .or_else(|| (!stderr_tail.is_empty()).then_some(stderr_tail))
                .unwrap_or_else(|| match status {
                    Some(status) => format!("{} exited ({status}).", req.harness.name()),
                    None => format!("{} did not exit.", req.harness.name()),
                });
            let code = error_code(&error);
            LocalAgentEvent::failed(error, code)
        }
    };
    for event in parser.close_steps() {
        on_event(event);
    }
    on_event(with_rules(done, added));
    Ok(())
}

/// `done` with the rules the user allowed for the conversation.
fn with_rules(done: LocalAgentEvent, rules: Vec<Rule>) -> LocalAgentEvent {
    match done {
        LocalAgentEvent::Done {
            ok,
            error,
            error_code,
            result_text,
            input_tokens,
            output_tokens,
            ..
        } => LocalAgentEvent::Done {
            ok,
            error,
            error_code,
            result_text,
            input_tokens,
            output_tokens,
            allow_rules: rules,
        },
        other => other,
    }
}

/// A run clock: the budget, which does not count the time the host takes
/// to answer a request, or the wall cap (paused only with
/// `pause_wall_while_waiting`).
struct BudgetClock {
    started: Instant,
    budget: Duration,
    paused: Duration,
    paused_since: Option<Instant>,
}

impl BudgetClock {
    fn new(started: Instant, budget: Duration) -> Self {
        BudgetClock {
            started,
            budget,
            paused: Duration::ZERO,
            paused_since: None,
        }
    }

    /// Pauses the clock while `waiting`, and starts it again after.
    fn tick(&mut self, waiting: bool) {
        match (waiting, self.paused_since) {
            (true, None) => self.paused_since = Some(Instant::now()),
            (false, Some(since)) => {
                self.paused += since.elapsed();
                self.paused_since = None;
            }
            _ => {}
        }
    }

    /// True once the run used its budget. Never while paused.
    fn spent(&self) -> bool {
        self.paused_since.is_none()
            && self.started.elapsed().saturating_sub(self.paused) >= self.budget
    }
}

/// Stops runs an earlier app session left behind (it quit or crashed), and
/// deletes their folders. A group is killed only while its leader still has
/// the run's folder in its command line or as its working folder, since pids
/// get reused.
pub fn stop_leftover_runs(base_dir: &Path) -> usize {
    sweep_runs(base_dir, false)
}

/// Like `stop_leftover_runs`, for a folder that many processes share (the
/// CLI's `nocal ask` runs): it keeps a run whose owning process still runs,
/// and a new folder whose run has not written its pid file yet.
pub fn stop_dead_owner_runs(base_dir: &Path) -> usize {
    sweep_runs(base_dir, true)
}

fn sweep_runs(base_dir: &Path, keep_live_owner: bool) -> usize {
    let Ok(entries) = std::fs::read_dir(base_dir) else {
        return 0;
    };
    let mut stopped = 0;
    for entry in entries.flatten() {
        let dir = entry.path();
        let text = std::fs::read_to_string(dir.join(PID_FILE)).ok();
        let line = |n: usize| -> Option<u32> {
            let l = text.as_deref()?.split('\n').nth(n)?.trim();
            if l.is_empty() || !l.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            l.parse().ok()
        };
        let pid = line(0).filter(|p| *p != 0);
        if keep_live_owner {
            let keep = match line(2) {
                None => pid.is_none() && folder_is_new(&dir),
                Some(owner) => process_alive(owner),
            };
            if keep {
                continue;
            }
        }
        // Windows: pids are reused and there is no cheap check that the
        // process is still the run's, so only the folder goes.
        #[cfg(windows)]
        let pid: Option<u32> = pid.and(None);
        if let Some(pid) = pid {
            let command = command("ps")
                .args(["-o", "command=", "-p", &pid.to_string()])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default();
            let dir_text = dir.to_string_lossy();
            // lsof prints the resolved path (/private/var, not /var).
            let real = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            if command.contains(&*dir_text)
                || process_cwd(pid).is_some_and(|cwd| Path::new(&cwd) == real)
            {
                kill_group(pid);
                stopped += 1;
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    stopped
}

/// A run folder made in the last minute: its run may still be starting.
fn folder_is_new(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < std::time::Duration::from_secs(60))
}

/// True while a process with this pid runs (EPERM: it runs as another user).
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    // SAFETY: signal 0 only checks that the process exists.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Windows: no cheap check; treat another owner as alive, so a sweep never
/// removes another terminal's run.
#[cfg(not(unix))]
fn process_alive(_pid: u32) -> bool {
    true
}

/// How long a leftover run's group gets to die before the sweep goes on.
#[cfg(unix)]
const LEFTOVER_KILL_WAIT: Duration = Duration::from_secs(2);

/// Kills a leftover run's process group, and sends SIGKILL again until no
/// live process is left in it. On macOS one `killpg` can miss a process in
/// the group: the shell that leads the group keeps running while its child
/// dies.
#[cfg(unix)]
fn kill_group(pgid: u32) {
    let deadline = Instant::now() + LEFTOVER_KILL_WAIT;
    signal_group(pgid, Signal::Kill);
    while group_alive(pgid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        signal_group(pgid, Signal::Kill);
    }
}

#[cfg(not(unix))]
fn kill_group(pid: u32) {
    signal_group(pid, Signal::Kill);
}

/// Whether the group still has a process this user can signal. macOS skips
/// zombies (EPERM); Linux counts one until its parent reaps it, which init
/// does at once for a leftover run.
#[cfg(unix)]
fn group_alive(pgid: u32) -> bool {
    // SAFETY: signal 0 only checks; it sends nothing.
    unsafe { libc::killpg(pgid as libc::pid_t, 0) == 0 }
}

/// A process's working folder. Linux reads `/proc`; macOS asks `lsof`.
/// None when it cannot tell.
#[cfg(target_os = "linux")]
fn process_cwd(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .map(|p| p.display().to_string())
}

#[cfg(not(target_os = "linux"))]
fn process_cwd(pid: u32) -> Option<String> {
    let out = command("lsof")
        .args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix('n').map(str::to_string))
}

#[cfg(test)]
mod golden_tests;
#[cfg(test)]
mod tests;
