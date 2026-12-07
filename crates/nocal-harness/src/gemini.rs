//! Gemini CLI: the flags, the private home in the run folder, and the
//! `stream-json` parser. Gemini CLI is not installed on the machine this was
//! built on, so the flags, settings keys and stream shape come from the
//! official docs and source (google-gemini/gemini-cli, v0.72.0) and are
//! covered by fake-CLI tests only. See "Local agent" in CONTRACT.md.
//!
//! Gemini CLI has no flag that turns off the user's settings, GEMINI.md
//! memory or saved chats. So each run gets its own home: `GEMINI_CLI_HOME`
//! points at `<run>/home`, which holds only nocal's settings and a link to
//! the user's `oauth_creds.json`: a symlink, else a hard link, else (Windows
//! without symlink rights, or another drive) a 0600 copy. The run's cleanup
//! deletes the run folder, and the copy with it.
//! Admin system settings still apply, as they must.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{LocalAgentEvent, StartRequest, StreamParser};

pub const INSTALL_FIX: &str = "Install Gemini CLI (https://github.com/google-gemini/gemini-cli), then run `gemini` once and log in.";
pub const LOGIN_FIX: &str =
    "Run `gemini` in a terminal and log in with Google, or set GEMINI_API_KEY.";

pub const SYSTEM_FILE: &str = "system.md";
/// The run's home folder, inside the run folder.
pub const HOME_DIR: &str = "home";
const CREDS_FILE: &str = "oauth_creds.json";
/// The MCP server's alias. No `_`: Gemini splits tool names on the first one.
pub const SERVER: &str = "nocal";

/// Every built-in tool, denied as well, in case a version ignores
/// `tools.core`. `tools.exclude` wins over any allow rule.
pub const BUILT_IN_TOOLS: &[&str] = &[
    "run_shell_command",
    "glob",
    "grep_search",
    "search_file_content",
    "list_directory",
    "read_file",
    "read_many_files",
    "replace",
    "write_file",
    "ask_user",
    "write_todos",
    "web_fetch",
    "google_web_search",
    "save_memory",
    "activate_skill",
    "get_internal_docs",
    "enter_plan_mode",
    "exit_plan_mode",
    "update_topic",
    "complete_task",
];

/// The auth types Gemini CLI knows (`security.auth.selectedType`).
const AUTH_TYPES: &[&str] = &[
    "oauth-personal",
    "gemini-api-key",
    "vertex-ai",
    "compute-default-credentials",
    "cloud-shell",
    "gateway",
];

/// Env vars that carry a login by themselves.
const AUTH_ENV: &[&str] = &[
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GOOGLE_GENAI_USE_GCA",
];

/// The CLI's arguments. The prompt goes on stdin; a piped stdin makes the
/// run headless. Few flags, since an unknown flag stops the CLI.
pub fn args(req: &StartRequest, _dir: &Path) -> Vec<String> {
    let mut args: Vec<String> = [
        "--output-format",
        "stream-json",
        // Only nocal's server connects; its tools need no approval.
        "--allowed-mcp-server-names",
        SERVER,
        // No extensions: they bring their own MCP servers, tools and context.
        "--extensions",
        "none",
    ]
    .map(String::from)
    .to_vec();
    if let Some(model) = super::model_name(req) {
        args.push("--model".into());
        args.push(model);
    }
    args
}

/// The run's own env vars.
pub fn env(_req: &StartRequest, dir: &Path) -> Vec<(String, String)> {
    let path = |name: &str| dir.join(name).display().to_string();
    vec![
        // The run's private home: nocal's settings only, no user GEMINI.md,
        // hooks, policies or extensions, and saved chats die with the folder.
        ("GEMINI_CLI_HOME".into(), path(HOME_DIR)),
        // nocal's prompt replaces Gemini's coding prompt.
        ("GEMINI_SYSTEM_MD".into(), path(SYSTEM_FILE)),
        // Without a saved login, fail at once instead of asking on stdin.
        ("NO_BROWSER".into(), "true".into()),
        // The empty run folder holds nothing to distrust.
        ("GEMINI_CLI_TRUST_WORKSPACE".into(), "true".into()),
    ]
}

