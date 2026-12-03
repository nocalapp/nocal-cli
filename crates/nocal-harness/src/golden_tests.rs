//! Checks this crate against `fixtures/harness-golden.json`. The TypeScript
//! CLI's `test/harness-golden.test.ts` writes that file from `src/agent` and
//! checks it too, so the two can't drift silently. Its `models` are the model
//! picker's list: the desktop app's agentEngine.spec checks `HARNESS_MODELS`
//! against them.
//!
//! To change a flag, an env var, a parser or a model: change the TypeScript
//! CLI first, write the file again
//! (`UPDATE_GOLDEN=1 npx vitest run test/harness-golden.test.ts`), then make
//! these tests pass.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use super::program::{self, Located};
use super::*;

const GOLDEN: &str = include_str!("../fixtures/harness-golden.json");

fn golden() -> Value {
    serde_json::from_str(GOLDEN).expect("harness-golden.json is JSON")
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect()
}

fn harness(id: &str) -> Harness {
    serde_json::from_value(json!(id)).unwrap()
}

fn request(g: &Value, id: &str, model: Option<&str>) -> StartRequest {
    let mut req = g["request"].clone();
    req["harness"] = json!(id);
    req["model"] = json!(model);
    serde_json::from_value(req).unwrap()
}

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "nocal-golden-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn files_in(dir: &Path, root: &Path, out: &mut serde_json::Map<String, Value>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            files_in(&path, root, out);
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(&path).unwrap();
        let value = if rel.ends_with(".json") {
            serde_json::from_str(&text).unwrap()
        } else {
            Value::String(text)
        };
        out.insert(rel, value);
    }
}

#[test]
fn harness_order_names_and_programs_match() {
    let g = golden();
    let order: Vec<Harness> = strings(&g["order"]).iter().map(|id| harness(id)).collect();
    assert_eq!(
        order,
        Harness::ALL.to_vec(),
        "Auto tries the CLIs in this order"
    );
    for h in Harness::ALL {
        let id = serde_json::to_value(h).unwrap();
        let spec = &g["harnesses"][id.as_str().unwrap()];
        assert_eq!(spec["program"], h.program(), "{id} program");
        assert_eq!(spec["name"], h.name(), "{id} name");
        assert_eq!(spec["installFix"], h.install_fix(), "{id} install fix");
        assert_eq!(spec["loginFix"], h.login_fix(), "{id} login fix");
    }
}

#[test]
fn args_match() {
    let g = golden();
    let dir = Path::new(g["dir"].as_str().unwrap());
    for h in Harness::ALL {
        let id = serde_json::to_value(h).unwrap();
        let id = id.as_str().unwrap();
        let spec = &g["harnesses"][id];
        assert_eq!(
            h.args(&request(&g, id, None), dir),
            strings(&spec["args"]),
            "{id} args"
        );
        assert_eq!(
            h.args(&request(&g, id, Some(" some-model ")), dir),
            strings(&spec["argsWithModel"]),
            "{id} args with a model"
        );
    }
}

#[test]
fn env_matches() {
    let g = golden();
    let dir = Path::new(g["dir"].as_str().unwrap());
    for h in Harness::ALL {
        let id = serde_json::to_value(h).unwrap();
        let id = id.as_str().unwrap();
        let env: serde_json::Map<String, Value> = h
            .env(&request(&g, id, None), dir)
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect();
        assert_eq!(Value::Object(env), g["harnesses"][id]["env"], "{id} env");
    }
    assert_eq!(strings(&g["childEnv"]["removes"]), REMOVED_ENV.to_vec());
    let sets: serde_json::Map<String, Value> = SET_ENV
        .iter()
        .map(|(k, v)| (k.to_string(), json!(v)))
        .collect();
    assert_eq!(Value::Object(sets), g["childEnv"]["sets"]);
}

#[test]
fn run_files_match() {
    let g = golden();
    for h in Harness::ALL {
        let id = serde_json::to_value(h).unwrap();
        let id = id.as_str().unwrap();
        let tmp = Temp::new();
        let req = request(&g, id, None);
        match h {
            // No user home: no login to link, so no auth type.
            Harness::GeminiCli => gemini::write_files_for(&req, &tmp.0, None).unwrap(),
            _ => h.write_files(&req, &tmp.0).unwrap(),
        }
        let mut files = serde_json::Map::new();
        files_in(&tmp.0, &tmp.0, &mut files);
        assert_eq!(
            Value::Object(files),
            g["harnesses"][id]["files"],
            "{id} files"
        );
    }
    let req = request(&g, "gemini_cli", None);
    assert_eq!(
        gemini::settings(&req, Some("oauth-personal")),
        g["geminiSettingsWithAuth"]
    );
}

#[test]
fn parsers_match() {
    let g = golden();
    for h in Harness::ALL {
        let id = serde_json::to_value(h).unwrap();
        let id = id.as_str().unwrap();
        for case in g["harnesses"][id]["parser"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let req = request(&g, id, case["model"].as_str());
            let mut parser = h.parser(&req);
            let events: Vec<Value> = strings(&case["lines"])
                .iter()
                .flat_map(|l| parser.line(l))
                .map(|e| serde_json::to_value(e).unwrap())
                .collect();
            assert_eq!(Value::Array(events), case["events"], "{id}: {name}");
            assert_eq!(
                json!(parser.last_error()),
                case["lastError"],
                "{id}: {name} last error"
            );
        }
    }
}

#[test]
fn error_codes_match() {
    for case in golden()["errorCodes"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        assert_eq!(error_code(text), case["code"], "{text}");
    }
}

