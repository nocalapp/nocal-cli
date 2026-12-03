//! `GENERATE_SWEEP=1` writes two case files from the manifest:
//!
//! - `cases/generated-sweep.json`: calls to each generated command in
//!   `manifest/_surface.json`, with every flag, with only the required
//!   ones, with nulls and `--no-` switches, with `--input`, and without
//!   `--yes` for a destructive one.
//! - `cases/blocked-stubs.json`: each reserved (blocked) command name, which
//!   must fail with `not_available_yet` and send nothing.
//!
//! The method, path, enum values and response kind come from
//! `src/generated/commands.ts`, the specs the TypeScript build runs. The
//! cases carry no `expect`: record them after with `RECORD=1`. Cases that
//! are already recorded keep their `expect` when their input is unchanged.

use nocal_contract::{cases_dir, repo_root};
use serde_json::{Map, Value, json};
use std::fs;

#[test]
fn generate_sweep() {
    if std::env::var("GENERATE_SWEEP").map_or(true, |v| v != "1") {
        return;
    }
    let root = repo_root();
    let surface: Value = serde_json::from_str(
        &fs::read_to_string(root.join("manifest/_surface.json")).expect("surface"),
    )
    .expect("json");
    let source = fs::read_to_string(root.join("src/generated/commands.ts")).expect("commands.ts");
    let specs = ts_array(&source, "COMMAND_SPECS");
    let blocked = ts_array(&source, "BLOCKED_COMMANDS");
    let removed = ts_array(&source, "REMOVED_COMMANDS");

    let mut sweep = Vec::new();
    for (name, locked) in surface.as_object().expect("surface object") {
        if name.starts_with('$') {
            continue;
        }
        if locked.get("removed").is_some() {
            continue;
        }
        let spec = specs
            .iter()
            .find(|s| words(&s["command"]) == *name)
            .unwrap_or_else(|| panic!("{name} is in _surface.json but not in COMMAND_SPECS"));
        sweep.extend(command_cases(name, locked, spec));
    }
    write_cases("generated-sweep.json", sweep);

    let mut stubs = Vec::new();
    for stub in &blocked {
        let name = words(&stub["command"]);
        let mut argv: Vec<Value> = name.split(' ').map(|w| json!(w)).collect();
        argv.extend([json!("some-id"), json!("--any-flag"), json!("x")]);
        stubs.push(
            json!({ "name": format!("{name} is blocked"), "argv": argv, "routes": [{"json": {}}] }),
        );
    }
    for stub in &removed {
        let name = words(&stub["command"]);
        let argv: Vec<Value> = name.split(' ').map(|w| json!(w)).collect();
        stubs.push(
            json!({ "name": format!("{name} is removed"), "argv": argv, "routes": [{"json": {}}] }),
        );
    }
    write_cases("blocked-stubs.json", stubs);
}

/// The JSON array literal of `export const <name> ... = [ ... ];`.
fn ts_array(source: &str, name: &str) -> Vec<Value> {
    let start = source
        .find(&format!("export const {name}"))
        .unwrap_or_else(|| panic!("{name} not found"));
    let rest = &source[start..];
    let open = rest.find("= [").expect("array start") + 2;
    let close = rest.find("];").expect("array end") + 1;
    serde_json::from_str::<Value>(&rest[open..close])
        .unwrap_or_else(|e| panic!("{name} is not JSON: {e}"))
        .as_array()
        .expect("array")
        .clone()
}

fn words(command: &Value) -> String {
    command
        .as_array()
        .expect("command words")
        .iter()
        .map(|w| w.as_str().expect("word"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The spec's field for a flag, from its query or body fields.
fn field<'a>(spec: &'a Value, flag: &str) -> Option<&'a Value> {
    let query = spec["query"].as_array().into_iter().flatten();
    let body = spec["body"]["fields"].as_array().into_iter().flatten();
    query.chain(body).find(|f| f["flag"].as_str() == Some(flag))
}

/// The fake API's answer for a response kind.
fn answer(spec: &Value) -> Value {
    let item = json!({"id": "item-1", "name": "First item"});
    match spec["response"]["kind"].as_str().expect("kind") {
        "page" => json!({"json": {"results": [item], "next": null, "count": 1}}),
        "before" => {
            let key = spec["response"]["itemsKey"].as_str().expect("itemsKey");
            json!({"json": { key: [item], "has_more": false }})
        }
        "array" => json!({"json": [item]}),
        "empty" => json!({"status": 204}),
        "binary" => json!({"text": "PK fake zip bytes", "content_type": "application/zip"}),
        _ => json!({"json": {"id": "item-1", "name": "First item", "nested": {"a": [1, 2]}}}),
    }
}

/// Which flags a case sets.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Every flag with a value (switches on).
    All,
    /// Only the required flags.
    Required,
    /// Required flags, nullable flags as `null`, switches as `--no-`.
    NullsAndOff,
    /// Required flags plus `--input -` with a JSON body on stdin.
    Input,
}

