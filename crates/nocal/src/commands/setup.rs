//! `nocal setup`: sign in, tab completion, the Claude Code skill, the
//! agent companion and the desktop app, as questions at a terminal; the
//! commands to run without one.

use crate::agent::service::{Service, installed_port};
use crate::args::{Action, Cmd, Opt, OptMap, OptMapExt, OptValue};
use crate::commands::agent::{
    agent_not_allowed, agent_run, companion_service, install_companion, not_answering,
};
use crate::commands::app::{app_install_text, mac_verifier};
use crate::commands::completion::completion_script;
use crate::commands::login::browser_login;
use crate::config::{Env, env_value, home_dir};
use crate::context::Ctx;
use crate::desktop_app::{AppResult, InstalledApp, Steps, app_os, install_app, installed_app};
use crate::errors::{Result, plain_error, strip_control};
use crate::http::VERSION;
use crate::input::node_message;
use crate::output::{Mode, write_stdout};
use crate::style::{Mark, Pen};
use crate::update::{
    InstallMethod, dir_on_path, install_method, npm_global_bin, npm_install, run_program,
    this_platform,
};
use nocal_harness::Harness;
use serde_json::{Value, json};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The commands that end the setup.
pub const TRY_IT: [&str; 3] = [
    "nocal needs-you list",
    "nocal tasks list",
    "nocal notes list",
];

const WITH_TOKEN: &str = "nocal login --with-token < token.txt";
const AGENT_INSTALL: &str = "nocal agent install";
const PAIR: &str = "nocal agent pair";
/// The command that installs the desktop app, for a run with no terminal.
pub const APP_INSTALL: &str = "nocal app install --yes";

/// Said after the companion is set up when no coding-agent CLI was found.
pub const NO_HARNESS: &str = "No Claude Code, Codex or Gemini CLI was found on this computer. Install Claude Code (https://claude.com/claude-code), then press Check again in nocal.";

const AFTER_HELP: &str = "
At a terminal, setup asks up to six questions. Each one says what Enter
does: it signs you in, turns on the agent companion and gets the desktop
app, and skips the rest.
Each answer is saved at once.

  1. Sign in with your browser (nocal login).
  2. Write the tab completion file for your shell.
  3. Add the line that loads it to your shell's rc file (zsh and bash).
  4. Copy the nocal agent skill to ~/.claude/skills/nocal for Claude Code.
     If you edited the skill, setup says so: your edits will be replaced.
  5. When Claude Code, Codex or Gemini CLI is installed: let the nocal web
     app use it (nocal agent install). Enter means yes. With
     --agent this question comes right after sign-in.
  6. On macOS and Windows, when the nocal desktop app is not installed:
     get it (nocal app install). Enter means yes.

When the companion is already set up, setup checks that it answers (and
starts it again if not). Setup does not pair a browser: run nocal agent
pair for that.

Without a terminal it asks nothing: it prints the commands to run instead.
--yes does every step without asking, but never edits an rc file: it
prints the line to add. It leaves a skill you edited, and with CI set it
does not sign in. It does not set up the agent companion, which listens
on 127.0.0.1, unless you also pass --agent, and it does not download the
desktop app: it prints nocal app install --yes. An AI agent may not run
setup --yes.";

pub fn command() -> Cmd {
    Cmd::new(
        "setup",
        "Set up nocal: sign in, add tab completion and the Claude Code skill",
    )
    .option(Opt::new(
        "--yes",
        "Do every step without asking (never edits a shell rc file)",
    ))
    .option(Opt::new("--no-completions", "Skip tab completion"))
    .option(Opt::new("--no-skill", "Skip the Claude Code skill"))
    .option(Opt::new(
        "--agent",
        "Always set up the agent companion for the nocal web app, even with --yes",
    ))
    .option(Opt::new("--no-agent", "Skip the agent companion"))
    .after(AFTER_HELP)
    .action(Action::Run(run))
}

// ------------------------------------------------------------ the skill

/// Each file of the skill folder, by name, built into nocal as text.
pub const SKILL_FILES: [(&str, &str); 3] = [
    (
        "SKILL.md",
        include_str!("../../../../skills/nocal/SKILL.md"),
    ),
    (
        "reference.md",
        include_str!("../../../../skills/nocal/reference.md"),
    ),
    (
        "generated.md",
        include_str!("../../../../skills/nocal/generated.md"),
    ),
];

/// The record setup writes beside the skill: a SHA-256 of each file it
/// installed, as `{"files":{"SKILL.md":"<hex>",...}}`. When a file no
/// longer matches its hash, the person edited the skill.
pub const SKILL_RECORD: &str = ".nocal-skill.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillState {
    /// No skill folder.
    Missing,
    /// The files match this nocal's skill.
    Current,
    /// Every file setup recorded is still as setup wrote it. Safe to
    /// update, even when this nocal's skill has other files.
    Old,
    /// A file differs from what setup wrote (or setup never wrote them).
    /// Edits would be lost, so `--yes` leaves them.
    Modified,
    Link,
    NoClaude,
}

/// The Claude Code skill folder: $CLAUDE_CONFIG_DIR/skills/nocal, else ~/.claude/skills/nocal.
pub fn skill_dir(env: &Env, home: &Path) -> PathBuf {
    let base = match env_value(env, "CLAUDE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => home.join(".claude"),
    };
    base.join("skills").join("nocal")
}

/// A file as text (`readFileSync(file, "utf8")`), or None.
fn read_text(file: &Path) -> Option<String> {
    std::fs::read(file)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Write a file and its folders. The error is worded as Node words it.
fn write_text(file: &Path, text: &str) -> std::result::Result<(), String> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| node_message(&e, "mkdir", &parent.display().to_string()))?;
    }
    std::fs::write(file, text).map_err(|e| node_message(&e, "open", &file.display().to_string()))
}

