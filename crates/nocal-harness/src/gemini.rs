//! Gemini CLI: the flags, the policy file and the Agent Client Protocol
//! (ACP, `gemini --acp`): JSON-RPC over stdio. Gemini CLI is not installed
//! on the machine this was built on, so the flags, the policy format and the
//! protocol come from the official docs (google-gemini/gemini-cli, and
//! agentclientprotocol.com) and are covered by fake-CLI tests only. See
//! CONTRACT.md.
//!
//! The run uses the user's own settings, GEMINI.md, extensions, MCP servers
//! and saved chats. nocal's server is added with `session/new`, and nocal's
//! prompt goes before the first message. An admin-tier policy file makes
//! every tool ask, except reads, todo and plan tools and nocal's tools.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::tools::{self, Answer, Class, Guard, Scope, Tools};
use super::{
    LocalAgentEvent, NOCAL_SERVER, Pending, StartRequest, StreamParser, TITLE_COMMAND, TITLE_EDIT,
    TITLE_FETCH, TITLE_FIND, TITLE_READ, TITLE_SEARCH, TITLE_SEARCH_FILES, TITLE_TODOS, title_use,
};

pub const INSTALL_FIX: &str = "Install Gemini CLI (https://github.com/google-gemini/gemini-cli), then run `gemini` once and log in.";
pub const LOGIN_FIX: &str =
    "Run `gemini` in a terminal and log in with Google, or set GEMINI_API_KEY.";

pub const POLICY_FILE: &str = "policy.toml";
const CREDS_FILE: &str = "oauth_creds.json";

