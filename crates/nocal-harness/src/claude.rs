//! Claude Code: the flags, the files in the run folder, and the stream-json
//! parser. Flags checked against `claude --help` (v2.1.333). See "Local agent"
//! in CONTRACT.md for why each one is there.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{LocalAgentEvent, StartRequest, StreamParser};

pub const INSTALL_FIX: &str =
    "Install Claude Code (https://claude.com/claude-code), then run `claude` once and log in.";
pub const LOGIN_FIX: &str = "Run `claude auth login` in a terminal.";

/// Set for every run. `--setting-sources project` does not stop the user's
/// `~/.claude/CLAUDE.md` from loading; this does, and the user's Claude login
/// still works (unlike `--bare`). `--safe-mode` is not used: it also turns
/// off MCP servers, and the run needs nocal's.
pub const ENV: &[(&str, &str)] = &[("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1")];

pub const SYSTEM_FILE: &str = "system.md";
pub const MCP_FILE: &str = "mcp.json";

/// The CLI's arguments for one run in `dir`.
pub fn args(req: &StartRequest, dir: &Path) -> Vec<String> {
    let path = |name: &str| dir.join(name).display().to_string();
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        // No built-in tools: no Bash, files, web, Task or Skill.
        "--tools",
        "",
        // Only nocal's MCP server; the user's own servers are ignored.
        "--strict-mcp-config",
        "--mcp-config",
    ]
    .map(String::from)
    .to_vec();
    args.push(path(MCP_FILE));
    args.extend(
        [
            "--allowedTools",
            "mcp__nocal",
            // Anything not allowed is denied, never prompted.
            "--permission-mode",
            "dontAsk",
            // Only `<cwd>/.claude`, which does not exist: no user hooks or settings.
            "--setting-sources",
            "project",
            // No transcript of calendar data left in ~/.claude/projects.
            "--no-session-persistence",
            // nocal's prompt replaces the coding prompt.
            "--system-prompt-file",
        ]
        .map(String::from),
    );
    args.push(path(SYSTEM_FILE));
    if let Some(model) = super::model_name(req) {
        args.push("--model".into());
        args.push(model);
    }
    args
}

/// Keys in settings.json `env` that point Claude Code at another provider or
/// model. The run skips that file, so a `model` next to one of them may not
/// work in the run.
const PROVIDER_ENV: &[&str] = &[
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "ANTHROPIC_MODEL",
];

/// The user's default model: `ANTHROPIC_MODEL`, else `model` in
/// `$CLAUDE_CONFIG_DIR/settings.json` or `~/.claude/settings.json`. The run
/// skips the user's settings (`--setting-sources project`), so `run` passes
/// this as `--model` to keep the user's choice. The settings `model` counts
/// only when that file's `env` sets none of `PROVIDER_ENV`. The run inherits
/// the process env, so `ANTHROPIC_MODEL` there still counts.
/// `CLAUDE_CONFIG_DIR` is read from the host process's own env, not the
/// login shell's.
pub fn default_model(home: Option<&Path>, var: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    if let Some(model) = super::set_var(var, "ANTHROPIC_MODEL") {
        return Some(model);
    }
    let dir = match super::set_var(var, "CLAUDE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => home?.join(".claude"),
    };
    let settings: Value =
        serde_json::from_str(&super::read_small(&dir.join("settings.json"))?).ok()?;
    let env = &settings["env"];
    let set = |key: &str| match &env[key] {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        _ => true,
    };
    if PROVIDER_ENV.iter().any(|k| set(k)) {
        return None;
    }
    settings["model"].as_str().map(str::to_string)
}

/// Writes `system.md` and `mcp.json` (mode 0600) into the run folder.
pub fn write_files(req: &StartRequest, dir: &Path) -> std::io::Result<()> {
    super::write_private(&dir.join(SYSTEM_FILE), &req.system_prompt)?;
    let config = serde_json::json!({
        "mcpServers": {
            "nocal": {
                "type": "http",
                "url": req.mcp_url,
                "headers": { "Authorization": format!("Bearer {}", req.run_token) }
            }
        }
    });
    super::write_private(&dir.join(MCP_FILE), &config.to_string())
}

/// `harness_not_logged_in` when an error reads like a login problem.
pub fn error_code(error: &str) -> &'static str {
    super::error_code(error)
}

/// The stream-json parser. It keeps no state: the `result` line has it all.
pub struct Parser;

impl StreamParser for Parser {
    fn line(&mut self, line: &str) -> Vec<LocalAgentEvent> {
        parse_line(line)
    }
}

/// One stdout line as events. Assistant text blocks become `Text`; tool use is
/// skipped (the API emits the tool frames itself); the `result` line becomes
/// `Done`. Lines that are not JSON, or of other types, give nothing.
pub fn parse_line(line: &str) -> Vec<LocalAgentEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    match v["type"].as_str() {
        Some("system") if v["subtype"] == "init" => vec![LocalAgentEvent::Started {
            model: v["model"].as_str().map(str::to_string),
        }],
        Some("assistant") => v["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "text")
            .map(|block| text(&block["text"]))
            .filter(|t| !t.trim().is_empty())
            .map(|text| LocalAgentEvent::Text { text })
            .collect(),
        Some("result") => {
            let ok = v["subtype"] == "success" && !v["is_error"].as_bool().unwrap_or(false);
            let result = v["result"].as_str().map(str::to_string);
            let error = (!ok).then(|| {
                let mut e = result.clone().unwrap_or_default();
                if e.trim().is_empty() {
                    e = v["errors"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default();
                }
                if e.trim().is_empty() {
                    e = format!(
                        "Claude Code stopped with an error ({}).",
                        v["subtype"].as_str().unwrap_or("unknown")
                    );
                }
                e
            });
            let error_code = error.as_deref().map(|e| error_code(e).to_string());
            vec![LocalAgentEvent::Done {
                ok,
                error,
                error_code,
                result_text: if ok { result } else { None },
                input_tokens: v["usage"]["input_tokens"].as_u64(),
                output_tokens: v["usage"]["output_tokens"].as_u64(),
            }]
        }
        _ => vec![],
    }
}
