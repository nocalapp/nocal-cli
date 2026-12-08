//! Claude Code: the flags, the files in the run folder, and the stream-json
//! protocol. Flags checked against `claude --help` (v2.1.337). See
//! CONTRACT.md for why each one is there.
//!
//! The run is the SDK host over stdio, as the Agent SDK is: stream-json in
//! and out, a PreToolUse hook that makes every tool not on `SAFE_TOOLS` ask,
//! and `--permission-prompt-tool stdio`, which sends each ask to the host as
//! a `can_use_tool` control request.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::tools::{self, Answer, Class, Guard, TodoItem, TodoStatus, Tools};
use super::{
    LocalAgentEvent, NOCAL_SERVER, Pending, StartRequest, StreamParser, TITLE_COMMAND, TITLE_EDIT,
    TITLE_FETCH, TITLE_FIND, TITLE_READ, TITLE_SEARCH, TITLE_SEARCH_FILES, TITLE_SUBAGENT,
    TITLE_TODOS, title_use,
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
        // Streamed text (`stream_event` lines), for `TextDelta`.
        "--include-partial-messages",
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

/// An open `can_use_tool` request.
struct Ask {
    request_id: String,
    input: Value,
    class: Class,
    /// The tool call it is for.
    use_id: Option<String>,
}

/// The stream-json protocol for one run.
pub struct Parser {
    first_message: String,
    input: Vec<String>,
    pending: Pending<Ask>,
    /// Requests Claude Code took back, for the run.
    withdrawn: Vec<String>,
    guard: Guard,
    tools: Tools,
    /// File changes by tool call, for their diff.
    edits: HashMap<String, (String, Value)>,
    /// Events an answer made.
    out: Vec<LocalAgentEvent>,
    /// The main agent's task list (`TaskCreate`, `TaskUpdate`,
    /// `TaskList`), by task id, and the task calls waiting for a result.
    tasks: Vec<(String, TodoItem)>,
    task_calls: HashMap<String, (String, Value)>,
    done: bool,
}

/// True for nocal's own tools, which never get tool events.
fn nocal_tool(name: &str) -> bool {
    let nocal = format!("mcp__{NOCAL_SERVER}");
    name == nocal || name.starts_with(&format!("{nocal}__"))
}

/// What kind of action a tool call is, for the mode and the rules.
/// `can_use_tool` reasons nocal's mode and rules may answer: none given,
/// or `mode` (no rule matched; the permission mode asks). The SDK's other
/// values (`rule`, `safetyCheck`, `workingDir`, `sandboxOverride`,
/// `classifier`, `hook`, `subcommandResults`, `permissionPromptTool`,
/// `asyncAgent`, `other`) and any new one go to the person.
pub(crate) const PLAIN_ASK_REASONS: &[&str] = &["mode"];

/// Fields of a `can_use_tool` that mean Claude Code's own checks or the
/// user's ask rules forced it.
pub(crate) const FORCED_ASK_FIELDS: &[&str] = &[
    "classifier_approvable",
    "matched_ask_rule",
    "blocked_path",
    "suppress_always_allow_rule",
    "requires_user_interaction",
];

/// True unless a `can_use_tool` is a plain ask (`PLAIN_ASK_REASONS`, no
/// `FORCED_ASK_FIELDS`). Fails closed: nocal's mode and rules never
/// answer a forced or unknown one; the person does.
pub(crate) fn forced_ask(request: &Value) -> bool {
    let plain_reason = match &request["decision_reason_type"] {
        Value::Null => true,
        Value::String(r) => PLAIN_ASK_REASONS.contains(&r.as_str()),
        _ => false,
    };
    // Present at all forces it (`classifier_approvable` false most of
    // all), but the two flags only when true.
    let forced_field = FORCED_ASK_FIELDS.iter().any(|f| match &request[*f] {
        Value::Null => false,
        Value::Bool(false) => !f.starts_with("suppress_") && !f.starts_with("requires_"),
        _ => true,
    });
    !plain_reason || forced_field
}

/// PowerShell gets no command rule: its words don't follow the shell's.
fn class(tool: &str, input: &Value) -> Class {
    match tool {
        "Bash" => Class::Command(input["command"].as_str().unwrap_or_default().into()),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => Class::edit(
            ["file_path", "notebook_path"]
                .iter()
                .filter_map(|k| input[*k].as_str())
                .map(PathBuf::from),
        ),
        "WebFetch" | "WebSearch" => Class::Web,
        _ => match tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")) {
            Some((server, name)) if server != NOCAL_SERVER => Class::Mcp {
                server: server.into(),
                tool: name.into(),
            },
            _ => Class::Other,
        },
    }
}