/// Built-in tools that run without asking: reads, todo and plan tools.
pub const SAFE_TOOLS: &[&str] = &[
    "read_file",
    "read_many_files",
    "glob",
    "grep_search",
    "search_file_content",
    "list_directory",
    "write_todos",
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

/// The CLI's arguments. The prompts go over the protocol.
pub fn args(req: &StartRequest, dir: &Path) -> Vec<String> {
    let mut args: Vec<String> = [
        "--acp",
        // Not the user's default mode: yolo or auto_edit would not ask.
        "--approval-mode",
        "default",
        // Admin tier: beats the user's own policies and allow lists.
        "--admin-policy",
    ]
    .map(String::from)
    .to_vec();
    args.push(dir.join(POLICY_FILE).display().to_string());
    if let Some(model) = super::model_name(req) {
        args.push("--model".into());
        args.push(model);
    }
    args
}

/// The run's own env vars.
pub fn env(_req: &StartRequest, _dir: &Path) -> Vec<(String, String)> {
    // Without a saved login, fail at once instead of opening a browser.
    vec![("NO_BROWSER".into(), "true".into())]
}

/// The policy: every tool asks; reads, todo and plan tools and nocal's
/// tools run. Higher priority wins inside the admin tier.
pub fn policy() -> String {
    let mut text = String::from(
        "# nocal: every tool asks, except reads, todo and plan tools and nocal's tools.\n\n[[rule]]\ntoolName = \"*\"\ndecision = \"ask_user\"\npriority = 100\n",
    );
    for tool in SAFE_TOOLS {
        text.push_str(&format!(
            "\n[[rule]]\ntoolName = \"{tool}\"\ndecision = \"allow\"\npriority = 200\n"
        ));
    }
    text.push_str(&format!(
        "\n[[rule]]\nmcpName = \"{NOCAL_SERVER}\"\ntoolName = \"*\"\ndecision = \"allow\"\npriority = 200\n"
    ));
    text
}

/// Writes `policy.toml` (mode 0600).
pub fn write_files(_req: &StartRequest, dir: &Path) -> std::io::Result<()> {
    super::write_private(&dir.join(POLICY_FILE), &policy())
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
/// top-level `model` string) in `~/.gemini/settings.json`. `run` passes it
/// as `--model` for a run with no model.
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

const ID_INIT: u64 = 1;
const ID_SESSION: u64 = 2;
const ID_PROMPT: u64 = 3;

/// An open `session/request_permission` request.
struct Open {
    request_id: Value,
    options: Value,
    class: Class,
    call: String,
}

/// The tool name of an ACP tool call: Gemini's ids are `<tool>-<time>`;
/// else the call's kind.
fn tool_name(call: &Value) -> String {
    let kind = call["kind"].as_str().unwrap_or("other");
    let id = call["toolCallId"].as_str().unwrap_or_default();
    match id.rsplit_once('-') {
        Some((name, n)) if !name.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            name.to_string()
        }
        _ => kind.to_string(),
    }
}

/// The MCP server and tool of a call, when it is an MCP tool: from the
/// call's own fields when present, else its title (`tool (server MCP
/// Server)`), else its id (`mcp_<server>_<tool>-<time>`).
fn mcp_tool(call: &Value, tool: &str) -> Option<(String, String)> {
    let field = |k: &str| {
        call["_meta"][k]
            .as_str()
            .or(call[k].as_str())
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    if let Some(server) = field("serverName") {
        let name = field("toolName").unwrap_or_else(|| {
            tool.strip_prefix(&format!("mcp_{server}_"))
                .unwrap_or(tool)
                .to_string()
        });
        return Some((server, name));
    }
    let title = call["title"].as_str().unwrap_or_default();
    if let Some((name, server)) = title
        .strip_suffix(" MCP Server)")
        .and_then(|t| t.rsplit_once(" ("))
        .filter(|(n, s)| !n.is_empty() && !s.is_empty())
    {
        return Some((server.to_string(), name.to_string()));
    }
    tool.strip_prefix("mcp_")
        .and_then(|t| t.split_once('_'))
        .map(|(server, name)| (server.to_string(), name.to_string()))
}

/// True for nocal's own tools, which never get tool events: by the call's
/// MCP server, or the id's prefix.
fn nocal_tool(call: &Value, tool: &str) -> bool {
    tool.starts_with(&format!("mcp_{NOCAL_SERVER}_"))
        || mcp_tool(call, tool).is_some_and(|(server, _)| server == NOCAL_SERVER)
}

/// The paths of an edit, delete or move. Empty when unknown.
fn edit_paths(call: &Value) -> Vec<PathBuf> {
    let input = &call["rawInput"];
    let mut paths: Vec<PathBuf> = [
        "file_path",
        "absolute_path",
        "path",
        "source",
        "destination",
        "new_path",
    ]
    .iter()
    .filter_map(|k| input[*k].as_str())
    .map(PathBuf::from)
    .collect();
    paths.extend(
        call["locations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l["path"].as_str())
            .map(PathBuf::from),
    );
    paths
}

/// What kind of action a tool call is, for the mode and the rules.
fn class(call: &Value, tool: &str) -> Class {
    match call["kind"].as_str().unwrap_or("other") {
        "execute" => Class::Command(
            call["rawInput"]["command"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        ),
        "edit" | "delete" | "move" => Class::edit(edit_paths(call)),
        "fetch" => Class::Web,
        _ if matches!(tool, "google_web_search" | "web_fetch") => Class::Web,
        _ => match mcp_tool(call, tool) {
            Some((server, tool)) => Class::Mcp { server, tool },
            None => Class::Other,
        },
    }
}

/// A tool call as a step title and a short detail.
fn step(call: &Value, tool: &str) -> (String, String) {
    let input = &call["rawInput"];
    let call_title = call["title"].as_str().unwrap_or_default().to_string();
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| input[*k].as_str())
            .map(str::to_string)
    };
    let path = || {
        field(&["file_path", "absolute_path", "path", "dir_path"])
            .or_else(|| call["locations"][0]["path"].as_str().map(str::to_string))
    };
    let (title, detail) = match call["kind"].as_str().unwrap_or("other") {
        "execute" => (TITLE_COMMAND.to_string(), field(&["command"])),
        "edit" | "delete" | "move" => (TITLE_EDIT.to_string(), path()),
        "read" => (TITLE_READ.to_string(), path()),
        "fetch" => (TITLE_FETCH.to_string(), field(&["url", "prompt"])),
        "search" if tool == "google_web_search" => (TITLE_SEARCH.to_string(), field(&["query"])),
        "search" if tool == "glob" => (TITLE_FIND.to_string(), field(&["pattern"])),
        "search" => (TITLE_SEARCH_FILES.to_string(), field(&["pattern", "query"])),
        _ if tool == "write_todos" => (TITLE_TODOS.to_string(), None),
        _ => match tool.strip_prefix("mcp_").and_then(|t| t.split_once('_')) {
            Some((server, _)) => (title_use(server), None),
            None => (title_use(tool), None),
        },
    };
    let detail = detail.unwrap_or_else(|| {
        format!("{call_title} {}", tools::json_args(input))
            .trim()
            .to_string()
    });
    (title, detail)
}

/// An ACP tool call's content as text, and its diffs.
fn call_output(content: &Value) -> (String, Option<String>) {
    let mut text = vec![];
    let mut diffs = vec![];
    for item in content.as_array().into_iter().flatten() {
        match item["type"].as_str() {
            Some("content") => text.push(tools::content_text(&json!([item["content"]]))),
            Some("diff") => {
                let path = item["path"].as_str().unwrap_or_default();
                let new = item["newText"].as_str().unwrap_or_default();
                diffs.push(tools::text_diff(path, &[(item["oldText"].as_str(), new)]));
            }
            _ => {}
        }
    }
    let diff = (!diffs.is_empty()).then(|| diffs.join("\n"));
    (text.join("\n"), diff)
}

/// ACP for one run: `initialize`, `session/new` with nocal's server, one
/// `session/prompt`, and `session/request_permission` to the host.
/// Assistant text comes in chunks, gathered into one `Text` per turn: when
/// a tool call starts or the prompt ends.
pub struct Parser {
    model: Option<String>,
    prompt: String,
    cwd: String,
    mcp_url: String,
    run_token: String,
    input: Vec<String>,
    session: Option<String>,
    pending: Pending<Open>,
    guard: Guard,
    tools: Tools,
    /// Events an answer made.
    out: Vec<LocalAgentEvent>,
    text: String,
    last_text: Option<String>,
    done: bool,
}

impl Parser {
    pub fn new(req: &StartRequest, cwd: &Path) -> Self {
        let mut parser = Parser {
            model: super::model_name(req),
            // nocal's prompt goes before the first message.
            prompt: format!("{}\n\n{}", req.system_prompt.trim_end(), req.first_message),
            cwd: cwd.display().to_string(),
            mcp_url: req.mcp_url.clone(),
            run_token: req.run_token.clone(),
            input: vec![],
            session: None,
            pending: Pending::default(),
            guard: Guard::new(req, cwd),
            tools: Tools::default(),
            out: vec![],
            text: String::new(),
            last_text: None,
            done: false,
        };
        parser.request(
            ID_INIT,
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false
                }
            }),
        );
        parser
    }

    fn request(&mut self, id: u64, method: &str, params: Value) {
        self.input.push(
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string(),
        );
    }

    fn flush(&mut self) -> Vec<LocalAgentEvent> {
        let text = std::mem::take(&mut self.text);
        if text.trim().is_empty() {
            return vec![];
        }
        self.last_text = Some(text.clone());
        vec![LocalAgentEvent::Text { text }]
    }

    fn fail(&mut self, error: String) -> Vec<LocalAgentEvent> {
        self.done = true;
        let mut events = self.flush();
        let code = super::error_code(&error);
        events.push(LocalAgentEvent::failed(error, code));
        events
    }

    fn response(&mut self, id: u64, v: &Value) -> Vec<LocalAgentEvent> {
        if let Some(message) = v["error"]["message"].as_str() {
            let mut error = message.to_string();
            if let Some(details) = v["error"]["data"]["details"].as_str() {
                error = format!("{error}: {details}");
            }
            return self.fail(error);
        }
        let result = &v["result"];
        match id {
            ID_INIT => {
                let server = json!({
                    "type": "http",
                    "name": NOCAL_SERVER,
                    "url": self.mcp_url,
                    "headers": [{ "name": "Authorization", "value": format!("Bearer {}", self.run_token) }]
                });
                self.request(
                    ID_SESSION,
                    "session/new",
                    json!({ "cwd": self.cwd, "mcpServers": [server] }),
                );
                vec![]
            }
            ID_SESSION => {
                let session = result["sessionId"].as_str().unwrap_or_default().to_string();
                let prompt = json!([{ "type": "text", "text": self.prompt }]);
                self.request(
                    ID_PROMPT,
                    "session/prompt",
                    json!({ "sessionId": session, "prompt": prompt }),
                );
                self.session = Some(session);
                let model = result["models"]["currentModelId"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| self.model.clone());
                vec![LocalAgentEvent::Started { model }]
            }
            ID_PROMPT => {
                let stop = result["stopReason"].as_str().unwrap_or("end_turn");
                if stop == "refusal" || stop == "cancelled" {
                    return self.fail(format!("Gemini CLI stopped ({stop})."));
                }
                self.done = true;
                let mut events = self.flush();
                let usage = &result["usage"];
                events.push(LocalAgentEvent::Done {
                    ok: true,
                    error: None,
                    error_code: None,
                    result_text: self.last_text.clone(),
                    input_tokens: usage["inputTokens"].as_u64(),
                    output_tokens: usage["outputTokens"].as_u64(),
                    allow_rules: vec![],
                });
                events
            }
            _ => vec![],
        }
    }

    /// Notes a tool call from a `tool_call` update or a permission request.
    fn note_call(&mut self, call: &Value) -> Option<String> {
        let id = call["toolCallId"].as_str()?;
        let tool = tool_name(call);
        if nocal_tool(call, &tool) {
            return None;
        }
        let (title, detail) = step(call, &tool);
        self.tools.add(id, &tool, title, &detail, None);
        Some(id.to_string())
    }

    /// A `tool_call` or `tool_call_update`: a pending call starts when it is
    /// allowed or runs; a finished one ends.
    fn tool_update(&mut self, update: &Value) -> Vec<LocalAgentEvent> {
        let Some(id) = update["toolCallId"].as_str() else {
            return vec![];
        };
        if update["sessionUpdate"] == "tool_call" {
            self.note_call(update);
        }
        match update["status"].as_str() {
            Some("pending") => vec![],
            Some(status @ ("completed" | "failed")) => {
                let (output, diff) = call_output(&update["content"]);
                self.tools.end(id, status == "completed", &output, diff)
            }
            // `in_progress`, or a new call with no status.
            Some(_) => self.tools.start(id),
            None if update["sessionUpdate"] == "tool_call" => self.tools.start(id),
            None => vec![],
        }
    }

    fn permission(&mut self, v: &Value) -> Vec<LocalAgentEvent> {
        let call = &v["params"]["toolCall"];
        let kind = call["kind"].as_str().unwrap_or("other");
        let call_title = call["title"].as_str().unwrap_or_default();
        let tool = tool_name(call);
        let tool = tool.as_str();
        let call_id = self.note_call(call).unwrap_or_default();
        let input = &call["rawInput"];
        let field = |k: &str| input[k].as_str().map(str::to_string);
        let (title, detail) = match kind {
            "execute" => (TITLE_COMMAND.to_string(), field("command")),
            "edit" | "delete" | "move" => {
                let mut detail = super::edit_detail(input);
                if detail.is_empty() {
                    detail = call["locations"][0]["path"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                }
                (
                    TITLE_EDIT.to_string(),
                    Some(detail).filter(|d| !d.is_empty()),
                )
            }
            "fetch" => (
                TITLE_FETCH.to_string(),
                field("url").or_else(|| field("prompt")),
            ),
            _ => match tool.strip_prefix("mcp_").and_then(|t| t.split_once('_')) {
                Some((server, _)) => (title_use(server), None),
                None => (title_use(tool), None),
            },
        };
        let detail = detail.unwrap_or_else(|| {
            let args = super::args_summary(input);
            if args.is_empty() {
                call_title.to_string()
            } else {
                format!("{call_title}\n{args}")
            }
        });
        let class = class(call, tool);
        let options = &v["params"]["options"];
        let reply = |parser: &mut Self, allow: bool| {
            let outcome = pick(options, allow);
            parser.input.push(
                json!({ "jsonrpc": "2.0", "id": v["id"], "result": { "outcome": outcome } })
                    .to_string(),
            );
        };
        // The run's mode or rules allow it: no ask.
        if self.guard.allows(&class) {
            reply(self, true);
            return self.tools.start(&call_id);
        }
        if !super::fits(&detail) {
            // Too long to show: rejected at once.
            reply(self, false);
            return self.tools.deny(&call_id);
        }
        let rule = self.guard.offer(&class);
        let pid = self.pending.add(Open {
            request_id: v["id"].clone(),
            options: options.clone(),
            class,
            call: call_id,
        });
        vec![super::permission(pid, tool, title, &detail, rule)]
    }
}