#[test]
fn checks_match() {
    let g = golden();
    for (id, ok) in g["runIds"].as_object().unwrap() {
        assert_eq!(json!(safe_run_id(id)), *ok, "run id {id:?}");
    }
    for (out, version) in g["versions"].as_object().unwrap() {
        assert_eq!(json!(parse_version(out)), *version, "version of {out:?}");
    }
    for (out, logged_in) in g["claudeAuthStatus"].as_object().unwrap() {
        assert_eq!(
            json!(parse_logged_in(out)),
            *logged_in,
            "claude auth {out:?}"
        );
    }
    for case in g["codexLoginStatus"].as_array().unwrap() {
        let got = codex::parse_logged_in(
            case["ok"].as_bool().unwrap(),
            case["output"].as_str().unwrap(),
        );
        assert_eq!(json!(got), case["loggedIn"], "codex login {case}");
    }
}

// --- Windows lookup (program.rs), checked with real npm shims ---------------

const SHIMS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/win-shims");

fn entry(name: &str) -> &'static [&'static str] {
    match name {
        "claude" => &["@anthropic-ai", "claude-code", "cli.js"],
        "codex" => &["@openai", "codex", "bin", "codex.js"],
        _ => &["@google", "gemini-cli", "dist", "index.js"],
    }
}

/// npm's global folder as `npm install -g` leaves it on Windows.
fn npm_dir(tmp: &Temp, name: &str, kinds: &[&str], node_exe: bool) -> PathBuf {
    let dir = tmp.0.join("npm");
    std::fs::create_dir_all(&dir).unwrap();
    for kind in kinds {
        std::fs::copy(
            Path::new(SHIMS).join(format!("{name}{kind}")),
            dir.join(format!("{name}{kind}")),
        )
        .unwrap();
    }
    let target = entry(name)
        .iter()
        .fold(dir.join("node_modules"), |p, s| p.join(s));
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, "// entry\n").unwrap();
    if node_exe {
        std::fs::write(dir.join("node.exe"), "").unwrap();
    }
    dir
}

#[test]
fn windows_starts_each_npm_shim_with_node_never_the_shim() {
    for name in ["claude", "codex", "gemini"] {
        for kind in [".cmd", ".ps1"] {
            let tmp = Temp::new();
            let dir = npm_dir(&tmp, name, &[kind], true);
            let found = program::locate(name, std::slice::from_ref(&dir), true, None).unwrap();
            let target = entry(name)
                .iter()
                .fold(dir.join("node_modules"), |p, s| p.join(s));
            assert_eq!(
                found,
                Located::Ok {
                    path: dir.join(format!("{name}{kind}")),
                    launch: program::Launch {
                        program: dir.join("node.exe"),
                        args: vec![target.display().to_string()],
                    },
                },
                "{name}{kind}"
            );
        }
    }
}

#[test]
fn windows_reads_an_npm6_shim() {
    let tmp = Temp::new();
    let dir = npm_dir(&tmp, "claude", &[], true);
    std::fs::copy(
        Path::new(SHIMS).join("claude-npm6.cmd"),
        dir.join("claude.cmd"),
    )
    .unwrap();
    let found = program::locate("claude", &[dir], true, None).unwrap();
    assert!(matches!(found, Located::Ok { .. }), "{found:?}");
}

#[test]
fn windows_prefers_a_real_exe_anywhere_on_path() {
    let tmp = Temp::new();
    let npm = npm_dir(&tmp, "claude", &[".cmd"], true);
    let native = tmp.0.join("native");
    std::fs::create_dir_all(&native).unwrap();
    std::fs::write(native.join("claude.exe"), "").unwrap();
    let found = program::locate(
        "claude",
        &[npm, native.clone()],
        true,
        Some(".COM;.EXE;.CMD"),
    )
    .unwrap();
    assert_eq!(found.path(), native.join("claude.exe"));
}

#[test]
fn windows_shim_without_node_says_why() {
    let tmp = Temp::new();
    let dir = npm_dir(&tmp, "codex", &[".cmd"], false);
    match program::locate("codex", &[dir], true, None) {
        Some(Located::Unrunnable { why, .. }) => assert!(why.contains("needs Node.js"), "{why}"),
        other => panic!("expected unrunnable, got {other:?}"),
    }
}

#[test]
fn windows_never_follows_a_shim_out_of_its_folder() {
    let tmp = Temp::new();
    let shim = tmp.0.join("claude.cmd");
    std::fs::write(&shim, "\"%dp0%\\..\\evil.js\" %*").unwrap();
    assert_eq!(
        program::shim_target(&shim, &std::fs::read_to_string(&shim).unwrap()),
        None
    );
}

#[test]
fn windows_ignores_the_extensionless_shell_shim() {
    let tmp = Temp::new();
    let dir = tmp.0.join("npm");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("gemini"), "#!/bin/sh\n").unwrap();
    assert_eq!(program::locate("gemini", &[dir], true, None), None);
}

#[test]
fn gemini_login_link_falls_back_to_a_copy() {
    let tmp = Temp::new();
    let source = tmp.0.join("creds.json");
    std::fs::write(&source, "{}").unwrap();
    let target = tmp.0.join("link.json");
    assert_eq!(
        gemini::link_or_copy(&source, &target).unwrap(),
        gemini::Linked::Symlink
    );
    // A target that already exists makes the links fail; the copy replaces it.
    std::fs::write(tmp.0.join("busy.json"), "old").unwrap();
    assert_eq!(
        gemini::link_or_copy(&source, &tmp.0.join("busy.json")).unwrap(),
        gemini::Linked::Copy
    );
    assert_eq!(
        std::fs::read_to_string(tmp.0.join("busy.json")).unwrap(),
        "{}"
    );
}