fn command_cases(name: &str, locked: &Value, spec: &Value) -> Vec<Value> {
    let flags = locked["flags"].as_object().cloned().unwrap_or_default();
    let destructive = flags.contains_key("yes");
    let has_input = flags.contains_key("input");
    let has_nullable_or_switch = flags
        .iter()
        .any(|(f, t)| t["nullable"] == json!(true) || (t["type"] == json!("switch") && f != "yes"));
    let has_optional = flags
        .iter()
        .any(|(f, t)| t["required"] != json!(true) && f != "yes" && f != "output");

    let mut out = vec![build(name, locked, spec, Mode::All, true)];
    if has_optional {
        out.push(build(name, locked, spec, Mode::Required, true));
    }
    if has_nullable_or_switch {
        out.push(build(name, locked, spec, Mode::NullsAndOff, true));
    }
    if has_input {
        out.push(build(name, locked, spec, Mode::Input, true));
    }
    if destructive {
        out.push(build(name, locked, spec, Mode::Required, false));
    }
    out
}

fn build(name: &str, locked: &Value, spec: &Value, mode: Mode, yes: bool) -> Value {
    let mut argv: Vec<Value> = name.split(' ').map(|w| json!(w)).collect();
    for arg in locked["args"].as_array().expect("args") {
        argv.push(json!(format!("{}-1", arg.as_str().expect("arg"))));
    }
    let mut files = Map::new();
    let mut stdin = None;
    let flags = locked["flags"].as_object().cloned().unwrap_or_default();
    for (flag, lock) in &flags {
        let kind = lock["type"].as_str().expect("flag type");
        let required = lock["required"] == json!(true);
        let nullable = lock["nullable"] == json!(true);
        match flag.as_str() {
            "yes" => {
                if yes {
                    argv.push(json!("--yes"));
                }
                continue;
            }
            "cursor" => continue,
            "input" => {
                if mode == Mode::Input {
                    argv.extend([json!("--input"), json!("-")]);
                    stdin = Some(r#"{"from_input": "yes", "count": 2}"#.to_string());
                }
                continue;
            }
            "output" => {
                argv.extend([json!("--output"), json!("out.bin")]);
                continue;
            }
            "field" | "raw-field" => {
                if mode == Mode::All {
                    let value = if flag == "field" {
                        "typed_extra=5"
                    } else {
                        "raw_extra=5"
                    };
                    argv.extend([json!(format!("--{flag}")), json!(value)]);
                }
                continue;
            }
            _ => {}
        }
        let set = match mode {
            Mode::All => true,
            Mode::Required | Mode::Input => required,
            Mode::NullsAndOff => required || nullable || kind == "switch",
        };
        if !set {
            continue;
        }
        if mode == Mode::NullsAndOff && !required {
            if kind == "switch" {
                argv.push(json!(format!("--no-{flag}")));
                continue;
            }
            if nullable {
                argv.extend([json!(format!("--{flag}")), json!("null")]);
                continue;
            }
        }
        let enum_value = field(spec, flag)
            .and_then(|f| f["enum"].as_array())
            .and_then(|e| e.last())
            .cloned();
        match kind {
            "switch" => argv.push(json!(format!("--{flag}"))),
            "boolean" => argv.extend([json!(format!("--{flag}")), json!("true")]),
            "integer" => argv.extend([
                json!(format!("--{flag}")),
                json!(if flag == "limit" { "2" } else { "3" }),
            ]),
            "file" => {
                files.insert("upload.md".into(), json!("# Uploaded\n\nBody text.\n"));
                argv.extend([json!(format!("--{flag}")), json!("upload.md")]);
            }
            "list<string>" => {
                argv.extend([json!(format!("--{flag}")), json!(format!("{flag}-a"))]);
                argv.extend([json!(format!("--{flag}")), json!(format!("{flag}-b"))]);
            }
            _ => {
                let value = enum_value.unwrap_or_else(|| json!(format!("{flag}-value")));
                argv.extend([json!(format!("--{flag}")), value]);
            }
        }
    }
    let label = match (mode, yes) {
        (_, false) => "without --yes",
        (Mode::All, _) => "every flag",
        (Mode::Required, _) => "required flags only",
        (Mode::NullsAndOff, _) => "nulls and switches off",
        (Mode::Input, _) => "body from --input",
    };
    let mut case = Map::new();
    case.insert("name".into(), json!(format!("{name}: {label}")));
    case.insert("argv".into(), Value::Array(argv));
    if let Some(text) = stdin {
        case.insert("stdin".into(), json!(text));
    }
    if !files.is_empty() {
        case.insert("files".into(), Value::Object(files));
    }
    case.insert("routes".into(), json!([answer(spec)]));
    Value::Object(case)
}

/// Write cases, keeping the `expect` of a case whose input did not change.
fn write_cases(file: &str, cases: Vec<Value>) {
    let path = cases_dir().join(file);
    let old: Vec<Value> = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|d| d["cases"].as_array().cloned())
        .unwrap_or_default();
    let cases: Vec<Value> = cases
        .into_iter()
        .map(|mut case| {
            let same = old.iter().find(|o| {
                let mut o = (*o).clone();
                let expect = o.as_object_mut().and_then(|m| m.remove("expect"));
                expect.is_some() && o == case
            });
            if let Some(expect) = same.and_then(|o| o.get("expect")) {
                case["expect"] = expect.clone();
            }
            case
        })
        .collect();
    let mut text = serde_json::to_string_pretty(&json!({ "cases": cases })).expect("json");
    text.push('\n');
    fs::write(&path, text).expect("write cases");
}