impl StreamParser for Parser {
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
            if method == Some("session/request_permission") {
                return self.permission(&v);
            }
            let error = json!({
                "jsonrpc": "2.0", "id": v["id"],
                "error": { "code": -32601, "message": "Not supported." }
            });
            self.input.push(error.to_string());
            return vec![];
        }
        let update = &v["params"]["update"];
        match (method, update["sessionUpdate"].as_str()) {
            (Some("session/update"), Some("agent_message_chunk")) => {
                match update["content"]["text"].as_str() {
                    Some(text) if !text.is_empty() => {
                        self.text.push_str(text);
                        vec![LocalAgentEvent::TextDelta { text: text.into() }]
                    }
                    _ => vec![],
                }
            }
            (Some("session/update"), Some("tool_call")) => {
                let mut events = self.flush();
                events.extend(self.tool_update(update));
                events
            }
            (Some("session/update"), Some("tool_call_update")) => self.tool_update(update),
            (Some("session/update"), Some("plan")) => {
                tools::todos(&update["entries"], &["content"])
                    .into_iter()
                    .collect()
            }
            _ => vec![],
        }
    }

    fn take_input(&mut self) -> Vec<String> {
        std::mem::take(&mut self.input)
    }

    fn answer(&mut self, id: &str, allow: bool) -> bool {
        self.answer_with(id, &Answer::once(allow))
    }

    /// Only "once" options go on the wire; a `Conversation` answer adds
    /// the rule to the run's own check. ACP takes no input during a turn,
    /// so a deny message is dropped.
    fn answer_with(&mut self, id: &str, answer: &Answer) -> bool {
        let Some(open) = self.pending.take(id) else {
            return false;
        };
        let events = if answer.allow {
            if answer.scope == Scope::Conversation {
                self.guard.add(&open.class);
            }
            self.tools.start(&open.call)
        } else {
            self.tools.deny(&open.call)
        };
        self.out.extend(events);
        let outcome = pick(&open.options, answer.allow);
        self.input.push(
            json!({ "jsonrpc": "2.0", "id": open.request_id, "result": { "outcome": outcome } })
                .to_string(),
        );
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
}

/// The outcome for an answer: the `allow_once` or `reject_once` option.
/// Never an "always" option, which Gemini CLI would save. With no such
/// option, the request is cancelled, which denies it.
fn pick(options: &Value, allow: bool) -> Value {
    let want = if allow { "allow_once" } else { "reject_once" };
    options
        .as_array()
        .into_iter()
        .flatten()
        .find(|o| o["kind"] == want)
        .and_then(|o| o["optionId"].as_str())
        .map(|option| json!({ "outcome": "selected", "optionId": option }))
        .unwrap_or_else(|| json!({ "outcome": "cancelled" }))
}