/// The user's real home, where Gemini keeps its login.
fn user_home() -> Option<PathBuf> {
    super::home_dir()
}

/// The auth type in the user's own settings, when it is one Gemini knows.
pub fn user_auth_type(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(home.join(".gemini/settings.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let value = v["security"]["auth"]["selectedType"]
        .as_str()
        .or_else(|| v["selectedAuthType"].as_str())?;
    AUTH_TYPES.contains(&value).then(|| value.to_string())
}

/// The user's default model: `GEMINI_MODEL`, else `model.name` (or an older
/// top-level `model` string) in `~/.gemini/settings.json`. The run has its
/// own home with nocal's settings only, so `run` passes this as `--model`
/// to keep the user's choice.
pub fn default_model(home: Option<&Path>, var: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    if let Some(model) = super::set_var(var, "GEMINI_MODEL") {
        return Some(model);
    }
    let text = super::read_small(&home?.join(".gemini/settings.json"))?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v["model"]["name"]
        .as_str()
        .or_else(|| v["model"].as_str())
        .map(str::to_string)
}

/// nocal's settings for the run's home.
pub fn settings(req: &StartRequest, auth_type: Option<&str>) -> Value {
    let mut settings = json!({
        "mcpServers": {
            SERVER: {
                "httpUrl": req.mcp_url,
                "headers": { "Authorization": format!("Bearer {}", req.run_token) },
                "trust": true
            }
        },
        "mcp": { "allowed": [SERVER] },
        "tools": {
            // Built-ins allowed: none. MCP tools of nocal only.
            "core": [format!("mcp_{SERVER}_*")],
            "exclude": BUILT_IN_TOOLS,
        },
        "useWriteTodos": false,
        "context": {
            "memoryBoundaryMarkers": [],
            "includeDirectoryTree": false,
            "loadMemoryFromIncludeDirectories": false
        },
        "general": { "checkpointing": { "enabled": false } },
        "privacy": { "usageStatisticsEnabled": false },
        "telemetry": { "enabled": false },
        "security": { "folderTrust": { "enabled": false } }
    });
    if let Some(auth) = auth_type {
        settings["security"]["auth"] = json!({ "selectedType": auth });
    }
    settings
}

/// Writes `system.md`, and the private home: `home/.gemini/settings.json`
/// (mode 0600) and a link to the user's `oauth_creds.json` when there is one.
pub fn write_files(req: &StartRequest, dir: &Path) -> std::io::Result<()> {
    write_files_for(req, dir, user_home().as_deref())
}

pub fn write_files_for(req: &StartRequest, dir: &Path, home: Option<&Path>) -> std::io::Result<()> {
    super::write_private(&dir.join(SYSTEM_FILE), &req.system_prompt)?;
    let gemini_dir = dir.join(HOME_DIR).join(".gemini");
    super::create_private_dir(&gemini_dir)?;
    let creds = home
        .map(|h| h.join(".gemini").join(CREDS_FILE))
        .filter(|p| p.is_file());
    let mut auth = home.and_then(user_auth_type);
    if let Some(creds) = &creds {
        link_or_copy(creds, &gemini_dir.join(CREDS_FILE))?;
        auth.get_or_insert_with(|| "oauth-personal".into());
    }
    super::write_private(
        &gemini_dir.join("settings.json"),
        &settings(req, auth.as_deref()).to_string(),
    )
}

/// How `link_or_copy` put the file in place.
#[derive(Debug, PartialEq)]
pub enum Linked {
    Symlink,
    Hardlink,
    Copy,
}

/// Puts `source` at `target`: a symlink, else a hard link (Windows refuses a
/// symlink without Developer Mode), else a private copy (mode 0600).
pub fn link_or_copy(source: &Path, target: &Path) -> std::io::Result<Linked> {
    #[cfg(unix)]
    let symlink = std::os::unix::fs::symlink(source, target);
    #[cfg(windows)]
    let symlink = std::os::windows::fs::symlink_file(source, target);
    #[cfg(not(any(unix, windows)))]
    let symlink: std::io::Result<()> = Err(std::io::ErrorKind::Unsupported.into());
    if symlink.is_ok() {
        return Ok(Linked::Symlink);
    }
    if std::fs::hard_link(source, target).is_ok() {
        return Ok(Linked::Hardlink);
    }
    super::write_private(target, &std::fs::read_to_string(source)?)?;
    Ok(Linked::Copy)
}

/// Whether Gemini CLI is logged in. It has no status command, so this reads
/// the env, the user's settings and the saved Google login. None when it
/// cannot tell (an API key in a `.env` file, Vertex AI, and so on).
pub fn logged_in(home: Option<&Path>, var: &dyn Fn(&str) -> Option<String>) -> Option<bool> {
    let set = |key: &str| var(key).is_some_and(|v| !v.trim().is_empty() && v != "false");
    if AUTH_ENV.iter().any(|k| set(k)) {
        return Some(true);
    }
    let home = home?;
    let has_creds = home.join(".gemini").join(CREDS_FILE).is_file();
    match user_auth_type(home).as_deref() {
        Some("oauth-personal") => Some(has_creds),
        Some(_) => None,
        None if has_creds => Some(true),
        None => Some(false),
    }
}

/// Reads `--output-format stream-json` lines. Assistant text comes in
/// `delta` chunks, so it is gathered and sent as one `Text` per turn: when a
/// tool call starts or the result arrives.
pub struct Parser {
    model: Option<String>,
    pending: String,
    last_text: Option<String>,
    last_error: Option<String>,
}

impl Parser {
    pub fn new(req: &StartRequest) -> Self {
        Parser {
            model: super::model_name(req),
            pending: String::new(),
            last_text: None,
            last_error: None,
        }
    }

    fn flush(&mut self) -> Vec<LocalAgentEvent> {
        let text = std::mem::take(&mut self.pending);
        if text.trim().is_empty() {
            return vec![];
        }
        self.last_text = Some(text.clone());
        vec![LocalAgentEvent::Text { text }]
    }
}

impl StreamParser for Parser {
    /// `init` -> `Started`; assistant `message` chunks -> one `Text` per turn;
    /// `result` -> `Done`. Tool lines give nothing (the API emits the tool
    /// frames itself); `error` lines are warnings and are only remembered.
    fn line(&mut self, line: &str) -> Vec<LocalAgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![];
        };
        match v["type"].as_str() {
            Some("init") => vec![LocalAgentEvent::Started {
                model: v["model"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| self.model.clone()),
            }],
            Some("message") if v["role"] == "assistant" => {
                self.pending
                    .push_str(v["content"].as_str().unwrap_or_default());
                if v["delta"].as_bool().unwrap_or(false) {
                    vec![]
                } else {
                    self.flush()
                }
            }
            Some("tool_use") => self.flush(),
            Some("error") => {
                if let Some(message) = v["message"].as_str() {
                    self.last_error = Some(message.to_string());
                }
                vec![]
            }
            Some("result") => {
                let mut events = self.flush();
                let ok = v["status"] == "success";
                let error = (!ok).then(|| {
                    v["error"]["message"]
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| self.last_error.clone())
                        .unwrap_or_else(|| "Gemini CLI stopped with an error.".into())
                });
                let error_code = error.as_deref().map(|e| super::error_code(e).to_string());
                events.push(LocalAgentEvent::Done {
                    ok,
                    error,
                    error_code,
                    result_text: if ok { self.last_text.clone() } else { None },
                    input_tokens: v["stats"]["input_tokens"].as_u64(),
                    output_tokens: v["stats"]["output_tokens"].as_u64(),
                });
                events
            }
            _ => vec![],
        }
    }

    fn last_error(&self) -> Option<String> {
        self.last_error.clone()
    }
}