fn sha256(text: &str) -> String {
    crate::update::sha256_hex(text.as_bytes())
}

/// The old record: one hash over every file's name and text.
fn joined_hash(dir: &Path) -> String {
    let mut names: Vec<&str> = SKILL_FILES.iter().map(|(n, _)| *n).collect();
    names.sort();
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    for name in names {
        let text = read_text(&dir.join(name)).unwrap_or_default();
        ctx.update(format!("{name}\0{text}\0").as_bytes());
    }
    ctx.finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// True when every file in the record still matches its recorded hash.
fn unedited(dir: &Path) -> bool {
    let Some(record) = read_text(&dir.join(SKILL_RECORD)).and_then(|t| crate::js::parse(&t)) else {
        return false;
    };
    if let Some(hash) = record.get("sha256").and_then(Value::as_str) {
        return hash == joined_hash(dir);
    }
    let Some(files) = record.get("files").and_then(Value::as_object) else {
        return false;
    };
    !files.is_empty()
        && files.iter().all(|(name, hash)| {
            let Some(hash) = hash.as_str() else {
                return false;
            };
            if name.contains('/') || name.contains('\\') || name.starts_with('.') {
                return false;
            }
            read_text(&dir.join(name)).is_some_and(|text| sha256(&text) == hash)
        })
}

pub fn skill_state(dir: &Path) -> SkillState {
    let claude = dir.parent().and_then(Path::parent);
    if !claude.is_some_and(Path::exists) {
        return SkillState::NoClaude;
    }
    match std::fs::symlink_metadata(dir) {
        Err(_) => return SkillState::Missing,
        Ok(meta) if meta.file_type().is_symlink() => return SkillState::Link,
        Ok(_) => {}
    }
    if SKILL_FILES
        .iter()
        .all(|(name, text)| read_text(&dir.join(name)).as_deref() == Some(*text))
    {
        return SkillState::Current;
    }
    if unedited(dir) {
        SkillState::Old
    } else {
        SkillState::Modified
    }
}

pub fn install_skill(dir: &Path) -> std::result::Result<(), String> {
    let mut files = serde_json::Map::new();
    for (name, text) in SKILL_FILES {
        write_text(&dir.join(name), text)?;
        files.insert(name.into(), Value::String(sha256(text)));
    }
    write_text(
        &dir.join(SKILL_RECORD),
        &format!("{}\n", crate::js::stringify(&json!({ "files": files }))),
    )
}

// ------------------------------------------------------------ completion

/// Shell completion: the standard per-user file for each shell, and the
/// rc line when the shell needs one.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletionPlan {
    pub shell: &'static str,
    /// Where the script goes.
    pub file: PathBuf,
    /// The rc file that must load it. None when the shell loads it by itself (fish).
    pub rc: Option<RcLine>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RcLine {
    pub file: PathBuf,
    pub line: String,
    /// Text in the rc file that shows it loads the script already.
    pub marker: &'static str,
}

/// `path.basename()` of a POSIX path.
fn basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// The completion file's path as one word for the bash rc line. Inside
/// double quotes bash still expands `$`, backticks and `\\`, so a path with
/// any of those (or `"` or a control character) goes in single quotes,
/// where nothing is expanded.
pub fn shell_path(file: &str, home: &str) -> String {
    if file
        .chars()
        .any(|c| matches!(c, '"' | '$' | '`' | '\\') || c < ' ' || c == '\u{7f}')
    {
        return format!("'{}'", file.replace('\'', "'\\''"));
    }
    match file.strip_prefix(&format!("{home}/")) {
        Some(rest) => format!("\"$HOME/{rest}\""),
        None => crate::js::stringify(&Value::String(file.to_string())),
    }
}

pub fn completion_plan(env: &Env, home: &Path, platform: &str) -> Option<CompletionPlan> {
    if platform == "win32" {
        return None;
    }
    let home_text = home.display().to_string();
    match basename(env.get("SHELL").map(String::as_str).unwrap_or("")) {
        "zsh" => {
            let rc_dir = env_value(env, "ZDOTDIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.to_path_buf());
            Some(CompletionPlan {
                shell: "zsh",
                file: home.join(".zfunc").join("_nocal"),
                rc: Some(RcLine {
                    file: rc_dir.join(".zshrc"),
                    line: "fpath+=(\"$HOME/.zfunc\"); autoload -Uz compinit && compinit".into(),
                    marker: ".zfunc",
                }),
            })
        }
        "bash" => {
            let data = env_value(env, "XDG_DATA_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local").join("share"));
            let file = data
                .join("bash-completion")
                .join("completions")
                .join("nocal");
            let shown = shell_path(&file.display().to_string(), &home_text);
            // Terminal on macOS opens login shells, which read ~/.bash_profile, not ~/.bashrc.
            let rc_file = home.join(if platform == "darwin" {
                ".bash_profile"
            } else {
                ".bashrc"
            });
            Some(CompletionPlan {
                shell: "bash",
                file,
                rc: Some(RcLine {
                    file: rc_file,
                    line: format!("source {shown}"),
                    marker: "bash-completion/completions/nocal",
                }),
            })
        }
        "fish" => {
            let config = env_value(env, "XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"));
            Some(CompletionPlan {
                shell: "fish",
                file: config.join("fish").join("completions").join("nocal.fish"),
                rc: None,
            })
        }
        _ => None,
    }
}

/// The rc file already loads the completion.
fn rc_has_marker(rc: &RcLine) -> bool {
    read_text(&rc.file).is_some_and(|t| t.contains(rc.marker))
}

