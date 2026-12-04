//! The help walk. It runs `nocal --help`, then the help of every command
//! it lists, all the way down, and checks:
//!
//! 1. Every generated command in `manifest/_surface.json` exists, with its
//!    arguments and flags (and `--no-<flag>` for a switch).
//! 2. Every command and flag in `help-tree.json` still exists. A binary may
//!    add commands and flags, never drop one. `RECORD=1` writes the file
//!    from the binary.
//!
//! 3. The help text of every command in `help-text.json` is the same,
//!    byte for byte. `RECORD=1` writes the file from the binary.
//!
//! A binary other than the TypeScript build skips the commands in
//! `pending.json` ("help"), and fails when one of them exists. It also
//! skips the help text of a command whose subcommand is pending, since
//! that command's list differs until the subcommand is ported.

use nocal_contract::{nocal_bin, pending, recording, repo_root};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::process::{Command, Stdio};

/// Commands not to walk into: Commander's own `help` command.
const SKIP: &[&str] = &["help"];

struct Help {
    text: String,
    commands: Vec<String>,
    flags: BTreeSet<String>,
    usage: String,
}

fn help(bin: &[String], words: &[String]) -> Help {
    let home = std::env::temp_dir().join(format!("nocal-contract-help-{}", std::process::id()));
    let output = Command::new(&bin[0])
        .args(&bin[1..])
        .args(words)
        .arg("--help")
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("NOCAL_CONFIG_DIR", home.join("config"))
        .env("NOCAL_NO_UPDATE_CHECK", "1")
        .env("NOCAL_API_URL", "http://127.0.0.1:9")
        .env("NOCAL_TOKEN", "test")
        .stdin(Stdio::null())
        .output()
        .expect("run help");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "nocal {} --help failed: {text}",
        words.join(" ")
    );
    let mut h = parse(&text);
    h.text = text;
    h
}

