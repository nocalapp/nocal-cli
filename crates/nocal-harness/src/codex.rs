//! Codex CLI: the flags, the files in the run folder, and the `--json` stream
//! parser. Flags checked against `codex exec --help` and `codex features list`
//! (v0.169.0), and with a probe run against a fake MCP server. See "Local
//! agent" in CONTRACT.md for why each one is there.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{LocalAgentEvent, StartRequest, StreamParser};

pub const INSTALL_FIX: &str =
    "Install Codex (https://developers.openai.com/codex/cli), then run `codex login`.";
pub const LOGIN_FIX: &str = "Run `codex login` in a terminal.";

pub const SYSTEM_FILE: &str = "system.md";
/// The env var that carries the run token. Codex reads the MCP bearer token
/// from it, so the token is never on the command line.
pub const TOKEN_ENV: &str = "NOCAL_RUN_TOKEN";

/// Features that give the model a tool other than nocal's MCP server: shell,
/// apps, plugins, browsers, images, hooks, memories, sub-agents and so on.
/// `code_mode_host` stays on: the default model calls MCP tools through it,
/// and with it off no MCP call runs. An unknown name makes Codex exit with a
/// config error before any model call, so a renamed feature fails closed.
pub const DISABLED_FEATURES: &[&str] = &[
    "shell_tool",
    "unified_exec",
    "shell_snapshot",
    "apps",
    "plugins",
    "remote_plugin",
    "browser_use",
    "browser_use_external",
    "in_app_browser",
    "computer_use",
    "image_generation",
    "view_image",
    "multi_agent",
    "hooks",
    "memories",
    "tool_suggest",
    "goals",
    "skill_search",
    "sleep_tool",
];

/// The user's default model: the top-level `model` in `$CODEX_HOME/config.toml`
/// or `~/.codex/config.toml`. The run skips that file (`--ignore-user-config`),
/// so `run` passes this as `--model` to keep the user's choice. `CODEX_HOME`
/// is read from the host process's own env, not the login shell's.
pub fn default_model(home: Option<&Path>, var: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let dir = match super::set_var(var, "CODEX_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => home?.join(".codex"),
    };
    config_model(&super::read_small(&dir.join("config.toml"))?)
}

/// A TOML value that is one quoted string on its line, with an optional
/// comment after it. None for anything else.
fn line_string(value: &str) -> Option<String> {
    let quote = value.chars().next().filter(|q| *q == '"' || *q == '\'')?;
    let rest = &value[1..];
    let end = rest.find(quote)?;
    let after = rest[end + 1..].trim();
    (after.is_empty() || after.starts_with('#')).then(|| rest[..end].to_string())
}

/// A top-level `model = "..."` in TOML text: before the first `[table]`.
/// A small line reader, not a full TOML parser; anything it can't read
/// gives None. Also None when the top level picks another provider
/// (`model_provider` not `openai`), a `profile` or `oss = true`: the run
/// skips those settings, so the model may not work there. A multi-line
/// string at the top level also gives None, since its lines can't be read
/// one by one.
pub fn config_model(text: &str) -> Option<String> {
    let mut model = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        if value.starts_with("\"\"\"") || value.starts_with("'''") {
            return None;
        }
        match key.trim() {
            "model" => model = Some(line_string(value)?),
            "model_provider" if line_string(value).as_deref() != Some("openai") => return None,
            "profile" => return None,
            "oss" if value.split('#').next().map(str::trim) != Some("false") => return None,
            _ => {}
        }
    }
    model
}

/// A path or URL as a TOML string for a `-c key=value` override.
fn toml_string(value: &str) -> String {
    // A JSON string is a valid TOML basic string.
    serde_json::Value::String(value.to_string()).to_string()
}