/// Add the completion line to an rc file, after a blank line and a comment.
pub fn append_rc_line(rc: &RcLine) -> std::result::Result<(), String> {
    let shown = rc.file.display().to_string();
    let old = read_text(&rc.file).unwrap_or_default();
    let gap = if !old.is_empty() && !old.ends_with('\n') {
        "\n"
    } else {
        ""
    };
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&rc.file)
        .map_err(|e| node_message(&e, "open", &shown))?;
    file.write_all(format!("{gap}\n# nocal tab completion\n{}\n", rc.line).as_bytes())
        .map_err(|e| node_message(&e, "write", &shown))
}

/// A path with the home folder as `~`.
pub fn tilde(file: &Path, home: &Path) -> String {
    let file = file.display().to_string();
    let home = home.display().to_string();
    if file == home {
        return "~".into();
    }
    match file.strip_prefix(&format!("{home}/")) {
        Some(rest) => format!("~/{rest}"),
        None => file,
    }
}

// ------------------------------------------------------------ the rest

/// May this run ask questions? Only with a person at a terminal: not with
/// --json, in CI, through a pipe or in an agent.
pub fn can_ask(env: &Env, json: bool) -> bool {
    !json
        && env_value(env, "CI").is_none()
        && agent_run(env).is_none()
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
}

/// Can a browser on this machine reach the CLI's login server? Not over
/// SSH, and not on Linux with no display.
pub fn browser_likely(env: &Env, platform: &str) -> bool {
    if ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|k| env_value(env, k).is_some())
    {
        return false;
    }
    !(platform == "linux"
        && env_value(env, "DISPLAY").is_none()
        && env_value(env, "WAYLAND_DISPLAY").is_none())
}

/// "Claude Code", "Claude Code and Codex", "Claude Code, Codex and Gemini CLI".
pub fn harness_names(ids: &[Harness], joiner: &str) -> String {
    let names: Vec<&str> = ids.iter().map(|h| h.name()).collect();
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} {joiner} {last}", rest.join(", ")),
    }
}

/// Folders CLIs usually install into.
fn extra_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = [
        ".local/bin",
        ".claude/local",
        ".npm-global/bin",
        ".bun/bin",
        ".volta/bin",
    ]
    .iter()
    .map(|d| home.join(d))
    .collect();
    dirs.push("/opt/homebrew/bin".into());
    dirs.push("/usr/local/bin".into());
    dirs
}

/// The CLIs on PATH and in the usual install folders.
fn harnesses_on_path(env: &Env, home: &Path, platform: &str) -> Vec<Harness> {
    let sep = if platform == "win32" { ';' } else { ':' };
    let mut dirs: Vec<PathBuf> = env
        .get("PATH")
        .map(String::as_str)
        .unwrap_or("")
        .split(sep)
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .collect();
    dirs.extend(extra_dirs(home));
    Harness::ALL
        .into_iter()
        .filter(|h| nocal_harness::which_in(h.program(), &dirs).is_some())
        .collect()
}

/// What setup does about the agent companion.
struct CompanionPlan {
    /// Offer it: a CLI is on PATH, or `--agent`.
    offer: bool,
    /// It is registered to start at login already.
    on: bool,
    /// The CLIs found.
    found: Vec<Harness>,
    /// The question's subject: the CLIs found, or all three.
    names: String,
    service: Option<Service>,
}

fn no_companion() -> CompanionPlan {
    CompanionPlan {
        offer: false,
        on: false,
        found: Vec::new(),
        names: String::new(),
        service: None,
    }
}

fn companion_plan(ctx: &Ctx, s: &SetupOptions, home: &Path, from_npx: bool) -> CompanionPlan {
    // An npx run can't install it: its cache can be deleted.
    if s.agent == Some(false) || from_npx {
        return no_companion();
    }
    let Some(service) = companion_service(ctx) else {
        return no_companion();
    };
    let found = harnesses_on_path(&ctx.env, home, this_platform());
    if found.is_empty() && s.agent != Some(true) {
        return no_companion();
    }
    let on = service.registered();
    let names = if found.is_empty() {
        harness_names(&Harness::ALL, "or")
    } else {
        harness_names(&found, "and")
    };
    CompanionPlan {
        offer: true,
        on,
        found,
        names,
        service: Some(service),
    }
}

/// `nocal agent install`, as setup runs it. A registered companion that
/// answers is kept; one that does not is registered and started again. It
/// does not open the browser: pairing is a separate step. True when the
/// companion answered.
fn set_up_companion(ctx: &Ctx, plan: &CompanionPlan, say: &mut dyn FnMut(Mark, &str)) -> bool {
    let Some(service) = &plan.service else {
        return false;
    };
    // Keep the port of a companion that is set up already (`install --port N`).
    let mut opts = OptMap::new();
    if plan.on
        && let Some(port) = installed_port(&service.file)
    {
        opts.insert("port".into(), OptValue::Str(port.to_string()));
    }
    opts.insert("open".into(), OptValue::Bool(false));
    let done = match install_companion(ctx, &opts, service, true) {
        Ok(done) => done,
        Err(err) => {
            say(
                Mark::Fail,
                &format!(
                    "Did not set up the agent companion: {}",
                    strip_control(&err.message)
                ),
            );
            return false;
        }
    };
    if let Some(warning) = &done.warning {
        say(Mark::Caution, warning);
    }
    let running = done.output["running"] == true;
    if running {
        say(
            Mark::Ok,
            "The nocal agent companion is on. It starts at login.",
        );
    } else {
        say(Mark::Caution, &not_answering(&done.output));
    }
    if plan.found.is_empty() {
        say(Mark::Caution, NO_HARNESS);
    }
    say(
        Mark::Note,
        &format!("To use it from nocal in a browser, run: {PAIR}"),
    );
    running
}

struct SetupOptions {
    yes: bool,
    completions: bool,
    skill: bool,
    /// `--agent` (true), `--no-agent` (false) or neither.
    agent: Option<bool>,
}

