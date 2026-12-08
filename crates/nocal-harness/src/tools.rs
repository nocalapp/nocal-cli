//! What the host sees of the coding agent's own work (tool steps, todos),
//! and the ask rules: the run's mode, "always allow" rules and answers.
//! Shared by the three parsers. See CONTRACT.md.

use std::collections::HashSet;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::LocalAgentEvent;

/// The titles of `ToolStart` events, next to the `Permission` titles.
pub const TITLE_READ: &str = "Read a file";
pub const TITLE_SEARCH_FILES: &str = "Search files";
pub const TITLE_FIND: &str = "Find files";
pub const TITLE_SUBAGENT: &str = "Run a subagent";
pub const TITLE_TODOS: &str = "Update the todo list";

/// The most characters of a `ToolStart` detail.
pub const TOOL_DETAIL_CHARS: usize = 2000;
/// The most characters of a `ToolEnd` output: its last ones.
pub const TOOL_OUTPUT_CHARS: usize = 4000;
/// The most characters of a `ToolEnd` diff.
pub const TOOL_DIFF_CHARS: usize = 20000;
/// The `ToolEnd` output of a call the user denied.
pub const DENIED: &str = "Denied";

/// How much a run asks before it acts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// The guard: shell, file changes, web and other MCP servers ask.
    #[default]
    Ask,
    /// File writes and edits run without asking; the rest asks.
    AcceptEdits,
    /// Everything runs without asking. The user's own deny rules still
    /// apply.
    Auto,
}

/// An "always allow" rule: what runs without asking for the rest of a
/// conversation. Serializes as `{"kind": ...}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Rule {
    /// Every file write and edit.
    Edits,
    /// Shell commands whose words start with `prefix`'s words. Never
    /// matches a command with `;`, `&`, `|`, `>`, `<`, `$(` or a backtick.
    Command { prefix: String },
    /// Web fetch and web search.
    Web,
    /// One other tool, by the CLI's own tool name.
    Tool { tool: String },
}

/// The most characters of a rule's prefix or tool name.
const RULE_CHARS: usize = 200;

impl Rule {
    /// The text the host offers next to "Always allow".
    pub fn label(&self) -> String {
        match self {
            Rule::Edits => "Allow file edits in this conversation".into(),
            Rule::Command { prefix } => {
                format!("Allow `{prefix}` commands in this conversation")
            }
            Rule::Web => "Allow web access in this conversation".into(),
            Rule::Tool { tool } => format!("Allow `{tool}` in this conversation"),
        }
    }

    /// A rule from the host's JSON. None for a kind this build does not
    /// know, or a bad field.
    pub fn from_value(value: &Value) -> Option<Rule> {
        let rule: Rule = serde_json::from_value(value.clone()).ok()?;
        let ok = match &rule {
            Rule::Command { prefix } => {
                !prefix.trim().is_empty()
                    && prefix.chars().count() <= RULE_CHARS
                    && plain_command(prefix)
            }
            Rule::Tool { tool } => !tool.trim().is_empty() && tool.chars().count() <= RULE_CHARS,
            Rule::Edits | Rule::Web => true,
        };
        ok.then_some(rule)
    }
}

/// Reads `allowRules`: a missing or null list is empty, and a rule this
/// build does not know is dropped.
pub(crate) fn lenient_rules<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Rule>, D::Error> {
    let list: Option<Vec<Value>> = Option::deserialize(d)?;
    Ok(list
        .unwrap_or_default()
        .iter()
        .filter_map(Rule::from_value)
        .collect())
}

/// How far an Allow goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    /// This request only.
    #[default]
    Once,
    /// This request, and the event's `rule` for the rest of the run. The
    /// run reports it in `Done.allow_rules`, so the host can keep it for
    /// the conversation.
    Conversation,
}

/// The host's answer to a `Permission` event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    pub allow: bool,
    pub scope: Scope,
    /// For a deny: what the agent should do instead. Claude Code gets it as
    /// the deny reason; Codex gets it as the next input of the turn; Gemini
    /// CLI drops it.
    pub message: Option<String>,
}

impl Answer {
    /// Allow or deny this request only, with no message.
    pub fn once(allow: bool) -> Self {
        Answer {
            allow,
            ..Answer::default()
        }
    }

    /// The deny message, trimmed. None when empty.
    pub(crate) fn note(&self) -> Option<&str> {
        self.message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
    }
}

/// What kind of action a tool call is, for the ask rules.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Class {
    /// A shell command, with its text.
    Command(String),
    Edit,
    Web,
    Other,
}

/// Shell text that joins, pipes, redirects or substitutes commands. A
/// command with any of these never matches a prefix rule.
const UNSAFE_SHELL: &[&str] = &[";", "&", "|", ">", "<", "$(", "`", "\n", "\r"];

/// Programs that run another command: a prefix rule for one of them would
/// allow anything.
const WRAPPERS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "eval", "exec", "sudo", "doas", "env", "xargs", "nohup",
    "command", "time", "nice", "timeout", "watch", "su",
];

