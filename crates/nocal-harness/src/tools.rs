//! What the host sees of the coding agent's own work (tool steps, todos),
//! and the ask rules: the run's mode, "always allow" rules and answers.
//! Shared by the three parsers. See CONTRACT.md.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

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
    /// File writes and edits inside the run's working folder run without
    /// asking, except protected files (`protected_path`); the rest asks.
    AcceptEdits,
    /// Everything runs without asking, except edits to protected files,
    /// edits whose path is unknown and Codex file changes that also grant
    /// writes elsewhere. The user's own deny rules still apply.
    Auto,
}

/// An "always allow" rule: what runs without asking for the rest of a
/// conversation. Serializes as `{"kind": ...}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RuleWire", into = "RuleWire")]
pub enum Rule {
    /// File writes and edits inside a project working folder, except
    /// protected and dot files.
    Edits,
    /// Shell commands that start with `prefix`, one of `RULE_PREFIXES`
    /// (for `npm run` and the like, with the script name), and whose other
    /// words are plain relative names (`rule_word`): no flags. Never
    /// matches a command with `;`, `&`, `|`, `>`, `<`, `$(` or a backtick.
    Command { prefix: String },
    /// One shell command, exactly this text. `{"kind":"command","exact":...}`.
    Exact { exact: String },
    /// Web fetch and web search.
    Web,
    /// One MCP tool of one server (never nocal's, never a built-in tool).
    Tool { server: String, tool: String },
}

/// The most characters of a rule's prefix or tool name.
const RULE_CHARS: usize = 200;
/// The most characters of an exact command rule.
const EXACT_CHARS: usize = 2000;
/// The most characters of the command in an exact rule's label.
const EXACT_LABEL_CHARS: usize = 80;

/// A rule on the wire: `kind` and its fields.
#[derive(Serialize, Deserialize)]
struct RuleWire {
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exact: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool: Option<String>,
}

impl TryFrom<RuleWire> for Rule {
    type Error = String;
    fn try_from(w: RuleWire) -> Result<Rule, String> {
        match (w.kind.as_str(), w.prefix, w.exact, w.server, w.tool) {
            ("edits", None, None, None, None) => Ok(Rule::Edits),
            ("web", None, None, None, None) => Ok(Rule::Web),
            ("command", Some(prefix), None, None, None) => Ok(Rule::Command { prefix }),
            ("command", None, Some(exact), None, None) => Ok(Rule::Exact { exact }),
            ("tool", None, None, Some(server), Some(tool)) => Ok(Rule::Tool { server, tool }),
            (kind, ..) => Err(format!("unknown rule: {kind}")),
        }
    }
}

impl From<Rule> for RuleWire {
    fn from(rule: Rule) -> RuleWire {
        let wire = |kind: &str| RuleWire {
            kind: kind.into(),
            prefix: None,
            exact: None,
            server: None,
            tool: None,
        };
        match rule {
            Rule::Edits => wire("edits"),
            Rule::Web => wire("web"),
            Rule::Command { prefix } => RuleWire {
                prefix: Some(prefix),
                ..wire("command")
            },
            Rule::Exact { exact } => RuleWire {
                exact: Some(exact),
                ..wire("command")
            },
            Rule::Tool { server, tool } => RuleWire {
                server: Some(server),
                tool: Some(tool),
                ..wire("tool")
            },
        }
    }
}

impl Rule {
    /// The text the host offers next to "Always allow".
    pub fn label(&self) -> String {
        match self {
            Rule::Edits => "Allow file edits in this conversation".into(),
            Rule::Command { prefix } if script_runner(prefix).is_some() => {
                format!("Always allow {prefix} in this conversation")
            }
            Rule::Command { prefix } => {
                format!("Allow `{prefix}` commands in this conversation")
            }
            Rule::Exact { exact } => {
                format!(
                    "Always allow `{}` in this conversation",
                    cut_head(exact, EXACT_LABEL_CHARS)
                )
            }
            Rule::Web => "Allow web access in this conversation".into(),
            Rule::Tool { server, tool } => {
                format!("Allow `{tool}` from `{server}` in this conversation")
            }
        }
    }

