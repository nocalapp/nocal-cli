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

use std::path::Path;

use serde_json::{Value, json};

use super::{
    LocalAgentEvent, NOCAL_SERVER, Pending, StartRequest, StreamParser, TITLE_COMMAND, TITLE_EDIT,
    TITLE_FETCH, title_use,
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
    /// Open `session/request_permission` requests: request id and options.
    pending: Pending<(Value, Value)>,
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
                });
                events
            }
            _ => vec![],
        }
    }

    fn permission(&mut self, v: &Value) -> Vec<LocalAgentEvent> {
        let call = &v["params"]["toolCall"];
        let kind = call["kind"].as_str().unwrap_or("other");
        let call_title = call["title"].as_str().unwrap_or_default();
        // Gemini's ids are `<tool>-<time>`.
        let id = call["toolCallId"].as_str().unwrap_or_default();
        let tool = match id.rsplit_once('-') {
            Some((name, n)) if !name.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => name,
            _ => kind,
        };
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
        if !super::fits(&detail) {
            // Too long to show: rejected at once.
            let outcome = pick(&v["params"]["options"], false);
            self.input.push(
                json!({ "jsonrpc": "2.0", "id": v["id"], "result": { "outcome": outcome } })
                    .to_string(),
            );
            return vec![];
        }
        let pid = self
            .pending
            .add((v["id"].clone(), v["params"]["options"].clone()));
        vec![super::permission(pid, tool, title, &detail)]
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
                if let Some(text) = update["content"]["text"].as_str() {
                    self.text.push_str(text);
                }
                vec![]
            }
            (Some("session/update"), Some("tool_call")) => self.flush(),
            _ => vec![],
        }
    }

    fn take_input(&mut self) -> Vec<String> {
        std::mem::take(&mut self.input)
    }

    fn answer(&mut self, id: &str, allow: bool) -> bool {
        let Some((rid, options)) = self.pending.take(id) else {
            return false;
        };
        let outcome = pick(&options, allow);
        self.input.push(
            json!({ "jsonrpc": "2.0", "id": rid, "result": { "outcome": outcome } }).to_string(),
        );
        true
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
