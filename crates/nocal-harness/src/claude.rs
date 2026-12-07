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

use super::{
    LocalAgentEvent, NOCAL_SERVER, Pending, StartRequest, StreamParser, TITLE_COMMAND, TITLE_EDIT,
    TITLE_FETCH, TITLE_SEARCH, title_use,
};

pub const INSTALL_FIX: &str =
    "Install Claude Code (https://claude.com/claude-code), then run `claude` once and log in.";
pub const LOGIN_FIX: &str = "Run `claude auth login` in a terminal.";

/// Env vars set for every run: none. The run uses the user's own setup.
pub const ENV: &[(&str, &str)] = &[];

pub const SYSTEM_FILE: &str = "system.md";
pub const MCP_FILE: &str = "mcp.json";

/// Tools the guard hook lets through: reads, todo and plan tools, subagents
/// (their own tools are checked one by one) and skills (instructions only;
/// their inline shell is off, `disableSkillShellExecution`). nocal's own
/// tools (`mcp__nocal__*`) pass too. The hook makes every other tool ask,
/// even when the user's allow list permits it. The user's own ask and deny
/// rules still apply to these.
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

/// Plan-mode tools: the host answers them at once, as the SDK does.
pub const PLAN_TOOLS: &[&str] = &["EnterPlanMode", "ExitPlanMode"];

/// Built-in subagents that run locally, in the run's own process.
pub const LOCAL_AGENTS: &[&str] = &["general-purpose", "Explore", "Plan"];

/// True for a tool call the guard hook lets through. A subagent asks when
/// it has an `isolation` (a worktree, or a remote agent whose tools nocal
/// never sees) or names an agent that is not a built-in local one: a
/// custom agent can set its isolation in its own definition.
pub fn safe_tool(name: &str, input: &Value) -> bool {
    let nocal = format!("mcp__{NOCAL_SERVER}");
    if matches!(name, "Agent" | "Task") {
        let local = input["subagent_type"]
            .as_str()
            .is_none_or(|t| LOCAL_AGENTS.contains(&t));
        if !input["isolation"].is_null() || !local {
            return false;
        }
    }
    SAFE_TOOLS.contains(&name) || name == nocal || name.starts_with(&format!("{nocal}__"))
}

/// `--settings`: the guard hook runs even when the user's settings turn
/// hooks off, and skills can't run shell commands inline (that skips
/// PreToolUse).
pub const SETTINGS: &str = r#"{"disableAllHooks":false,"disableSkillShellExecution":true}"#;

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
        "--settings",
        SETTINGS,
        // nocal's runs are not saved as sessions.
        "--no-session-persistence",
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
    args.push(format!("mcp__{NOCAL_SERVER}"));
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
            NOCAL_SERVER: {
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
    /// Requests Claude Code took back, for the run.
    withdrawn: Vec<String>,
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
            withdrawn: vec![],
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
                let input = &request["input"];
                let tool = input["tool_name"].as_str().unwrap_or_default();
                // `ask` wins over the user's allow rules and modes.
                let answer = if request["callback_id"] == HOOK_ID
                    && !safe_tool(tool, &input["tool_input"])
                {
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
                // Every ask goes to the user, even for a safe tool: the
                // user's own ask rules sent it here.
                if PLAN_TOOLS.contains(&tool.as_str()) {
                    self.reply(
                        request_id,
                        json!({ "behavior": "allow", "updatedInput": input }),
                    );
                    return vec![];
                }
                let (title, detail) = describe(&tool, &input);
                if !super::fits(&detail) {
                    self.reply(
                        request_id,
                        json!({ "behavior": "deny", "message": super::TOO_LONG }),
                    );
                    return vec![];
                }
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
        "Bash" | "PowerShell" => (TITLE_COMMAND.into(), field("command")),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            (TITLE_EDIT.into(), super::edit_detail(input))
        }
        "WebFetch" => (TITLE_FETCH.into(), field("url")),
        "WebSearch" => (TITLE_SEARCH.into(), field("query")),
        _ => match tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")) {
            Some((server, name)) => {
                let args = super::args_summary(input);
                let detail = if args.is_empty() {
                    name.to_string()
                } else {
                    format!("{name}\n{args}")
                };
                (title_use(server), detail)
            }
            None => (title_use(tool), super::args_summary(input)),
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
            // The hook is in place: the first message goes now. Without
            // the hook, nothing runs.
            Some("control_response") if v["response"]["request_id"] == INIT_ID => {
                if v["response"]["subtype"] != "success" {
                    self.done = true;
                    let why = v["response"]["error"].as_str().unwrap_or("no reason given");
                    let error = format!("Claude Code did not take nocal's permission hook: {why}");
                    let code = super::error_code(&error);
                    return vec![LocalAgentEvent::failed(error, code)];
                }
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
                let gone = self.pending.withdraw(|(r, _)| r == rid);
                self.withdrawn.extend(gone);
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

    fn take_withdrawn(&mut self) -> Vec<String> {
        std::mem::take(&mut self.withdrawn)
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