    /// A rule from the host's JSON. None for a kind this build does not
    /// know, or a bad field.
    pub fn from_value(value: &Value) -> Option<Rule> {
        let rule: Rule = serde_json::from_value(value.clone()).ok()?;
        let ok = match &rule {
            // Only a prefix this build would offer itself.
            Rule::Command { prefix } => command_prefix(prefix).as_deref() == Some(prefix.as_str()),
            Rule::Exact { exact } => exact_rule(exact),
            Rule::Tool { server, tool } => {
                let fine = |t: &str| !t.trim().is_empty() && t.chars().count() <= RULE_CHARS;
                fine(server) && fine(tool) && server != super::NOCAL_SERVER
            }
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
    /// A POSIX shell command, with its text.
    Command(String),
    /// A file change: the paths it touches (empty when unknown), and
    /// whether an Allow also grants writes elsewhere (Codex `grantRoot`).
    Edit {
        paths: Vec<PathBuf>,
        grant: bool,
    },
    Web,
    /// A tool of an MCP server other than nocal's.
    Mcp {
        server: String,
        tool: String,
    },
    /// Anything else: built-in tools, PowerShell, requests for more access.
    Other,
}

impl Class {
    /// A file change of these paths.
    pub(crate) fn edit(paths: impl IntoIterator<Item = PathBuf>) -> Class {
        Class::Edit {
            paths: paths.into_iter().collect(),
            grant: false,
        }
    }
}

/// Folders an edit always asks for, wherever they are: version control,
/// the coding agents' own config, editor and git hooks, keys, user config.
const PROTECTED_DIRS: &[&str] = &[
    ".git", ".claude", ".codex", ".gemini", ".ssh", ".vscode", ".idea", ".husky", ".config",
    "Library",
];
/// Files an edit always asks for: config that runs code or holds secrets,
/// shell startup files and agent instruction files.
const PROTECTED_FILES: &[&str] = &[
    ".mcp.json",
    ".envrc",
    ".npmrc",
    ".gitconfig",
    ".netrc",
    ".zshrc",
    ".zshenv",
    ".zprofile",
    ".zlogin",
    ".bashrc",
    ".bash_profile",
    ".profile",
    ".bash_login",
    "CLAUDE.md",
    "AGENTS.md",
    "GEMINI.md",
];

/// True when a path part is, or may be, a protected folder or file:
/// compared without case, with trailing dots and spaces dropped (Windows
/// ignores them). A part with `:` (a Windows stream) or a `~<digit>`
/// short name may name anything, so it counts too.
fn protected_name(name: &str) -> bool {
    let name = name.trim_end_matches(['.', ' ']);
    let short = name
        .split('~')
        .skip(1)
        .any(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    name.contains(':')
        || short
        || PROTECTED_DIRS
            .iter()
            .chain(PROTECTED_FILES)
            .any(|p| p.eq_ignore_ascii_case(name))
}

/// True when any part of `path` is a protected folder or file.
pub(crate) fn protected_path(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(name) => name.to_str().is_none_or(protected_name),
        _ => false,
    })
}

/// Dot files an edit rule may still cover, at any depth outside other
/// dot folders.
/// Data formats only: never a `.js` or `.cjs` config, which runs code.
const PLAIN_DOT_FILES: &[&str] = &[
    ".gitignore",
    ".gitattributes",
    ".editorconfig",
    ".prettierignore",
    ".eslintignore",
    ".prettierrc",
    ".prettierrc.json",
    ".prettierrc.yaml",
    ".prettierrc.yml",
    ".prettierrc.toml",
    ".eslintrc",
    ".eslintrc.json",
    ".eslintrc.yaml",
    ".eslintrc.yml",
];

fn plain_dot_file(name: &str) -> bool {
    PLAIN_DOT_FILES.contains(&name)
}

/// True when an edit inside the working folder still asks under
/// `acceptEdits` and the edit rule: a dot folder or dot file on the way
/// (but `PLAIN_DOT_FILES`), or a file with more than one hard link.
fn sensitive(real: &Path, root: &Path) -> bool {
    let Ok(rel) = real.strip_prefix(root) else {
        return true;
    };
    let parts: Vec<_> = rel.components().collect();
    let dotted = parts.iter().enumerate().any(|(i, c)| {
        let name = c.as_os_str().to_str().unwrap_or(".");
        name.starts_with('.') && !(i + 1 == parts.len() && plain_dot_file(name))
    });
    dotted || hard_linked(real)
}

#[cfg(unix)]
fn hard_linked(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir() && m.nlink() > 1)
}

#[cfg(not(unix))]
fn hard_linked(_: &Path) -> bool {
    false
}

