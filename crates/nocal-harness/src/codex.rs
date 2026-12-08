//! Codex: the flags and the `codex app-server` JSON-RPC protocol over stdio.
//! Flags and messages checked against `codex app-server --help` and the
//! bindings from `codex app-server generate-ts` (v0.169.0). See CONTRACT.md
//! for why each one is there.
//!
//! The run uses the user's own config, MCP servers, AGENTS.md and plugins.
//! Its strict settings: approvals on request, a read-only sandbox (so a
//! command that writes or uses the network asks), no web search (it can't
//! ask), every MCP server but nocal's asks before each tool, and an
//! ephemeral thread (not saved).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::tools::{self, Answer, Class, Guard, Scope, Tools};
use super::{
    LocalAgentEvent, NOCAL_SERVER, Pending, StartRequest, StreamParser, TITLE_ACCESS,
    TITLE_COMMAND, TITLE_EDIT, TITLE_SEARCH, title_use,
};

pub const INSTALL_FIX: &str =
    "Install Codex (https://developers.openai.com/codex/cli), then run `codex login`.";
pub const LOGIN_FIX: &str = "Run `codex login` in a terminal.";

/// The env var that carries the run token. Codex reads the MCP bearer token
/// from it, so the token is never on the command line, and shell commands
/// never see it (`shell_environment_policy.exclude`).
pub const TOKEN_ENV: &str = "NOCAL_RUN_TOKEN";
/// Codex's logs for the run, in the run folder. It also puts the run folder
/// on the command line, so a leftover run can be found and stopped.
pub const LOG_DIR: &str = "log";

/// The user's default model: the top-level `model` in `$CODEX_HOME/config.toml`
/// or `~/.codex/config.toml`. `run` passes it as the model of a run with no
/// model. `CODEX_HOME` is read from the host process's own env, not the
/// login shell's.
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
/// (`model_provider` not `openai`), a `profile` or `oss = true`: the model
/// may not be a plain OpenAI default there. A multi-line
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

/// The CLI's arguments for one run in `dir`. The prompts go over the
/// protocol.
pub fn args(req: &StartRequest, dir: &Path) -> Vec<String> {
    let log_dir = dir.join(LOG_DIR).display().to_string();
    let overrides = [
        // Ask before anything the sandbox does not allow.
        "approval_policy=\"on-request\"".to_string(),
        // Reads only: a command that writes or uses the network asks.
        "sandbox_mode=\"read-only\"".into(),
        // The user answers, never an automatic reviewer.
        "approvals_reviewer=\"user\"".into(),
        // Web search can't ask, so it is off.
        "web_search=\"disabled\"".into(),
        // Connector (app) tools ask.
        "apps._default.default_tools_approval_mode=\"prompt\"".into(),
        // Shell commands never see the run token.
        format!("shell_environment_policy.exclude=[\"{TOKEN_ENV}\"]"),
        format!("log_dir={}", toml_string(&log_dir)),
        // nocal's server. Its tools run without asking.
        format!(
            "mcp_servers.{NOCAL_SERVER}.url={}",
            toml_string(&req.mcp_url)
        ),
        format!("mcp_servers.{NOCAL_SERVER}.bearer_token_env_var=\"{TOKEN_ENV}\""),
        format!("mcp_servers.{NOCAL_SERVER}.default_tools_approval_mode=\"approve\""),
    ];
    let mut args = vec!["app-server".to_string()];
    for value in overrides {
        args.push("-c".into());
        args.push(value);
    }
    args
}

/// The run's own env vars.
pub fn env(req: &StartRequest) -> Vec<(String, String)> {
    vec![(TOKEN_ENV.into(), req.run_token.clone())]
}

