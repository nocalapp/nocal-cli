//! `nocal completion bash|zsh|fish` (port of `src/commands/completion.ts`):
//! print a shell completion script.
//!
//! The script is built from the command tree at run time, so it covers the
//! curated and the generated commands, their flags, and the fixed values of
//! a flag or argument (choices, such as enums from the schema). It completes
//! no ids (no API calls while you type). The output must match the TS CLI
//! byte for byte.

use crate::args::{Action, Arg, Cmd, Opt, OptMap};
use crate::context::Ctx;
use crate::errors::Result;
use crate::output::write_stdout;

pub const SHELLS: [&str; 3] = ["bash", "zsh", "fish"];

const AFTER_HELP: &str = "
The script completes commands, subcommands, flags and fixed flag values. It
does not complete ids. It prints as plain text, even with --json.

Install:
  bash  Add to ~/.bashrc:  source <(nocal completion bash)
  zsh   Add to ~/.zshrc, after compinit:  source <(nocal completion zsh)
  fish  nocal completion fish > ~/.config/fish/completions/nocal.fish

Run it again after you update nocal, to pick up new commands.";

pub fn command() -> Cmd {
    Cmd::new(
        "completion",
        "Print a shell completion script for bash, zsh or fish",
    )
    .arg(Arg::new("<shell>", "The shell").choices(&SHELLS))
    .after(AFTER_HELP)
    .action(Action::Run(run))
}

fn run(_: &Ctx, args: &[Vec<String>], _: &OptMap) -> Result<()> {
    let shell = args.first().and_then(|a| a.first()).map(String::as_str);
    // A script, not JSON: it goes to a file or to `source`.
    write_stdout(completion_script(shell.unwrap_or("fish"), &crate::program()).as_bytes());
    Ok(())
}

/// Completion data for one flag.
#[derive(Debug, Clone)]
pub struct CompletionOption {
    /// Long and short names, such as `["--field", "-F"]`.
    pub names: Vec<String>,
    pub description: String,
    pub takes_value: bool,
    /// Fixed values, if any.
    pub choices: Vec<String>,
    /// The value is a local file path (`<file>` or `<path>`).
    pub file: bool,
}

/// Completion data for one command path.
#[derive(Debug, Clone)]
pub struct CompletionNode {
    /// The command words after `nocal`, joined by spaces. The root is "".
    pub path: String,
    pub subcommands: Vec<(String, String)>,
    /// Its own flags plus the global ones.
    pub options: Vec<CompletionOption>,
    /// Fixed values per positional argument, in order. Empty when free.
    pub args: Vec<Vec<String>>,
}

/// `^[A-Za-z0-9_.:@/+=,%-]+$`: a value the scripts can hold without quoting trouble.
fn safe_word(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.:@/+=,%-".contains(c))
}

fn safe_choices(choices: Option<&Vec<String>>) -> Vec<String> {
    choices
        .map(|c| c.iter().filter(|c| safe_word(c)).cloned().collect())
        .unwrap_or_default()
}

fn one_line(text: &str) -> String {
    let first = text.split('\n').next().unwrap_or("");
    let cleaned: String = first
        .chars()
        .filter(|&c| !(c <= '\u{1f}' || c == '\u{7f}'))
        .collect();
    let line = crate::js::trim(&cleaned);
    if crate::js::utf16_len(line) > 80 {
        format!("{}...", crate::js::utf16_prefix(line, 77))
    } else {
        line.to_string()
    }
}

/// `<(file|path)>` or `[(file|path)]` in the flags.
fn file_flag(flags: &str) -> bool {
    ["<file>", "<path>", "[file]", "[path]"]
        .iter()
        .any(|m| flags.contains(m))
}

fn to_option(option: &Opt) -> CompletionOption {
    let names = [option.long.clone(), option.short.clone()]
        .into_iter()
        .flatten()
        .collect();
    let choices = safe_choices(option.choices.as_ref());
    CompletionOption {
        names,
        description: one_line(&option.description),
        takes_value: option.value,
        choices,
        file: option.value && file_flag(&option.flags),
    }
}