/// Read the command names and the command's own flags from help text.
fn parse(text: &str) -> Help {
    let mut commands = Vec::new();
    let mut flags = BTreeSet::new();
    let mut section = "";
    let mut usage = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Usage: ") {
            usage = rest.to_string();
        }
        if !line.starts_with(' ') && line.ends_with(':') {
            section = line.trim_end_matches(':');
            continue;
        }
        // Only the first line of an entry: two spaces, then the entry.
        let Some(entry) = line.strip_prefix("  ") else {
            continue;
        };
        if entry.starts_with(' ') || entry.is_empty() {
            continue;
        }
        let head = entry.split("  ").next().unwrap_or_default();
        match section {
            "Commands" => {
                let name = head.split([' ', '|']).next().unwrap_or_default();
                if !name.is_empty() {
                    commands.push(name.to_string());
                }
            }
            "Options" | "Arguments" if head.starts_with('-') => {
                for token in head.split([',', ' ']) {
                    if token.starts_with("--") {
                        flags.insert(token.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    Help {
        text: String::new(),
        commands,
        flags,
        usage,
    }
}

type Walk = (
    BTreeMap<String, BTreeSet<String>>,
    BTreeMap<String, String>,
    BTreeMap<String, String>,
);

/// Every command path (`""` for the root): its flags, usage and help text.
fn walk(bin: &[String]) -> Walk {
    let mut tree = BTreeMap::new();
    let mut usages = BTreeMap::new();
    let mut texts = BTreeMap::new();
    let mut level: Vec<Vec<String>> = vec![Vec::new()];
    // One level of the tree at a time, each command's help in its own thread.
    while !level.is_empty() {
        let helps: Vec<(Vec<String>, Help)> = std::thread::scope(|scope| {
            let handles: Vec<_> = level
                .iter()
                .map(|words| scope.spawn(move || (words.clone(), help(bin, words))))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("help thread"))
                .collect()
        });
        level = Vec::new();
        for (words, h) in helps {
            for name in &h.commands {
                if !SKIP.contains(&name.as_str()) {
                    let mut next = words.clone();
                    next.push(name.clone());
                    level.push(next);
                }
            }
            tree.insert(words.join(" "), h.flags);
            usages.insert(words.join(" "), h.usage);
            texts.insert(words.join(" "), h.text);
        }
    }
    (tree, usages, texts)
}

#[test]
fn help_walk() {
    let Some(bin) = nocal_bin() else {
        eprintln!("NOCAL_BIN is not set: skipping the help walk.");
        return;
    };
    let (tree, usages, texts) = walk(&bin);
    let mut problems = Vec::new();

    // 1. The surface lock.
    let surface: Value = serde_json::from_str(
        &std::fs::read_to_string(repo_root().join("manifest/_surface.json")).expect("surface"),
    )
    .expect("json");
    for (name, locked) in surface.as_object().expect("object") {
        if name.starts_with('$') || locked.get("removed").is_some() {
            continue;
        }
        let Some(flags) = tree.get(name) else {
            problems.push(format!("missing command: nocal {name}"));
            continue;
        };
        for (flag, lock) in locked["flags"].as_object().cloned().unwrap_or_default() {
            let mut want = vec![format!("--{flag}")];
            if lock["type"] == json!("switch") && flag != "yes" {
                want.push(format!("--no-{flag}"));
            }
            for w in want {
                if !flags.contains(&w) {
                    problems.push(format!("nocal {name}: missing flag {w}"));
                }
            }
        }
        let usage = usages.get(name).cloned().unwrap_or_default();
        for arg in locked["args"].as_array().cloned().unwrap_or_default() {
            let arg = arg.as_str().unwrap_or_default();
            if !usage.contains(&format!("<{arg}>")) {
                problems.push(format!(
                    "nocal {name}: usage does not name <{arg}>: {usage}"
                ));
            }
        }
    }

    // 2. The recorded tree.
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("help-tree.json");
    if recording() {
        let mut doc = Map::new();
        doc.insert(
            "$about".into(),
            json!("Every command and its own flags, from the help walk (tests/help.rs). RECORD=1 writes it."),
        );
        for (name, flags) in &tree {
            doc.insert(label(name), json!(flags));
        }
        let mut text = serde_json::to_string_pretty(&Value::Object(doc)).expect("json");
        text.push('\n');
        std::fs::write(&path, text).expect("write help-tree.json");
    } else {
        let recorded: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("help-tree.json"))
                .expect("json");
        for (name, flags) in recorded.as_object().expect("object") {
            if name.starts_with('$') {
                continue;
            }
            let key = name
                .strip_prefix("nocal")
                .unwrap_or(name)
                .trim_start()
                .to_string();
            let Some(have) = tree.get(&key) else {
                problems.push(format!("missing command: {name}"));
                continue;
            };
            for flag in flags.as_array().cloned().unwrap_or_default() {
                let flag = flag.as_str().unwrap_or_default();
                if !have.contains(flag) {
                    problems.push(format!("{name}: missing flag {flag}"));
                }
            }
        }
    }
    // 3. The recorded help text.
    let pending = pending(&bin);
    let text_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("help-text.json");
    if recording() {
        let mut doc = Map::new();
        doc.insert(
            "$about".into(),
            json!("The help text of every command, from the help walk (tests/help.rs). RECORD=1 writes it."),
        );
        for (name, text) in &texts {
            doc.insert(label(name), json!(text));
        }
        let mut out = serde_json::to_string_pretty(&Value::Object(doc)).expect("json");
        out.push('\n');
        std::fs::write(&text_path, out).expect("write help-text.json");
    } else {
        let recorded: Value =
            serde_json::from_str(&std::fs::read_to_string(&text_path).expect("help-text.json"))
                .expect("json");
        // A command whose own subcommand is pending lists it in its help.
        let parent_of_pending = |name: &str| {
            pending.help.iter().any(|p| {
                let parent = p.rsplit_once(' ').map_or("", |(head, _)| head);
                parent == name
            })
        };
        for (name, want) in recorded.as_object().expect("object") {
            if name.starts_with('$') {
                continue;
            }
            let key = name
                .strip_prefix("nocal")
                .unwrap_or(name)
                .trim_start()
                .to_string();
            if parent_of_pending(&key) {
                continue;
            }
            if let Some(have) = texts.get(&key)
                && Some(have.as_str()) != want.as_str()
            {
                problems.push(format!(
                    "{name}: help text differs.\n--- recorded\n{}\n--- got\n{have}",
                    want.as_str().unwrap_or_default()
                ));
            }
        }
    }

    // A problem names its command as "nocal <path>": skip the pending ones.
    let is_pending = |problem: &str| {
        pending.help.iter().any(|p| {
            let name = format!("nocal {p}");
            problem == format!("missing command: {name}")
                || problem.starts_with(&format!("{name}: "))
        })
    };
    problems.retain(|p| !is_pending(p));
    for p in &pending.help {
        if tree.contains_key(p) {
            problems.push(format!(
                "nocal {p} exists, but pending.json lists it. Remove it from \"help\"."
            ));
        }
    }
    assert!(problems.is_empty(), "\n{}\n", problems.join("\n"));
}

/// "nocal" for the root, else "nocal <path>".
fn label(name: &str) -> String {
    if name.is_empty() {
        "nocal".into()
    } else {
        format!("nocal {name}")
    }
}

#[test]
fn parse_commander_help() {
    let text = "Usage: nocal notes edit [options] <id>\n\nOptions:\n  --title <value>  Set the title. See\n                   --other here\n  -F, --field <key=value>  A field\n  -h, --help       Show help\n\nGlobal Options:\n  --json  JSON\n\nCommands:\n  list [options]  List\n  help [command]  Help\n";
    let h = parse(text);
    assert_eq!(h.commands, ["list", "help"]);
    assert_eq!(
        h.flags.iter().collect::<Vec<_>>(),
        ["--field", "--help", "--title"]
    );
    assert_eq!(h.usage, "nocal notes edit [options] <id>");
}
