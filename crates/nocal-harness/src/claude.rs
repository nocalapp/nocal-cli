//! Claude Code: the flags, the files in the run folder, and the stream-json
//! protocol. Flags checked against `claude --help` (v2.1.337). See
//! CONTRACT.md for why each one is there.
//!
//! The run is the SDK host over stdio, as the Agent SDK is: stream-json in
//! and out, a PreToolUse hook that makes every tool not on `SAFE_TOOLS` ask,
//! and `--permission-prompt-tool stdio`, which sends each ask to the host as
//! a `can_use_tool` control request.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{LocalAgentEvent, Pending, StartRequest, StreamParser};

pub const INSTALL_FIX: &str =
    "Install Claude Code (https://claude.com/claude-code), then run `claude` once and log in.";
pub const LOGIN_FIX: &str = "Run `claude auth login` in a terminal.";

/// Env vars set for every run: none. The run uses the user's own setup.
pub const ENV: &[(&str, &str)] = &[];

pub const SYSTEM_FILE: &str = "system.md";
pub const MCP_FILE: &str = "mcp.json";

/// Tools that run without asking: reads, todo and plan tools, subagents
/// (their own tools are checked one by one) and skills (instructions only).
/// nocal's own tools (`mcp__nocal__*`) run without asking too. Every other
/// tool asks, even when the user's allow list permits it.
pub const SAFE_TOOLS: &[&str] = &[
    "Read",
    "Glob",
    "Grep",
    "LS",
    "NotebookRead",
    "TodoRead",
    "TodoWrite",
    "TaskCreate",
    "TaskGet",
    "TaskList",
    "TaskUpdate",
    "Task",
    "Agent",
    "EnterPlanMode",
    "ExitPlanMode",
    "ToolSearch",
    "Skill",
];

/// True for a tool that runs without asking.
pub fn safe_tool(name: &str) -> bool {
    SAFE_TOOLS.contains(&name) || name == "mcp__nocal" || name.starts_with("mcp__nocal__")
}

/// The CLI's arguments for one run in `dir`.
pub fn args(req: &StartRequest, dir: &Path) -> Vec<String> {
    let path = |name: &str| dir.join(name).display().to_string();
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        // Permission asks go to this host as `can_use_tool` requests.
        "--permission-prompt-tool",
        "stdio",
        // Not the user's default mode: bypassPermissions, auto or
        // acceptEdits would run tools without asking.
        "--permission-mode",
        "default",
        // The guard hook runs even when the user's settings turn hooks off.
        "--settings",
        r#"{"disableAllHooks":false}"#,
        // nocal's prompt goes after Claude Code's own.
        "--append-system-prompt-file",
    ]
    .map(String::from)
    .to_vec();
    args.push(path(SYSTEM_FILE));
    // nocal's server, next to the user's own servers.
    args.push("--mcp-config".into());
    args.push(path(MCP_FILE));
    args.push("--allowedTools".into());
    args.push("mcp__nocal".into());
    if let Some(model) = super::model_name(req) {
        args.push("--model".into());
        args.push(model);
    }
    args
}

/// Keys in settings.json `env` that point Claude Code at another provider or
/// model. A `model` next to one of them is not a plain Anthropic default.
const PROVIDER_ENV: &[&str] = &[
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "ANTHROPIC_MODEL",
];

/// The user's default model: `ANTHROPIC_MODEL`, else `model` in
/// `$CLAUDE_CONFIG_DIR/settings.json` or `~/.claude/settings.json`. `run`
/// passes it as `--model` for a run with no model. The settings `model` counts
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

/// The id of the hook callback the run registers.
const HOOK_ID: &str = "nocal_guard";
const INIT_ID: &str = "nocal_init";

/// The stream-json protocol for one run.
pub struct Parser {
    first_message: String,
    input: Vec<String>,
    /// `can_use_tool` requests open: request id and tool input.
    pending: Pending<(String, Value)>,
    done: bool,
}

impl Parser {
    pub fn new(req: &StartRequest) -> Self {
        // The SDK's `initialize` with one PreToolUse hook for every tool.
        let init = json!({
            "type": "control_request",
            "request_id": INIT_ID,
            "request": {
                "subtype": "initialize",
                "hooks": {
                    "PreToolUse": [{ "matcher": null, "hookCallbackIds": [HOOK_ID] }]
                }
            }
        });
        Parser {
            first_message: req.first_message.clone(),
            input: vec![init.to_string()],
            pending: Pending::default(),
            done: false,
        }
    }