/// The CLI's arguments for one run in `dir`. The prompt goes on stdin (`-`).
pub fn args(req: &StartRequest, dir: &Path) -> Vec<String> {
    let system = dir.join(SYSTEM_FILE).display().to_string();
    let mut args: Vec<String> = [
        "exec",
        "--json",
        // No session files: no transcript of calendar data on disk.
        "--ephemeral",
        "--skip-git-repo-check",
        // No ~/.codex/config.toml: no user MCP servers, profiles or settings.
        // Login still works (auth.json).
        "--ignore-user-config",
        // No user or project execpolicy rules.
        "--ignore-rules",
        "--sandbox",
        "read-only",
        "--cd",
    ]
    .map(String::from)
    .to_vec();
    args.push(dir.display().to_string());
    let overrides = [
        // Never stop for approval: what is not allowed fails at once.
        "approval_policy=\"never\"".to_string(),
        // nocal's prompt replaces Codex's coding instructions.
        format!("model_instructions_file={}", toml_string(&system)),
        "web_search=\"disabled\"".into(),
        "project_doc_max_bytes=0".into(),
        "history.persistence=\"none\"".into(),
        "agents.max_depth=0".into(),
        // The only MCP server. Its tools run without asking.
        format!("mcp_servers.nocal.url={}", toml_string(&req.mcp_url)),
        format!("mcp_servers.nocal.bearer_token_env_var=\"{TOKEN_ENV}\""),
        "mcp_servers.nocal.default_tools_approval_mode=\"approve\"".into(),
    ];
    for value in overrides {
        args.push("-c".into());
        args.push(value);
    }
    for feature in DISABLED_FEATURES {
        args.push("--disable".into());
        args.push((*feature).into());
    }
    if let Some(model) = super::model_name(req) {
        args.push("--model".into());
        args.push(model);
    }
    args.push("-".into());
    args
}

/// The run's own env vars.
pub fn env(req: &StartRequest) -> Vec<(String, String)> {
    vec![(TOKEN_ENV.into(), req.run_token.clone())]
}

/// Writes `system.md` (mode 0600). The MCP server is set with `-c`.
pub fn write_files(req: &StartRequest, dir: &Path) -> std::io::Result<()> {
    super::write_private(&dir.join(SYSTEM_FILE), &req.system_prompt)
}

/// `codex login status` prints "Logged in using ..." or "Not logged in" on
/// stderr, and exits 0 only when logged in.
pub fn parse_logged_in(success: bool, output: &str) -> Option<bool> {
    let text = output.to_ascii_lowercase();
    if text.contains("not logged in") {
        Some(false)
    } else if success && text.contains("logged in") {
        Some(true)
    } else {
        None
    }
}

/// Reads `codex exec --json` lines. Holds the last answer, since Codex has no
/// result line, and the last stream error, since `error` lines are retries.
pub struct Parser {
    model: Option<String>,
    last_text: Option<String>,
    last_error: Option<String>,
}

impl Parser {
    pub fn new(req: &StartRequest) -> Self {
        Parser {
            model: super::model_name(req),
            last_text: None,
            last_error: None,
        }
    }
}

impl StreamParser for Parser {
    /// `thread.started` -> `Started`; a completed `agent_message` -> `Text`;
    /// `turn.completed` -> `Done` (ok, with usage); `turn.failed` -> `Done`
    /// (failed). Tool calls and other items give nothing: the API emits the
    /// tool frames itself.
    fn line(&mut self, line: &str) -> Vec<LocalAgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![];
        };
        match v["type"].as_str() {
            Some("thread.started") => vec![LocalAgentEvent::Started {
                model: self.model.clone(),
            }],
            Some("item.completed") if v["item"]["type"] == "agent_message" => {
                let text = v["item"]["text"].as_str().unwrap_or_default();
                if text.trim().is_empty() {
                    return vec![];
                }
                self.last_text = Some(text.to_string());
                vec![LocalAgentEvent::Text { text: text.into() }]
            }
            // Retries ("Reconnecting... 2/5") and the final failure both come
            // as `error`. Only `turn.failed` or the exit ends the run.
            Some("error") => {
                if let Some(message) = v["message"].as_str() {
                    self.last_error = Some(message.to_string());
                }
                vec![]
            }
            Some("turn.completed") => vec![LocalAgentEvent::Done {
                ok: true,
                error: None,
                error_code: None,
                result_text: self.last_text.clone(),
                input_tokens: v["usage"]["input_tokens"].as_u64(),
                output_tokens: v["usage"]["output_tokens"].as_u64(),
            }],
            Some("turn.failed") => {
                let error = v["error"]["message"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| self.last_error.clone())
                    .unwrap_or_else(|| "Codex stopped with an error.".into());
                let code = super::error_code(&error);
                vec![LocalAgentEvent::Done {
                    ok: false,
                    error: Some(error),
                    error_code: Some(code.into()),
                    result_text: None,
                    input_tokens: None,
                    output_tokens: None,
                }]
            }
            _ => vec![],
        }
    }

    fn last_error(&self) -> Option<String> {
        self.last_error.clone()
    }
}
