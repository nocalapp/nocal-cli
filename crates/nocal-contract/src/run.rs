//! Run one case against a binary and compare the result.

use crate::case::Case;
use crate::fake::FakeApi;
use crate::normalize::Normalizer;
use serde_json::{Map, Value, json};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// How long one run may take before the runner kills it.
const TIMEOUT: Duration = Duration::from_secs(30);

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

/// A private temp folder, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        let n = NEXT_DIR.fetch_add(1, Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!("nocal-contract-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).expect("temp dir");
        TempDir(base.canonicalize().expect("canonical temp dir"))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Run `case` with `bin` and return the actual result in the shape of an
/// `expect` object, with machine-specific text turned into placeholders.
pub fn run_case(bin: &[String], case: &Case) -> Value {
    let temp = TempDir::new();
    let work = temp.0.join("work");
    let config = temp.0.join("config");
    let home = temp.0.join("home");
    for dir in [&work, &config, &home] {
        fs::create_dir_all(dir).expect("case dir");
    }

    let api = FakeApi::start();
    let norm = Normalizer::new(&s(&work), &s(&config), &api.url);
    api.set_routes(case.routes().iter().map(|r| norm.fill_value(r)).collect());

    for (path, text) in case.config_files() {
        write_file(&config, &path, &norm.fill(&text));
    }
    for (path, text) in case.work_files() {
        write_file(&work, &path, &norm.fill(&text));
    }

    let mut command = Command::new(&bin[0]);
    command
        .args(&bin[1..])
        .args(case.argv().iter().map(|a| norm.fill(a)))
        .current_dir(&work)
        .env_clear()
        .env("HOME", &home)
        .env("NOCAL_CONFIG_DIR", &config)
        .env("NOCAL_API_URL", &api.url)
        .env("NOCAL_TOKEN", "test")
        .env("NOCAL_NO_UPDATE_CHECK", "1")
        .env("TZ", "UTC")
        .env("NO_COLOR", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in ["PATH", "SYSTEMROOT", "TMPDIR", "TEMP", "TMP"] {
        if let Ok(value) = std::env::var(key) {
            command.env(key, value);
        }
    }
    for (key, value) in case.env() {
        match value {
            Some(v) => command.env(key, norm.fill(&v)),
            None => command.env_remove(key),
        };
    }
    let stdin = case.stdin().map(|t| norm.fill(t));
    command.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });

    let mut child = command
        .spawn()
        .unwrap_or_else(|e| panic!("start {:?}: {e}", bin));
    if let Some(text) = stdin {
        let mut pipe = child.stdin.take().expect("stdin");
        std::thread::spawn(move || {
            let _ = pipe.write_all(text.as_bytes());
        });
    }
    let out_reader = reader(child.stdout.take().expect("stdout"));
    let err_reader = reader(child.stderr.take().expect("stderr"));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break Some(status);
        }
        if started.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let stdout = out_reader.join().expect("stdout reader");
    let stderr = err_reader.join().expect("stderr reader");
    let mut requests = api.requests();
    // A command that sends requests at the same time sends them in any order.
    if case.0["requests_unordered"] == json!(true) {
        requests.sort_by_key(|r| serde_json::to_string(r).expect("json"));
    }
    drop(api);

    let mut result = Map::new();
    result.insert(
        "exit".into(),
        status
            .and_then(|s| s.code())
            .map_or(json!("timeout"), |c| json!(c)),
    );
    put_stream(&mut result, "stdout", &norm.to_placeholders(&stdout), &norm);
    put_stream(&mut result, "stderr", &norm.to_placeholders(&stderr), &norm);
    result.insert(
        "requests".into(),
        norm.value_to_placeholders(&Value::Array(requests)),
    );
    let check: Vec<String> = case.0["check_files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    if !check.is_empty() {
        let mut files = Map::new();
        for rel in check {
            // A JSON file is compared as JSON, anything else as text.
            let content = fs::read(work.join(norm.fill(&rel))).ok().map(|b| {
                let text = String::from_utf8_lossy(&b).into_owned();
                match serde_json::from_str::<Value>(&text) {
                    Ok(v) => json!({ "json": norm.value_to_placeholders(&v) }),
                    Err(_) => json!(norm.to_placeholders(&text)),
                }
            });
            files.insert(rel, content.unwrap_or(Value::Null));
        }
        result.insert("files".into(), Value::Object(files));
    }
    Value::Object(result)
}

fn s(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn write_file(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(&path, text).expect("write case file");
}

fn reader<R: Read + Send + 'static>(mut stream: R) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stream.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Empty: `<name>: null`. One JSON value: `<name>: <value>`. Anything
/// else: `<name>_text: "<text>"`.
fn put_stream(result: &mut Map<String, Value>, name: &str, text: &str, norm: &Normalizer) {
    if text.is_empty() {
        result.insert(name.into(), Value::Null);
    } else if let Ok(v) = serde_json::from_str::<Value>(text) {
        result.insert(name.into(), norm.value_to_placeholders(&v));
    } else {
        result.insert(format!("{name}_text"), json!(text));
    }
}

/// Compare an actual result with the case's `expect`. Returns one message
/// per difference.
pub fn compare(expect: &Value, actual: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let keys = [
        "exit",
        "stdout",
        "stdout_text",
        "stderr",
        "stderr_text",
        "requests",
        "files",
    ];
    for key in keys {
        let want = expect.get(key);
        let got = actual.get(key);
        let same = match (want, got) {
            (Some(w), Some(g)) => matches(w, g),
            (None, None) => true,
            _ => false,
        };
        if !same {
            problems.push(format!(
                "{key} differs\n  expected: {}\n  actual:   {}",
                show(want),
                show(got)
            ));
        }
    }
    problems
}

fn show(value: Option<&Value>) -> String {
    match value {
        None => "(absent)".into(),
        Some(v) => serde_json::to_string(v).expect("json"),
    }
}

/// JSON equality, except that an expected string with `{{ANY}}` in it
/// matches any actual string with the same text around each `{{ANY}}`.
/// Use it only for text the runtime writes, such as an OS error message.
pub fn matches(expect: &Value, actual: &Value) -> bool {
    match (expect, actual) {
        (Value::String(e), Value::String(a)) if e.contains(ANY) => glob(e, a),
        (Value::Array(e), Value::Array(a)) => {
            e.len() == a.len() && e.iter().zip(a).all(|(e, a)| matches(e, a))
        }
        (Value::Object(e), Value::Object(a)) => {
            e.len() == a.len()
                && e.iter()
                    .all(|(k, v)| a.get(k).is_some_and(|av| matches(v, av)))
        }
        _ => expect == actual,
    }
}

const ANY: &str = "{{ANY}}";

fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split(ANY).collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || !text[first.len()..].ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(i) => rest = &rest[i + part.len()..],
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_strings() {
        assert!(matches(
            &json!({"m": "Could not read x: {{ANY}}"}),
            &json!({"m": "Could not read x: ENOENT"})
        ));
        assert!(!matches(
            &json!({"m": "Could not read y: {{ANY}}"}),
            &json!({"m": "Could not read x: ENOENT"})
        ));
        assert!(matches(&json!("a{{ANY}}b{{ANY}}c"), &json!("a1b2c")));
        assert!(!matches(&json!({"a": 1}), &json!({"a": 1, "b": 2})));
    }
}