/// `path` with every symlink resolved: the real path of the nearest folder
/// that exists, plus the parts that do not exist yet. None when a part is
/// `..` or `.` after that, or a link that points nowhere.
pub(crate) fn real_path(path: &Path) -> Option<PathBuf> {
    let mut rest = vec![];
    let mut at = path.to_path_buf();
    loop {
        if let Ok(real) = std::fs::canonicalize(&at) {
            let mut out = real;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return Some(out);
        }
        // A link whose target is missing: writing it would write there.
        if std::fs::symlink_metadata(&at).is_ok() {
            return None;
        }
        match at.components().next_back()? {
            Component::Normal(name) => rest.push(name.to_os_string()),
            _ => return None,
        }
        at = at.parent()?.to_path_buf();
    }
}

/// Where one edit lands, for the guard.
enum Place {
    /// Inside the working folder, not protected or sensitive.
    Inside,
    /// Inside the working folder, but a dot file or hard link: only `auto`
    /// runs it without an ask.
    Sensitive,
    /// Outside the working folder, not protected.
    Outside,
    /// Protected, unknown or unresolvable: always asks.
    Ask,
}

fn place(paths: &[PathBuf], root: &Path) -> Place {
    if paths.is_empty() {
        return Place::Ask;
    }
    let mut inside = true;
    let mut plain = true;
    for path in paths {
        let full = if path.is_absolute() {
            path.clone()
        } else {
            root.join(path)
        };
        let Some(real) = real_path(&full) else {
            return Place::Ask;
        };
        if protected_path(&real) || protected_path(&full) {
            return Place::Ask;
        }
        inside &= real.starts_with(root);
        plain &= !sensitive(&real, root);
    }
    match (inside, plain) {
        (true, true) => Place::Inside,
        (true, false) => Place::Sensitive,
        _ => Place::Outside,
    }
}

/// Shell text that joins, pipes, redirects or substitutes commands. A
/// command with any of these never matches a prefix rule.
const UNSAFE_SHELL: &[&str] = &[";", "&", "|", ">", "<", "$(", "`", "\n", "\r"];

/// The only commands that may get a prefix rule: a program and its
/// subcommand, or a program alone. A script runner (`npm run`) takes its
/// script name too. Any other command can only get an exact rule.
const RULE_PREFIXES: &[&str] = &[
    "git status",
    "git diff",
    "git log",
    "git show",
    "git branch",
    "git fetch",
    "git blame",
    "npm test",
    "npm run",
    "pnpm test",
    "pnpm run",
    "yarn test",
    "yarn run",
    "cargo test",
    "cargo build",
    "cargo check",
    "cargo clippy",
    "cargo fmt",
    "go test",
    "go build",
    "go vet",
    "pytest",
    "ruff check",
    "eslint",
    "tsc",
    "swift build",
    "swift test",
];

/// Prefixes whose rule is keyed to one script: `npm run <script>`.
const SCRIPT_RUNNERS: &[&str] = &["npm run", "pnpm run", "yarn run"];

/// The runner of a script rule prefix (`npm run build` gives `npm run`).
fn script_runner(prefix: &str) -> Option<&'static str> {
    let words: Vec<&str> = prefix.split_whitespace().collect();
    let runner = words.get(..2)?.join(" ");
    SCRIPT_RUNNERS.iter().find(|r| **r == runner).copied()
}

fn plain_command(command: &str) -> bool {
    !UNSAFE_SHELL.iter().any(|s| command.contains(s))
}

/// A word a command rule lets through after its prefix: letters, digits
/// and `._/:@%+,-` only. No `=`, quotes, `$`, globs, brackets, `~`, `!`,
/// `#` or backslash.
pub(crate) fn safe_word(word: &str) -> bool {
    !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._/:@%+,-".contains(c))
}

/// A word a prefix rule lets through: a plain relative name. Never a flag
/// (`-`), an absolute or home path, `.` or `..`, a path with `..`, a URL
/// or `user@host:path`, or anything with `=`.
fn rule_word(word: &str) -> bool {
    safe_word(word)
        && !word.starts_with(['-', '/', '~'])
        && word != "."
        && !word.contains("..")
        && !word.contains(['@', ':', '='])
}