fn help_option() -> CompletionOption {
    CompletionOption {
        names: vec!["--help".into(), "-h".into()],
        description: "Show help".into(),
        takes_value: false,
        choices: Vec::new(),
        file: false,
    }
}

fn visible_options(cmd: &Cmd) -> Vec<CompletionOption> {
    cmd.options
        .iter()
        .filter(|o| !o.hidden)
        .map(to_option)
        .collect()
}

/// Walk the program and list every command path with its completions.
pub fn completion_tree(program: &Cmd) -> Vec<CompletionNode> {
    let mut globals = visible_options(program);
    globals.push(help_option());
    let mut nodes = Vec::new();
    fn visit(
        cmd: &Cmd,
        words: &mut Vec<String>,
        globals: &[CompletionOption],
        nodes: &mut Vec<CompletionNode>,
    ) {
        let subs: Vec<&Cmd> = cmd.commands.iter().filter(|c| !c.hidden).collect();
        let root = words.is_empty();
        let mut options = if root {
            Vec::new()
        } else {
            visible_options(cmd)
        };
        options.extend(globals.iter().cloned());
        let mut subcommands: Vec<(String, String)> = subs
            .iter()
            .map(|c| {
                let text = if c.summary.is_empty() {
                    &c.description
                } else {
                    &c.summary
                };
                (c.name.clone(), one_line(text))
            })
            .collect();
        if root {
            subcommands.push(("help".into(), "Show help for a command".into()));
        }
        let args = if root {
            Vec::new()
        } else {
            cmd.args
                .iter()
                .map(|a| safe_choices(a.choices.as_ref()))
                .collect()
        };
        nodes.push(CompletionNode {
            path: words.join(" "),
            subcommands,
            options,
            args,
        });
        for sub in subs {
            words.push(sub.name.clone());
            visit(sub, words, globals, nodes);
            words.pop();
        }
    }
    visit(program, &mut Vec::new(), &globals, &mut nodes);
    // `nocal help <command>` completes the top-level commands.
    let top: Vec<String> = nodes[0]
        .subcommands
        .iter()
        .filter(|(name, _)| name != "help")
        .map(|(name, _)| name.clone())
        .collect();
    nodes.push(CompletionNode {
        path: "help".into(),
        subcommands: Vec::new(),
        options: globals,
        args: vec![top],
    });
    nodes
}

const FILE_MARK: &str = "__file__";