impl Parser {
    /// A parser for a run in the user's home folder.
    pub fn new(req: &StartRequest) -> Self {
        let home = super::home_dir().unwrap_or_default();
        Parser::new_in(req, &home)
    }

    /// A parser for a run in `work_dir`, the scope of edit rules.
    pub fn new_in(req: &StartRequest, work_dir: &Path) -> Self {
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
            guard: Guard::new(req, work_dir),
            tools: Tools::default(),
            edits: HashMap::new(),
            out: vec![],
            tasks: vec![],
            task_calls: HashMap::new(),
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

    /// Notes one of the agent's tool calls, for its tool events.
    fn note_call(&mut self, id: &str, tool: &str, input: &Value, parent: Option<&str>) {
        if nocal_tool(tool) || id.is_empty() {
            return;
        }
        let (title, detail) = step(tool, input);
        self.tools.add(id, tool, title, &detail, parent);
        if matches!(tool, "Write" | "Edit" | "MultiEdit") && !self.edits.contains_key(id) {
            self.edits
                .insert(id.to_string(), (tool.to_string(), input.clone()));
        }
    }

    fn control_request(&mut self, v: &Value) -> Vec<LocalAgentEvent> {
        let request_id = &v["request_id"];
        let request = &v["request"];
        match request["subtype"].as_str() {
            Some("hook_callback") => {
                let input = &request["input"];
                let tool = input["tool_name"].as_str().unwrap_or_default();
                let tool_input = &input["tool_input"];
                // `ask` wins over the user's allow rules and modes, unless
                // the run's own mode or rules allow the tool.
                let ask = request["callback_id"] == HOOK_ID
                    && !safe_tool(tool, tool_input)
                    && !self.guard.allows(&class(tool, tool_input));
                let answer = if ask {
                    json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "ask" } })
                } else {
                    json!({})
                };
                self.reply(request_id, answer);
                let use_id = request["tool_use_id"]
                    .as_str()
                    .or_else(|| input["tool_use_id"].as_str())
                    .unwrap_or_default()
                    .to_string();
                self.note_call(&use_id, tool, tool_input, None);
                // A tool that asks starts once it is allowed. One that passes
                // starts a moment later, unless the user's own ask rules send a
                // `can_use_tool` for it first: the ask goes before the start.
                if !ask {
                    self.tools.start_later(&use_id);
                }
                vec![]
            }
            Some("can_use_tool") => {
                let tool = request["tool_name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let input = request["input"].clone();
                let use_id = request["tool_use_id"].as_str().map(str::to_string);
                if let Some(id) = &use_id {
                    self.note_call(id, &tool, &input, None);
                }
                let class = class(&tool, &input);
                let forced = forced_ask(request);
                // Every ask goes to the user, even for a safe tool: the
                // user's own ask rules sent it here. Plan-mode tools, and
                // what the run's mode or rules allow, run at once, unless
                // Claude Code's own checks or the user's ask rules forced
                // the ask: those always go to the user.
                if PLAN_TOOLS.contains(&tool.as_str()) || (!forced && self.guard.allows(&class)) {
                    self.reply(
                        request_id,
                        json!({ "behavior": "allow", "updatedInput": input }),
                    );
                    return use_id.map(|id| self.tools.start(&id)).unwrap_or_default();
                }
                let (title, detail) = describe(&tool, &input);
                if !super::fits(&detail) {
                    self.reply(
                        request_id,
                        json!({ "behavior": "deny", "message": super::TOO_LONG }),
                    );
                    return use_id.map(|id| self.tools.deny(&id)).unwrap_or_default();
                }
                let Some(rid) = request_id.as_str() else {
                    return vec![];
                };
                // A rule would never cover a forced ask: offer none.
                let rule = if forced {
                    None
                } else {
                    self.guard.offer(&class)
                };
                let id = self.pending.add(Ask {
                    request_id: rid.to_string(),
                    input,
                    class,
                    use_id,
                });
                vec![super::permission(id, &tool, title, &detail, rule)]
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

    /// An assistant message: text (main agent only), todos, and the tool
    /// calls it makes.
    fn assistant(&mut self, v: &Value) -> Vec<LocalAgentEvent> {
        let parent = v["parent_tool_use_id"].as_str();
        let mut events = vec![];
        for block in v["message"]["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("text") if parent.is_none() => {
                    let text = block["text"].as_str().unwrap_or_default();
                    if !text.trim().is_empty() {
                        events.push(LocalAgentEvent::Text { text: text.into() });
                    }
                }
                Some("tool_use") => {
                    let name = block["name"].as_str().unwrap_or_default();
                    let input = &block["input"];
                    if name == "TodoWrite"
                        && parent.is_none()
                        && let Some(todos) = tools::todos(&input["todos"], &["content"])
                    {
                        events.push(todos);
                    }
                    let id = block["id"].as_str().unwrap_or_default();
                    if TASK_TOOLS.contains(&name) && parent.is_none() {
                        self.task_calls
                            .insert(id.to_string(), (name.to_string(), input.clone()));
                    }
                    self.note_call(id, name, input, parent);
                }
                _ => {}
            }
        }
        events
    }