/// The prefix `command` starts with (for a script runner, with the script
/// name), and the words after it.
fn split_prefix(command: &str) -> Option<(String, Vec<&str>)> {
    if !plain_command(command) {
        return None;
    }
    let words: Vec<&str> = command.split_whitespace().collect();
    let two = words.get(..2).map(|w| w.join(" "));
    let found = RULE_PREFIXES
        .iter()
        .find(|p| Some(p.to_string()) == two)
        .or_else(|| {
            RULE_PREFIXES
                .iter()
                .find(|p| Some(**p) == words.first().copied())
        })?;
    let mut n = found.split_whitespace().count();
    if SCRIPT_RUNNERS.contains(found) {
        // The script name is part of the rule.
        let script = words.get(2).filter(|w| rule_word(w))?;
        n += 1;
        return Some((format!("{found} {script}"), words[n..].to_vec()));
    }
    Some((found.to_string(), words[n..].to_vec()))
}

/// The prefix rule for a command (`npm test`, `git status`, `pytest`):
/// None unless it starts with a `RULE_PREFIXES` entry and the rest of its
/// words are `rule_word`s.
pub(crate) fn command_prefix(command: &str) -> Option<String> {
    let (prefix, rest) = split_prefix(command.trim())?;
    rest.iter()
        .all(|w| rule_word(w))
        .then(|| prefix.to_string())
}

/// True when a command can get an exact rule: one line, not too long.
fn exact_rule(command: &str) -> bool {
    !command.trim().is_empty()
        && command.chars().count() <= EXACT_CHARS
        && !command.contains(['\n', '\r'])
        && !EXACT_REFUSED.iter().any(|t| command.contains(t))
}

/// Shell text an exact rule is never offered for: pipes, substitution,
/// lists and redirects (`&` covers `&&`, `|` covers `||`).
const EXACT_REFUSED: &[&str] = &["|", "$(", "`", ";", "&", ">", "<"];

/// True when `command` starts with `prefix` and the rest of its words are
/// `rule_word`s.
fn command_matches(prefix: &str, command: &str) -> bool {
    split_prefix(command.trim())
        .is_some_and(|(p, rest)| p == prefix && rest.iter().all(|w| rule_word(w)))
}

/// Programs a read-only command may use. See `read_only_command`.
const READ_ONLY_PROGRAMS: &[&str] = &[
    "cat", "head", "tail", "ls", "pwd", "echo", "printf", "wc", "grep", "egrep", "fgrep", "rg",
    "sort", "uniq", "cut", "tr", "nl", "jq", "stat", "file", "du", "df", "which", "whoami", "date",
    "basename", "dirname", "realpath", "diff", "cmp", "comm", "column", "find", "git",
];

/// Of `READ_ONLY_PROGRAMS`, those that read whatever their flags and
/// arguments: no flag writes a file or runs a program. The others get
/// their own check (`checked_args`), and a glob in their arguments asks,
/// as it could expand to a flag.
const FLAG_SAFE_PROGRAMS: &[&str] = &[
    "cat", "head", "ls", "pwd", "echo", "printf", "wc", "grep", "egrep", "fgrep", "cut", "tr",
    "nl", "stat", "du", "df", "which", "whoami", "basename", "dirname", "realpath", "diff", "cmp",
    "comm", "column",
];

/// Git subcommands a read-only command may use.
const READ_ONLY_GIT: &[&str] = &[
    "status",
    "log",
    "show",
    "diff",
    "blame",
    "branch",
    "rev-parse",
    "ls-files",
    "remote",
];

/// Git subcommand long options that write a file or run a program. Git
/// takes a unique prefix of a long option, so a prefix of one of these
/// asks too.
const GIT_UNSAFE_LONG: &[&str] = &["output", "ext-diff", "textconv", "exec-path"];

/// True when `command` is a POSIX shell command that only reads: simple
/// commands of `READ_ONLY_PROGRAMS`, joined by `|`, `&&`, `||`, `;` or
/// new lines, with no flag that writes or runs code. Redirects: input
/// from a file (`< file`), and stdout or stderr to `/dev/null` or to each
/// other (`2>/dev/null`, `2>&1`). Anything else, or any text the parser
/// is not sure of, is not read-only: substitution, variables, subshells,
/// brace groups, here-docs, background jobs, comments, env assignments.
/// Never true on Windows, where the shell may be PowerShell.
pub(crate) fn read_only_command(command: &str) -> bool {
    if cfg!(windows) {
        return false;
    }
    read_only_posix(command)
}

/// `read_only_command` on any OS, for the tests.
pub(crate) fn read_only_posix(command: &str) -> bool {
    match shell_commands(command) {
        Some(commands) => !commands.is_empty() && commands.iter().all(|c| read_only_simple(c)),
        None => false,
    }
}

