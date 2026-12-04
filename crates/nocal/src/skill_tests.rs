//! Keeps `skills/nocal` honest: the frontmatter follows the Agent Skills
//! format, and every `nocal ...` command and flag in the skill files exists
//! in the real command tree (`crate::program()`).

use crate::args::Cmd;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

fn skill_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills/nocal")
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The simple `key: value` frontmatter of a skill. Errors on YAML it does
/// not handle.
fn frontmatter(text: &str) -> Result<BTreeMap<String, String>, String> {
    let text = text.replace("\r\n", "\n");
    let rest = text.strip_prefix("---\n").ok_or("no frontmatter")?;
    let end = rest.find("\n---\n").ok_or("no frontmatter")?;
    let mut fields = BTreeMap::new();
    for line in rest[..end].split('\n') {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key_ok = key.starts_with(|c: char| c.is_ascii_lowercase())
            && key.chars().all(|c| is_word(c) || c == '-');
        if !key_ok {
            continue;
        }
        let mut value = value.trim().to_string();
        if value.starts_with(['>', '|']) {
            return Err(format!(
                "{key}: block scalars are not supported; use one line"
            ));
        }
        for q in ['"', '\''] {
            if value.len() >= 2 && value.starts_with(q) && value.ends_with(q) {
                value = value[1..value.len() - 1].to_string();
                break;
            }
        }
        fields.insert(key.to_string(), value);
    }
    Ok(fields)
}

/// The code in a Markdown file: fenced blocks (``` or ~~~) and inline
/// code spans outside them.
struct Code {
    blocks: Vec<String>,
    spans: Vec<String>,
}

fn code_of(text: &str) -> Code {
    let text = text.replace("\r\n", "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    let mut blocks = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let fence = ["```", "~~~"].into_iter().find(|f| line.starts_with(f));
        let close = fence.and_then(|f| {
            (i + 1..lines.len()).find(|&j| {
                lines[j]
                    .strip_prefix(f)
                    .is_some_and(|r| r.chars().all(|c| c == ' ' || c == '\t'))
            })
        });
        match close {
            Some(j) => {
                let mut block = String::new();
                for l in &lines[i + 1..j] {
                    block.push_str(l);
                    block.push('\n');
                }
                blocks.push(block);
                prose.push("");
                i = j + 1;
            }
            None => {
                prose.push(line);
                i += 1;
            }
        }
    }
    let prose: Vec<char> = prose.join("\n").chars().collect();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < prose.len() {
        if prose[i] == '`' {
            let end = (i + 1..prose.len())
                .find(|&j| prose[j] == '`' || prose[j] == '\n')
                .filter(|&j| prose[j] == '`' && j > i + 1);
            if let Some(j) = end {
                spans.push(prose[i + 1..j].iter().collect());
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    Code { blocks, spans }
}

/// Drop a shell `#` comment: a `#` at the start or after a space, outside quotes.
fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut prev: Option<char> = None;
    for (i, ch) in line.char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '#' && prev.is_none_or(char::is_whitespace) => return &line[..i],
            None => {}
        }
        prev = Some(ch);
    }
    line
}

/// Each `nocal ...` call, up to the end of the line, a pipe, `;`, `&&`,
/// `||` or `)`.
fn invocations(code: &Code) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for block in &code.blocks {
        let joined = block.replace("\\\n", " ");
        lines.extend(joined.split('\n').map(|l| strip_comment(l).to_string()));
    }
    lines.extend(code.spans.iter().cloned());
    let mut calls = Vec::new();
    for line in &lines {
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i + 5 <= chars.len() {
            let starts = chars[i..i + 5].iter().collect::<String>() == "nocal";
            let free = i == 0 || {
                let p = chars[i - 1];
                !(is_word(p) || p == '.' || p == '/' || p == '-')
            };
            let mut j = i + 5;
            while j < chars.len() && (chars[j] == ' ' || chars[j] == '\t') {
                j += 1;
            }
            if !(starts && free && j > i + 5) {
                i += 1;
                continue;
            }
            let mut k = j;
            while k < chars.len() && !matches!(chars[k], '\n' | '|' | ';' | '&' | ')') {
                k += 1;
            }
            let call: String = chars[j..k].iter().collect();
            calls.push(call.split_whitespace().collect::<Vec<_>>().join(" "));
            i = k.max(i + 1);
        }
    }
    calls
}