/// Fills `{KEY}` slots in one pass, so text put in never fills a slot.
fn fill(template: &str, slots: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() * 4);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let slot = after.find('}').and_then(|close| {
            let key = &after[..close];
            slots
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (close, *v))
        });
        match slot {
            Some((close, value)) => {
                out.push_str(value);
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Single-quote for sh, bash and zsh.
fn sq(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Single-quote for fish.
fn fq(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn value_flags(node: &CompletionNode) -> Vec<String> {
    node.options
        .iter()
        .filter(|o| o.takes_value)
        .flat_map(|o| o.names.iter().cloned())
        .collect()
}

/// `case` branches for a function of the command path.
fn case_branches(
    nodes: &[CompletionNode],
    body: impl Fn(&CompletionNode) -> Option<String>,
) -> String {
    nodes
        .iter()
        .filter_map(|node| body(node).map(|text| format!("    {}) {text} ;;", sq(&node.path))))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `case "$1|$2"` branches: values per (path, flag) and per (path, argument position).
fn value_branches(nodes: &[CompletionNode], quote: fn(&str) -> String) -> String {
    let mut lines = Vec::new();
    for node in nodes {
        for option in &node.options {
            if !option.takes_value || (!option.file && option.choices.is_empty()) {
                continue;
            }
            let words = if option.file {
                FILE_MARK.to_string()
            } else {
                option.choices.join(" ")
            };
            let patterns: Vec<String> = option
                .names
                .iter()
                .map(|n| quote(&format!("{}|{n}", node.path)))
                .collect();
            lines.push(format!(
                "    {}) echo {} ;;",
                patterns.join("|"),
                quote(&words)
            ));
        }
        for (i, choices) in node.args.iter().enumerate() {
            if !choices.is_empty() {
                lines.push(format!(
                    "    {}) echo {} ;;",
                    quote(&format!("{}|{i}", node.path)),
                    quote(&choices.join(" "))
                ));
            }
        }
    }
    lines.join("\n")
}

fn sub_names(node: &CompletionNode) -> Option<String> {
    if node.subcommands.is_empty() {
        return None;
    }
    let names: Vec<&str> = node.subcommands.iter().map(|(n, _)| n.as_str()).collect();
    Some(format!("echo {}", sq(&names.join(" "))))
}

fn all_flags(node: &CompletionNode) -> Vec<String> {
    node.options
        .iter()
        .flat_map(|o| o.names.iter().cloned())
        .collect()
}

pub fn bash_script(nodes: &[CompletionNode]) -> String {
    let subs = case_branches(nodes, sub_names);
    let flags = case_branches(nodes, |n| {
        Some(format!("echo {}", sq(&all_flags(n).join(" "))))
    });
    let value_flags_text = case_branches(nodes, |n| {
        Some(format!("echo {}", sq(&value_flags(n).join(" "))))
    });
    let values = value_branches(nodes, sq);
    fill(
        BASH_TEMPLATE,
        &[
            ("SUBS", &subs),
            ("FLAGS", &flags),
            ("VALUE_FLAGS", &value_flags_text),
            ("VALUES", &values),
            ("FILE_MARK", FILE_MARK),
        ],
    )
}

const BASH_TEMPLATE: &str = r#"# bash completion for nocal. Made by `nocal completion bash`.
# Load it in ~/.bashrc:  source <(nocal completion bash)

_nocal_subs() {
  case "$1" in
{SUBS}
  esac
}

_nocal_flags() {
  case "$1" in
{FLAGS}
  esac
}

_nocal_value_flags() {
  case "$1" in
{VALUE_FLAGS}
  esac
}

# Fixed values: "<path>|<flag>" for a flag, "<path>|<n>" for argument n.
_nocal_values() {
  case "$1|$2" in
{VALUES}
  esac
}

_nocal_has() {
  case " $1 " in *" $2 "*) return 0 ;; esac
  return 1
}

_nocal() {
  local cur cmd="" w i skip=0 npos=0 values
  COMPREPLY=()
  cur="${COMP_WORDS[COMP_CWORD]}"
  for ((i = 1; i < COMP_CWORD; i++)); do
    w="${COMP_WORDS[i]}"
    if [[ $skip == 1 ]]; then skip=0; continue; fi
    if [[ $w == -* ]]; then
      if [[ $w != *=* ]] && _nocal_has "$(_nocal_value_flags "$cmd")" "$w"; then skip=1; fi
      continue
    fi
    if _nocal_has "$(_nocal_subs "$cmd")" "$w"; then
      cmd="${cmd:+$cmd }$w"
      npos=0
    else
      npos=$((npos + 1))
    fi
  done
  if [[ $skip == 1 ]]; then
    values="$(_nocal_values "$cmd" "${COMP_WORDS[COMP_CWORD-1]}")"
  elif [[ $cur == -* ]]; then
    values="$(_nocal_flags "$cmd")"
  else
    values="$(_nocal_subs "$cmd")"
    [[ -z $values ]] && values="$(_nocal_values "$cmd" "$npos")"
  fi
  if [[ $values == {FILE_MARK} ]]; then
    type compopt >/dev/null 2>&1 && compopt -o filenames
    COMPREPLY=($(compgen -f -- "$cur"))
  else
    COMPREPLY=($(compgen -W "$values" -- "$cur"))
  fi
  return 0
}

complete -F _nocal nocal
"#;

fn described(items: &[(String, String)]) -> String {
    let words: Vec<String> = items
        .iter()
        .map(|(name, description)| sq(&format!("{}:{description}", name.replace(':', "\\:"))))
        .collect();
    format!("print -rl -- {}", words.join(" "))
}

pub fn zsh_script(nodes: &[CompletionNode]) -> String {
    let subs = case_branches(nodes, |n| {
        (!n.subcommands.is_empty()).then(|| described(&n.subcommands))
    });
    let names = case_branches(nodes, sub_names);
    let flags = case_branches(nodes, |n| {
        let items: Vec<(String, String)> = n
            .options
            .iter()
            .flat_map(|o| {
                o.names
                    .iter()
                    .map(|name| (name.clone(), o.description.clone()))
            })
            .collect();
        Some(described(&items))
    });
    let value_flags_text = case_branches(nodes, |n| {
        Some(format!("echo {}", sq(&value_flags(n).join(" "))))
    });
    let values = value_branches(nodes, sq);
    fill(
        ZSH_TEMPLATE,
        &[
            ("SUBS", &subs),
            ("SUB_NAMES", &names),
            ("FLAGS", &flags),
            ("VALUE_FLAGS", &value_flags_text),
            ("VALUES", &values),
            ("FILE_MARK", FILE_MARK),
        ],
    )
}

const ZSH_TEMPLATE: &str = r#"#compdef nocal
# zsh completion for nocal. Made by `nocal completion zsh`.
# Load it in ~/.zshrc after compinit:  source <(nocal completion zsh)
# Or save it as _nocal in a directory on $fpath.

_nocal_subs() {
  case "$1" in
{SUBS}
  esac
}

_nocal_sub_names() {
  case "$1" in
{SUB_NAMES}
  esac
}

_nocal_flags() {
  case "$1" in
{FLAGS}
  esac
}

_nocal_value_flags() {
  case "$1" in
{VALUE_FLAGS}
  esac
}

# Fixed values: "<path>|<flag>" for a flag, "<path>|<n>" for argument n.
_nocal_values() {
  case "$1|$2" in
{VALUES}
  esac
}

_nocal_has() {
  [[ " $1 " == *" $2 "* ]]
}

_nocal() {
  local cmd="" w values i skip=0 npos=0
  local -a items
  for ((i = 2; i < CURRENT; i++)); do
    w=${words[i]}
    if (( skip )); then skip=0; continue; fi
    if [[ $w == -* ]]; then
      if [[ $w != *=* ]] && _nocal_has "$(_nocal_value_flags "$cmd")" "$w"; then skip=1; fi
      continue
    fi
    if _nocal_has "$(_nocal_sub_names "$cmd")" "$w"; then
      cmd="${cmd:+$cmd }$w"
      npos=0
    else
      npos=$((npos + 1))
    fi
  done
  if (( skip )); then
    values="$(_nocal_values "$cmd" "${words[CURRENT-1]}")"
    if [[ $values == {FILE_MARK} ]]; then
      _files
    else
      items=(${=values})
      compadd -a items
    fi
    return
  fi
  if [[ ${words[CURRENT]} == -* ]]; then
    items=(${(f)"$(_nocal_flags "$cmd")"})
    _describe -t options 'option' items
    return
  fi
  items=(${(f)"$(_nocal_subs "$cmd")"})
  if (( ${#items} )); then
    _describe -t commands 'command' items
  else
    items=(${=$(_nocal_values "$cmd" "$npos")})
    compadd -a items
  fi
}

if [[ "${funcstack[1]}" == "_nocal" ]]; then
  _nocal "$@"
else
  compdef _nocal nocal
fi
"#;

fn fish_option_line(option: &CompletionOption, condition: Option<&str>, lines: &mut Vec<String>) {
    let mut parts = vec!["complete -c nocal".to_string()];
    if let Some(condition) = condition {
        parts.push(format!("-n {}", fq(condition)));
    }
    for name in &option.names {
        parts.push(match name.strip_prefix("--") {
            Some(long) => format!("-l {long}"),
            None => format!("-s {}", &name[1..]),
        });
    }
    if option.file {
        parts.push("-r -F".into());
    } else if !option.choices.is_empty() {
        parts.push(format!("-x -a {}", fq(&option.choices.join(" "))));
    } else if option.takes_value {
        parts.push("-x".into());
    }
    if !option.description.is_empty() {
        parts.push(format!("-d {}", fq(&option.description)));
    }
    lines.push(parts.join(" "));
}

fn fish_case(
    nodes: &[CompletionNode],
    words_of: impl Fn(&CompletionNode) -> Vec<String>,
) -> String {
    nodes
        .iter()
        .filter_map(|n| {
            let words = words_of(n);
            (!words.is_empty()).then(|| {
                let quoted: Vec<String> = words.iter().map(|w| fq(w)).collect();
                format!(
                    "        case {}\n            printf '%s\\n' {}",
                    fq(&n.path),
                    quoted.join(" ")
                )
            })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn fish_script(nodes: &[CompletionNode]) -> String {
    let root = &nodes[0];
    let global_names: Vec<&String> = root.options.iter().flat_map(|o| o.names.iter()).collect();
    let mut lines = Vec::new();
    for option in &root.options {
        fish_option_line(option, None, &mut lines);
    }
    for node in nodes {
        let condition = format!("__nocal_is {}", fq(&node.path));
        for (name, description) in &node.subcommands {
            let d = if description.is_empty() {
                String::new()
            } else {
                format!(" -d {}", fq(description))
            };
            lines.push(format!(
                "complete -c nocal -n {} -a {}{d}",
                fq(&condition),
                fq(name)
            ));
        }
        for option in &node.options {
            if !option.names.iter().any(|n| global_names.contains(&n)) {
                fish_option_line(option, Some(&condition), &mut lines);
            }
        }
        for (i, choices) in node.args.iter().enumerate() {
            if !choices.is_empty() {
                lines.push(format!(
                    "complete -c nocal -n {} -a {}",
                    fq(&format!("{condition}; and __nocal_npos_is {i}")),
                    fq(&choices.join(" "))
                ));
            }
        }
    }
    let subs = fish_case(nodes, |n| {
        n.subcommands.iter().map(|(s, _)| s.clone()).collect()
    });
    let value_flags_text = fish_case(nodes, value_flags);
    fill(
        FISH_TEMPLATE,
        &[
            ("SUBS", &subs),
            ("VALUE_FLAGS", &value_flags_text),
            ("LINES", &lines.join("\n")),
        ],
    )
}

const FISH_TEMPLATE: &str = r#"# fish completion for nocal. Made by `nocal completion fish`.
# Save it:  nocal completion fish > ~/.config/fish/completions/nocal.fish

function __nocal_subs
    switch "$argv[1]"
{SUBS}
    end
end

function __nocal_value_flags
    switch "$argv[1]"
{VALUE_FLAGS}
    end
end

# Prints the command path, then the number of arguments after it.
function __nocal_state
    set -l tokens (commandline -opc)
    set -e tokens[1]
    set -l cmd ''
    set -l skip 0
    set -l npos 0
    for w in $tokens
        if test $skip = 1
            set skip 0
            continue
        end
        if string match -q -- '-*' $w
            if not string match -q -- '*=*' $w; and contains -- $w (__nocal_value_flags "$cmd")
                set skip 1
            end
            continue
        end
        if contains -- $w (__nocal_subs "$cmd")
            set cmd (string trim -- "$cmd $w")
            set npos 0
        else
            set npos (math $npos + 1)
        end
    end
    printf '%s\n' "$cmd" $npos
end

function __nocal_is
    set -l state (__nocal_state)
    test "$state[1]" = "$argv[1]"
end

function __nocal_npos_is
    set -l state (__nocal_state)
    test "$state[2]" = "$argv[1]"
end

complete -c nocal -f
{LINES}
"#;

/// The script for one shell.
pub fn completion_script(shell: &str, program: &Cmd) -> String {
    let nodes = completion_tree(program);
    match shell {
        "bash" => bash_script(&nodes),
        "zsh" => zsh_script(&nodes),
        _ => fish_script(&nodes),
    }
}