/// One word of a simple command, without its quotes.
struct Word {
    text: String,
    /// It has an unquoted glob character: it may expand to anything.
    glob: bool,
}

/// Splits shell text into simple commands, the way a POSIX shell (bash or
/// zsh) would, and checks each redirect. None for anything it does not
/// read with certainty, or that is not read-only shell syntax.
fn shell_commands(text: &str) -> Option<Vec<Vec<Word>>> {
    // No control characters but tab and new line.
    if text
        .chars()
        .any(|c| c.is_control() && c != '\t' && c != '\n')
    {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut commands: Vec<Vec<Word>> = vec![];
    let mut words: Vec<Word> = vec![];
    // The word being read, if one started.
    let mut word: Option<Word> = None;
    // Whether the word being read has quotes or escapes (it is then never
    // a file descriptor number).
    let mut quoted = false;
    // After `|`, `&&` or `||`: another command must follow.
    let mut more = false;
    let mut i = 0;

    fn end_word(words: &mut Vec<Word>, word: &mut Option<Word>, quoted: &mut bool) {
        if let Some(w) = word.take() {
            words.push(w);
        }
        *quoted = false;
    }

    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\\' => match next {
                // A line continuation: removed, the word goes on.
                Some('\n') => i += 2,
                Some(n) => {
                    let w = word.get_or_insert_with(|| Word {
                        text: String::new(),
                        glob: false,
                    });
                    w.text.push(n);
                    quoted = true;
                    i += 2;
                }
                None => return None,
            },
            '\'' => {
                let close = chars[i + 1..].iter().position(|&c| c == '\'')? + i + 1;
                let w = word.get_or_insert_with(|| Word {
                    text: String::new(),
                    glob: false,
                });
                w.text.extend(&chars[i + 1..close]);
                quoted = true;
                i = close + 1;
            }
            '"' => {
                let mut j = i + 1;
                let mut inner = String::new();
                loop {
                    match *chars.get(j)? {
                        '"' => break,
                        '$' | '`' => return None,
                        '\\' => match *chars.get(j + 1)? {
                            '\n' => j += 2,
                            n @ ('$' | '`' | '"' | '\\') => {
                                inner.push(n);
                                j += 2;
                            }
                            _ => {
                                inner.push('\\');
                                j += 1;
                            }
                        },
                        ch => {
                            inner.push(ch);
                            j += 1;
                        }
                    }
                }
                let w = word.get_or_insert_with(|| Word {
                    text: String::new(),
                    glob: false,
                });
                w.text.push_str(&inner);
                quoted = true;
                i = j + 1;
            }
            ' ' | '\t' => {
                end_word(&mut words, &mut word, &mut quoted);
                i += 1;
            }
            '\n' | ';' => {
                end_word(&mut words, &mut word, &mut quoted);
                if c == ';' {
                    // `;;` and a `;` with no command before it.
                    if words.is_empty() || more || next == Some(';') || next == Some('&') {
                        return None;
                    }
                }
                if !words.is_empty() {
                    commands.push(std::mem::take(&mut words));
                }
                i += 1;
            }
            '|' | '&' => {
                end_word(&mut words, &mut word, &mut quoted);
                let joined = match (c, next) {
                    ('|', Some('|')) | ('&', Some('&')) => 2,
                    // `|&`, a background `&`, `&>` and `&|`.
                    ('|', Some('&')) | ('&', _) => return None,
                    _ => 1,
                };
                if words.is_empty() {
                    return None;
                }
                commands.push(std::mem::take(&mut words));
                more = true;
                i += joined;
                continue;
            }
            '>' | '<' => {
                // A number right before the operator is its descriptor.
                let fd = match &word {
                    Some(w) if !quoted && w.text.chars().all(|d| d.is_ascii_digit()) => {
                        let fd = w.text.clone();
                        word = None;
                        Some(fd)
                    }
                    _ => None,
                };
                end_word(&mut words, &mut word, &mut quoted);
                let (op_len, dup) = match (c, next) {
                    ('>', Some('&')) => (2, true),
                    // `>>`, `>|`, `<<`, `<(`, `<>`, `<&`, `>(`.
                    (_, Some('>' | '<' | '|' | '(' | '&')) => return None,
                    _ => (1, false),
                };
                let mut j = i + op_len;
                while matches!(chars.get(j), Some(' ' | '\t')) {
                    j += 1;
                }
                let start = j;
                while chars.get(j).is_some_and(|ch| !" \t\n;|&<>()".contains(*ch)) {
                    j += 1;
                }
                let target: String = chars[start..j].iter().collect();
                if !redirect_ok(c, fd.as_deref(), dup, &target) {
                    return None;
                }
                i = j;
                // The redirect ends the word; a command may still follow.
                if words.is_empty() && word.is_none() {
                    // A redirect alone, before the program: refused.
                    return None;
                }
            }
            '(' | ')' | '{' | '}' | '`' | '$' | '!' => return None,
            // A comment.
            '#' if word.is_none() => return None,
            _ => {
                let w = word.get_or_insert_with(|| Word {
                    text: String::new(),
                    glob: false,
                });
                // zsh (extendedglob) globs with `^` and `#` too. Its `~`
                // only takes names away, so it stays plain.
                if "*?[]^#".contains(c) {
                    w.glob = true;
                }
                w.text.push(c);
                i += 1;
            }
        }
        if !words.is_empty() || word.is_some() {
            more = false;
        }
    }
    end_word(&mut words, &mut word, &mut quoted);
    if !words.is_empty() {
        commands.push(words);
    } else if more {
        return None;
    }
    Some(commands)
}