/// The flags in `text`: `--?[a-zA-Z][\w-]*`, not right after a word
/// character or `-`.
fn flags_in(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let free = i == 0 || !(is_word(chars[i - 1]) || chars[i - 1] == '-');
        if chars[i] == '-' && free {
            let mut j = i + 1;
            if chars.get(j) == Some(&'-') && chars.get(j + 1).is_some_and(char::is_ascii_alphabetic)
            {
                j += 1;
            }
            if chars.get(j).is_some_and(char::is_ascii_alphabetic) {
                let mut k = j + 1;
                while k < chars.len() && (is_word(chars[k]) || chars[k] == '-') {
                    k += 1;
                }
                out.push(chars[i..k].iter().collect());
                i = k;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn flags_of(cmd: &Cmd) -> BTreeSet<String> {
    let mut flags: BTreeSet<String> = ["--help", "-h"].map(String::from).into();
    for o in &cmd.options {
        flags.extend(o.long.iter().cloned());
        flags.extend(o.short.iter().cloned());
    }
    flags
}

fn all_flags(cmd: &Cmd, flags: &mut BTreeSet<String>) {
    flags.extend(flags_of(cmd));
    for sub in &cmd.commands {
        all_flags(sub, flags);
    }
}

fn find<'a>(cmd: &'a Cmd, name: &str) -> Option<&'a Cmd> {
    cmd.commands.iter().find(|c| c.name == name)
}

/// Every `nocal` command, subcommand or flag in the Markdown that the CLI
/// does not have.
fn problems_in(markdown: &str) -> Vec<String> {
    let program = crate::program();
    let global = flags_of(&program);
    let mut any_flag = BTreeSet::new();
    all_flags(&program, &mut any_flag);
    // Global flags that take a value, such as `--api-url <url>`.
    let global_value: BTreeSet<String> = program
        .options
        .iter()
        .filter(|o| o.value)
        .flat_map(|o| o.long.iter().chain(o.short.iter()).cloned())
        .collect();

    let mut problems = Vec::new();
    let code = code_of(markdown);
    for call in invocations(&code) {
        let words: Vec<&str> = call.split_whitespace().collect();
        // Skip global flags (and their values) before the command name.
        let mut i = 0;
        while i < words.len() && words[i].starts_with('-') {
            let flag = words[i].split('=').next().unwrap_or_default();
            if !global.contains(flag) {
                problems.push(format!("unknown global flag {flag} in: nocal {call}"));
            }
            i += if global_value.contains(flag) && !words[i].contains('=') {
                2
            } else {
                1
            };
        }
        let Some(&name) = words.get(i) else {
            continue;
        };
        // `nocal <command> --help`, or `nocal help ...`.
        if name == "help" || !name.starts_with(|c: char| c.is_ascii_lowercase()) {
            continue;
        }
        let Some(top) = find(&program, name) else {
            problems.push(format!("unknown command: nocal {name}"));
            continue;
        };
        let mut command = top;
        // Walk down command groups, such as `notes trash empty`.
        let mut depth = i + 1;
        let mut unknown = false;
        while !command.commands.is_empty() {
            match words.get(depth).and_then(|w| find(command, w)) {
                Some(sub) => {
                    command = sub;
                    depth += 1;
                }
                None => {
                    let end = (depth + 1).min(words.len());
                    problems.push(format!(
                        "unknown subcommand: nocal {}",
                        words[i..end].join(" ")
                    ));
                    unknown = true;
                    break;
                }
            }
        }
        if unknown {
            continue;
        }
        let mut allowed = global.clone();
        allowed.extend(flags_of(command));
        for flag in flags_in(&words[i..].join(" ")) {
            if !allowed.contains(&flag) {
                problems.push(format!("unknown flag {flag} in: nocal {call}"));
            }
        }
    }

    // A bare flag in prose, such as `--include-cancelled` or `--limit 5`.
    for span in &code.spans {
        if let Some(flag) = flags_in(span)
            .into_iter()
            .next()
            .filter(|f| span.starts_with(f.as_str()))
            && !any_flag.contains(&flag)
        {
            problems.push(format!("unknown flag {flag} in: {span}"));
        }
    }
    problems
}

fn skill_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(skill_dir())
        .expect("skills/nocal")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    files.sort();
    files
}