    /// A user message: the results of tool calls.
    fn tool_results(&mut self, v: &Value) -> Vec<LocalAgentEvent> {
        let mut events = vec![];
        for block in v["message"]["content"].as_array().into_iter().flatten() {
            if block["type"] != "tool_result" {
                continue;
            }
            let id = block["tool_use_id"].as_str().unwrap_or_default();
            let ok = !block["is_error"].as_bool().unwrap_or(false);
            let output = tools::content_text(&block["content"]);
            let diff = self
                .edits
                .remove(id)
                .filter(|_| ok)
                .map(|(tool, input)| edit_diff(&tool, &input, &v["tool_use_result"]));
            events.extend(self.tools.end(id, ok, &output, diff));
            if let Some((tool, input)) = self.task_calls.remove(id)
                && ok
                && self.task_result(id, &tool, &input, &v["tool_use_result"])
            {
                events.push(LocalAgentEvent::Todos {
                    items: self.tasks.iter().map(|(_, t)| t.clone()).collect(),
                });
            }
        }
        events
    }

    /// Applies one task tool's result to the task list. True when the
    /// list changed.
    fn task_result(&mut self, use_id: &str, tool: &str, input: &Value, result: &Value) -> bool {
        let text = |v: &Value, k: &str| v[k].as_str().map(str::to_string);
        match tool {
            "TaskCreate" => {
                let id = text(&result["task"], "id").unwrap_or_else(|| use_id.to_string());
                let Some(subject) = text(&result["task"], "subject").or(text(input, "subject"))
                else {
                    return false;
                };
                self.tasks.push((
                    id,
                    TodoItem {
                        text: subject,
                        status: TodoStatus::Pending,
                    },
                ));
                true
            }
            "TaskUpdate" => {
                let Some(id) = text(input, "taskId") else {
                    return false;
                };
                let status = text(input, "status");
                if status.as_deref() == Some("deleted") {
                    let before = self.tasks.len();
                    self.tasks.retain(|(k, _)| *k != id);
                    return self.tasks.len() != before;
                }
                let Some((_, task)) = self.tasks.iter_mut().find(|(k, _)| *k == id) else {
                    return false;
                };
                if let Some(subject) = text(input, "subject") {
                    task.text = subject;
                }
                if let Some(status) = status {
                    task.status = tools::todo_status(&status);
                }
                true
            }
            _ => {
                let Some(list) = result["tasks"].as_array() else {
                    return false;
                };
                self.tasks = list
                    .iter()
                    .filter_map(|t| {
                        Some((
                            text(t, "id")?,
                            TodoItem {
                                text: text(t, "subject")?,
                                status: tools::todo_status(
                                    t["status"].as_str().unwrap_or_default(),
                                ),
                            },
                        ))
                    })
                    .collect();
                true
            }
        }
    }
}