/// True for a redirect that writes nothing: `<` from a plain file name,
/// and stdout or stderr to `/dev/null` or to each other.
fn redirect_ok(op: char, fd: Option<&str>, dup: bool, target: &str) -> bool {
    // The target must be plain text: no quotes, escapes or expansions.
    let plain = !target.is_empty()
        && !target
            .chars()
            .any(|c| "'\"\\$`{}!*?[]^#".contains(c) || (c == '~' && target.len() > 1));
    if !plain {
        return false;
    }
    match op {
        // A relative name inside the working folder, or `/dev/null`: never
        // an absolute path, `..` or `~` (bash opens `/dev/tcp/host/port`
        // as a network socket).
        '<' => {
            matches!(fd, None | Some("0"))
                && (target == "/dev/null"
                    || !(target.starts_with(['/', '~']) || target.contains("..")))
        }
        _ => {
            let out = matches!(fd, None | Some("1") | Some("2"));
            if dup {
                out && matches!(target, "1" | "2")
            } else {
                out && target == "/dev/null"
            }
        }
    }
}

/// True when one simple command only reads.
fn read_only_simple(words: &[Word]) -> bool {
    let Some(program) = words.first() else {
        return false;
    };
    if program.glob || !READ_ONLY_PROGRAMS.contains(&program.text.as_str()) {
        return false;
    }
    let program = program.text.as_str();
    let args = &words[1..];
    // bash's network paths, in case a program hands them to the shell.
    if args
        .iter()
        .any(|w| w.text.contains("/dev/tcp") || w.text.contains("/dev/udp"))
    {
        return false;
    }
    if FLAG_SAFE_PROGRAMS.contains(&program) {
        return true;
    }
    if args.iter().any(|w| w.glob) {
        return false;
    }
    let args: Vec<&str> = args.iter().map(|w| w.text.as_str()).collect();
    checked_args(program, &args)
}

/// The name of a long option (`--name` or `--name=value`), or None.
fn long_name(arg: &str) -> Option<&str> {
    let rest = arg.strip_prefix("--")?;
    Some(rest.split('=').next().unwrap_or(rest))
}

/// True when `arg` is a long option that is, or may abbreviate, one of
/// `unsafe_names` (GNU and git take a unique prefix).
fn long_matches(arg: &str, unsafe_names: &[&str]) -> bool {
    long_name(arg).is_some_and(|n| !n.is_empty() && unsafe_names.iter().any(|u| u.starts_with(n)))
}

/// True when `arg` is a short option group (`-abc`) with `letter` in it.
fn short_has(arg: &str, letter: char) -> bool {
    arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains(letter)
}