#[test]
fn skill_md_has_agent_skills_frontmatter() {
    let text = std::fs::read_to_string(skill_dir().join("SKILL.md")).unwrap();
    let meta = frontmatter(&text).unwrap();
    let name = &meta["name"];
    assert_eq!(name, "nocal");
    assert!(
        !name.is_empty()
            && name.split('-').all(|p| !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
    );
    assert!(name.len() <= 64);
    let description = &meta["description"];
    assert!(!description.is_empty());
    assert!(description.chars().count() <= 1024);
}

#[test]
fn skill_files_name_only_real_commands_and_flags() {
    let files = skill_files();
    assert!(files.len() >= 3, "{files:?}");
    for file in files {
        let markdown = std::fs::read_to_string(&file).unwrap();
        assert!(
            !invocations(&code_of(&markdown)).is_empty(),
            "{}: no nocal calls",
            file.display()
        );
        assert_eq!(
            problems_in(&markdown),
            Vec::<String>::new(),
            "{}",
            file.display()
        );
    }
}

#[test]
fn checks_catch_a_made_up_command_subcommand_or_flag() {
    let markdown = [
        "Run `nocal notes archive <id>` and `nocal reminders list`.",
        "```sh",
        "nocal notes list --bogus --json | jq .",
        "nocal events list --from 2026-10-09 --to 2026-10-09 --limit 5  # --not-a-flag in a comment",
        "```",
    ]
    .join("\n");
    assert_eq!(
        problems_in(&markdown),
        [
            "unknown flag --bogus in: nocal notes list --bogus --json",
            "unknown subcommand: nocal notes archive",
            "unknown command: nocal reminders",
        ]
    );
}

#[test]
fn checks_catch_a_renamed_flag_named_alone_in_prose() {
    assert!(problems_in("Pass `--include-cancelled` to see cancelled events.").is_empty());
    assert_eq!(
        problems_in("Pass `--include-canceled` to see cancelled events."),
        ["unknown flag --include-canceled in: --include-canceled"]
    );
}

#[test]
fn checks_look_past_global_flags_to_the_command() {
    assert_eq!(
        problems_in("`nocal --json notes bogus`"),
        ["unknown subcommand: nocal notes bogus"]
    );
    assert!(
        problems_in("`nocal --api-url http://localhost:8000 --json notes list --limit 5`")
            .is_empty()
    );
    assert!(problems_in("`nocal --api-url=http://localhost:8000 notes list`").is_empty());
    assert_eq!(
        problems_in("`nocal --bogus notes list`"),
        ["unknown global flag --bogus in: nocal --bogus notes list"]
    );
}

#[test]
fn checks_split_calls_join_continuations_and_read_tilde_fences() {
    let markdown = [
        "~~~sh",
        "nocal whoami --json && nocal notes nope; nocal events list \\",
        "  --from 2026-10-09 --to 2026-10-09 --nope || nocal help notes",
        "~~~",
    ]
    .join("\n");
    assert_eq!(
        problems_in(&markdown),
        [
            "unknown subcommand: nocal notes nope",
            "unknown flag --nope in: nocal events list --from 2026-10-09 --to 2026-10-09 --nope",
        ]
    );
}

#[test]
fn frontmatter_parses_quotes_and_crlf_and_rejects_block_scalars() {
    let meta =
        frontmatter("---\r\nname: \"nocal\"\r\ndescription: 'Use it.'\r\n---\r\nBody").unwrap();
    assert_eq!(meta["name"], "nocal");
    assert_eq!(meta["description"], "Use it.");
    assert_eq!(meta.len(), 2);
    let err = frontmatter("---\nname: nocal\ndescription: >\n  Folded.\n---\n").unwrap_err();
    assert!(err.contains("block scalars"), "{err}");
}