/// What an npm install from setup did.
struct Installed {
    ok: bool,
    /// Why it failed, for the person.
    why: Option<String>,
    /// When nocal is installed but not on PATH: the folder npm put it in.
    missing_bin: Option<String>,
}

/// Install this nocal version with npm, then check that `nocal` runs by
/// name. With `inherit`, npm prints to this terminal.
fn install_with_npm(env: &Env, platform: &str, inherit: bool) -> Installed {
    let command = npm_install();
    let mut words = command.split(' ');
    let file = words.next().unwrap_or("npm");
    let args: Vec<&str> = words.collect();
    let (code, _) = run_program(file, &args, inherit, None);
    if code != 0 {
        return Installed {
            ok: false,
            why: Some(if code == -1 {
                "npm did not run. Install Node.js and npm, then run the command below.".into()
            } else {
                format!(
                    "npm stopped with exit {code}. If it said EACCES, npm's global folder needs other rights: see https://docs.npmjs.com/resolving-eacces-permissions-errors-when-installing-packages-globally"
                )
            }),
            missing_bin: None,
        };
    }
    // Under npx, PATH holds npx's own node_modules/.bin, where a `nocal`
    // always exists. So check for npm's global bin folder, not for a file.
    let (code, stdout) = run_program(
        "npm",
        &["prefix", "-g"],
        false,
        Some(Duration::from_secs(30)),
    );
    let prefix = (code == 0)
        .then(|| {
            let text = crate::js::trim(&stdout).to_string();
            text.split('\n')
                .next_back()
                .map(|l| crate::js::trim(l).to_string())
                .unwrap_or_default()
        })
        .filter(|p| !p.is_empty());
    let Some(prefix) = prefix else {
        return Installed {
            ok: true,
            why: None,
            missing_bin: Some("npm's global bin folder (run: npm prefix -g)".into()),
        };
    };
    let bin = npm_global_bin(&prefix, platform);
    let on_path = dir_on_path(&bin, env.get("PATH").map(String::as_str), platform);
    Installed {
        ok: true,
        why: None,
        missing_bin: (!on_path).then_some(bin),
    }
}

/// The lines that say nocal is installed but not on PATH, and how to fix it.
fn path_fix(
    bin: &str,
    platform: &str,
    home: &Path,
    plan: Option<&CompletionPlan>,
) -> (String, String) {
    if platform == "win32" {
        return (
            format!(
                "npm installed nocal in {bin}, but that folder is not on your Path, so `nocal` won't run by name. Add it in PowerShell with the line below, then open a new terminal. Or open Settings, search for \"environment variables\", choose \"Edit environment variables for your account\", select Path, choose Edit, then New, and paste {bin}."
            ),
            format!(
                "[Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path','User') + ';{}', 'User')",
                bin.replace('\'', "''")
            ),
        );
    }
    let rc = plan
        .and_then(|p| p.rc.as_ref())
        .map(|r| r.file.clone())
        .unwrap_or_else(|| home.join(".profile"));
    (
        format!(
            "npm installed nocal in {bin}, but that folder is not on your PATH, so `nocal` won't run by name. Add this line to {}, then open a new terminal:",
            tilde(&rc, home)
        ),
        format!("export PATH=\"{bin}:$PATH\""),
    )
}

/// Who is signed in: None when no one, Some(None) when the account is unknown.
fn signed_in_as(ctx: &Ctx) -> Option<Option<String>> {
    if ctx.env_token().ok()?.is_some() {
        return Some(None);
    }
    let api_url = ctx.endpoints().ok()?.api_url;
    let saved = ctx.store().ok()?.get(&api_url).ok()??;
    let email = saved
        .get("user")
        .and_then(|u| u.get("login_email"))
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty())
        .map(strip_control);
    Some(email)
}

const NUMBERS: [&str; 8] = [
    "No questions",
    "One question",
    "Two questions",
    "Three questions",
    "Four questions",
    "Five questions",
    "Six questions",
    "Seven questions",
];

/// The opening line's count: "Two questions", or "Up to two questions"
/// when some may not be asked.
pub fn question_count(count: usize, maybe: bool) -> String {
    let word = NUMBERS.get(count).copied().unwrap_or("");
    if maybe && count > 1 {
        format!("Up to {}", word.to_lowercase())
    } else if count < NUMBERS.len() {
        word.to_string()
    } else {
        // Past the list of number words.
        "undefined".into()
    }
}

fn setup_output(
    asked: bool,
    run: &[String],
    signed_in: bool,
    completions: Option<String>,
    skill: Option<String>,
    installed: bool,
    agent_companion: bool,
) -> Value {
    // `nocal setup --json` output. Public contract: add fields only.
    json!({
        "asked": asked,
        "run": run,
        "signed_in": signed_in,
        "completions": completions,
        "skill": skill,
        "installed": installed,
        "agent_companion": agent_companion,
    })
}

fn run(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let options = SetupOptions {
        yes: opts.flag("yes"),
        completions: !matches!(opts.get("completions"), Some(OptValue::Bool(false))),
        skill: !matches!(opts.get("skill"), Some(OptValue::Bool(false))),
        agent: match opts.get("agent") {
            Some(OptValue::Bool(b)) => Some(*b),
            _ => None,
        },
    };
    run_setup(ctx, &options)
}