fn plain_command(command: &str) -> bool {
    !UNSAFE_SHELL.iter().any(|s| command.contains(s))
}

/// The rule prefix for a command: its first word, plus a second word that
/// reads like a subcommand (`npm test`, `git status`). None for a compound
/// command, an env assignment or a program that runs other commands.
pub(crate) fn command_prefix(command: &str) -> Option<String> {
    let command = command.trim();
    if command.is_empty() || !plain_command(command) || command.chars().count() > RULE_CHARS {
        return None;
    }
    let words: Vec<&str> = command.split_whitespace().collect();
    let first = *words.first()?;
    let name = first.rsplit('/').next().unwrap_or(first);
    if first.contains('=') || WRAPPERS.contains(&name) {
        return None;
    }
    let sub = words.get(1).filter(|w| {
        !w.starts_with('-')
            && w.chars().any(|c| c.is_ascii_alphabetic())
            && w.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ':')
    });
    Some(match sub {
        Some(sub) => format!("{first} {sub}"),
        None => first.to_string(),
    })
}

/// True when `command`'s words start with `prefix`'s words.
fn command_matches(prefix: &str, command: &str) -> bool {
    let want: Vec<&str> = prefix.split_whitespace().collect();
    let have: Vec<&str> = command.split_whitespace().collect();
    plain_command(command) && !want.is_empty() && have.starts_with(&want)
}

/// The rule a `Permission` event offers. None for a compound command, and
/// for a request for more access.
pub(crate) fn offer(tool: &str, class: &Class) -> Option<Rule> {
    match class {
        Class::Command(command) => command_prefix(command).map(|prefix| Rule::Command { prefix }),
        Class::Edit => Some(Rule::Edits),
        Class::Web => Some(Rule::Web),
        Class::Other if tool.is_empty() || tool == "request_permissions" => None,
        Class::Other => Some(Rule::Tool { tool: tool.into() }),
    }
}

fn rule_matches(rule: &Rule, tool: &str, class: &Class) -> bool {
    match (rule, class) {
        (Rule::Edits, Class::Edit) | (Rule::Web, Class::Web) => true,
        (Rule::Command { prefix }, Class::Command(command)) => command_matches(prefix, command),
        (Rule::Tool { tool: t }, Class::Other) => t == tool,
        _ => false,
    }
}

/// The run's mode and rules: whether a request runs without asking.
#[derive(Debug, Clone, Default)]
pub(crate) struct Guard {
    mode: Mode,
    rules: Vec<Rule>,
}

impl Guard {
    pub(crate) fn new(req: &super::StartRequest) -> Self {
        Guard {
            mode: req.mode,
            rules: req.allow_rules.clone(),
        }
    }

    /// True when the request runs without an ask.
    pub(crate) fn allows(&self, tool: &str, class: &Class) -> bool {
        match self.mode {
            Mode::Auto => return true,
            Mode::AcceptEdits if *class == Class::Edit => return true,
            _ => {}
        }
        self.rules.iter().any(|r| rule_matches(r, tool, class))
    }

    /// Adds the rule of a request the user allowed for the conversation.
    pub(crate) fn add(&mut self, tool: &str, class: &Class) {
        if let Some(rule) = offer(tool, class)
            && !self.rules.contains(&rule)
        {
            self.rules.push(rule);
        }
    }
}

/// One item of a `Todos` event.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TodoItem {
    pub text: String,
    pub status: TodoStatus,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

/// A CLI's status word: `in_progress` or `inProgress`, `completed`, else
/// pending.
pub(crate) fn todo_status(status: &str) -> TodoStatus {
    match status {
        "in_progress" | "inProgress" => TodoStatus::InProgress,
        "completed" => TodoStatus::Completed,
        _ => TodoStatus::Pending,
    }
}

/// A `Todos` event from a list, reading each item's text and status.
pub(crate) fn todos(list: &Value, text: &[&str]) -> Option<LocalAgentEvent> {
    let items: Vec<TodoItem> = list
        .as_array()?
        .iter()
        .filter_map(|item| {
            let t = text.iter().find_map(|k| item[*k].as_str())?;
            Some(TodoItem {
                text: t.to_string(),
                status: todo_status(item["status"].as_str().unwrap_or_default()),
            })
        })
        .collect();
    Some(LocalAgentEvent::Todos { items })
}

/// The first `max` characters, with a trailing `…` when cut.
pub(crate) fn cut_head(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.to_string(),
        Some((at, _)) => format!("{}…", &text[..at]),
    }
}

/// The last `max` characters, with a leading `…` when cut.
pub(crate) fn cut_tail(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let at = text
        .char_indices()
        .nth(count - max)
        .map(|(i, _)| i)
        .unwrap_or(0);
    format!("…{}", &text[at..])
}