/// Makes the run's log folder. The prompts go over the protocol.
pub fn write_files(_req: &StartRequest, dir: &Path) -> std::io::Result<()> {
    super::create_private_dir(&dir.join(LOG_DIR))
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

const ID_INIT: u64 = 1;
const ID_SERVERS: u64 = 2;
const ID_THREAD: u64 = 3;
const ID_TURN: u64 = 4;
/// `turn/steer` requests (a deny message) count up from here. Their
/// answers are not checked: a turn that ended can't take one.
const ID_STEER: u64 = 100;

/// An open approval request.
struct Open {
    request_id: Value,
    ask: Ask,
    class: Class,
    /// The item (tool call) it is for, and its turn.
    item: Option<String>,
    turn: Option<String>,
}

/// What an open approval request answers with.
enum Ask {
    /// `item/commandExecution/requestApproval`, `item/fileChange/requestApproval`.
    Decision,
    /// `item/permissions/requestApproval`, with the permissions asked for.
    Permissions(Value),
    /// `mcpServer/elicitation/request`.
    Elicitation,
}

/// The `codex app-server` protocol for one run: initialize, list the MCP
/// servers, start a thread with the strict settings, start one turn, and
/// pass approval requests to the host.
pub struct Parser {
    model: Option<String>,
    system_prompt: String,
    first_message: String,
    cwd: String,
    input: Vec<String>,
    /// The thread/start config that makes the user's MCP servers ask, from
    /// `mcpServerStatus/list`.
    server_config: Map<String, Value>,
    /// Requests Codex took back, for the run.
    withdrawn: Vec<String>,
    /// The paths of each file change, by item id, for its approval.
    changes: Map<String, Value>,
    pending: Pending<Open>,
    guard: Guard,
    tools: Tools,
    /// Command output so far, by item id.
    output: HashMap<String, String>,
    /// Events an answer made.
    out: Vec<LocalAgentEvent>,
    thread: Option<String>,
    turn: Option<String>,
    next_steer: u64,
    last_text: Option<String>,
    last_error: Option<String>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    done: bool,
}

impl Parser {
    pub fn new(req: &StartRequest, cwd: &Path) -> Self {
        let mut parser = Parser {
            model: super::model_name(req),
            system_prompt: req.system_prompt.clone(),
            first_message: req.first_message.clone(),
            cwd: cwd.display().to_string(),
            input: vec![],
            server_config: Map::new(),
            withdrawn: vec![],
            changes: Map::new(),
            pending: Pending::default(),
            guard: Guard::new(req, cwd),
            tools: Tools::default(),
            output: HashMap::new(),
            out: vec![],
            thread: None,
            turn: None,
            next_steer: ID_STEER,
            last_text: None,
            last_error: None,
            input_tokens: None,
            output_tokens: None,
            done: false,
        };
        parser.request(
            ID_INIT,
            "initialize",
            json!({
                "clientInfo": { "name": "nocal", "title": "nocal", "version": "1" },
                "capabilities": null
            }),
        );
        parser
    }

    fn request(&mut self, id: u64, method: &str, params: Value) {
        self.input
            .push(json!({ "id": id, "method": method, "params": params }).to_string());
    }

    fn list_servers(&mut self, cursor: Option<&str>) {
        self.request(
            ID_SERVERS,
            "mcpServerStatus/list",
            json!({ "cursor": cursor, "detail": "toolsAndAuthOnly" }),
        );
    }

    /// Makes one listed MCP server ask before each tool: its default and
    /// every tool it lists, since a tool the user set to "approve" would
    /// win over the default. A plugin's server is under its plugin. A name
    /// with a `.` can't be a config key, so it is skipped.
    fn add_server(&mut self, server: &Value) {
        let Some(name) = server["name"].as_str() else {
            return;
        };
        if name == NOCAL_SERVER || name.contains('.') {
            return;
        }
        let base = match server["pluginId"].as_str() {
            None => format!("mcp_servers.{name}"),
            Some(plugin) if !plugin.contains('.') => {
                format!("plugins.{plugin}.mcp_servers.{name}")
            }
            Some(_) => return,
        };
        let prompt = json!("prompt");
        self.server_config.insert(
            format!("{base}.default_tools_approval_mode"),
            prompt.clone(),
        );
        if let Some(tools) = server["tools"].as_object() {
            for tool in tools.keys().filter(|t| !t.contains('.')) {
                self.server_config
                    .insert(format!("{base}.tools.{tool}.approval_mode"), prompt.clone());
            }
        }
    }

    fn start_thread(&mut self) {
        let config = std::mem::take(&mut self.server_config);
        let params = json!({
            "model": self.model,
            "cwd": self.cwd,
            "approvalPolicy": "on-request",
            "approvalsReviewer": "user",
            "sandbox": "read-only",
            "config": config,
            // Not saved: nocal keeps the run's history itself.
            "ephemeral": true,
            // nocal's prompt goes after Codex's own instructions.
            "developerInstructions": self.system_prompt,
        });
        self.request(ID_THREAD, "thread/start", params);
    }

    fn fail(&mut self, error: String) -> Vec<LocalAgentEvent> {
        self.done = true;
        let code = super::error_code(&error);
        vec![LocalAgentEvent::failed(error, code)]
    }

    fn response(&mut self, id: u64, v: &Value) -> Vec<LocalAgentEvent> {
        if id >= ID_STEER {
            return vec![];
        }
        if let Some(message) = v["error"]["message"].as_str() {
            let what = match id {
                ID_SERVERS => "list its MCP servers",
                ID_THREAD => "start a thread",
                ID_TURN => "start a turn",
                _ => "start",
            };
            return self.fail(format!("Codex could not {what}: {message}"));
        }
        let result = &v["result"];
        match id {
            ID_INIT => {
                self.input
                    .push(json!({ "method": "initialized" }).to_string());
                self.list_servers(None);
                vec![]
            }
            ID_SERVERS => {
                for server in result["data"].as_array().into_iter().flatten() {
                    self.add_server(server);
                }
                match result["nextCursor"].as_str() {
                    Some(cursor) => {
                        let cursor = cursor.to_string();
                        self.list_servers(Some(&cursor));
                    }
                    None => self.start_thread(),
                }
                vec![]
            }
            ID_THREAD => {
                let thread = result["thread"]["id"].as_str().unwrap_or_default();
                self.thread = Some(thread.to_string()).filter(|t| !t.is_empty());
                let input =
                    json!([{ "type": "text", "text": self.first_message, "text_elements": [] }]);
                self.request(
                    ID_TURN,
                    "turn/start",
                    json!({ "threadId": thread, "input": input }),
                );
                let model = result["model"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| self.model.clone());
                vec![LocalAgentEvent::Started { model }]
            }
            ID_TURN => {
                self.turn = result["turn"]["id"].as_str().map(str::to_string);
                vec![]
            }
            _ => vec![],
        }
    }

    /// The paths of a file change item, from its `item/started`, resolved
    /// against the working folder. Empty when unknown.
    fn change_paths(&self, item: Option<&str>) -> Vec<PathBuf> {
        let Some(changes) = item
            .and_then(|i| self.changes.get(i))
            .and_then(Value::as_array)
        else {
            return vec![];
        };
        let mut paths = vec![];
        for c in changes {
            let Some(path) = c["path"].as_str() else {
                return vec![];
            };
            paths.push(Path::new(&self.cwd).join(path));
            if let Some(to) = move_path(c) {
                paths.push(Path::new(&self.cwd).join(to));
            }
        }
        paths
    }

    /// True for a notification about another thread (a subagent's).
    fn other_thread(&self, params: &Value) -> bool {
        match (params["threadId"].as_str(), &self.thread) {
            (Some(t), Some(mine)) => t != mine,
            _ => false,
        }
    }

    /// An item starts: notes the agent's own tool calls. A command starts
    /// at once unless it waits for an answer; a file change starts when it
    /// is allowed or done, since its ask comes after it.
    fn item_started(&mut self, item: &Value) -> Vec<LocalAgentEvent> {
        let id = item["id"].as_str().unwrap_or_default();
        let text = |k: &str| item[k].as_str().unwrap_or_default().to_string();
        match item["type"].as_str() {
            Some("commandExecution") => {
                self.tools
                    .add(id, "shell", TITLE_COMMAND.into(), &text("command"), None);
                let waiting = self
                    .pending
                    .open
                    .iter()
                    .any(|(_, o)| o.item.as_deref() == Some(id));
                if waiting {
                    vec![]
                } else {
                    self.tools.start(id)
                }
            }
            Some("fileChange") => {
                self.changes.insert(id.to_string(), item["changes"].clone());
                let paths: Vec<&str> = item["changes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["path"].as_str())
                    .collect();
                self.tools.add(
                    id,
                    "apply_patch",
                    TITLE_EDIT.into(),
                    &paths.join("\n"),
                    None,
                );
                vec![]
            }
            Some("mcpToolCall") if item["server"] != NOCAL_SERVER => {
                let server = text("server");
                let detail = format!("{} {}", text("tool"), tools::json_args(&item["arguments"]));
                let tool = format!("{server}.{}", text("tool"));
                self.tools.add(id, &tool, title_use(&server), &detail, None);
                self.tools.start(id)
            }
            Some("webSearch") => {
                self.tools
                    .add(id, "web_search", TITLE_SEARCH.into(), &text("query"), None);
                self.tools.start(id)
            }
            _ => vec![],
        }
    }

    /// An item ends: the tool call's result.
    fn item_completed(&mut self, item: &Value) -> Vec<LocalAgentEvent> {
        let id = item["id"].as_str().unwrap_or_default();
        let status = item["status"].as_str().unwrap_or("completed");
        if status == "declined" {
            return self.tools.deny(id);
        }
        match item["type"].as_str() {
            Some("commandExecution") => {
                let kept = self.output.remove(id).unwrap_or_default();
                let output = item["aggregatedOutput"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or(kept);
                let ok =
                    status == "completed" && item["exitCode"].as_i64().is_none_or(|code| code == 0);
                self.tools.end(id, ok, &output, None)
            }
            Some("fileChange") => {
                self.changes.remove(id);
                let changes = item["changes"].as_array().cloned().unwrap_or_default();
                let paths: Vec<&str> = changes.iter().filter_map(|c| c["path"].as_str()).collect();
                let diff = changes
                    .iter()
                    .filter_map(change_diff)
                    .collect::<Vec<_>>()
                    .join("\n");
                self.tools
                    .end(id, status == "completed", &paths.join("\n"), Some(diff))
            }
            Some("mcpToolCall") => {
                let error = item["error"]["message"].as_str();
                let output = match error {
                    Some(e) => e.to_string(),
                    None => tools::content_text(&item["result"]["content"]),
                };
                self.tools
                    .end(id, status == "completed" && error.is_none(), &output, None)
            }
            Some("webSearch") => self.tools.end(id, true, "", None),
            _ => vec![],
        }
    }

    /// A request from Codex: an approval goes to the host; anything else
    /// gets an error, so Codex does not wait.
    fn server_request(&mut self, v: &Value) -> Vec<LocalAgentEvent> {
        let id = v["id"].clone();
        let params = &v["params"];
        let text = |k: &str| params[k].as_str().unwrap_or_default().to_string();
        let method = v["method"].as_str().unwrap_or_default();
        let item = params["itemId"].as_str().map(str::to_string);
        let turn = params["turnId"]
            .as_str()
            .map(str::to_string)
            .or_else(|| self.turn.clone());
        let (tool, title, detail, ask) = match method {
            "item/commandExecution/requestApproval" => {
                let mut detail = text("command");
                if detail.is_empty() {
                    detail = text("reason");
                }
                (
                    "shell".to_string(),
                    TITLE_COMMAND.to_string(),
                    detail,
                    Ask::Decision,
                )
            }
            "item/fileChange/requestApproval" => {
                let mut detail = self
                    .changes
                    .get(&text("itemId"))
                    .and_then(Value::as_array)
                    .map(|changes| {
                        changes
                            .iter()
                            .map(|c| {
                                let path = c["path"].as_str().unwrap_or_default();
                                match c["diff"].as_str().filter(|d| !d.is_empty()) {
                                    Some(diff) => format!("{path}\n{diff}"),
                                    None => path.to_string(),
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("\n\n")
                    })
                    .unwrap_or_default();
                if detail.is_empty() {
                    detail = text("reason");
                }
                // Allow also lets it write anywhere under this folder.
                let root = text("grantRoot");
                if !root.is_empty() {
                    detail = format!("{detail}\n\nAlso allows writes anywhere under: {root}");
                }
                (
                    "apply_patch".to_string(),
                    TITLE_EDIT.to_string(),
                    detail,
                    Ask::Decision,
                )
            }
            "item/permissions/requestApproval" => {
                let detail = format!("{}\n{}", text("reason"), params["permissions"]);
                (
                    "request_permissions".to_string(),
                    TITLE_ACCESS.to_string(),
                    detail,
                    Ask::Permissions(params["permissions"].clone()),
                )
            }
            "mcpServer/elicitation/request" => {
                let server = text("serverName");
                let tool = params["_meta"]["tool_name"]
                    .as_str()
                    .map(|t| format!("{server}.{t}"))
                    .unwrap_or_else(|| server.clone());
                // The arguments too: Allow must not approve unseen ones.
                let meta = &params["_meta"];
                let mut detail = text("message");
                for key in ["connector_name", "tool_title"] {
                    if let Some(v) = meta[key].as_str().filter(|v| !v.is_empty()) {
                        detail.push_str(&format!("\n{v}"));
                    }
                }
                let args = super::args_summary(&meta["tool_params"]);
                if !args.is_empty() {
                    detail.push_str(&format!("\n{args}"));
                }
                (tool, title_use(&server), detail, Ask::Elicitation)
            }
            _ => {
                let error =
                    json!({ "id": id, "error": { "code": -32601, "message": "Not supported." } });
                self.input.push(error.to_string());
                return vec![];
            }
        };
        let class = match &ask {
            Ask::Decision if title == TITLE_COMMAND => Class::Command(text("command")),
            // A non-empty `grantRoot`: Allow also lets it write elsewhere.
            Ask::Decision => Class::Edit {
                paths: self.change_paths(item.as_deref()),
                grant: !text("grantRoot").is_empty(),
            },
            Ask::Elicitation => match params["_meta"]["tool_name"].as_str() {
                Some(name) => Class::Mcp {
                    server: text("serverName"),
                    tool: name.to_string(),
                },
                None => Class::Other,
            },
            Ask::Permissions(_) => Class::Other,
        };
        // The call is known from here: a deny gives it `ToolStart` and
        // `ToolEnd`, and its later `item/started` adds nothing.
        if let (Some(i), Ask::Decision) = (&item, &ask) {
            let shown = if title == TITLE_COMMAND {
                text("command")
            } else {
                self.change_paths(Some(i))
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            self.tools.add(i, &tool, title.to_string(), &shown, None);
        }
        let open = Open {
            request_id: id.clone(),
            ask,
            class,
            item,
            turn,
        };
        // The run's mode or rules allow it: no ask. Never the read-only
        // command check: Codex asks only to leave its sandbox.
        if self.guard.allows_outside_sandbox(&open.class) {
            self.input
                .push(json!({ "id": id, "result": allow(&open.ask, Scope::Once) }).to_string());
            return open
                .item
                .as_deref()
                .map(|i| self.tools.start(i))
                .unwrap_or_default();
        }
        if !super::fits(&detail) {
            // Too long to show: declined at once.
            self.input
                .push(json!({ "id": id, "result": deny(&open.ask) }).to_string());
            return open
                .item
                .as_deref()
                .map(|i| self.tools.deny(i))
                .unwrap_or_default();
        }
        let rule = self.guard.offer(&open.class);
        let pid = self.pending.add(open);
        vec![super::permission(pid, &tool, title, &detail, rule)]
    }
}

/// Where an update moves the file to, if it does.
fn move_path(change: &Value) -> Option<&str> {
    let kind = &change["kind"];
    kind["move_path"]
        .as_str()
        .or(kind["movePath"].as_str())
        .filter(|p| !p.is_empty())
}

/// One change's unified diff. For `add` Codex gives the new file's text and
/// for `delete` the old one's; for `update` a unified diff.
fn change_diff(change: &Value) -> Option<String> {
    let path = change["path"].as_str().unwrap_or_default();
    let text = change["diff"].as_str().unwrap_or_default();
    let kind = change["kind"]["type"]
        .as_str()
        .or(change["kind"].as_str())
        .unwrap_or("update");
    let diff = match kind {
        "add" => tools::text_diff(path, &[(None, text)]),
        "delete" => tools::deleted_diff(path, text),
        _ => {
            let body = if text.starts_with("---") || text.is_empty() {
                text.to_string()
            } else {
                format!("--- {path}\n+++ {path}\n{text}")
            };
            match move_path(change) {
                Some(to) => format!("Moved {path} to {to}\n{body}"),
                None => body,
            }
        }
    };
    (!diff.trim().is_empty()).then_some(diff)
}

impl StreamParser for Parser {
    /// Responses drive the start; agent message deltas give `TextDelta`
    /// and `item/completed` agent messages `Text`; the agent's own tool
    /// items give `ToolStart` and `ToolEnd` (nocal's tools give nothing:
    /// the API emits their frames itself); `turn/plan/updated` gives
    /// `Todos`; `turn/completed` gives `Done`; approval requests give
    /// `Permission`. Another thread's (a subagent's) notifications give
    /// nothing.
    fn line(&mut self, line: &str) -> Vec<LocalAgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![];
        };
        let method = v["method"].as_str();
        if method.is_none() {
            return match v["id"].as_u64() {
                Some(id) => self.response(id, &v),
                None => vec![],
            };
        }
        if !v["id"].is_null() {
            return self.server_request(&v);
        }
        let params = &v["params"];
        // Codex took a request back (the turn ended some other way). Any
        // thread's: a subagent's requests come to the host too.
        if method == Some("serverRequest/resolved") {
            let rid = &params["requestId"];
            let gone = self.pending.withdraw(|o| o.request_id == *rid);
            self.withdrawn.extend(gone);
            return vec![];
        }
        if self.other_thread(params) {
            return vec![];
        }
        match method {
            Some("item/started") => self.item_started(&params["item"]),
            Some("item/agentMessage/delta") => match params["delta"].as_str() {
                Some(text) if !text.is_empty() => {
                    vec![LocalAgentEvent::TextDelta { text: text.into() }]
                }
                _ => vec![],
            },
            Some("item/commandExecution/outputDelta") => {
                if let (Some(id), Some(delta)) =
                    (params["itemId"].as_str(), params["delta"].as_str())
                {
                    tools::keep_tail(self.output.entry(id.to_string()).or_default(), delta);
                }
                vec![]
            }
            Some("turn/plan/updated") => tools::todos(&params["plan"], &["step"])
                .into_iter()
                .collect(),
            Some("item/completed") if params["item"]["type"] != "agentMessage" => {
                self.item_completed(&params["item"])
            }
            Some("item/completed") => {
                let text = params["item"]["text"].as_str().unwrap_or_default();
                if text.trim().is_empty() {
                    return vec![];
                }
                self.last_text = Some(text.to_string());
                vec![LocalAgentEvent::Text { text: text.into() }]
            }
            Some("thread/tokenUsage/updated") => {
                let total = &params["tokenUsage"]["total"];
                self.input_tokens = total["inputTokens"].as_u64();
                self.output_tokens = total["outputTokens"].as_u64();
                vec![]
            }
            // Retries and the final failure both come as `error`. Only
            // `turn/completed` or the exit ends the run.
            Some("error") => {
                if let Some(message) = params["error"]["message"].as_str() {
                    self.last_error = Some(message.to_string());
                }
                vec![]
            }
            Some("turn/completed") => {
                self.done = true;
                let turn = &params["turn"];
                if turn["status"] == "completed" {
                    return vec![LocalAgentEvent::Done {
                        ok: true,
                        error: None,
                        error_code: None,
                        result_text: self.last_text.clone(),
                        input_tokens: self.input_tokens,
                        output_tokens: self.output_tokens,
                        allow_rules: vec![],
                    }];
                }
                let error = turn["error"]["message"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| self.last_error.clone())
                    .unwrap_or_else(|| "Codex stopped with an error.".into());
                self.fail(error)
            }
            _ => vec![],
        }
    }

    fn last_error(&self) -> Option<String> {
        self.last_error.clone()
    }

    fn take_input(&mut self) -> Vec<String> {
        std::mem::take(&mut self.input)
    }

    fn answer(&mut self, id: &str, allow: bool) -> bool {
        self.answer_with(id, &Answer::once(allow))
    }

    /// `Conversation` answers `acceptForSession` where the request takes
    /// it, and adds the rule. Codex's answers carry no message, so a deny
    /// message goes as the next input of the turn (`turn/steer`).
    fn answer_with(&mut self, id: &str, answer: &Answer) -> bool {
        let Some(open) = self.pending.take(id) else {
            return false;
        };
        let item = open.item.clone().unwrap_or_default();
        let result = if answer.allow {
            if answer.scope == Scope::Conversation {
                self.guard.add(&open.class);
            }
            let events = self.tools.start(&item);
            self.out.extend(events);
            allow(&open.ask, answer.scope)
        } else {
            let events = self.tools.deny(&item);
            self.out.extend(events);
            deny(&open.ask)
        };
        self.input
            .push(json!({ "id": open.request_id, "result": result }).to_string());
        if !answer.allow
            && let (Some(message), Some(thread), Some(turn)) =
                (answer.note(), self.thread.clone(), open.turn)
        {
            let steer = self.next_steer;
            self.next_steer += 1;
            self.request(
                steer,
                "turn/steer",
                json!({
                    "threadId": thread,
                    "expectedTurnId": turn,
                    "input": [{ "type": "text", "text": message, "text_elements": [] }]
                }),
            );
        }
        true
    }

    fn take_events(&mut self) -> Vec<LocalAgentEvent> {
        std::mem::take(&mut self.out)
    }

    fn close_steps(&mut self) -> Vec<LocalAgentEvent> {
        self.tools.close_open()
    }

    fn input_done(&self) -> bool {
        self.done
    }

    fn take_withdrawn(&mut self) -> Vec<String> {
        std::mem::take(&mut self.withdrawn)
    }
}

/// The answer that allows a request.
fn allow(ask: &Ask, scope: Scope) -> Value {
    match (ask, scope) {
        (Ask::Decision, Scope::Conversation) => json!({ "decision": "acceptForSession" }),
        (Ask::Decision, Scope::Once) => json!({ "decision": "accept" }),
        (Ask::Permissions(asked), _) => json!({ "permissions": asked, "scope": "turn" }),
        (Ask::Elicitation, _) => json!({ "action": "accept", "content": {}, "_meta": null }),
    }
}

/// The answer that denies a request.
fn deny(ask: &Ask) -> Value {
    match ask {
        Ask::Decision => json!({ "decision": "decline" }),
        Ask::Permissions(_) => json!({ "permissions": {}, "scope": "turn" }),
        Ask::Elicitation => json!({ "action": "decline", "content": null, "_meta": null }),
    }
}