fn run_setup(ctx: &Ctx, options: &SetupOptions) -> Result<()> {
    let out = ctx.output();
    let json = out.mode == Mode::Json;
    let env = &ctx.env;
    let platform = this_platform();
    let home = home_dir(env);
    let browser = browser_likely(env, platform);
    let plan = if options.completions {
        completion_plan(env, &home, platform)
    } else {
        None
    };
    let dir = skill_dir(env, &home);
    let mut who = signed_in_as(ctx);
    // From npx, nocal is not installed yet: the first step installs it.
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let from_npx = install_method(&exe) == InstallMethod::Npx;
    // An AI agent never sets up the companion, so don't look.
    let companion = if agent_run(env).is_some() {
        no_companion()
    } else {
        // pnpm's path changes with each version: no companion from there.
        let from_pnpm = install_method(&exe).pnpm();
        companion_plan(ctx, options, &home, from_npx || from_pnpm)
    };
    let app = app_plan(platform, || installed_app(env, platform));

    if !options.yes && !can_ask(env, json) {
        // No person to ask: say what to run instead.
        let signed_in = who.is_some();
        let mut run: Vec<String> = Vec::new();
        if from_npx {
            run.push(npm_install());
        }
        if !signed_in {
            run.push(if browser { "nocal login" } else { WITH_TOKEN }.into());
        }
        if options.completions || options.skill {
            run.push("nocal setup --yes".into());
        }
        if companion.offer && !companion.on {
            run.push(AGENT_INSTALL.into());
        }
        if let Some(command) = app_command(&app) {
            run.push(command.into());
        }
        let result = setup_output(false, &run, signed_in, None, None, false, false);
        out.result(&result, |_| {
            let mut lines =
                vec!["Setup asks questions, so it needs a terminal. Here, run these:".to_string()];
            for c in &run {
                lines.push(if *c == npm_install() {
                    format!("  {c}   # install nocal so you can run it by name")
                } else if c == "nocal login" {
                    "  nocal login              # sign in with your browser".into()
                } else if c == WITH_TOKEN {
                    format!("  {WITH_TOKEN}   # sign in with a token, with no browser")
                } else if c == APP_INSTALL {
                    format!("  {APP_INSTALL}  # get the nocal desktop app")
                } else if c == AGENT_INSTALL {
                    format!(
                        "  {AGENT_INSTALL}      # let the nocal web app use {} on this computer",
                        companion.names
                    )
                } else {
                    "  nocal setup --yes        # tab completion and the Claude Code skill, no questions".into()
                });
            }
            lines.join("\n")
        });
        return Ok(());
    }
    if options.yes
        && let Some(marker) = agent_run(env)
    {
        return Err(agent_not_allowed("nocal setup --yes", marker));
    }

    if options.yes {
        let mut notes: Vec<String> = Vec::new();
        let mut want_completions = options.completions;
        let mut want_skill = options.skill;
        let mut installed = false;
        let mut completions = None;
        let mut skill = None;
        let mut agent_companion = false;
        if from_npx {
            let done = install_with_npm(env, platform, false);
            installed = done.ok;
            if !done.ok {
                notes.push(format!(
                    "Did not install nocal. {} Install it with: {}",
                    done.why.unwrap_or_default(),
                    npm_install()
                ));
                notes.push(
                    "Skipped tab completion and the Claude Code skill: they need nocal installed."
                        .into(),
                );
                want_completions = false;
                want_skill = false;
            } else if let Some(bin) = &done.missing_bin {
                let (text, command) = path_fix(bin, platform, &home, plan.as_ref());
                notes.push(format!("{text} {command}"));
            }
        }
        if who.is_none() {
            if env_value(env, "CI").is_some() {
                notes.push(format!(
                    "CI is set, so setup did not sign in. Sign in with a token: {WITH_TOKEN}"
                ));
            } else if browser {
                match browser_login(ctx, true) {
                    Ok(done) => {
                        who = Some(done["user"]["login_email"].as_str().map(str::to_string));
                    }
                    Err(err) => notes.push(format!("Not signed in: {}", err.message)),
                }
            } else {
                notes.push(format!(
                    "No browser here. Sign in with a token: {WITH_TOKEN}"
                ));
            }
        }
        // With --agent, the companion comes right after sign-in.
        if companion.offer && options.agent == Some(true) {
            agent_companion = set_up_companion(ctx, &companion, &mut |kind, text| {
                if kind != Mark::Ok {
                    notes.push(text.to_string());
                }
            });
        }
        if let Some(plan) = plan.as_ref().filter(|_| want_completions) {
            let script = completion_script(plan.shell, &crate::program());
            write_text(&plan.file, &script).map_err(plain_error)?;
            completions = Some(plan.file.display().to_string());
            if let Some(rc) = &plan.rc
                && !rc_has_marker(rc)
            {
                notes.push(format!(
                    "To load tab completion, add this line to {}: {}",
                    tilde(&rc.file, &home),
                    rc.line
                ));
            }
        }
        if want_skill {
            match skill_state(&dir) {
                SkillState::Missing | SkillState::Old => {
                    install_skill(&dir).map_err(plain_error)?;
                    skill = Some(dir.display().to_string());
                }
                SkillState::Modified => notes.push(format!(
                    "{} has your own edits. Left it as it is. Run nocal setup at a terminal to replace it.",
                    tilde(&dir, &home)
                )),
                SkillState::Link => notes.push(format!(
                    "{} is a link. Left it as it is.",
                    tilde(&dir, &home)
                )),
                SkillState::NoClaude => notes.push(
                    "Claude Code is not set up here (no ~/.claude). Skipped the skill.".into(),
                ),
                SkillState::Current => {}
            }
        }
        if companion.offer && options.agent != Some(true) && !companion.on {
            notes.push(format!(
                "To let the nocal web app use {} on this computer, run: {AGENT_INSTALL}",
                companion.names
            ));
        }
        if let Some(command) = app_command(&app) {
            notes.push(format!("To get the nocal desktop app, run: {command}"));
        }
        let signed_in = who.is_some();
        for note in &notes {
            out.note(note);
        }
        let pen = Pen::stdout(env);
        let result = setup_output(
            false,
            &[],
            signed_in,
            completions.clone(),
            skill.clone(),
            installed,
            agent_companion,
        );
        out.result(&result, |_| {
            let mut lines = Vec::new();
            if installed {
                lines.push(pen.ok(&format!("Installed nocal {VERSION} with npm.")));
            }
            lines.push(if signed_in {
                pen.ok("Signed in.")
            } else {
                pen.caution("Not signed in.")
            });
            if let Some(file) = &completions {
                lines.push(pen.ok(&format!("Wrote {}.", tilde(Path::new(file), &home))));
            }
            if let Some(dir) = &skill {
                lines.push(pen.ok(&format!(
                    "Installed the nocal skill in {}.",
                    tilde(Path::new(dir), &home)
                )));
            }
            if agent_companion {
                lines.push(pen.ok("The nocal agent companion is on. It starts at login."));
            }
            lines.join("\n")
        });
        return Ok(());
    }

    // At a terminal: the questions.
    let pen = Pen::stdout(env);
    let mut person = TerminalAsk::new(pen);
    questions(
        ctx,
        Questions {
            person: &mut person,
            pen,
            home: &home,
            platform,
            plan,
            dir: &dir,
            browser,
            who,
            from_npx,
            want_skill: options.skill,
            want_completions: options.completions,
            companion: &companion,
            agent_first: options.agent == Some(true),
            app: &app,
        },
    );
    Ok(())
}