/// Claude Code's task list tools, which newer versions use in place of
/// `TodoWrite`.
const TASK_TOOLS: &[&str] = &["TaskCreate", "TaskUpdate", "TaskList"];

/// A unified diff for a Write, Edit or MultiEdit: Claude Code's own patch
/// when the result has one, else built from the old and new strings.
fn edit_diff(tool: &str, input: &Value, result: &Value) -> String {
    let path = input["file_path"].as_str().unwrap_or_default();
    if let Some(hunks) = result["structuredPatch"]
        .as_array()
        .filter(|h| !h.is_empty())
    {
        let mut out = format!("--- {path}\n+++ {path}\n");
        for h in hunks {
            let n = |k: &str| h[k].as_u64().unwrap_or(0);
            out.push_str(&format!(
                "@@ -{},{} +{},{} @@\n",
                n("oldStart"),
                n("oldLines"),
                n("newStart"),
                n("newLines")
            ));
            for line in h["lines"].as_array().into_iter().flatten() {
                out.push_str(line.as_str().unwrap_or_default());
                out.push('\n');
            }
        }
        return out;
    }
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
    let pairs: Vec<(Option<String>, String)> = match tool {
        "Write" => vec![(None, text(input, "content"))],
        "Edit" => vec![(Some(text(input, "old_string")), text(input, "new_string"))],
        _ => input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| (Some(text(e, "old_string")), text(e, "new_string")))
            .collect(),
    };
    let pairs: Vec<(Option<&str>, &str)> = pairs
        .iter()
        .map(|(o, n)| (o.as_deref(), n.as_str()))
        .collect();
    tools::text_diff(path, &pairs)
}