/// Text output kept while a tool runs: enough for the last
/// `TOOL_OUTPUT_CHARS`, so a long command never piles up memory.
pub(crate) fn keep_tail(buffer: &mut String, more: &str) {
    buffer.push_str(more);
    if buffer.len() > TOOL_OUTPUT_CHARS * 8 {
        *buffer = cut_tail(buffer, TOOL_OUTPUT_CHARS * 2)
            .trim_start_matches('…')
            .to_string();
    }
}

/// A tool's input as one line of JSON, or empty for no arguments.
pub(crate) fn json_args(input: &Value) -> String {
    match input {
        Value::Null => String::new(),
        Value::Object(map) if map.is_empty() => String::new(),
        other => other.to_string(),
    }
}

/// Text blocks of a tool result: a string, or a list of `{type, text}`
/// blocks (MCP and Claude Code content).
pub(crate) fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| match b {
                Value::String(s) => Some(s.clone()),
                b if b["type"] == "text" => b["text"].as_str().map(str::to_string),
                b if b["type"] == "image" => Some("[image]".into()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A unified diff from an old and a new text. The CLI gives no line
/// numbers, so each hunk starts at line 1.
pub(crate) fn text_diff(path: &str, pairs: &[(Option<&str>, &str)]) -> String {
    let created = pairs.len() == 1 && pairs[0].0.is_none();
    let mut out = if created {
        format!("--- /dev/null\n+++ {path}\n")
    } else {
        format!("--- {path}\n+++ {path}\n")
    };
    for (old, new) in pairs {
        let old: Vec<&str> = old.map(|o| o.lines().collect()).unwrap_or_default();
        let new: Vec<&str> = new.lines().collect();
        let start = |n: usize| usize::from(n > 0);
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            start(old.len()),
            old.len(),
            start(new.len()),
            new.len()
        ));
        for line in old {
            out.push_str(&format!("-{line}\n"));
        }
        for line in new {
            out.push_str(&format!("+{line}\n"));
        }
    }
    out
}

struct Call {
    tool: String,
    title: String,
    detail: String,
    parent: Option<String>,
    started: bool,
}

/// The coding agent's tool calls a run has seen: each gets one `ToolStart`
/// and one `ToolEnd`, in that order. A call that was never added (nocal's
/// own tools) gets neither.
#[derive(Default)]
pub(crate) struct Tools {
    calls: Vec<(String, Call)>,
    ended: HashSet<String>,
}

impl Tools {
    /// Notes a call. A known call only gains a parent it lacked.
    pub(crate) fn add(
        &mut self,
        id: &str,
        tool: &str,
        title: String,
        detail: &str,
        parent: Option<&str>,
    ) {
        if id.is_empty() || self.ended.contains(id) {
            return;
        }
        if let Some((_, call)) = self.calls.iter_mut().find(|(k, _)| k == id) {
            if call.parent.is_none() && !call.started {
                call.parent = parent.map(str::to_string);
            }
            return;
        }
        self.calls.push((
            id.to_string(),
            Call {
                tool: tool.to_string(),
                title,
                detail: cut_head(detail.trim(), TOOL_DETAIL_CHARS),
                parent: parent.map(str::to_string),
                started: false,
            },
        ));
    }

    pub(crate) fn known(&self, id: &str) -> bool {
        self.calls.iter().any(|(k, _)| k == id)
    }

    /// `ToolStart`, once per call.
    pub(crate) fn start(&mut self, id: &str) -> Vec<LocalAgentEvent> {
        let Some((_, call)) = self.calls.iter_mut().find(|(k, _)| k == id) else {
            return vec![];
        };
        if call.started {
            return vec![];
        }
        call.started = true;
        vec![LocalAgentEvent::ToolStart {
            id: id.to_string(),
            tool: call.tool.clone(),
            title: call.title.clone(),
            detail: call.detail.clone(),
            parent: call.parent.clone(),
        }]
    }

    /// `ToolEnd` (after a `ToolStart` if none went yet), once per call.
    pub(crate) fn end(
        &mut self,
        id: &str,
        ok: bool,
        output: &str,
        diff: Option<String>,
    ) -> Vec<LocalAgentEvent> {
        if !self.known(id) {
            return vec![];
        }
        let mut events = self.start(id);
        self.calls.retain(|(k, _)| k != id);
        self.ended.insert(id.to_string());
        events.push(LocalAgentEvent::ToolEnd {
            id: id.to_string(),
            ok,
            output: cut_tail(output, TOOL_OUTPUT_CHARS),
            diff: diff
                .filter(|d| !d.trim().is_empty())
                .map(|d| cut_head(&d, TOOL_DIFF_CHARS)),
        });
        events
    }

    /// A call the user denied: `ToolStart`, then `ToolEnd` with `Denied`.
    pub(crate) fn deny(&mut self, id: &str) -> Vec<LocalAgentEvent> {
        self.end(id, false, DENIED, None)
    }
}