/// The person at the terminal: questions go out, typed lines come back.
pub trait Ask {
    /// Ask one thing: a bold label, a dim hint, then `› `. None when input ends (Ctrl-D).
    fn ask(&mut self, label: &str, hint: &str) -> Option<String>;
    /// Show a line.
    fn tell(&mut self, text: &str);
}

/// Questions on stdout, answers from stdin, one line at a time.
struct TerminalAsk {
    pen: Pen,
    /// Input has ended (Ctrl-D).
    ended: bool,
}

impl TerminalAsk {
    fn new(pen: Pen) -> TerminalAsk {
        TerminalAsk { pen, ended: false }
    }
}

impl Ask for TerminalAsk {
    fn ask(&mut self, label: &str, hint: &str) -> Option<String> {
        write_stdout(ask_prompt(&self.pen, label, hint).as_bytes());
        // A newline only when input had ended before this question.
        if self.ended {
            write_stdout(b"\n");
            return None;
        }
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => {
                self.ended = true;
                None
            }
            Ok(_) => Some(crate::js::trim(&line).to_string()),
        }
    }

    fn tell(&mut self, text: &str) {
        write_stdout(format!("{text}\n").as_bytes());
    }
}

/// The text before an answer: the label, the hint, then `› `.
fn ask_prompt(pen: &Pen, label: &str, hint: &str) -> String {
    let label = if label.is_empty() {
        String::new()
    } else {
        format!("\n{}\n", pen.bold(label))
    };
    let hint = if hint.is_empty() {
        String::new()
    } else {
        format!("{}\n", pen.dim(hint))
    };
    format!("{label}{hint}{} ", pen.prompt())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Yes,
    Skip,
    Again,
}

/// Yes, skip (n or no), or ask again. Enter is `enter`.
fn answer(text: &str, enter: Answer) -> Answer {
    match text.to_ascii_lowercase().as_str() {
        "" => enter,
        "y" | "yes" => Answer::Yes,
        "n" | "no" => Answer::Skip,
        _ => Answer::Again,
    }
}

/// Ask a yes-or-no question until it gets one. Enter skips, unless `enter`
/// is Yes. None when input ends.
fn ask_yes(person: &mut dyn Ask, label: &str, hint: &str, enter: Answer) -> Option<bool> {
    let mut line = person.ask(label, hint);
    loop {
        let a = answer(&line?, enter);
        if a != Answer::Again {
            return Some(a == Answer::Yes);
        }
        line = person.ask(
            "",
            if enter == Answer::Yes {
                "Press Enter for yes, or type n to skip."
            } else {
                "Type y, or press Enter to skip."
            },
        );
    }
}

struct Questions<'a> {
    person: &'a mut dyn Ask,
    pen: Pen,
    home: &'a Path,
    platform: &'a str,
    plan: Option<CompletionPlan>,
    dir: &'a Path,
    browser: bool,
    who: Option<Option<String>>,
    from_npx: bool,
    want_skill: bool,
    want_completions: bool,
    companion: &'a CompanionPlan,
    /// `--agent`: ask about the companion right after sign-in.
    agent_first: bool,
    app: &'a AppPlan,
}

/// How many questions setup asks, and whether some may be skipped by an
/// earlier answer ("Up to ...").
#[allow(clippy::too_many_arguments)]
pub fn count_questions(
    from_npx: bool,
    sign_in: bool,
    completion_stale: bool,
    rc_needed: bool,
    completion_file_exists: bool,
    skill_asked: bool,
    companion_asked: bool,
    app_asked: bool,
) -> (usize, bool) {
    let count = [
        from_npx,
        sign_in,
        completion_stale,
        rc_needed,
        skill_asked,
        companion_asked,
        app_asked,
    ]
    .iter()
    .filter(|b| **b)
    .count();
    // Some questions depend on an earlier answer: the rc line comes only
    // once the completion file is written, and a skipped npx install skips the rest.
    let after_install = completion_stale || rc_needed || skill_asked;
    let maybe = (rc_needed && !completion_file_exists) || (from_npx && after_install);
    (count, maybe)
}