/// A tool call as a step title and a short detail.
pub fn step(tool: &str, input: &Value) -> (String, String) {
    let field = |k: &str| input[k].as_str().unwrap_or_default().to_string();
    let path = || {
        ["file_path", "notebook_path", "path"]
            .iter()
            .find_map(|k| input[*k].as_str())
            .unwrap_or_default()
            .to_string()
    };
    match tool {
        "Bash" | "PowerShell" => (TITLE_COMMAND.into(), field("command")),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => (TITLE_EDIT.into(), path()),
        "Read" | "NotebookRead" => (TITLE_READ.into(), path()),
        "Grep" => {
            let mut detail = field("pattern");
            if let Some(p) = input["path"].as_str() {
                detail = format!("{detail} in {p}");
            }
            (TITLE_SEARCH_FILES.into(), detail)
        }
        "Glob" => (TITLE_FIND.into(), field("pattern")),
        "LS" => (TITLE_FIND.into(), path()),
        "WebFetch" => (TITLE_FETCH.into(), field("url")),
        "WebSearch" => (TITLE_SEARCH.into(), field("query")),
        "Agent" | "Task" => {
            let detail = input["description"]
                .as_str()
                .or_else(|| input["prompt"].as_str())
                .unwrap_or_default();
            (TITLE_SUBAGENT.into(), detail.to_string())
        }
        "TodoWrite" => {
            let n = input["todos"].as_array().map_or(0, Vec::len);
            (TITLE_TODOS.into(), format!("{n} items"))
        }
        _ => match tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")) {
            Some((server, name)) => {
                let args = tools::json_args(input);
                (
                    title_use(server),
                    format!("{name} {args}").trim().to_string(),
                )
            }
            None => (title_use(tool), tools::json_args(input)),
        },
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

impl Parser {
    fn parse(&mut self, line: &str, v: Value) -> Vec<LocalAgentEvent> {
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
                let gone = self.pending.withdraw(|a| a.request_id == rid);
                self.withdrawn.extend(gone);
                vec![]
            }
            Some("assistant") => self.assistant(&v),
            Some("user") => self.tool_results(&v),
            // `--include-partial-messages`: the main agent's text as it streams.
            Some("stream_event") if v["parent_tool_use_id"].is_null() => {
                let event = &v["event"];
                match event["delta"]["text"].as_str() {
                    Some(text)
                        if event["type"] == "content_block_delta"
                            && event["delta"]["type"] == "text_delta"
                            && !text.is_empty() =>
                    {
                        vec![LocalAgentEvent::TextDelta { text: text.into() }]
                    }
                    _ => vec![],
                }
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
}

impl StreamParser for Parser {
    fn line(&mut self, line: &str) -> Vec<LocalAgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![];
        };
        // A call that passed the hook starts now, unless this line is its
        // ask (the user's own ask rules): then the ask goes first.
        let mut events = match v["request"]["subtype"].as_str() {
            Some("can_use_tool") => {
                if let Some(id) = v["request"]["tool_use_id"].as_str() {
                    self.tools.wait(id);
                }
                vec![]
            }
            Some("hook_callback") => vec![],
            _ => self.tools.start_due(true),
        };
        events.extend(self.parse(line, v));
        events
    }

    fn close_steps(&mut self) -> Vec<LocalAgentEvent> {
        self.tools.close_open()
    }

    fn take_input(&mut self) -> Vec<String> {
        std::mem::take(&mut self.input)
    }

    fn answer(&mut self, id: &str, allow: bool) -> bool {
        self.answer_with(id, &Answer::once(allow))
    }

    fn answer_with(&mut self, id: &str, answer: &Answer) -> bool {
        let Some(ask) = self.pending.take(id) else {
            return false;
        };
        let use_id = ask.use_id.clone().unwrap_or_default();
        let response = if answer.allow {
            if answer.scope == tools::Scope::Conversation {
                self.guard.add(&ask.class);
            }
            let events = self.tools.start(&use_id);
            self.out.extend(events);
            json!({ "behavior": "allow", "updatedInput": ask.input })
        } else {
            let events = self.tools.deny(&use_id);
            self.out.extend(events);
            let message = answer.note().unwrap_or("The user denied this.");
            json!({ "behavior": "deny", "message": message })
        };
        self.reply(&json!(ask.request_id), response);
        true
    }

    fn take_events(&mut self) -> Vec<LocalAgentEvent> {
        let mut events = std::mem::take(&mut self.out);
        events.extend(self.tools.start_due(false));
        events
    }

    fn input_done(&self) -> bool {
        self.done
    }

    fn take_withdrawn(&mut self) -> Vec<String> {
        std::mem::take(&mut self.withdrawn)
    }
}

/// One stdout line as events, without the run's state. The main agent's
/// assistant text blocks become `Text` (a subagent's never do); the
/// `result` line becomes `Done`. Tool events need the `Parser`. Lines that are not JSON, or of other types, give nothing.
pub fn parse_line(line: &str) -> Vec<LocalAgentEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    match v["type"].as_str() {
        Some("system") if v["subtype"] == "init" => vec![LocalAgentEvent::Started {
            model: v["model"].as_str().map(str::to_string),
        }],
        Some("assistant") if v["parent_tool_use_id"].is_null() => v["message"]["content"]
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
                allow_rules: vec![],
            }]
        }
        _ => vec![],
    }
}
