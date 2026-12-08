use super::*;
use crate::agent::account::ApiFn;
use crate::agent::pairing::{new_pair_code, proof_for, sha256, split_pair_code};
use crate::agent::prompt::{PromptAnswer, Prompter};
use nocal_harness::program::Launch;
use std::sync::atomic::AtomicUsize;

const ORIGIN: &str = "http://localhost:5175";

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> TempDir {
        let dir = std::env::temp_dir().join(format!(
            "nocal-companion-{}-{}",
            std::process::id(),
            crate::private_file::random_hex(6)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct World {
    companion: Companion,
    dir: TempDir,
    token: String,
    detects: Arc<AtomicUsize>,
    located: Arc<Mutex<Option<Located>>>,
    log: Arc<Mutex<Vec<String>>>,
    /// The API base URL the companion's login uses; None is "not logged in".
    api_url: Arc<Mutex<Option<String>>>,
    prompter: Arc<FakePrompter>,
}

/// A prompt that never shows a dialog: it answers what the test says,
/// after `delay`.
struct FakePrompter {
    available: AtomicBool,
    answer: Mutex<PromptAnswer>,
    delay: Mutex<Duration>,
    asked: Mutex<Vec<String>>,
}

impl Prompter for FakePrompter {
    fn available(&self) -> bool {
        self.available.load(Ordering::SeqCst)
    }
    fn ask(&self, origin: &str, _timeout: Duration) -> PromptAnswer {
        self.asked.lock().unwrap().push(origin.to_string());
        std::thread::sleep(*self.delay.lock().unwrap());
        *self.answer.lock().unwrap()
    }
}

/// A prompt that is never available (never a real dialog).
fn no_prompt() -> Arc<dyn Prompter> {
    Arc::new(FakePrompter {
        available: AtomicBool::new(false),
        answer: Mutex::new(PromptAnswer::Deny),
        delay: Mutex::new(Duration::ZERO),
        asked: Mutex::new(vec![]),
    })
}

/// The API client the companion gets: a NOCAL_TOKEN-style login against
/// `api_url`, or a saved-login session with no saved login.
fn fake_api(dir: &Path, api_url: Arc<Mutex<Option<String>>>) -> Arc<ApiFn> {
    let store_path = crate::auth::store::credentials_path(dir);
    Arc::new(move || {
        let session = match api_url.lock().unwrap().clone() {
            Some(_) => crate::auth::session::Session::Env("nocal_test_login".into()),
            None => crate::auth::session::Session::Stored(crate::auth::session::StoredSession {
                api_url: "http://127.0.0.1:9".into(),
                env_token_ignored: false,
                store: crate::auth::store::FileTokenStore::new(store_path.clone(), "default"),
                profile: "default".into(),
                user_agent: "test".into(),
                timeout_ms: 2_000,
            }),
        };
        Ok(crate::http::ApiClient {
            base_url: api_url
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| "http://127.0.0.1:9".into()),
            session,
            user_agent: "test".into(),
            timeout_ms: 2_000,
        })
    })
}

impl Drop for World {
    fn drop(&mut self) {
        self.companion.close();
    }
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<String> {
        self.head.lines().find_map(|l| {
            let (k, v) = l.split_once(": ")?;
            k.eq_ignore_ascii_case(name).then(|| v.to_string())
        })
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

fn dechunk(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some((size, after)) = rest.split_once("\r\n") {
        let n = usize::from_str_radix(size, 16).unwrap();
        if n == 0 {
            break;
        }
        out.push_str(&after[..n]);
        rest = &after[n + 2..];
    }
    out
}

fn raw_call(port: u16, request: &[u8]) -> Reply {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(request).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head[9..12].parse().unwrap();
    let mut reply = Reply {
        status,
        head: head.to_string(),
        body: body.to_string(),
    };
    if reply.header("transfer-encoding").as_deref() == Some("chunked") {
        reply.body = dechunk(body);
    }
    reply
}

fn call(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Reply {
    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    let mut names: Vec<String> = vec![];
    for (k, v) in headers {
        names.push(k.to_ascii_lowercase());
        if !v.is_empty() || *k != "Origin" {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    if !names.contains(&"host".into()) {
        req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    if !names.contains(&"origin".into()) {
        req.push_str(&format!("Origin: {ORIGIN}\r\n"));
    }
    if let Some(body) = body {
        if !names.contains(&"content-type".into()) {
            req.push_str("Content-Type: application/json\r\n");
        }
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    if let Some(body) = body {
        req.push_str(body);
    }
    raw_call(port, req.as_bytes())
}

fn write_script(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("claude");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

use std::path::Path;

const OK_SCRIPT: &str = r#"read -r _ || true
echo '{"type":"system","subtype":"init","model":"claude-test"}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"First."}]}}'
echo 'not json'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Second."}]}}'
echo '{"type":"result","subtype":"success","is_error":false,"result":"Second.","usage":{"input_tokens":10,"output_tokens":5}}'"#;

// Only the Unix-only tests below use it: the fake claude is a sh script.
#[cfg(unix)]
const HANG_SCRIPT: &str = r#"read -r _ || true
echo '{"type":"system","subtype":"init","model":"claude-test"}'
sleep 30"#;

/// A fake home folder for runs to work in: the real one is never used.
fn home_in(dir: &Path) -> PathBuf {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    home
}

fn world(script: &str) -> World {
    let dir = TempDir::new();
    let program = write_script(&dir.0, script);
    let located = Arc::new(Mutex::new(Some(Located::Ok {
        path: program.clone(),
        launch: Launch {
            program,
            args: vec![],
        },
    })));
    let detects = Arc::new(AtomicUsize::new(0));
    let log = Arc::new(Mutex::new(Vec::new()));
    let (d, l, lg) = (detects.clone(), located.clone(), log.clone());
    let api_url = Arc::new(Mutex::new(None));
    let prompter = Arc::new(FakePrompter {
        available: AtomicBool::new(true),
        answer: Mutex::new(PromptAnswer::Allow),
        delay: Mutex::new(Duration::ZERO),
        asked: Mutex::new(vec![]),
    });
    let companion = start_companion(CompanionOptions {
        port: 0,
        config_dir: dir.0.join("config"),
        allowed_origins: vec![ORIGIN.into(), "https://go.nocal.app".into()],
        api_urls: vec!["http://localhost:8000".into()],
        runs_dir: dir.0.join("runs"),
        work_dir: Some(home_in(&dir.0)),
        work_dirs: {
            let home = home_in(&dir.0);
            Arc::new(move || nocal_harness::recent_work_dirs_in(&home, &|_| None))
        },
        version: "0.0.0-test".into(),
        detect: Arc::new(move || {
            d.fetch_add(1, Ordering::SeqCst);
            vec![LocalHarness {
                id: Harness::ClaudeCode,
                name: "Claude Code",
                path: Some("/x/claude".into()),
                version: Some("2.1.333".into()),
                logged_in: Some(true),
                default_model: Some("opus".into()),
                problems: vec![],
            }]
        }),
        locate: Arc::new(move |_| l.lock().unwrap().clone()),
        default_model: Arc::new(|h| (h == Harness::ClaudeCode).then(|| "opus".to_string())),
        now: crate::auth::session::now_ms,
        max_runs: DEFAULT_MAX_RUNS,
        log: Arc::new(move |line| lg.lock().unwrap().push(line.to_string())),
        api: fake_api(&dir.0.join("login"), api_url.clone()),
        prompter: prompter.clone(),
        prompt_timeout: Duration::from_millis(300),
        redeem_timeout: Duration::from_millis(500),
    })
    .unwrap();
    let code = new_pair_code(&dir.0.join("config"), crate::auth::session::now_ms()).unwrap();
    let (a, _) = split_pair_code(&code).unwrap();
    let paired = call(
        companion.port,
        "POST",
        "/v1/pair",
        &[],
        Some(&json!({ "code": a }).to_string()),
    );
    assert_eq!(paired.status, 200, "{}", paired.body);
    let token = paired.json()["token"].as_str().unwrap().to_string();
    World {
        companion,
        dir,
        token,
        detects,
        located,
        log,
        api_url,
        prompter,
    }
}

fn run_body(run_id: &str) -> Value {
    json!({
        "runId": run_id,
        "harness": "claude_code",
        "model": "sonnet",
        "systemPrompt": "You are nocal.",
        "firstMessage": "What's on tomorrow?",
        "mcpUrl": "http://localhost:8000/mcp",
        "runToken": "nocal_run_abcdefghijklmnopqrstuvwxyz",
        "budgetSeconds": 60,
    })
}

impl World {
    fn auth(&self) -> String {
        format!("Bearer {}", self.token)
    }
    fn port(&self) -> u16 {
        self.companion.port
    }
}

#[test]
fn preflight_and_refusals() {
    let w = world(OK_SCRIPT);
    let res = call(
        w.port(),
        "OPTIONS",
        "/v1/runs",
        &[("Access-Control-Request-Private-Network", "true")],
        None,
    );
    assert_eq!(res.status, 204);
    assert_eq!(
        res.header("access-control-allow-origin").as_deref(),
        Some(ORIGIN)
    );
    assert_eq!(
        res.header("access-control-allow-methods").as_deref(),
        Some("GET, POST")
    );
    assert_eq!(
        res.header("access-control-allow-headers").as_deref(),
        Some("Authorization, Content-Type")
    );
    assert_eq!(res.header("access-control-max-age").as_deref(), Some("600"));
    assert_eq!(
        res.header("access-control-allow-private-network")
            .as_deref(),
        Some("true")
    );
    assert_eq!(res.header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(
        res.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );

    let evil = call(
        w.port(),
        "GET",
        "/v1/status",
        &[("Origin", "https://evil.com")],
        None,
    );
    assert_eq!(evil.status, 403);
    assert_eq!(evil.header("access-control-allow-origin"), None);
    assert_eq!(
        evil.json(),
        json!({"error":{"code":"forbidden","message":"This page may not use the nocal agent companion."}})
    );
    assert_eq!(
        call(w.port(), "GET", "/v1/status", &[("Origin", "")], None).status,
        403
    );
    let host = format!("evil.com:{}", w.port());
    let rebound = call(w.port(), "GET", "/v1/status", &[("Host", &host)], None);
    assert_eq!(rebound.json()["error"]["message"], "Wrong host.");
    let localhost = format!("localhost:{}", w.port());
    assert_eq!(
        call(w.port(), "GET", "/v1/status", &[("Host", &localhost)], None).status,
        200
    );
    let auth = w.auth();
    let res = call(
        w.port(),
        "POST",
        "/v1/runs",
        &[("Origin", "https://evil.com"), ("Authorization", &auth)],
        Some(&run_body("r0").to_string()),
    );
    assert_eq!(res.status, 403);
    // Garbage gets a bare 400.
    assert_eq!(raw_call(w.port(), b"nonsense\r\n\r\n").status, 400);
}

#[test]
fn needs_a_token_for_this_origin() {
    let w = world(OK_SCRIPT);
    let auth = w.auth();
    let status = call(w.port(), "GET", "/v1/status", &[], None).json();
    assert_eq!(
        status,
        json!({"companion":"nocal","version":"0.0.0-test","paired":false,"pair_methods":["link","account","prompt"],"features":["toolEvents","permissionScopes","modes","workDir","workdirs","waitWithoutLimit"]})
    );
    assert_eq!(
        call(
            w.port(),
            "GET",
            "/v1/status",
            &[("Authorization", &auth)],
            None
        )
        .json()["paired"],
        true
    );
    let res = call(w.port(), "GET", "/v1/harnesses", &[], None);
    assert_eq!(res.status, 401);
    assert_eq!(
        res.json(),
        json!({"error":{"code":"not_paired","message":"Pair this page first: run `nocal agent pair`."}})
    );
    let other = call(
        w.port(),
        "GET",
        "/v1/harnesses",
        &[("Origin", "https://go.nocal.app"), ("Authorization", &auth)],
        None,
    );
    assert_eq!(other.status, 401);
    let list = call(
        w.port(),
        "GET",
        "/v1/harnesses/",
        &[("Authorization", &auth)],
        None,
    );
    assert_eq!(list.status, 200);
    assert_eq!(
        list.json(),
        json!([{"id":"claude_code","name":"Claude Code","path":"/x/claude","version":"2.1.333","loggedIn":true,"defaultModel":"opus","problems":[]}])
    );
    call(
        w.port(),
        "GET",
        "/v1/harnesses",
        &[("Authorization", &auth)],
        None,
    );
    assert_eq!(w.detects.load(Ordering::SeqCst), 1);
    call(
        w.port(),
        "GET",
        "/v1/harnesses?force=1",
        &[("Authorization", &auth)],
        None,
    );
    assert_eq!(w.detects.load(Ordering::SeqCst), 2);
    let missing = call(
        w.port(),
        "GET",
        "/v1/nope",
        &[("Authorization", &auth)],
        None,
    );
    assert_eq!(
        (missing.status, missing.json()["error"]["code"].clone()),
        (404, json!("not_found"))
    );
    // Stopping a run that is not running is fine.
    assert_eq!(
        call(
            w.port(),
            "POST",
            "/v1/runs/x/stop",
            &[("Authorization", &auth)],
            Some("{}")
        )
        .status,
        204
    );
}

#[test]
fn pair_and_body_errors() {
    let w = world(OK_SCRIPT);
    let wrong = call(w.port(), "POST", "/v1/pair", &[], Some(r#"{"code":"x"}"#));
    assert_eq!(
        (wrong.status, wrong.json()),
        (
            403,
            json!({"error":{"code":"pair_refused","message":"This pair code is wrong or has expired. Run `nocal agent pair` for a new one."}})
        )
    );
    assert!(
        w.log
            .lock()
            .unwrap()
            .contains(&format!("pair refused for {ORIGIN}: no_code"))
    );
    assert!(w.log.lock().unwrap().iter().all(|l| !l.contains(&w.token)));
    let form = call(
        w.port(),
        "POST",
        "/v1/pair",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        Some("code=x"),
    );
    assert_eq!(
        (form.status, form.json()["error"]["message"].clone()),
        (415, json!("Send JSON."))
    );
    let not_object = call(w.port(), "POST", "/v1/pair", &[], Some("[1]"));
    assert_eq!(
        (
            not_object.status,
            not_object.json()["error"]["message"].clone()
        ),
        (400, json!("The body is not a JSON object."))
    );
    let no_code = call(w.port(), "POST", "/v1/pair", &[], Some(r#"{"code":5}"#));
    assert_eq!(no_code.json()["error"]["message"], "Send the pair code.");
    let long = json!({ "code": "x".repeat(201) }).to_string();
    assert_eq!(
        call(w.port(), "POST", "/v1/pair", &[], Some(&long)).status,
        400
    );
    let big = format!(
        "POST /v1/pair HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {ORIGIN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        w.port(),
        MAX_BODY_BYTES + 1
    );
    let res = raw_call(w.port(), big.as_bytes());
    assert_eq!(
        (res.status, res.json()["error"]["message"].clone()),
        (413, json!("The request is too large."))
    );
    let huge_head = format!(
        "GET / HTTP/1.1\r\nX: {}\r\n\r\n",
        "a".repeat(MAX_HEAD_BYTES)
    );
    assert_eq!(raw_call(w.port(), huge_head.as_bytes()).status, 431);
}

#[test]
fn status_proofs() {
    let w = world(OK_SCRIPT);
    let config = w.dir.0.join("config");
    let nonce = "abcdefghijklmnop";
    let res = call(
        w.port(),
        "GET",
        &format!("/v1/status?nonce={nonce}"),
        &[],
        None,
    );
    assert_eq!(
        res.json()["proofs"],
        json!([proof_for(&sha256(&w.token), nonce)])
    );
    let other = call(
        w.port(),
        "GET",
        &format!("/v1/status?nonce={nonce}"),
        &[("Origin", "https://go.nocal.app")],
        None,
    );
    assert_eq!(other.json()["proofs"], json!([]));
    let short = call(w.port(), "GET", "/v1/status?nonce=short", &[], None);
    assert_eq!(
        (short.status, short.json()["error"]["message"].clone()),
        (400, json!("nonce must be 16 to 128 URL-safe characters."))
    );
    let code = new_pair_code(&config, crate::auth::session::now_ms()).unwrap();
    let res = call(
        w.port(),
        "GET",
        &format!("/v1/status?pairNonce={nonce}"),
        &[],
        None,
    );
    assert_eq!(
        res.json()["pairProofs"],
        json!([crate::agent::pairing::expected_pair_proof(&code, nonce).unwrap()])
    );
    let short = call(w.port(), "GET", "/v1/status?pairNonce=short", &[], None);
    assert_eq!(
        short.json()["error"]["message"],
        "pairNonce must be 16 to 128 URL-safe characters."
    );
    assert!(
        call(w.port(), "GET", "/v1/status", &[], None)
            .json()
            .get("pairProofs")
            .is_none()
    );
}

#[cfg(unix)]
#[test]
fn runs_the_cli_and_streams_its_events() {
    let w = world(OK_SCRIPT);
    let auth = w.auth();
    let res = call(
        w.port(),
        "POST",
        "/v1/runs",
        &[("Authorization", &auth)],
        Some(&run_body("run-ok").to_string()),
    );
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(
        res.header("content-type").as_deref(),
        Some("application/x-ndjson")
    );
    let events: Vec<Value> = res
        .body
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        events,
        vec![
            json!({"type":"started","model":"claude-test"}),
            json!({"type":"text","text":"First."}),
            json!({"type":"text","text":"Second."}),
            json!({"type":"done","ok":true,"error":null,"errorCode":null,"resultText":"Second.","inputTokens":10,"outputTokens":5}),
        ]
    );
    let log = w.log.lock().unwrap().clone();
    assert!(log.contains(&"start run-ok".to_string()) && log.contains(&"ended run-ok".to_string()));
    let runs = std::fs::read_dir(w.dir.0.join("runs"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(runs, 0);
    assert!(w.companion.inner.running.lock().unwrap().is_empty());
}

/// The model a run starts with: the request's, else the user's default.
#[cfg(unix)]
#[test]
fn a_run_with_no_model_uses_the_users_default() {
    let w = world(
        r#"printf '%s\n' "$@" > "$(dirname "$0")/args.txt"
read -r _ || true
echo '{"type":"result","subtype":"success","is_error":false,"result":"OK"}'"#,
    );
    let auth = w.auth();
    let model_arg = |body: Value| {
        let res = call(
            w.port(),
            "POST",
            "/v1/runs",
            &[("Authorization", &auth)],
            Some(&body.to_string()),
        );
        assert_eq!(res.status, 200, "{}", res.body);
        let args = std::fs::read_to_string(w.dir.0.join("args.txt")).unwrap();
        let args: Vec<&str> = args.lines().collect();
        let at = args.iter().position(|a| *a == "--model")?;
        args.get(at + 1).map(|m| m.to_string())
    };
    let mut body = run_body("run-default");
    body.as_object_mut().unwrap().remove("model");
    assert_eq!(model_arg(body).as_deref(), Some("opus"));
    assert_eq!(model_arg(run_body("run-chosen")).as_deref(), Some("sonnet"));
}

#[test]
fn missing_or_unrunnable_cli() {
    let w = world(OK_SCRIPT);
    let auth = w.auth();
    *w.located.lock().unwrap() = None;
    let res = call(
        w.port(),
        "POST",
        "/v1/runs",
        &[("Authorization", &auth)],
        Some(&run_body("r1").to_string()),
    );
    assert_eq!(res.status, 424);
    assert_eq!(
        res.json(),
        json!({"error":{"code":"harness_missing","message":"Claude Code is not installed. Install Claude Code (https://claude.com/claude-code), then run `claude` once and log in."}})
    );
    *w.located.lock().unwrap() = Some(Located::Unrunnable {
        path: "C:\\npm\\claude.cmd".into(),
        why: "It is not an npm shim.".into(),
    });
    let res = call(
        w.port(),
        "POST",
        "/v1/runs",
        &[("Authorization", &auth)],
        Some(&run_body("r2").to_string()),
    );
    assert!(
        res.json()["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("Claude Code is installed, but nocal can't start it: It is not an npm shim. Install Claude Code (https:")
    );
    // The slot is free again.
    assert!(w.companion.inner.running.lock().unwrap().is_empty());
    let bad = call(
        w.port(),
        "POST",
        "/v1/runs",
        &[("Authorization", &auth)],
        Some(&json!({"runId": "x"}).to_string()),
    );
    assert_eq!(
        (bad.status, bad.json()["error"].clone()),
        (
            400,
            json!({"code":"bad_request","message":"harness must be one of: claude_code, codex, gemini_cli."})
        )
    );
}

#[cfg(unix)]
#[test]
fn stops_a_run_and_allows_one_at_a_time() {
    let w = world(HANG_SCRIPT);
    let auth = w.auth();
    let port = w.port();
    let body = run_body("run-hang").to_string();
    let auth2 = auth.clone();
    let running = std::thread::spawn(move || {
        call(
            port,
            "POST",
            "/v1/runs",
            &[("Authorization", &auth2)],
            Some(&body),
        )
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !w
        .log
        .lock()
        .unwrap()
        .contains(&"start run-hang".to_string())
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let busy = call(
        port,
        "POST",
        "/v1/runs",
        &[("Authorization", &auth)],
        Some(&run_body("run-two").to_string()),
    );
    assert_eq!(
        (busy.status, busy.json()["error"]["code"].clone()),
        (409, json!("busy"))
    );
    let again = call(
        port,
        "POST",
        "/v1/runs",
        &[("Authorization", &auth)],
        Some(&run_body("run-hang").to_string()),
    );
    assert_eq!(again.json()["error"]["code"], "run_exists");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        call(
            port,
            "POST",
            "/v1/runs/run-hang/stop",
            &[("Authorization", &auth)],
            Some("{}")
        )
        .status,
        204
    );
    let res = running.join().unwrap();
    let last: Value = serde_json::from_str(res.body.lines().last().unwrap()).unwrap();
    assert_eq!(last["errorCode"], "stopped");
    assert_eq!(last["ok"], false);
}

#[cfg(unix)]
#[test]
fn a_dropped_connection_stops_the_run() {
    let w = world(HANG_SCRIPT);
    let auth = w.auth();
    let body = run_body("run-drop").to_string();
    let mut stream = TcpStream::connect(("127.0.0.1", w.port())).unwrap();
    write!(
        stream,
        "POST /v1/runs HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {ORIGIN}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        w.port(),
        body.len()
    )
    .unwrap();
    let mut first = [0u8; 64];
    let _ = stream.read(&mut first).unwrap();
    drop(stream);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !w
        .log
        .lock()
        .unwrap()
        .contains(&"ended run-drop".to_string())
    {
        assert!(Instant::now() < deadline, "the run did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_taken_port_is_addr_in_use() {
    let w = world(OK_SCRIPT);
    let err = start_companion(CompanionOptions {
        port: w.port(),
        config_dir: w.dir.0.clone(),
        allowed_origins: vec![],
        api_urls: vec![],
        runs_dir: w.dir.0.clone(),
        work_dir: None,
        work_dirs: Arc::new(Vec::new),
        version: String::new(),
        detect: Arc::new(Vec::new),
        locate: Arc::new(|_| None),
        default_model: Arc::new(|_| None),
        now: crate::auth::session::now_ms,
        max_runs: 1,
        log: Arc::new(|_| {}),
        api: Arc::new(|| Err(crate::errors::plain_error("no API in this test"))),
        prompter: no_prompt(),
        prompt_timeout: Duration::from_millis(100),
        redeem_timeout: Duration::from_millis(100),
    })
    .err()
    .unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
}

#[test]
fn validate_start_messages() {
    let api = vec!["http://localhost:8000".to_string()];
    let check = |change: Value| {
        let mut body = run_body("r").as_object().unwrap().clone();
        for (k, v) in change.as_object().unwrap() {
            if v == &json!("<remove>") {
                body.remove(k);
            } else {
                body.insert(k.clone(), v.clone());
            }
        }
        validate_start(&body, &api)
    };
    let err = |change: Value| check(change).unwrap_err();
    assert_eq!(err(json!({"runId": "a/b"})), "runId must be a plain id.");
    assert_eq!(
        err(json!({"runId": "x".repeat(65)})),
        "runId must be a plain id."
    );
    assert_eq!(err(json!({"runId": 5})), "runId must be a plain id.");
    assert_eq!(
        err(json!({"harness": "bash"})),
        "harness must be one of: claude_code, codex, gemini_cli."
    );
    assert_eq!(
        err(json!({"model": "--dangerously-skip-permissions"})),
        "model must be a plain model name."
    );
    assert_eq!(
        err(json!({"model": 5})),
        "model must be a plain model name."
    );
    assert_eq!(
        err(json!({"systemPrompt": "  "})),
        "systemPrompt is missing or too long."
    );
    assert_eq!(
        err(json!({"systemPrompt": "x".repeat(400_001)})),
        "systemPrompt is missing or too long."
    );
    assert_eq!(
        err(json!({"firstMessage": "<remove>"})),
        "firstMessage is missing or too long."
    );
    assert_eq!(
        err(json!({"mcpUrl": "https://evil.com/mcp"})),
        "mcpUrl must be nocal's /mcp endpoint."
    );
    assert_eq!(
        err(json!({"mcpUrl": "http://localhost:9000/mcp"})),
        "mcpUrl must be nocal's /mcp endpoint."
    );
    assert_eq!(
        err(json!({"runToken": "nocal_run_short"})),
        "runToken is not a run token."
    );
    for budget in [json!(0), json!(1801), json!(1.5), json!("60")] {
        assert_eq!(
            err(json!({ "budgetSeconds": budget })),
            "budgetSeconds must be a whole number from 1 to 1800."
        );
    }
    let ok = check(json!({"model": "  claude-sonnet-4[1m]  ", "mcpUrl": "http://LOCALHOST:8000/mcp", "budgetSeconds": 60.0, "runToken": "nrt_abcdefghijklmnop"})).unwrap();
    assert_eq!(ok.model.as_deref(), Some("claude-sonnet-4[1m]"));
    assert_eq!(ok.mcp_url, "http://localhost:8000/mcp");
    assert_eq!(ok.budget_seconds, 60);
    assert_eq!(check(json!({"model": " "})).unwrap().model, None);
    assert_eq!(check(json!({"model": null})).unwrap().model, None);
    assert!(check(json!({"mcpUrl": "https://api.nocal.app/mcp/"})).is_ok());
}

fn bare_companion(dir: &TempDir, deadline: Duration, cap: usize) -> Companion {
    start_companion_with(
        CompanionOptions {
            port: 0,
            config_dir: dir.0.join("config"),
            allowed_origins: vec![ORIGIN.into()],
            api_urls: vec![],
            runs_dir: dir.0.join("runs"),
            work_dir: None,
            work_dirs: Arc::new(Vec::new),
            version: "0.0.0-test".into(),
            detect: Arc::new(Vec::new),
            locate: Arc::new(|_| None),
            default_model: Arc::new(|_| None),
            now: crate::auth::session::now_ms,
            max_runs: 1,
            log: Arc::new(|_| {}),
            api: Arc::new(|| Err(crate::errors::plain_error("no API in this test"))),
            prompter: no_prompt(),
            prompt_timeout: Duration::from_millis(100),
            redeem_timeout: Duration::from_millis(100),
        },
        deadline,
        cap,
    )
    .unwrap()
}

/// Sends `bytes` one byte every 50 ms until the server drops the
/// connection. Returns how long that took, or None if it never did.
fn trickle(port: u16, bytes: &[u8]) -> Option<Duration> {
    use std::io::Write;
    let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let started = Instant::now();
    for b in bytes.iter().cycle() {
        if started.elapsed() > Duration::from_secs(3) {
            return None;
        }
        if slow.write_all(&[*b]).is_err() {
            return Some(started.elapsed());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

#[test]
fn a_slow_head_is_dropped_and_a_real_request_is_served() {
    let dir = TempDir::new();
    // One connection at a time: the slow client blocks everyone until its
    // deadline drops it.
    let companion = bare_companion(&dir, Duration::from_millis(300), 1);
    let took = trickle(companion.port, b"GET /v1/status").expect("never dropped");
    assert!(took < Duration::from_secs(2), "{took:?}");
    let reply = call(companion.port, "GET", "/v1/status", &[], None);
    assert_eq!(reply.status, 200, "{}", reply.body);
    companion.close();
}

#[test]
fn a_slow_body_is_dropped_and_a_real_request_is_served() {
    let dir = TempDir::new();
    let companion = bare_companion(&dir, Duration::from_millis(300), 1);
    let port = companion.port;
    let mut head = format!(
        "POST /v1/pair HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {ORIGIN}\r\nContent-Type: application/json\r\nContent-Length: 1000\r\n\r\n"
    )
    .into_bytes();
    head.extend(std::iter::repeat_n(b' ', 1000));
    let started = Instant::now();
    {
        use std::io::Write;
        let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
        // The head at once, then the body a byte at a time.
        let split = head.len() - 1000;
        slow.write_all(&head[..split]).unwrap();
        let mut dropped = false;
        for b in &head[split..] {
            if started.elapsed() > Duration::from_secs(3) {
                break;
            }
            if slow.write_all(&[*b]).is_err() {
                dropped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(dropped, "the slow body was never dropped");
    }
    assert!(started.elapsed() < Duration::from_secs(2));
    let reply = call(port, "GET", "/v1/status", &[], None);
    assert_eq!(reply.status, 200, "{}", reply.body);
    companion.close();
}

#[test]
fn binds_only_to_loopback() {
    let dir = TempDir::new();
    let companion = bare_companion(&dir, Duration::from_secs(5), 4);
    assert_eq!(
        companion.addr.ip(),
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    );
    companion.close();
}

#[cfg(unix)]
#[test]
fn a_page_that_stops_reading_stops_the_run_and_its_engine() {
    // The engine floods stdout with text events and keeps its pid in a file.
    let line = format!(
        r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{}"}}]}}}}"#,
        "x".repeat(4000)
    );
    let script = format!(
        "read -r _ || true\necho '{{\"type\":\"system\",\"subtype\":\"init\"}}'\nyes '{line}' &\necho $! > \"$(dirname \"$0\")/flood.pid\"\nwait"
    );
    let w = world(&script);
    let auth = w.auth();
    let body = run_body("run-flood").to_string();
    let mut stream = TcpStream::connect(("127.0.0.1", w.port())).unwrap();
    write!(
        stream,
        "POST /v1/runs HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {ORIGIN}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        w.port(),
        body.len()
    )
    .unwrap();
    // Never read; keep the connection open.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !w
        .log
        .lock()
        .unwrap()
        .contains(&"ended run-flood".to_string())
    {
        assert!(Instant::now() < deadline, "the run did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
    let pid = std::fs::read_to_string(w.dir.0.join("flood.pid")).unwrap();
    let pid: i32 = pid.trim().parse().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    // SAFETY: signal 0 only checks that the pid exists.
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(Instant::now() < deadline, "the engine still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(stream);
}

#[test]
fn a_run_that_arrives_while_closing_is_refused() {
    let w = world(OK_SCRIPT);
    let auth = w.auth();
    let body = run_body("run-late").to_string();
    let mut stream = TcpStream::connect(("127.0.0.1", w.port())).unwrap();
    // The head now, so the connection is taken; the body after close began.
    write!(
        stream,
        "POST /v1/runs HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {ORIGIN}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        w.port(),
        body.len()
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    w.companion.inner.stop.store(true, Ordering::SeqCst);
    stream.write_all(body.as_bytes()).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.starts_with("HTTP/1.1 409 "), "{text}");
    assert!(text.contains("The companion is stopping."), "{text}");
    assert!(!w.log.lock().unwrap().iter().any(|l| l == "start run-late"));
}

// --- account pairing and the Allow prompt -------------------------------

/// What the fake API saw: path, Authorization header and JSON body.
type Seen = Arc<Mutex<Vec<(String, String, Value)>>>;

/// A fake nocal API on 127.0.0.1 that answers every request with
/// `answer(body)`. Returns its base URL and what it saw.
fn fake_api_server(answer: impl Fn(&Value) -> (u16, Value) + Send + 'static) -> (String, Seen) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let seen: Seen = Arc::new(Mutex::new(vec![]));
    let saw = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut bytes = Vec::new();
            let mut chunk = [0u8; 4096];
            let (head, body) = loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break (String::new(), Vec::new());
                }
                bytes.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&bytes).into_owned();
                if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                    let length: usize = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse().ok())?
                        })
                        .unwrap_or(0);
                    if rest.len() >= length {
                        break (head.to_string(), rest.as_bytes()[..length].to_vec());
                    }
                }
            };
            let path = head.split(' ').nth(1).unwrap_or("").to_string();
            let auth = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("authorization")
                        .then(|| v.trim().to_string())
                })
                .unwrap_or_default();
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let (status, reply) = answer(&body);
            saw.lock().unwrap().push((path, auth, body));
            let text = reply.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (url, seen)
}

/// A code as the API makes them: 43 base64url characters.
const API_CODE: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ";

fn pair_account(w: &World, origin: &str) -> Reply {
    call(
        w.port(),
        "POST",
        "/v1/pair/account",
        &[("Origin", origin)],
        Some(&json!({ "code": API_CODE }).to_string()),
    )
}

fn error_of(reply: &Reply) -> (u16, Value) {
    (reply.status, reply.json()["error"]["code"].clone())
}

fn paired_with(w: &World, token: &str, origin: &str) -> bool {
    let auth = format!("Bearer {token}");
    call(
        w.port(),
        "GET",
        "/v1/status",
        &[("Origin", origin), ("Authorization", &auth)],
        None,
    )
    .json()["paired"]
        == true
}

#[test]
fn account_pairing_pairs_when_the_api_says_this_origin() {
    let w = world(OK_SCRIPT);
    let (url, seen) = fake_api_server(|_| (200, json!({ "origin": ORIGIN })));
    *w.api_url.lock().unwrap() = Some(url);
    let res = pair_account(&w, ORIGIN);
    assert_eq!(res.status, 200, "{}", res.body);
    let token = res.json()["token"].as_str().unwrap().to_string();
    assert!(token.starts_with("nca_") && token.len() == 47);
    assert!(paired_with(&w, &token, ORIGIN));
    assert!(!paired_with(&w, &token, "https://go.nocal.app"));
    // The API got the code and the sha256 of the token, with the CLI's login.
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, "/agent/companion/pair-codes/redeem/");
    assert_eq!(seen[0].1, "Bearer nocal_test_login");
    assert_eq!(
        seen[0].2,
        json!({ "code": API_CODE, "token_sha256": sha256(&token) })
    );
    let log = w.log.lock().unwrap();
    assert!(log.contains(&format!("paired {ORIGIN} (account)")));
    assert!(
        log.iter()
            .all(|l| !l.contains(&token) && !l.contains(API_CODE))
    );
}

#[test]
fn account_pairing_refuses_a_code_made_on_another_origin() {
    let w = world(OK_SCRIPT);
    let (url, _) = fake_api_server(|_| (200, json!({ "origin": "https://go.nocal.app" })));
    *w.api_url.lock().unwrap() = Some(url);
    let res = pair_account(&w, ORIGIN);
    assert_eq!(error_of(&res), (400, json!("invalid_pair_code")));
    // Nothing new was saved: only the world's own pairing.
    let state = crate::agent::pairing::read_state(&w.dir.0.join("config")).unwrap();
    assert_eq!(state.tokens.len(), 1);
}

#[test]
fn account_pairing_maps_api_errors() {
    let cases = [
        (
            403,
            json!({"error_code": "account_mismatch"}),
            (403, "account_mismatch"),
        ),
        (
            404,
            json!({"error_code": "invalid_pair_code"}),
            (400, "invalid_pair_code"),
        ),
        (
            401,
            json!({"detail": "Invalid token."}),
            (409, "not_logged_in"),
        ),
        (
            403,
            json!({"errors": [{"code": "insufficient_scope", "detail": "Missing required scope: agent:run"}]}),
            (409, "not_logged_in"),
        ),
        (500, json!({}), (502, "api_unreachable")),
        (200, json!({}), (502, "api_unreachable")),
    ];
    for (status, body, (want_status, want_code)) in cases {
        let w = world(OK_SCRIPT);
        let (url, _) = fake_api_server(move |_| (status, body.clone()));
        *w.api_url.lock().unwrap() = Some(url);
        let res = pair_account(&w, ORIGIN);
        assert_eq!(
            error_of(&res),
            (want_status, json!(want_code)),
            "API {status}: {}",
            res.body
        );
        assert!(
            w.log
                .lock()
                .unwrap()
                .contains(&format!("account pair refused for {ORIGIN}: {want_code}"))
        );
    }
}

#[test]
fn account_pairing_needs_a_login_and_a_reachable_api() {
    let w = world(OK_SCRIPT);
    // No saved login.
    let res = pair_account(&w, ORIGIN);
    assert_eq!(error_of(&res), (409, json!("not_logged_in")));
    // A login, but nothing listens at the API URL.
    let closed = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://127.0.0.1:{}", closed.local_addr().unwrap().port());
    drop(closed);
    *w.api_url.lock().unwrap() = Some(url);
    let res = pair_account(&w, ORIGIN);
    assert_eq!(error_of(&res), (502, json!("api_unreachable")));
    // A code that is not one is refused before the API is called.
    let (url, seen) = fake_api_server(|_| (200, json!({ "origin": ORIGIN })));
    *w.api_url.lock().unwrap() = Some(url);
    let bad = call(
        w.port(),
        "POST",
        "/v1/pair/account",
        &[],
        Some(r#"{"code":"short"}"#),
    );
    assert_eq!(error_of(&bad), (400, json!("invalid_pair_code")));
    let missing = call(w.port(), "POST", "/v1/pair/account", &[], Some("{}"));
    assert_eq!(error_of(&missing), (400, json!("bad_request")));
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn account_pairing_answers_within_its_budget() {
    let w = world(OK_SCRIPT);
    // The API answers yes, but only after the 500 ms budget.
    let (url, seen) = fake_api_server(|_| {
        std::thread::sleep(Duration::from_millis(1500));
        (200, json!({ "origin": ORIGIN }))
    });
    *w.api_url.lock().unwrap() = Some(url);
    let started = Instant::now();
    let res = pair_account(&w, ORIGIN);
    assert_eq!(error_of(&res), (502, json!("api_unreachable")));
    assert!(started.elapsed() < Duration::from_millis(1200));
    // The late yes pairs nothing.
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(seen.lock().unwrap().len(), 1);
    let state = crate::agent::pairing::read_state(&w.dir.0.join("config")).unwrap();
    assert_eq!(state.tokens.len(), 1);
}

#[test]
fn pair_routes_refuse_other_origins() {
    let w = world(OK_SCRIPT);
    let (url, seen) = fake_api_server(|_| (200, json!({ "origin": "https://evil.com" })));
    *w.api_url.lock().unwrap() = Some(url);
    let account = pair_account(&w, "https://evil.com");
    assert_eq!(error_of(&account), (403, json!("forbidden")));
    assert_eq!(account.header("access-control-allow-origin"), None);
    let prompt = call(
        w.port(),
        "POST",
        "/v1/pair/prompt",
        &[("Origin", "https://evil.com")],
        Some("{}"),
    );
    assert_eq!(error_of(&prompt), (403, json!("forbidden")));
    assert!(seen.lock().unwrap().is_empty());
    assert!(w.prompter.asked.lock().unwrap().is_empty());
}

fn pair_prompt(port: u16) -> Reply {
    call(port, "POST", "/v1/pair/prompt", &[], Some("{}"))
}

#[test]
fn prompt_allow_pairs_the_origin() {
    let w = world(OK_SCRIPT);
    let res = pair_prompt(w.port());
    assert_eq!(res.status, 200, "{}", res.body);
    let token = res.json()["token"].as_str().unwrap().to_string();
    assert!(paired_with(&w, &token, ORIGIN));
    assert_eq!(*w.prompter.asked.lock().unwrap(), vec![ORIGIN.to_string()]);
    let log = w.log.lock().unwrap();
    assert!(log.contains(&format!("paired {ORIGIN} (prompt)")));
    assert!(log.iter().all(|l| !l.contains(&token)));
}

#[test]
fn prompt_deny_then_cooldown_for_that_origin_only() {
    let w = world(OK_SCRIPT);
    *w.prompter.answer.lock().unwrap() = PromptAnswer::Deny;
    assert_eq!(
        error_of(&pair_prompt(w.port())),
        (403, json!("prompt_denied"))
    );
    *w.prompter.answer.lock().unwrap() = PromptAnswer::Allow;
    assert_eq!(
        error_of(&pair_prompt(w.port())),
        (429, json!("prompt_cooldown"))
    );
    assert_eq!(w.prompter.asked.lock().unwrap().len(), 1);
    // Another allowed origin may still ask.
    let other = call(
        w.port(),
        "POST",
        "/v1/pair/prompt",
        &[("Origin", "https://go.nocal.app")],
        Some("{}"),
    );
    assert_eq!(other.status, 200, "{}", other.body);
}

#[test]
fn prompt_timeout_counts_as_deny() {
    let w = world(OK_SCRIPT);
    // Answers Allow, but only after the 300 ms timeout.
    *w.prompter.delay.lock().unwrap() = Duration::from_millis(800);
    let res = pair_prompt(w.port());
    assert_eq!(error_of(&res), (403, json!("prompt_denied")));
    // The late Allow pairs nothing.
    std::thread::sleep(Duration::from_millis(700));
    let state = crate::agent::pairing::read_state(&w.dir.0.join("config")).unwrap();
    assert_eq!(state.tokens.len(), 1);
    assert_eq!(
        error_of(&pair_prompt(w.port())),
        (429, json!("prompt_cooldown"))
    );
}

#[test]
fn one_prompt_at_a_time() {
    let w = world(OK_SCRIPT);
    *w.prompter.delay.lock().unwrap() = Duration::from_millis(200);
    let port = w.port();
    let first = std::thread::spawn(move || pair_prompt(port));
    std::thread::sleep(Duration::from_millis(80));
    let second = call(
        port,
        "POST",
        "/v1/pair/prompt",
        &[("Origin", "https://go.nocal.app")],
        Some("{}"),
    );
    assert_eq!(error_of(&second), (409, json!("prompt_busy")));
    assert_eq!(first.join().unwrap().status, 200);
    // Free again once the first prompt is answered.
    *w.prompter.delay.lock().unwrap() = Duration::ZERO;
    assert_eq!(pair_prompt(port).status, 200);
}

#[test]
fn prompt_unavailable_is_501_and_not_listed() {
    let w = world(OK_SCRIPT);
    w.prompter.available.store(false, Ordering::SeqCst);
    let status = call(w.port(), "GET", "/v1/status", &[], None).json();
    assert_eq!(status["pair_methods"], json!(["link", "account"]));
    assert_eq!(
        error_of(&pair_prompt(w.port())),
        (501, json!("prompt_unavailable"))
    );
    assert!(w.prompter.asked.lock().unwrap().is_empty());
    // A prompt that fails to show is 501 too, with no cooldown.
    w.prompter.available.store(true, Ordering::SeqCst);
    *w.prompter.answer.lock().unwrap() = PromptAnswer::Unavailable;
    assert_eq!(
        error_of(&pair_prompt(w.port())),
        (501, json!("prompt_unavailable"))
    );
    *w.prompter.answer.lock().unwrap() = PromptAnswer::Allow;
    assert_eq!(pair_prompt(w.port()).status, 200);
}

// --- permission requests ----------------------------------------------------

/// A fake Claude Code that asks to run `npm test`, logs what it reads to
/// `stdin.log`, then ends with the answer as its result. It ignores
/// SIGTERM, so a stop's denial still reaches the log.
#[cfg(unix)]
const ASK_SCRIPT: &str = r#"trap '' TERM
log="$(dirname "$0")/stdin.log"
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"type":"control_response","response":{"subtype":"success","request_id":"nocal_init","response":{}}}'
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"type":"system","subtype":"init","model":"claude-test"}'
echo '{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"npm test"},"tool_use_id":"tu1"}}'
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"type":"result","subtype":"success","is_error":false,"result":"answered"}'"#;

/// The behavior the fake engine got for its ask.
#[cfg(unix)]
fn answer_seen(w: &World) -> Option<String> {
    let log = std::fs::read_to_string(w.dir.0.join("stdin.log")).ok()?;
    let line: Value = serde_json::from_str(log.lines().nth(2)?).ok()?;
    line["response"]["response"]["behavior"]
        .as_str()
        .map(str::to_string)
}

/// Starts a run on a thread, reads its stream up to the permission event,
/// and returns that event and a join for the rest of the stream.
#[cfg(unix)]
fn run_until_ask(
    w: &World,
    run_id: &str,
) -> (Value, TcpStream, std::thread::JoinHandle<Vec<Value>>) {
    use std::io::BufRead;
    let body = run_body(run_id).to_string();
    let mut stream = TcpStream::connect(("127.0.0.1", w.port())).unwrap();
    write!(
        stream,
        "POST /v1/runs HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {ORIGIN}\r\nAuthorization: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        w.port(),
        w.auth(),
        body.len()
    )
    .unwrap();
    let keep = stream.try_clone().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        // Chunked NDJSON: each event line is its own chunk.
        let mut events = vec![];
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            // Chunk sizes such as `10` parse as numbers: keep objects only.
            if let Ok(event @ Value::Object(_)) = serde_json::from_str::<Value>(line.trim()) {
                if event["type"] == "permission" {
                    let _ = tx.send(event.clone());
                }
                events.push(event);
            }
            line.clear();
        }
        events
    });
    let ask = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("no permission event");
    (ask, keep, handle)
}

#[cfg(unix)]
fn answer(w: &World, run_id: &str, id: &str, body: &str) -> Reply {
    call(
        w.port(),
        "POST",
        &format!("/v1/runs/{run_id}/permissions/{id}"),
        &[("Authorization", &w.auth())],
        Some(body),
    )
}

#[cfg(unix)]
#[test]
fn a_permission_event_is_streamed_and_answered() {
    for allow in [true, false] {
        let w = world(ASK_SCRIPT);
        let (ask, _keep, rest) = run_until_ask(&w, "run-ask");
        assert_eq!(
            ask,
            json!({"type":"permission","id":"p1","tool":"Bash","title":"Run a command","detail":"npm test","rule":{"kind":"command","prefix":"npm test"},"ruleLabel":"Allow `npm test` commands in this conversation"})
        );
        // A bad body is refused and leaves the request open.
        let bad = answer(&w, "run-ask", "p1", r#"{"allow":"yes"}"#);
        assert_eq!(
            (bad.status, bad.json()["error"]["code"].clone()),
            (400, json!("bad_request"))
        );
        // Another run's id is unknown.
        let other = answer(&w, "run-other", "p1", r#"{"allow":true}"#);
        assert_eq!(
            (other.status, other.json()["error"]["code"].clone()),
            (404, json!("no_request"))
        );
        // A page on another allowed origin, paired too, did not start
        // the run: 404.
        let other_token = crate::agent::pairing::new_token();
        crate::agent::pairing::save_token(
            &w.dir.0.join("config"),
            &other_token,
            "https://go.nocal.app",
            crate::auth::session::now_ms(),
        )
        .unwrap();
        let elsewhere = call(
            w.port(),
            "POST",
            "/v1/runs/run-ask/permissions/p1",
            &[
                ("Authorization", &format!("Bearer {other_token}")),
                ("Origin", "https://go.nocal.app"),
            ],
            Some(r#"{"allow":true}"#),
        );
        assert_eq!(
            (elsewhere.status, elsewhere.json()["error"]["code"].clone()),
            (404, json!("no_request")),
            "{}",
            elsewhere.body
        );
        let ok = answer(&w, "run-ask", "p1", &json!({ "allow": allow }).to_string());
        assert_eq!(ok.status, 204, "{}", ok.body);
        // Answered once only.
        let twice = answer(&w, "run-ask", "p1", r#"{"allow":true}"#);
        assert_eq!(
            (twice.status, twice.json()["error"]["code"].clone()),
            (404, json!("no_request"))
        );
        let events = rest.join().unwrap();
        let last = events.last().unwrap();
        assert_eq!(
            (last["type"].clone(), last["ok"].clone()),
            (json!("done"), json!(true))
        );
        let want = if allow { "allow" } else { "deny" };
        assert_eq!(answer_seen(&w).as_deref(), Some(want));
        // The run is over: its ids are gone.
        let after = answer(&w, "run-ask", "p1", r#"{"allow":true}"#);
        assert_eq!(after.status, 404);
    }
}

#[cfg(unix)]
#[test]
fn a_permission_route_needs_pairing() {
    let w = world(OK_SCRIPT);
    let res = call(
        w.port(),
        "POST",
        "/v1/runs/run-1/permissions/p1",
        &[],
        Some(r#"{"allow":true}"#),
    );
    assert_eq!(res.status, 401, "{}", res.body);
    let res = call(
        w.port(),
        "POST",
        "/v1/runs/run-1/permissions/p1",
        &[("Authorization", &w.auth()), ("Origin", "https://evil.com")],
        Some(r#"{"allow":true}"#),
    );
    assert_eq!(res.status, 403, "{}", res.body);
}

#[cfg(unix)]
#[test]
fn stop_denies_an_open_permission_request() {
    let w = world(ASK_SCRIPT);
    let (_, _keep, rest) = run_until_ask(&w, "run-ask-stop");
    let stop = call(
        w.port(),
        "POST",
        "/v1/runs/run-ask-stop/stop",
        &[("Authorization", &w.auth())],
        Some("{}"),
    );
    assert_eq!(stop.status, 204);
    let events = rest.join().unwrap();
    // The fake ends with a result after the denial; a result counts even
    // after a stop.
    assert_eq!(events.last().unwrap()["type"], "done", "{events:?}");
    assert_eq!(answer_seen(&w).as_deref(), Some("deny"));
    assert_eq!(
        answer(&w, "run-ask-stop", "p1", r#"{"allow":true}"#).status,
        404
    );
}

#[cfg(unix)]
#[test]
fn a_dropped_stream_denies_an_open_permission_request() {
    let w = world(ASK_SCRIPT);
    let (_, keep, rest) = run_until_ask(&w, "run-ask-drop");
    keep.shutdown(std::net::Shutdown::Both).unwrap();
    drop(keep);
    rest.join().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !w
        .log
        .lock()
        .unwrap()
        .contains(&"ended run-ask-drop".to_string())
    {
        assert!(Instant::now() < deadline, "the run did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(answer_seen(&w).as_deref(), Some("deny"));
}

#[test]
fn validate_start_reads_mode_rules_work_dir_and_wall() {
    let dir = if cfg!(windows) {
        r"C:\project"
    } else {
        "/tmp/project"
    };
    let api = vec!["http://localhost:8000".to_string()];
    let check = |change: Value| {
        let mut body = run_body("r").as_object().unwrap().clone();
        for (k, v) in change.as_object().unwrap() {
            body.insert(k.clone(), v.clone());
        }
        validate_start(&body, &api)
    };
    let ok = check(json!({
        "mode": "auto",
        "allowRules": [{"kind": "edits"}, {"kind": "someday"}, {"kind": "command", "prefix": "npm test"}],
        "workDir": dir,
        "wallSeconds": 99_999,
    }))
    .unwrap();
    assert_eq!(ok.mode, Mode::Auto);
    assert_eq!(
        ok.allow_rules,
        [
            Rule::Edits,
            Rule::Command {
                prefix: "npm test".into()
            }
        ]
    );
    assert_eq!(ok.work_dir.as_deref(), Some(std::path::Path::new(dir)));
    assert_eq!(ok.wall_seconds, Some(MAX_WALL_SECONDS));
    assert!(!ok.pause_wall_while_waiting);
    assert!(
        check(json!({"pauseWallWhileWaiting": true}))
            .unwrap()
            .pause_wall_while_waiting
    );
    // Nulls are the defaults.
    let ok = check(json!({"mode": null, "allowRules": null, "workDir": null, "wallSeconds": null, "pauseWallWhileWaiting": null}))
        .unwrap();
    assert_eq!(
        (
            ok.mode,
            ok.allow_rules.len(),
            ok.work_dir,
            ok.wall_seconds,
            ok.pause_wall_while_waiting
        ),
        (Mode::Ask, 0, None, None, false)
    );
    let err = |change: Value| check(change).unwrap_err();
    assert_eq!(
        err(json!({"mode": "yolo"})),
        "mode must be ask, acceptEdits or auto."
    );
    assert_eq!(
        err(json!({"allowRules": {"kind": "edits"}})),
        "allowRules must be a list of at most 200 rules."
    );
    for dir in [json!("relative"), json!(""), json!(5), json!("/a\u{0}b")] {
        assert_eq!(
            err(json!({ "workDir": dir })),
            "workDir must be an absolute folder path."
        );
    }
    for pause in [json!(1), json!("true"), json!({})] {
        assert_eq!(
            err(json!({ "pauseWallWhileWaiting": pause })),
            "pauseWallWhileWaiting must be true or false."
        );
    }
    for wall in [json!(0), json!(1.5), json!("60")] {
        assert_eq!(
            err(json!({ "wallSeconds": wall })),
            "wallSeconds must be a whole number of seconds."
        );
    }
}

#[cfg(unix)]
#[test]
fn a_permission_answer_takes_scope_and_message() {
    let w = world(ASK_SCRIPT);
    let (_ask, _keep, rest) = run_until_ask(&w, "run-scope");
    for bad in [
        r#"{"allow":true,"scope":"forever"}"#,
        r#"{"allow":true,"scope":5}"#,
        r#"{"allow":false,"message":5}"#,
    ] {
        let res = answer(&w, "run-scope", "p1", bad);
        assert_eq!(
            (res.status, res.json()["error"]["code"].clone()),
            (400, json!("bad_request")),
            "{bad}"
        );
    }
    let long = json!({"allow": false, "message": "x".repeat(4001)}).to_string();
    assert_eq!(answer(&w, "run-scope", "p1", &long).status, 400);
    let ok = answer(
        &w,
        "run-scope",
        "p1",
        r#"{"allow":true,"scope":"conversation"}"#,
    );
    assert_eq!(ok.status, 204, "{}", ok.body);
    let events = rest.join().unwrap();
    let last = events.last().unwrap();
    assert_eq!(last["type"], "done");
    assert_eq!(
        last["allowRules"],
        json!([{"kind": "command", "prefix": "npm test"}])
    );
    assert_eq!(answer_seen(&w).as_deref(), Some("allow"));
}

#[test]
fn workdirs_lists_recent_folders_for_a_paired_page() {
    let w = world(OK_SCRIPT);
    // Not paired: refused.
    let res = call(w.port(), "GET", "/v1/workdirs", &[], None);
    assert_eq!(res.status, 401, "{}", res.body);
    let empty = call(
        w.port(),
        "GET",
        "/v1/workdirs",
        &[("Authorization", &w.auth())],
        None,
    );
    assert_eq!((empty.status, empty.json()), (200, json!({"folders": []})));
    // A Claude Code session in the fake home.
    let home = w.dir.0.join("home");
    let project = w.dir.0.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let sessions = home.join(".claude/projects/-project");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("s.jsonl"),
        json!({"cwd": project}).to_string(),
    )
    .unwrap();
    let res = call(
        w.port(),
        "GET",
        "/v1/workdirs",
        &[("Authorization", &w.auth())],
        None,
    );
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(
        res.json()["folders"][0]["path"],
        json!(project.display().to_string())
    );
    assert!(
        res.json()["folders"][0]["lastUsed"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );
    let res = call(
        w.port(),
        "GET",
        "/v1/workdirs",
        &[("Authorization", &w.auth()), ("Origin", "https://evil.com")],
        None,
    );
    assert_eq!(res.status, 403, "{}", res.body);
}