/// The arguments check of the programs not in `FLAG_SAFE_PROGRAMS`.
fn checked_args(program: &str, args: &[&str]) -> bool {
    match program {
        // `-o` and `--output` write a file; `--compress-program` runs one.
        "sort" => !args
            .iter()
            .any(|a| short_has(a, 'o') || long_matches(a, &["output", "compress-program"])),
        // A second operand is the output file.
        // A second operand is the output file. `-` and every word after
        // `--` count as operands.
        "uniq" => {
            let mut operands = 0;
            let mut ended = false;
            for a in args {
                if ended || *a == "-" || !a.starts_with('-') {
                    operands += 1;
                } else if *a == "--" {
                    ended = true;
                }
            }
            operands <= 1
        }
        // `-f`, `-F` and `--follow` never end.
        "tail" => !args
            .iter()
            .any(|a| short_has(a, 'f') || short_has(a, 'F') || long_matches(a, &["follow"])),
        // `env`, `$ENV` and `$__prog_args` read the run's environment and
        // arguments, the run token included.
        // `-f`, `--from-file` and `-L` load jq code from a file, which
        // could use them.
        "jq" => !args.iter().any(|a| {
            a.contains("env")
                || a.contains("ENV")
                || a.contains("__prog_args")
                || short_has(a, 'f')
                || short_has(a, 'L')
                || long_matches(a, &["from-file", "library-path"])
        }),
        // `-C` writes a compiled magic file.
        "file" => !args
            .iter()
            .any(|a| short_has(a, 'C') || long_matches(a, &["compile"])),
        // `-s`, `--set` and a bare time (`0101120026`) set the clock.
        "date" => !args.iter().any(|a| {
            short_has(a, 's')
                || long_matches(a, &["set"])
                || (!a.starts_with(['-', '+']) && a.chars().all(|c| c.is_ascii_digit() || c == '.'))
        }),
        "find" => !args.iter().any(|a| {
            ["-exec", "-ok", "-delete", "-fprint", "-fls"]
                .iter()
                .any(|p| a.starts_with(p))
        }),
        // `--pre` and `--hostname-bin` run a program.
        "rg" => !args
            .iter()
            .any(|a| long_matches(a, &["pre", "pre-glob", "hostname-bin"])),
        "git" => git_read_only(args),
        _ => false,
    }
}

/// True for `git <subcommand> ...` that only reads. No global options but
/// `--no-pager`: `-c`, `-C`, `--git-dir`, `--work-tree`, `--exec-path`
/// and the rest ask.
fn git_read_only(args: &[&str]) -> bool {
    let args = match args.first() {
        Some(&"--no-pager") => &args[1..],
        _ => args,
    };
    let Some((sub, rest)) = args.split_first() else {
        return false;
    };
    if !READ_ONLY_GIT.contains(sub) {
        return false;
    }
    if rest
        .iter()
        .any(|a| long_matches(a, GIT_UNSAFE_LONG) || a.starts_with("-o"))
    {
        return false;
    }
    match *sub {
        "branch" => rest.iter().all(|a| {
            matches!(
                *a,
                "-a" | "-r" | "-v" | "-vv" | "--all" | "--remotes" | "--list" | "--verbose"
            )
        }),
        "remote" => rest.iter().all(|a| matches!(*a, "-v" | "--verbose")),
        _ => true,
    }
}

/// The run's mode and rules: whether a request runs without asking.
#[derive(Debug, Clone, Default)]
pub(crate) struct Guard {
    mode: Mode,
    rules: Vec<Rule>,
    /// The run's working folder, resolved: the scope of edit rules.
    root: PathBuf,
    /// False when the working folder is the home folder or holds it: then
    /// `acceptEdits` and the edit rule cover nothing.
    project: bool,
}

impl Guard {
    /// The guard for a run in `work_dir`.
    pub(crate) fn new(req: &super::StartRequest, work_dir: &Path) -> Self {
        let root = real_path(work_dir).unwrap_or_else(|| work_dir.to_path_buf());
        let home = super::home_dir().map(|h| real_path(&h).unwrap_or(h));
        let project = home.is_none_or(|h| !h.starts_with(&root));
        Guard {
            mode: req.mode,
            rules: req.allow_rules.clone(),
            root,
            project,
        }
    }

    /// True when the request runs without an ask.
    pub(crate) fn allows(&self, class: &Class) -> bool {
        // A command that only reads runs in every mode, as a file read does.
        if let Class::Command(command) = class
            && read_only_command(command)
        {
            return true;
        }
        self.allows_outside_sandbox(class)
    }

    /// `allows` without the read-only command check, for Codex: it asks
    /// only for a command that must leave its read-only sandbox, so an
    /// Allow there lifts the sandbox, and only the mode and rules decide.
    pub(crate) fn allows_outside_sandbox(&self, class: &Class) -> bool {
        if let Class::Edit { paths, grant } = class {
            if *grant {
                return false;
            }
            return match (place(paths, &self.root), self.mode) {
                (Place::Ask, _) => false,
                (_, Mode::Auto) => true,
                (Place::Inside, Mode::AcceptEdits) => self.project,
                (Place::Inside, Mode::Ask) => self.project && self.rules.contains(&Rule::Edits),
                (Place::Sensitive | Place::Outside, _) => false,
            };
        }
        self.mode == Mode::Auto || self.rules.iter().any(|r| rule_matches(r, class))
    }