fn questions(ctx: &Ctx, s: Questions) {
    let Questions {
        person,
        pen,
        home,
        platform,
        mut plan,
        dir,
        browser,
        who,
        from_npx,
        companion,
        agent_first,
        app,
        ..
    } = s;
    let script = plan
        .as_ref()
        .map(|p| completion_script(p.shell, &crate::program()))
        .unwrap_or_default();
    let completion_current = plan
        .as_ref()
        .is_none_or(|p| read_text(&p.file).as_deref() == Some(script.as_str()));
    let state = if s.want_skill {
        skill_state(dir)
    } else {
        SkillState::Current
    };
    let rc_needed = plan
        .as_ref()
        .and_then(|p| p.rc.as_ref())
        .is_some_and(|rc| !rc_has_marker(rc));
    let skill_asked = matches!(
        state,
        SkillState::Missing | SkillState::Old | SkillState::Modified
    );
    let (count, maybe) = count_questions(
        from_npx,
        who.is_none() && browser,
        plan.is_some() && !completion_current,
        rc_needed,
        plan.as_ref().is_some_and(|p| p.file.exists()),
        skill_asked,
        companion.offer && !companion.on,
        *app == AppPlan::Offer,
    );
    let under = if count > 0 {
        format!(
            "{}. Each one says what Enter does.",
            question_count(count, maybe)
        )
    } else {
        "Nothing to ask: you are set up.".into()
    };
    person.tell(&pen.title("Set up nocal", &under));
    let mut more = true;
    let mut installed = !from_npx;
    let mut want_skill = s.want_skill;

    // 4. The agent companion, for the nocal web app.
    let companion_step = |person: &mut dyn Ask, more: &mut bool| {
        if !*more || !companion.offer {
            return;
        }
        let mut say = |kind: Mark, text: &str| person_tell(person, &pen.mark(kind, text));
        if companion.on {
            // Set up already: check that it answers.
            set_up_companion(ctx, companion, &mut say);
            return;
        }
        let yes = ask_yes(
            person,
            &format!(
                "Let the nocal web app use {} on this computer?",
                companion.names
            ),
            "Starts the nocal agent companion at login (127.0.0.1 only). Press Enter for yes, or type n to skip.",
            Answer::Yes,
        );
        match yes {
            None => *more = false,
            Some(true) => {
                let mut say = |kind: Mark, text: &str| person_tell(person, &pen.mark(kind, text));
                set_up_companion(ctx, companion, &mut say);
            }
            Some(false) => {
                person.tell(&pen.note(&format!("Set it up later with: {AGENT_INSTALL}")))
            }
        }
    };

    // 0. Install, when setup runs from npx.
    if from_npx {
        let command = npm_install();
        let yes = ask_yes(
            person,
            "Install nocal so you can run it by name?",
            &format!("Runs {command}. Press Enter to install, or type n to skip."),
            Answer::Yes,
        );
        match yes {
            None => more = false,
            Some(true) => {
                let done = install_with_npm(&ctx.env, platform, true);
                if done.ok {
                    installed = true;
                    person.tell(&pen.ok(&format!("Installed nocal {VERSION}.")));
                    if let Some(bin) = &done.missing_bin {
                        let (text, command) = path_fix(bin, platform, home, plan.as_ref());
                        person.tell(&pen.caution(&text));
                        person.tell(&pen.cmd(&command));
                    }
                } else {
                    let text = format!("Did not install nocal. {}", done.why.unwrap_or_default());
                    person.tell(&pen.fail(crate::js::trim(&text)));
                }
            }
            Some(false) => {}
        }
        if !installed {
            person.tell(&pen.note("Install it later with:"));
            person.tell(&pen.cmd(&command));
            if plan.is_some() || want_skill {
                person.tell(&pen.note(
                    "Skipping tab completion and the Claude Code skill: they need nocal installed.",
                ));
            }
            plan = None;
            want_skill = false;
        }
    }

    // 1. Sign in.
    match &who {
        Some(email) => person.tell(&pen.ok(&match email {
            Some(email) => format!("You are signed in as {email}."),
            None => "You are signed in.".into(),
        })),
        None if !browser => {
            person.tell(&pen.caution("No browser here, so sign in with a token:"));
            person.tell(&pen.cmd(WITH_TOKEN));
        }
        None => {
            let yes = ask_yes(
                person,
                "Sign in",
                "Opens nocal in your browser. Press Enter to sign in, or type n to skip.",
                Answer::Yes,
            );
            match yes {
                None => more = false,
                Some(false) => person.tell(&pen.note("Sign in later with: nocal login")),
                Some(true) => match browser_login(ctx, true) {
                    Ok(done) => {
                        let email = done["user"]["login_email"]
                            .as_str()
                            .filter(|e| !e.is_empty());
                        person.tell(&pen.ok(&match email {
                            Some(email) => format!("Signed in as {}.", strip_control(email)),
                            None => "Signed in.".into(),
                        }));
                    }
                    Err(err) => {
                        person.tell(&pen.fail(&strip_control(&err.message)));
                        person.tell(&pen.note("Sign in later with: nocal login"));
                    }
                },
            }
        }
    }

    if agent_first {
        companion_step(person, &mut more);
    }

    // 2. Tab completion.
    if let Some(plan) = plan.as_ref().filter(|_| more) {
        let shown = tilde(&plan.file, home);
        if completion_current {
            person.tell(&pen.ok(&format!("Tab completion for {} is up to date.", plan.shell)));
        } else {
            let yes = ask_yes(
                person,
                "Tab completion",
                &format!(
                    "Writes the {} completion to {shown}. Type y to add it.",
                    plan.shell
                ),
                Answer::Skip,
            );
            match yes {
                None => more = false,
                Some(true) => match write_text(&plan.file, &script) {
                    Ok(()) => person.tell(&pen.ok(&format!("Wrote {shown}."))),
                    Err(e) => person.tell(&pen.fail(&format!("Can't write {shown}: {}", e))),
                },
                Some(false) => {}
            }
        }
        if more
            && let Some(rc) = &plan.rc
            && plan.file.exists()
            && !rc_has_marker(rc)
        {
            let rc_shown = tilde(&rc.file, home);
            person.tell(&format!(
                "\n{}\n{}",
                pen.bold(&format!("Add this line to {rc_shown}?")),
                pen.cmd(&rc.line)
            ));
            let yes = ask_yes(
                person,
                "",
                "It loads tab completion in new terminals. Type y to add it.",
                Answer::Skip,
            );
            match yes {
                None => more = false,
                Some(true) => match append_rc_line(rc) {
                    Ok(()) => person.tell(&pen.ok(&format!(
                        "Added it to {rc_shown}. Open a new terminal to use it."
                    ))),
                    Err(e) => person.tell(&pen.fail(&format!("Can't change {rc_shown}: {}", e))),
                },
                Some(false) => person.tell(&pen.note("Add it yourself to load tab completion.")),
            }
        }
    } else if more && s.want_completions && installed {
        person.tell(
            &pen.note("Tab completion works in bash, zsh and fish. Run: nocal completion --help"),
        );
    }

    // 3. The Claude Code skill.
    if more && want_skill {
        let shown = tilde(dir, home);
        match state {
            SkillState::Current => {
                person.tell(&pen.ok("The nocal skill for Claude Code is up to date."))
            }
            SkillState::Link => {
                let real = std::fs::canonicalize(dir)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| dir.display().to_string());
                person.tell(&pen.ok(&format!("{shown} is a link to {real}. Left it as it is.")));
            }
            SkillState::NoClaude => {
                person.tell(&pen.note("Claude Code is not set up here, so the skill is skipped."))
            }
            _ => {
                let hint = if state == SkillState::Modified {
                    format!(
                        "{shown} has your own edits. A new nocal skill is ready, and your edits will be replaced. Type y to replace it."
                    )
                } else {
                    format!(
                        "Teaches Claude Code to use nocal. {} it to {shown}. Type y to add it.",
                        if state == SkillState::Old {
                            "Updates"
                        } else {
                            "Copies"
                        }
                    )
                };
                match ask_yes(person, "Claude Code skill", &hint, Answer::Skip) {
                    None => more = false,
                    Some(true) => match install_skill(dir) {
                        Ok(()) => {
                            person.tell(&pen.ok(&format!("Installed the nocal skill in {shown}.")))
                        }
                        Err(e) => person.tell(&pen.fail(&format!("Can't write {shown}: {}", e))),
                    },
                    Some(false) => {}
                }
            }
        }
        if more {
            person.tell(&pen.note("Skills for Codex and Gemini CLI come later."));
        }
    }

    if !agent_first {
        companion_step(person, &mut more);
    }

    // 5. The desktop app.
    app_step(person, &pen, app, &mut more, &mut |say| {
        let mut confirm = |_: &str, _: &str| Ok(());
        install_app(
            &ctx.env,
            platform,
            ctx.timeout_ms()?,
            &mut Steps {
                confirm: &mut confirm,
                say,
                verify_mac: mac_verifier(&ctx.env),
            },
        )
    });

    person.tell(&format!("\n{}", pen.bold("Try it")));
    for command in TRY_IT {
        let shown = if installed {
            command.to_string()
        } else {
            command.replacen("nocal ", "npx @nocal/cli ", 1)
        };
        person.tell(&pen.cmd(&shown));
    }
}