    fn reply(&mut self, request_id: &Value, response: Value) {
        self.input.push(
            json!({
                "type": "control_response",
                "response": { "subtype": "success", "request_id": request_id, "response": response }
            })
            .to_string(),
        );
    }

    fn control_request(&mut self, v: &Value) -> Vec<LocalAgentEvent> {
        let request_id = &v["request_id"];
        let request = &v["request"];
        match request["subtype"].as_str() {
            Some("hook_callback") => {
                let tool = request["input"]["tool_name"].as_str().unwrap_or_default();
                // `ask` wins over the user's allow rules and modes.
                let answer = if request["callback_id"] == HOOK_ID && !safe_tool(tool) {
                    json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "ask" } })
                } else {
                    json!({})
                };
                self.reply(request_id, answer);
                vec![]
            }
            Some("can_use_tool") => {
                let tool = request["tool_name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let input = request["input"].clone();
                if safe_tool(&tool) {
                    self.reply(
                        request_id,
                        json!({ "behavior": "allow", "updatedInput": input }),
                    );
                    return vec![];
                }
                let (title, detail) = describe(&tool, &input);
                let Some(rid) = request_id.as_str() else {
                    return vec![];
                };
                let id = self.pending.add((rid.to_string(), input));
                vec![super::permission(id, &tool, title, &detail)]
            }
            _ => {
                let error = json!({
                    "type": "control_response",
                    "response": { "subtype": "error", "request_id": request_id, "error": "Not supported." }
                });
                self.input.push(error.to_string());
                vec![]
            }
        }
    }
}

/// A tool's ask as a short title and the detail.
pub fn describe(tool: &str, input: &Value) -> (String, String) {
    let field = |k: &str| input[k].as_str().unwrap_or_default().to_string();
    match tool {
        "Bash" | "PowerShell" => ("Run a command".into(), field("command")),
        "Write" | "Edit" | "MultiEdit" => ("Edit a file".into(), field("file_path")),
        "NotebookEdit" => ("Edit a file".into(), field("notebook_path")),
        "WebFetch" => ("Open a web page".into(), field("url")),
        "WebSearch" => ("Search the web".into(), field("query")),
        _ => match tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")) {
            Some((server, name)) => {
                let args = super::args_summary(input);
                let detail = if args.is_empty() {
                    name.to_string()
                } else {
                    format!("{name}\n{args}")
                };
                (format!("Use {server}"), detail)
            }
            None => (format!("Use {tool}"), super::args_summary(input)),
        },
    }
}

impl StreamParser for Parser {
    fn line(&mut self, line: &str) -> Vec<LocalAgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![];
        };
        match v["type"].as_str() {
            Some("control_request") => self.control_request(&v),
            // The hook is in place: the first message goes now.
            Some("control_response") if v["response"]["request_id"] == INIT_ID => {
                let message = json!({
                    "type": "user",
                    "message": { "role": "user", "content": self.first_message },
                    "parent_tool_use_id": null,
                    "session_id": "default"
                });
                self.input.push(message.to_string());
                vec![]
            }
            Some("control_cancel_request") => {
                let rid = v["request_id"].as_str().unwrap_or_default();
                self.pending.open.retain(|(_, (r, _))| r != rid);
                vec![]
            }
            _ => {
                let events = parse_line(line);
                if events
                    .iter()
                    .any(|e| matches!(e, LocalAgentEvent::Done { .. }))
                {
                    self.done = true;
                }
                events
            }
        }
    }

    fn take_input(&mut self) -> Vec<String> {
        std::mem::take(&mut self.input)
    }

    fn answer(&mut self, id: &str, allow: bool) -> bool {
        let Some((rid, input)) = self.pending.take(id) else {
            return false;
        };
        let response = if allow {
            json!({ "behavior": "allow", "updatedInput": input })
        } else {
            json!({ "behavior": "deny", "message": "The user denied this." })
        };
        self.reply(&json!(rid), response);
        true
    }

    fn input_done(&self) -> bool {
        self.done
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