    /// The rule a `Permission` event offers: None for a compound command
    /// or one in `NO_RULE`, a built-in tool, a request for more access, and
    /// an edit an edit rule would not cover.
    pub(crate) fn offer(&self, class: &Class) -> Option<Rule> {
        match class {
            Class::Command(command) => match command_prefix(command) {
                Some(prefix) => Some(Rule::Command { prefix }),
                None => exact_rule(command).then(|| Rule::Exact {
                    exact: command.clone(),
                }),
            },
            Class::Edit { paths, grant } => {
                (self.project && !grant && matches!(place(paths, &self.root), Place::Inside))
                    .then_some(Rule::Edits)
            }
            Class::Web => Some(Rule::Web),
            Class::Mcp { server, tool } if server != super::NOCAL_SERVER => Some(Rule::Tool {
                server: server.clone(),
                tool: tool.clone(),
            }),
            Class::Mcp { .. } | Class::Other => None,
        }
    }

    /// Adds the rule of a request the user allowed for the conversation.
    pub(crate) fn add(&mut self, class: &Class) {
        if let Some(rule) = self.offer(class)
            && !self.rules.contains(&rule)
        {
            self.rules.push(rule);
        }
    }
}

fn rule_matches(rule: &Rule, class: &Class) -> bool {
    match (rule, class) {
        (Rule::Web, Class::Web) => true,
        (Rule::Command { prefix }, Class::Command(command)) => command_matches(prefix, command),
        (Rule::Exact { exact }, Class::Command(command)) => exact == command,
        (Rule::Tool { server, tool }, Class::Mcp { server: s, tool: t }) => {
            server == s && tool == t
        }
        _ => false,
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

/// A unified diff of a deleted file: every old line as `-`.
pub(crate) fn deleted_diff(path: &str, old: &str) -> String {
    let lines: Vec<&str> = old.lines().collect();
    let mut out = format!(
        "--- {path}\n+++ /dev/null\n@@ -{},{} +0,0 @@\n",
        usize::from(!lines.is_empty()),
        lines.len()
    );
    for line in lines {
        out.push_str(&format!("-{line}\n"));
    }
    out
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
    /// Calls to start soon, unless an ask for them comes first.
    later: Vec<(String, Instant)>,
}

/// How long a call waits in `Tools::later` for an ask.
pub(crate) const START_WAIT: Duration = Duration::from_millis(250);

/// The `ToolEnd` output of a call the run ended while it ran.
pub const STOPPED: &str = "Stopped";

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
        self.wait(id);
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

    /// Starts `id` after `START_WAIT`, unless `wait` takes it back first.
    pub(crate) fn start_later(&mut self, id: &str) {
        if self.known(id) && !self.later.iter().any(|(k, _)| k == id) {
            self.later.push((id.to_string(), Instant::now()));
        }
    }

    /// An ask came for `id`: it starts only once allowed.
    pub(crate) fn wait(&mut self, id: &str) {
        self.later.retain(|(k, _)| k != id);
    }

    /// Starts the calls in `later`: all of them, or only those that waited
    /// `START_WAIT`.
    pub(crate) fn start_due(&mut self, all: bool) -> Vec<LocalAgentEvent> {
        let due: Vec<String> = self
            .later
            .iter()
            .filter(|(_, at)| all || at.elapsed() >= START_WAIT)
            .map(|(k, _)| k.clone())
            .collect();
        self.later.retain(|(k, _)| !due.contains(k));
        due.iter().flat_map(|id| self.start(id)).collect()
    }

    /// Ends every call that started and has not ended: `ok` false, output
    /// `Stopped`. The run calls it before `done`.
    pub(crate) fn close_open(&mut self) -> Vec<LocalAgentEvent> {
        self.later.clear();
        let open: Vec<String> = self
            .calls
            .iter()
            .filter(|(_, c)| c.started)
            .map(|(k, _)| k.clone())
            .collect();
        open.iter()
            .flat_map(|id| self.end(id, false, STOPPED, None))
            .collect()
    }
}