fn person_tell(person: &mut dyn Ask, text: &str) {
    person.tell(text);
}

// ------------------------------------------------------------ the desktop app

/// What setup does about the desktop app.
#[derive(Debug, Clone, PartialEq)]
pub enum AppPlan {
    /// No desktop app for this computer (Linux): say nothing.
    Skip,
    /// Installed already, with its version when it can be read.
    Installed(Option<String>),
    /// Not installed: offer it.
    Offer,
}

/// The plan for this platform. `installed` looks on disk (no network), and
/// only on macOS and Windows.
pub fn app_plan(platform: &str, installed: impl FnOnce() -> Option<InstalledApp>) -> AppPlan {
    if app_os(platform).is_none() {
        return AppPlan::Skip;
    }
    match installed() {
        Some(app) => AppPlan::Installed(app.version),
        None => AppPlan::Offer,
    }
}

/// The command to list when setup can't ask, or None.
pub fn app_command(plan: &AppPlan) -> Option<&'static str> {
    (*plan == AppPlan::Offer).then_some(APP_INSTALL)
}

/// Installs the app, with progress for the person. setup asked already.
pub type InstallApp<'a> = &'a mut dyn FnMut(&mut dyn FnMut(&str)) -> Result<AppResult>;

/// The desktop app question. Enter means yes. Installed: say so, with the
/// version. Linux: nothing.
pub fn app_step(
    person: &mut dyn Ask,
    pen: &Pen,
    plan: &AppPlan,
    more: &mut bool,
    install: InstallApp,
) {
    if !*more {
        return;
    }
    match plan {
        AppPlan::Skip => {}
        AppPlan::Installed(version) => person.tell(&pen.ok(&match version {
            Some(v) => format!("The nocal desktop app {} is installed.", strip_control(v)),
            None => "The nocal desktop app is installed.".into(),
        })),
        AppPlan::Offer => {
            let yes = ask_yes(
                person,
                "Get the nocal desktop app?",
                "Downloads it from nocal, checks its signature and installs it. It updates itself after that. Press Enter for yes, or type n to skip.",
                Answer::Yes,
            );
            match yes {
                None => *more = false,
                Some(false) => person.tell(&pen.note("Get it later with: nocal app install")),
                Some(true) => {
                    let done = install(&mut |text| person.tell(&pen.note(text)));
                    match done {
                        Ok(result) => person.tell(&app_install_text(&result, pen)),
                        Err(err) => {
                            person.tell(&pen.fail(&strip_control(&err.message)));
                            person.tell(&pen.note("Try again later with: nocal app install"));
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
