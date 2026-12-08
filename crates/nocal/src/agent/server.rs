//! The local agent companion: a small HTTP server on 127.0.0.1 that lets
//! the nocal web app run nocal's agent through Claude Code, Codex or
//! Gemini CLI on this computer.
//!
//! Every request must come from an allowed web origin, name this server in
//! its Host header, and (except status and the pair routes) carry a paired
//! token. A run
//! takes only the run token, MCP URL, prompts and model from the page; the
//! CLI's flags are fixed in nocal-harness.
//!
//! | Route | Auth | Answer |
//! | `GET /v1/status[?nonce=][&pairNonce=]` | origin | `{companion, version, paired, pair_methods, features, proofs?, pairProofs?}` |
//! | `POST /v1/pair` `{code}` (half A) | origin | `{token}` |
//! | `POST /v1/pair/account` `{code}` (an API pair code) | origin | `{token}` |
//! | `POST /v1/pair/prompt` `{}` | origin | `{token}` after the user clicks Allow |
//! | `GET /v1/harnesses[?force=1]` | token | `LocalHarness[]` |
//! | `POST /v1/runs` StartRequest | token | NDJSON `LocalAgentEvent`s, `done` last |
//! | `POST /v1/runs/<id>/stop` | token | 204 |
//! | `POST /v1/runs/<id>/permissions/<pid>` `{allow, scope?, message?}` | token | 204; 404 `no_request` |
//! | `GET /v1/workdirs` | token | `{folders: [{path, lastUsed}]}` |
//!
//! Errors are `{"error":{"code","message"}}`. /v1 only grows.
//!
//! A run asks before a shell command, a file write, a web request or
//! another MCP server's tool: the stream sends a `permission` event
//! (`{type, id, tool, title, detail}`) and the run waits for the answer on
//! the permissions route. Stopping the run, its budget running out or the
//! stream closing denies every open request.
//!
//! `pair_methods` lists the ways this build can pair: `link` (the pair
//! link from `nocal agent pair`), `account` (the page and the CLI's login
//! are the same nocal user, checked through the API) and `prompt` (a native
//! Allow prompt; listed only where this computer can show one).
//!
//! The HTTP/1.1 server is hand-written and small: one request per
//! connection, a bounded head and body, read timeouts, and a cap on open
//! connections. It binds 127.0.0.1 only.

use super::account::{ApiFn, redeem as redeem_account_code};
use super::origins::{host_allowed, mcp_url_allowed, origin_allowed};
use super::pairing::{
    PairResult, bearer, new_token, nonce_ok, pair_code_proofs, pairing_proofs, redeem_pair_code,
    save_token, sha256, token_valid,
};
use super::prompt::{PromptAnswer, Prompter};
use nocal_harness::program::Located;
use nocal_harness::{
    CODE_MISSING, Harness, LocalAgentEvent, LocalHarness, MAX_WALL_SECONDS, Mode, Rule, RunControl,
    RunSetup, Scope, StartRequest, WorkDir,
};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long a detection result is reused before the CLIs are checked again.
pub const DETECT_CACHE_MS: f64 = 10.0 * 60.0 * 1000.0;
/// The largest request body. A system prompt plus a week packet fits easily.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_PROMPT_CHARS: usize = 400_000;
/// The most rules a start request may carry.
const MAX_ALLOW_RULES: usize = 200;
/// The longest `workDir`, in bytes.
const MAX_WORK_DIR_BYTES: usize = 4096;
/// The longest deny message, in characters.
const MAX_MESSAGE_CHARS: usize = 4000;
/// What this companion can do beyond 0.6.0, for `GET /v1/status`.
pub const FEATURES: &[&str] = &[
    "toolEvents",
    "permissionScopes",
    "modes",
    "workDir",
    "workdirs",
    "waitWithoutLimit",
];
/// The longest run budget a page may ask for. The API gives 420 s.
pub const MAX_BUDGET_SECONDS: u64 = 1800;
/// Runs at once. The API allows one running run per person anyway.
pub const DEFAULT_MAX_RUNS: usize = 1;
/// The largest request head (Node's default too).
const MAX_HEAD_BYTES: usize = 16 * 1024;
/// Open connections at once; more are dropped (Node's `maxConnections`).
const MAX_CONNECTIONS: usize = 64;
/// How long a client may take to send its whole request, head and body
/// (Node's `headersTimeout` is 60 s too). One deadline for the whole
/// request, so a client that sends a byte now and then can't hold a thread.
const REQUEST_DEADLINE: Duration = Duration::from_secs(60);
/// How long one write to the client may take.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one streamed event may take to write. A page that stops
/// reading is treated as gone, so the run is stopped and its output does
/// not pile up.
const STREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long `close` waits for runs to report and clean up.
const CLOSE_WAIT: Duration = Duration::from_secs(4);
/// After a Don't Allow, the same origin can't prompt again for this long.
pub const PROMPT_COOLDOWN_MS: f64 = 30_000.0;

pub type DetectFn = dyn Fn() -> Vec<LocalHarness> + Send + Sync;
pub type LocateFn = dyn Fn(Harness) -> Option<Located> + Send + Sync;
pub type DefaultModelFn = dyn Fn(Harness) -> Option<String> + Send + Sync;
pub type LogFn = dyn Fn(&str) + Send + Sync;
pub type WorkDirsFn = dyn Fn() -> Vec<WorkDir> + Send + Sync;

pub struct CompanionOptions {
    /// 0 lets the OS pick (tests).
    pub port: u16,
    pub config_dir: PathBuf,
    /// Exact web origins that may call the companion.
    pub allowed_origins: Vec<String>,
    /// API base URLs whose `/mcp` a run may use, beyond the default API.
    pub api_urls: Vec<String>,
    /// The folder that holds one private folder per run.
    pub runs_dir: PathBuf,
    /// The folder each run works in when the start request names none.
    /// None means the user's home folder.
    pub work_dir: Option<PathBuf>,
    /// The recent project folders, for `GET /v1/workdirs`
    /// (`nocal_harness::recent_work_dirs`).
    pub work_dirs: Arc<WorkDirsFn>,
    pub version: String,
    pub detect: Arc<DetectFn>,
    /// How to start a CLI. None when it is not installed.
    pub locate: Arc<LocateFn>,
    /// The user's default model in a CLI's own config, for a run with no
    /// model (`nocal_harness::default_model`).
    pub default_model: Arc<DefaultModelFn>,
    /// The clock, in ms since the epoch.
    pub now: fn() -> f64,
    pub max_runs: usize,
    pub log: Arc<LogFn>,
    /// An API client with the CLI's saved login, for account pairing.
    pub api: Arc<ApiFn>,
    /// The Allow prompt (a fake in tests).
    pub prompter: Arc<dyn Prompter>,
    /// How long the Allow prompt waits for an answer.
    pub prompt_timeout: Duration,
    /// The most time account pairing may wait for the API.
    pub redeem_timeout: Duration,
}

struct DetectCache {
    /// Bumped by every finished detection.
    generation: u64,
    result: Option<(f64, Vec<LocalHarness>)>,
}

struct Inner {
    opts: CompanionOptions,
    port: u16,
    /// Each running run: its control and the origin that started it.
    running: Mutex<HashMap<String, (RunControl, String)>>,
    detect_cache: Mutex<DetectCache>,
    detecting: Mutex<()>,
    connections: AtomicUsize,
    request_deadline: Duration,
    max_connections: usize,
    stop: AtomicBool,
    closed: (Mutex<bool>, Condvar),
    /// True while an Allow prompt is open.
    prompting: Arc<AtomicBool>,
    /// When each origin may prompt again after a Don't Allow (ms).
    prompt_cooldown: Mutex<HashMap<String, f64>>,
}

/// A running companion.
pub struct Companion {
    pub port: u16,
    /// The address the listener is bound to (always 127.0.0.1).
    pub addr: std::net::SocketAddr,
    inner: Arc<Inner>,
    accept: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Companion {
    /// Stops every run (waiting a moment for them to clean up) and the
    /// listener.
    pub fn close(&self) {
        let inner = &self.inner;
        inner.stop.store(true, Ordering::SeqCst);
        for (control, _) in inner.running.lock().unwrap().values() {
            control.cancel();
        }
        let deadline = Instant::now() + CLOSE_WAIT;
        loop {
            {
                let running = inner.running.lock().unwrap();
                if running.is_empty() || Instant::now() >= deadline {
                    break;
                }
                // A run that got in while closing is stopped too.
                for (control, _) in running.values() {
                    control.cancel();
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Some(handle) = self.accept.lock().unwrap().take() {
            let _ = handle.join();
        }
        let (lock, cvar) = &inner.closed;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }

    /// Blocks until `close` has finished.
    pub fn wait(&self) {
        let (lock, cvar) = &self.inner.closed;
        let mut closed = lock.lock().unwrap();
        while !*closed {
            closed = cvar.wait(closed).unwrap();
        }
    }
}

/// Start listening on 127.0.0.1. A taken port is `io::ErrorKind::AddrInUse`.
pub fn start_companion(opts: CompanionOptions) -> std::io::Result<Companion> {
    start_companion_with(opts, REQUEST_DEADLINE, MAX_CONNECTIONS)
}

pub(crate) fn start_companion_with(
    opts: CompanionOptions,
    request_deadline: Duration,
    max_connections: usize,
) -> std::io::Result<Companion> {
    // Loopback only: never reachable from the network.
    let listener = TcpListener::bind(("127.0.0.1", opts.port))?;
    let addr = listener.local_addr()?;
    let port = addr.port();
    listener.set_nonblocking(true)?;
    let inner = Arc::new(Inner {
        opts,
        port,
        running: Mutex::new(HashMap::new()),
        detect_cache: Mutex::new(DetectCache {
            generation: 0,
            result: None,
        }),
        detecting: Mutex::new(()),
        connections: AtomicUsize::new(0),
        request_deadline,
        max_connections,
        stop: AtomicBool::new(false),
        closed: (Mutex::new(false), Condvar::new()),
        prompting: Arc::new(AtomicBool::new(false)),
        prompt_cooldown: Mutex::new(HashMap::new()),
    });
    let shared = inner.clone();
    let accept = std::thread::spawn(move || accept_loop(listener, shared));
    Ok(Companion {
        port,
        addr,
        inner,
        accept: Mutex::new(Some(accept)),
    })
}

fn accept_loop(listener: TcpListener, inner: Arc<Inner>) {
    while !inner.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if inner.connections.load(Ordering::SeqCst) >= inner.max_connections {
                    drop(stream);
                    continue;
                }
                inner.connections.fetch_add(1, Ordering::SeqCst);
                let inner = inner.clone();
                std::thread::spawn(move || {
                    handle_connection(stream, &inner);
                    inner.connections.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

// --- HTTP ---------------------------------------------------------------

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    /// Body bytes read together with the head.
    rest: Vec<u8>,
    /// When the whole request (head and body) must be in.
    deadline: Instant,
}

/// One read that waits no later than `deadline`. A passed deadline is a
/// timeout error.
fn read_by(stream: &mut TcpStream, buf: &mut [u8], deadline: Instant) -> std::io::Result<usize> {
    let left = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::TimedOut))?;
    stream.set_read_timeout(Some(left))?;
    stream.read(buf)
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Node keeps the first of these when a request repeats them, and joins
/// the others with ", ".
const SINGLE_HEADERS: &[&str] = &[
    "host",
    "authorization",
    "content-type",
    "content-length",
    "user-agent",
    "referer",
];

enum HeadError {
    /// The client went away or timed out: close without an answer.
    Gone,
    Bad,
    TooLarge,
}

fn read_head(stream: &mut TcpStream, deadline: Instant) -> Result<Request, HeadError> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        let n = read_by(stream, &mut chunk, deadline).map_err(|_| HeadError::Gone)?;
        if n == 0 {
            return Err(HeadError::Gone);
        }
        let from = buf.len().saturating_sub(3);
        buf.extend_from_slice(&chunk[..n]);
        if let Some(at) = buf[from..].windows(4).position(|w| w == b"\r\n\r\n") {
            break from + at;
        }
        if buf.len() > MAX_HEAD_BYTES {
            return Err(HeadError::TooLarge);
        }
    };
    if end > MAX_HEAD_BYTES {
        return Err(HeadError::TooLarge);
    }
    let rest = buf[end + 4..].to_vec();
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| HeadError::Bad)?;
    let mut lines = head.split("\r\n");
    let mut words = lines.next().unwrap_or("").split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(HeadError::Bad);
    };
    if method.is_empty()
        || !method.bytes().all(|b| b.is_ascii_uppercase())
        || !target.starts_with('/')
        || !version.starts_with("HTTP/1.")
    {
        return Err(HeadError::Bad);
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(HeadError::Bad)?;
        if name.is_empty() || name.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(HeadError::Bad);
        }
        let name = name.to_ascii_lowercase();
        let value = value.trim_matches([' ', '\t']).to_string();
        match headers.iter_mut().find(|(k, _)| *k == name) {
            Some(_) if SINGLE_HEADERS.contains(&name.as_str()) => {
                if name == "content-length" {
                    // Two different lengths is request smuggling.
                    let first = headers.iter().find(|(k, _)| *k == name).unwrap();
                    if first.1 != value {
                        return Err(HeadError::Bad);
                    }
                }
            }
            Some((_, existing)) => {
                existing.push_str(", ");
                existing.push_str(&value);
            }
            None => headers.push((name, value)),
        }
    }
    Ok(Request {
        method: method.to_string(),
        target: target.to_string(),
        headers,
        rest,
        deadline,
    })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        424 => "Failed Dependency",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        _ => "Internal Server Error",
    }
}

fn write_head(
    stream: &mut TcpStream,
    status: u16,
    headers: &[(String, String)],
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {}\r\n", reason(status));
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes())
}

/// Close after the answer. Shut the write side, then read what the client
/// still sends for a moment, so the close does not reset the connection
/// before the client has read the answer.
fn finish(mut stream: TcpStream) {
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut buf = [0u8; 8192];
    let mut drained = 0usize;
    while Instant::now() < deadline && drained < 2 * MAX_BODY_BYTES {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => drained += n,
        }
    }
}

/// What a handler answers.
enum Answer {
    Json(u16, Value),
    NoContent,
    /// The answer was written already (a run), or there is none.
    Done,
}

enum Failure {
    Http(u16, &'static str, String),
    /// An unexpected error: logged, answered with a plain 500.
    Internal(String),
    /// Close without an answer.
    Gone,
}

fn http(status: u16, code: &'static str, message: impl Into<String>) -> Failure {
    Failure::Http(status, code, message.into())
}

impl From<crate::errors::CliError> for Failure {
    fn from(err: crate::errors::CliError) -> Self {
        Failure::Internal(err.message)
    }
}

fn handle_connection(mut stream: TcpStream, inner: &Arc<Inner>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(READ_TIMEOUT));
    let deadline = Instant::now() + inner.request_deadline;
    let req = match read_head(&mut stream, deadline) {
        Ok(req) => req,
        Err(HeadError::Gone) => return,
        Err(HeadError::Bad) => {
            let _ = write_head(&mut stream, 400, &[]);
            return finish(stream);
        }
        Err(HeadError::TooLarge) => {
            let _ = write_head(&mut stream, 431, &[]);
            return finish(stream);
        }
    };
    let mut headers = vec![
        ("Cache-Control".to_string(), "no-store".to_string()),
        ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
    ];
    let result = handle(&req, &mut stream, &mut headers, inner);
    let (status, body) = match result {
        Ok(Answer::Done) | Err(Failure::Gone) => return,
        Ok(Answer::NoContent) => (204, None),
        Ok(Answer::Json(status, body)) => (status, Some(body)),
        Err(Failure::Http(status, code, message)) => (
            status,
            Some(json!({ "error": { "code": code, "message": message } })),
        ),
        Err(Failure::Internal(message)) => {
            (inner.opts.log)(&format!("error: {message}"));
            (
                500,
                Some(
                    json!({ "error": { "code": "error", "message": "The companion hit an error." } }),
                ),
            )
        }
    };
    let text = body.map(|b| crate::js::stringify(&b));
    if let Some(text) = &text {
        headers.push(("Content-Type".into(), "application/json".into()));
        headers.push(("Content-Length".into(), text.len().to_string()));
    }
    if write_head(&mut stream, status, &headers).is_ok()
        && let Some(text) = &text
    {
        let _ = stream.write_all(text.as_bytes());
    }
    finish(stream);
}

fn handle(
    req: &Request,
    stream: &mut TcpStream,
    headers: &mut Vec<(String, String)>,
    inner: &Arc<Inner>,
) -> Result<Answer, Failure> {
    let opts = &inner.opts;
    // Refuse before anything else, without CORS headers, so the page learns nothing.
    if !host_allowed(req.header("host"), inner.port) {
        return Err(http(403, "forbidden", "Wrong host."));
    }
    let origin = req.header("origin");
    if !origin_allowed(origin, &opts.allowed_origins) {
        return Err(http(
            403,
            "forbidden",
            "This page may not use the nocal agent companion.",
        ));
    }
    let origin = origin.unwrap_or_default().to_string();
    headers.push(("Access-Control-Allow-Origin".into(), origin.clone()));
    headers.push(("Vary".into(), "Origin".into()));

    let base = url::Url::parse(&format!("http://127.0.0.1:{}", inner.port)).expect("base URL");
    let url = base
        .join(&req.target)
        .map_err(|_| http(404, "not_found", "No such route."))?;
    let path = url.path().trim_end_matches('/').to_string();
    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };

    if req.method == "OPTIONS" {
        headers.push(("Access-Control-Allow-Methods".into(), "GET, POST".into()));
        headers.push((
            "Access-Control-Allow-Headers".into(),
            "Authorization, Content-Type".into(),
        ));
        headers.push(("Access-Control-Max-Age".into(), "600".into()));
        // Chrome's Private Network Access: an https page calling 127.0.0.1.
        if req.header("access-control-request-private-network") == Some("true") {
            headers.push(("Access-Control-Allow-Private-Network".into(), "true".into()));
        }
        return Ok(Answer::NoContent);
    }

    let paired = || {
        token_valid(
            &opts.config_dir,
            bearer(req.header("authorization")),
            &origin,
        )
    };

    if req.method == "GET" && path == "/v1/status" {
        let mut body = Map::new();
        body.insert("companion".into(), json!("nocal"));
        body.insert("version".into(), json!(opts.version));
        body.insert("paired".into(), json!(paired()?));
        body.insert("pair_methods".into(), json!(pair_methods(opts)));
        body.insert("features".into(), json!(FEATURES));
        // Proof that this is the companion the page paired with.
        if let Some(nonce) = param("nonce") {
            if !nonce_ok(&nonce) {
                return Err(http(
                    400,
                    "bad_request",
                    "nonce must be 16 to 128 URL-safe characters.",
                ));
            }
            body.insert(
                "proofs".into(),
                json!(pairing_proofs(&opts.config_dir, &origin, &nonce)?),
            );
        }
        // Proof that this is the companion that made the open pair code.
        if let Some(nonce) = param("pairNonce") {
            if !nonce_ok(&nonce) {
                return Err(http(
                    400,
                    "bad_request",
                    "pairNonce must be 16 to 128 URL-safe characters.",
                ));
            }
            body.insert(
                "pairProofs".into(),
                json!(pair_code_proofs(&opts.config_dir, &nonce, (opts.now)())?),
            );
        }
        return Ok(Answer::Json(200, Value::Object(body)));
    }
    if req.method == "POST" && path == "/v1/pair" {
        let body = read_json(req, stream)?;
        let code = match body.get("code") {
            Some(Value::String(code)) if crate::js::utf16_len(code) <= 200 => code,
            _ => return Err(http(400, "bad_request", "Send the pair code.")),
        };
        let result = redeem_pair_code(&opts.config_dir, code, &origin, (opts.now)())?;
        let PairResult::Ok(token) = result else {
            (opts.log)(&format!("pair refused for {origin}: {}", result.reason()));
            return Err(http(
                403,
                "pair_refused",
                "This pair code is wrong or has expired. Run `nocal agent pair` for a new one.",
            ));
        };
        (opts.log)(&format!("paired {origin} (link)"));
        return Ok(Answer::Json(200, json!({ "token": token })));
    }
    if req.method == "POST" && path == "/v1/pair/account" {
        return pair_account(req, stream, inner, &origin);
    }
    if req.method == "POST" && path == "/v1/pair/prompt" {
        return pair_prompt(req, stream, inner, &origin);
    }

    if !paired()? {
        return Err(http(
            401,
            "not_paired",
            "Pair this page first: run `nocal agent pair`.",
        ));
    }

    if req.method == "GET" && path == "/v1/harnesses" {
        let harnesses = detect(inner, param("force").as_deref() == Some("1"));
        return Ok(Answer::Json(
            200,
            serde_json::to_value(harnesses).unwrap_or(Value::Null),
        ));
    }
    if req.method == "GET" && path == "/v1/workdirs" {
        let folders = (opts.work_dirs)();
        return Ok(Answer::Json(200, json!({ "folders": folders })));
    }
    if req.method == "POST" && path == "/v1/runs" {
        return start_run(req, stream, headers, inner, &origin);
    }
    if req.method == "POST"
        && let Some(id) = path
            .strip_prefix("/v1/runs/")
            .and_then(|p| p.strip_suffix("/stop"))
        && !id.is_empty()
        && !id.contains('/')
    {
        if let Some((control, _)) = inner.running.lock().unwrap().get(id) {
            control.cancel();
        }
        return Ok(Answer::NoContent);
    }
    if req.method == "POST"
        && let Some((id, pid)) = path
            .strip_prefix("/v1/runs/")
            .and_then(|p| p.split_once("/permissions/"))
        && !id.is_empty()
        && !id.contains('/')
        && !pid.is_empty()
        && !pid.contains('/')
    {
        return answer_permission(req, stream, inner, &origin, id, pid);
    }
    Err(http(404, "not_found", "No such route."))
}

/// `POST /v1/runs/<id>/permissions/<pid>` `{"allow": bool, "scope"?:
/// "once"|"conversation", "message"?: string}`: the user's answer to a
/// run's permission request. 404 `no_request` when the run has
/// no such open request (unknown, answered already, or the run ended), and
/// when the run was started by another origin.
fn answer_permission(
    req: &Request,
    stream: &mut TcpStream,
    inner: &Arc<Inner>,
    origin: &str,
    run_id: &str,
    pid: &str,
) -> Result<Answer, Failure> {
    let body = read_json(req, stream)?;
    let Some(allow) = body.get("allow").and_then(Value::as_bool) else {
        return Err(http(400, "bad_request", "allow must be true or false."));
    };
    let scope = match body.get("scope") {
        None | Some(Value::Null) => Scope::Once,
        Some(Value::String(s)) if s == "once" => Scope::Once,
        Some(Value::String(s)) if s == "conversation" => Scope::Conversation,
        Some(_) => {
            return Err(http(
                400,
                "bad_request",
                "scope must be once or conversation.",
            ));
        }
    };
    let message = match body.get("message") {
        None | Some(Value::Null) => None,
        Some(Value::String(m)) if m.chars().count() <= MAX_MESSAGE_CHARS => Some(m.clone()),
        Some(_) => {
            return Err(http(
                400,
                "bad_request",
                "message must be text of at most 4000 characters.",
            ));
        }
    };
    let answer = nocal_harness::Answer {
        allow,
        scope,
        message,
    };
    let control = inner
        .running
        .lock()
        .unwrap()
        .get(run_id)
        .filter(|(_, started_by)| started_by == origin)
        .map(|(control, _)| control.clone());
    if control.is_some_and(|c| c.answer_with(pid, answer)) {
        let scope = if scope == Scope::Conversation {
            " for the conversation"
        } else {
            ""
        };
        (inner.opts.log)(&format!(
            "{} {pid} for {run_id}{scope}",
            if allow { "allowed" } else { "denied" }
        ));
        return Ok(Answer::NoContent);
    }
    Err(http(
        404,
        "no_request",
        "This run has no open permission request with that id.",
    ))
}

/// The ways this companion can pair a page.
fn pair_methods(opts: &CompanionOptions) -> Vec<&'static str> {
    let mut methods = vec!["link", "account"];
    if opts.prompter.available() {
        methods.push("prompt");
    }
    methods
}

/// `POST /v1/pair/account`: pair through the API, when the page and the
/// CLI's login are the same nocal user. The code and the token are never
/// logged.
fn pair_account(
    req: &Request,
    stream: &mut TcpStream,
    inner: &Arc<Inner>,
    origin: &str,
) -> Result<Answer, Failure> {
    let opts = &inner.opts;
    let body = read_json(req, stream)?;
    let code = match body.get("code") {
        Some(Value::String(code)) if crate::js::utf16_len(code) <= 200 => code,
        _ => return Err(http(400, "bad_request", "Send the pair code.")),
    };
    let refuse = |err: super::account::AccountError| {
        (opts.log)(&format!(
            "account pair refused for {origin}: {}",
            err.reason()
        ));
        let (status, code, message) = err.answer();
        http(status, code, message)
    };
    // The API makes 43-character base64url codes.
    if !nonce_ok(code) {
        return Err(refuse(super::account::AccountError::InvalidCode));
    }
    let token = new_token();
    let made_for =
        redeem_account_code(opts.api.clone(), code, &sha256(&token), opts.redeem_timeout)
            .map_err(refuse)?;
    // The code must have been made by a page on this origin.
    if made_for != origin {
        return Err(refuse(super::account::AccountError::InvalidCode));
    }
    save_token(&opts.config_dir, &token, origin, (opts.now)())?;
    (opts.log)(&format!("paired {origin} (account)"));
    Ok(Answer::Json(200, json!({ "token": token })))
}

/// Frees the prompt slot when the prompt ends, whatever way it ends.
struct PromptSlot(Arc<AtomicBool>);

impl Drop for PromptSlot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// `POST /v1/pair/prompt`: ask the user on this computer with a native
/// prompt. One prompt at a time; a Don't Allow (or no answer in time)
/// blocks the origin for PROMPT_COOLDOWN_MS.
fn pair_prompt(
    req: &Request,
    stream: &mut TcpStream,
    inner: &Arc<Inner>,
    origin: &str,
) -> Result<Answer, Failure> {
    let opts = &inner.opts;
    read_json(req, stream)?;
    if !opts.prompter.available() {
        return Err(http(
            501,
            "prompt_unavailable",
            "This computer can't show the Allow prompt. Run `nocal agent pair`.",
        ));
    }
    let now = (opts.now)();
    {
        let mut cooldown = inner.prompt_cooldown.lock().unwrap();
        cooldown.retain(|_, until| *until > now);
        if cooldown.contains_key(origin) {
            return Err(http(
                429,
                "prompt_cooldown",
                "The prompt was just declined. Try again in a moment.",
            ));
        }
    }
    if inner
        .prompting
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(http(
            409,
            "prompt_busy",
            "An Allow prompt is already open on this computer.",
        ));
    }
    let slot = PromptSlot(inner.prompting.clone());
    // The prompt runs on its own thread, so a prompt that does not close
    // in time still counts as Don't Allow here. The slot stays taken until
    // the prompt is gone.
    let (send, answer) = std::sync::mpsc::channel();
    let prompter = opts.prompter.clone();
    let timeout = opts.prompt_timeout;
    let asked = origin.to_string();
    std::thread::spawn(move || {
        let _slot = slot;
        let _ = send.send(prompter.ask(&asked, timeout));
    });
    let answer = answer.recv_timeout(timeout).unwrap_or(PromptAnswer::Deny);
    match answer {
        PromptAnswer::Allow => {
            let token = new_token();
            save_token(&opts.config_dir, &token, origin, (opts.now)())?;
            (opts.log)(&format!("paired {origin} (prompt)"));
            Ok(Answer::Json(200, json!({ "token": token })))
        }
        PromptAnswer::Deny => {
            inner
                .prompt_cooldown
                .lock()
                .unwrap()
                .insert(origin.to_string(), (opts.now)() + PROMPT_COOLDOWN_MS);
            (opts.log)(&format!("prompt denied for {origin}"));
            Err(http(
                403,
                "prompt_denied",
                "The prompt was declined or not answered.",
            ))
        }
        PromptAnswer::Unavailable => Err(http(
            501,
            "prompt_unavailable",
            "This computer can't show the Allow prompt. Run `nocal agent pair`.",
        )),
    }
}

/// The JSON object body. Needs `Content-Type: application/json`, which
/// needs a CORS preflight, so a plain form post from any page never gets
/// here.
fn read_json(req: &Request, stream: &mut TcpStream) -> Result<Map<String, Value>, Failure> {
    let content_type = req
        .header("content-type")
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if content_type != "application/json" {
        return Err(http(415, "bad_request", "Send JSON."));
    }
    if req.header("transfer-encoding").is_some() {
        return Err(http(
            411,
            "bad_request",
            "Send the body with a Content-Length.",
        ));
    }
    let length = match req.header("content-length") {
        None => 0,
        Some(v) => v
            .parse::<usize>()
            .map_err(|_| http(400, "bad_request", "The body is not a JSON object."))?,
    };
    if length > MAX_BODY_BYTES {
        return Err(http(413, "bad_request", "The request is too large."));
    }
    let mut body = req.rest.clone();
    body.truncate(length);
    let mut chunk = [0u8; 16 * 1024];
    while body.len() < length {
        let n = read_by(stream, &mut chunk, req.deadline).map_err(|_| Failure::Gone)?;
        if n == 0 {
            return Err(Failure::Gone);
        }
        let take = n.min(length - body.len());
        body.extend_from_slice(&chunk[..take]);
    }
    match serde_json::from_str::<Value>(&String::from_utf8_lossy(&body)) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(http(400, "bad_request", "The body is not a JSON object.")),
    }
}

/// The installed CLIs, cached for DETECT_CACHE_MS. Requests that come
/// while a detection runs share its result.
fn detect(inner: &Inner, force: bool) -> Vec<LocalHarness> {
    let seen = inner.detect_cache.lock().unwrap().generation;
    let _detecting = inner.detecting.lock().unwrap();
    {
        let cache = inner.detect_cache.lock().unwrap();
        if let Some((at, harnesses)) = &cache.result
            && (cache.generation != seen || (!force && (inner.opts.now)() - at < DETECT_CACHE_MS))
        {
            return harnesses.clone();
        }
    }
    let harnesses = (inner.opts.detect)();
    let mut cache = inner.detect_cache.lock().unwrap();
    cache.generation += 1;
    cache.result = Some(((inner.opts.now)(), harnesses.clone()));
    harnesses
}

/// `^[A-Za-z0-9_-]{1,64}$`: a run id is used as a folder name.
fn safe_run_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `^[A-Za-z0-9][A-Za-z0-9._:[\]-]{0,63}$`
pub fn model_ok(model: &str) -> bool {
    let bytes = model.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(b))
}

/// `^(nocal_run_|nrt_)[A-Za-z0-9_-]{16,124}$`. `nocal_run_` is the API's
/// run-token prefix; `nrt_` is the pre-release spelling.
pub fn run_token_ok(token: &str) -> bool {
    let Some(rest) = token
        .strip_prefix("nocal_run_")
        .or_else(|| token.strip_prefix("nrt_"))
    else {
        return false;
    };
    (16..=124).contains(&rest.len())
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// JavaScript's `String.prototype.trim` whitespace.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn harness_of(id: &str) -> Option<Harness> {
    Harness::ALL.into_iter().find(|h| {
        serde_json::to_value(h)
            .ok()
            .and_then(|v| v.as_str().map(|s| s == id))
            .unwrap_or(false)
    })
}

/// Checks a start request field by field: the web app's (the companion)
/// and the API's start answer (`nocal ask`). The error is the message of a
/// 400 `bad_request`.
pub fn validate_start(
    body: &Map<String, Value>,
    api_urls: &[String],
) -> Result<StartRequest, String> {
    let text = |key: &str| body.get(key).and_then(Value::as_str);
    let run_id = text("runId")
        .filter(|id| safe_run_id(id))
        .ok_or("runId must be a plain id.")?;
    let harness = text("harness").and_then(harness_of).ok_or_else(|| {
        let ids: Vec<String> = Harness::ALL
            .iter()
            .filter_map(|h| serde_json::to_value(h).ok()?.as_str().map(str::to_string))
            .collect();
        format!("harness must be one of: {}.", ids.join(", "))
    })?;
    let model = match body.get("model") {
        None | Some(Value::Null) => None,
        Some(Value::String(m)) if js_trim(m).is_empty() => None,
        Some(Value::String(m)) if model_ok(js_trim(m)) => Some(js_trim(m).to_string()),
        Some(_) => return Err("model must be a plain model name.".into()),
    };
    let prompt = |key: &str, message: &str| {
        text(key)
            .filter(|p| !js_trim(p).is_empty() && crate::js::utf16_len(p) <= MAX_PROMPT_CHARS)
            .map(str::to_string)
            .ok_or_else(|| message.to_string())
    };
    let system_prompt = prompt("systemPrompt", "systemPrompt is missing or too long.")?;
    let first_message = prompt("firstMessage", "firstMessage is missing or too long.")?;
    let mcp_url = text("mcpUrl")
        .filter(|u| mcp_url_allowed(u, api_urls))
        .ok_or("mcpUrl must be nocal's /mcp endpoint.")?;
    let run_token = text("runToken")
        .filter(|t| run_token_ok(t))
        .ok_or("runToken is not a run token.")?;
    let budget = body
        .get("budgetSeconds")
        .and_then(Value::as_f64)
        .filter(|b| b.fract() == 0.0 && *b >= 1.0 && *b <= MAX_BUDGET_SECONDS as f64)
        .ok_or_else(|| {
            format!("budgetSeconds must be a whole number from 1 to {MAX_BUDGET_SECONDS}.")
        })?;
    let mode = match body.get("mode") {
        None | Some(Value::Null) => Mode::Ask,
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|_| "mode must be ask, acceptEdits or auto.".to_string())?,
    };
    let allow_rules = match body.get("allowRules") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(list)) if list.len() <= MAX_ALLOW_RULES => {
            // A rule this build does not know is dropped.
            list.iter().filter_map(Rule::from_value).collect()
        }
        Some(_) => {
            return Err(format!(
                "allowRules must be a list of at most {MAX_ALLOW_RULES} rules."
            ));
        }
    };
    let work_dir = match body.get("workDir") {
        None | Some(Value::Null) => None,
        Some(Value::String(dir))
            if !dir.is_empty()
                && dir.len() <= MAX_WORK_DIR_BYTES
                && !dir.contains('\0')
                && std::path::Path::new(dir).is_absolute() =>
        {
            Some(std::path::PathBuf::from(dir))
        }
        Some(_) => return Err("workDir must be an absolute folder path.".into()),
    };
    let wall_seconds = match body.get("wallSeconds") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_f64()
                .filter(|w| w.fract() == 0.0 && *w >= 1.0)
                // A longer cap is cut to the crate's own limit.
                .map(|w| w.min(MAX_WALL_SECONDS as f64) as u64)
                .ok_or("wallSeconds must be a whole number of seconds.")?,
        ),
    };
    let pause_wall_while_waiting = match body.get("pauseWallWhileWaiting") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("pauseWallWhileWaiting must be true or false.".into()),
    };
    Ok(StartRequest {
        run_id: run_id.to_string(),
        harness,
        model,
        system_prompt,
        first_message,
        // The parsed form, so the CLI gets the same URL that was checked.
        mcp_url: url::Url::parse(mcp_url)
            .map(|u| u.to_string())
            .unwrap_or_else(|_| mcp_url.to_string()),
        run_token: run_token.to_string(),
        budget_seconds: budget as u64,
        mode,
        allow_rules,
        work_dir,
        wall_seconds,
        pause_wall_while_waiting,
    })
}

fn install_fix(harness: Harness) -> &'static str {
    match harness {
        Harness::ClaudeCode => nocal_harness::claude::INSTALL_FIX,
        Harness::Codex => nocal_harness::codex::INSTALL_FIX,
        Harness::GeminiCli => nocal_harness::gemini::INSTALL_FIX,
    }
}

/// Frees the run's slot when the run ends, whatever way it ends.
struct Slot<'a> {
    inner: &'a Inner,
    run_id: String,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.inner.running.lock().unwrap().remove(&self.run_id);
    }
}

fn start_run(
    req: &Request,
    stream: &mut TcpStream,
    headers: &mut Vec<(String, String)>,
    inner: &Arc<Inner>,
    origin: &str,
) -> Result<Answer, Failure> {
    let opts = &inner.opts;
    let body = read_json(req, stream)?;
    let run = validate_start(&body, &opts.api_urls).map_err(|m| http(400, "bad_request", m))?;
    let control = RunControl::new();
    {
        let mut running = inner.running.lock().unwrap();
        // Checked under the lock `close` cancels under, so no run starts
        // after `close` began.
        if inner.stop.load(Ordering::SeqCst) {
            return Err(http(409, "busy", "The companion is stopping."));
        }
        if running.contains_key(&run.run_id) {
            return Err(http(409, "run_exists", "This run is already running."));
        }
        if running.len() >= opts.max_runs {
            return Err(http(409, "busy", "Another local run is still running."));
        }
        // Taken before `locate` waits, so a second request can't slip in.
        running.insert(run.run_id.clone(), (control.clone(), origin.to_string()));
    }
    let mut slot = Some(Slot {
        inner,
        run_id: run.run_id.clone(),
    });

    // A page that leaves stops the run, even while `locate` waits.
    let ended = Arc::new(AtomicBool::new(false));
    let watcher = watch_disconnect(stream, control.clone(), ended.clone());
    let result = (|| {
        let located = (opts.locate)(run.harness);
        let name = run.harness.name();
        let fix = install_fix(run.harness);
        let launch = match located {
            None => {
                return Err(http(
                    424,
                    CODE_MISSING,
                    format!("{name} is not installed. {fix}"),
                ));
            }
            Some(Located::Unrunnable { why, .. }) => {
                return Err(http(
                    424,
                    CODE_MISSING,
                    format!("{name} is installed, but nocal can't start it: {why} {fix}"),
                ));
            }
            Some(Located::Ok { launch, .. }) => launch,
        };
        // The page went away while `locate` waited.
        if control.is_canceled() {
            return Err(Failure::Gone);
        }
        (opts.log)(&format!("start {}", run.run_id));
        headers.push(("Content-Type".into(), "application/x-ndjson".into()));
        headers.push(("Transfer-Encoding".into(), "chunked".into()));
        write_head(stream, 200, headers).map_err(|_| Failure::Gone)?;
        let setup = RunSetup {
            program: launch,
            path_env: nocal_harness::run_path(),
            base_dir: opts.runs_dir.clone(),
            default_model: (opts.default_model)(run.harness),
            work_dir: opts.work_dir.clone(),
        };
        let mut open = true;
        let _ = stream.set_write_timeout(Some(STREAM_WRITE_TIMEOUT));
        nocal_harness::run(&run, &setup, &control, |event| {
            if matches!(event, LocalAgentEvent::Done { .. }) {
                ended.store(true, Ordering::SeqCst);
            }
            if open {
                let line = format!("{}\n", serde_json::to_string(&event).unwrap_or_default());
                let chunk = format!("{:x}\r\n{line}\r\n", line.len());
                if stream
                    .write_all(chunk.as_bytes())
                    .and_then(|_| stream.flush())
                    .is_err()
                {
                    open = false;
                    control.cancel();
                }
            }
            open
        });
        // Free the slot before the page sees the end, so its next run fits.
        drop(slot.take());
        if open {
            let _ = stream.write_all(b"0\r\n\r\n");
        }
        (opts.log)(&format!("ended {}", run.run_id));
        Ok(())
    })();
    ended.store(true, Ordering::SeqCst);
    let _ = watcher.join();
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    match result {
        Ok(()) => {
            if let Ok(clone) = stream.try_clone() {
                finish(clone);
            }
            Ok(Answer::Done)
        }
        Err(err) => Err(err),
    }
}

/// Watches the connection while a run is set up and runs: when the client
/// closes it, the run is canceled. Stops once `ended` is set.
fn watch_disconnect(
    stream: &TcpStream,
    control: RunControl,
    ended: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    let clone = stream.try_clone();
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    std::thread::spawn(move || {
        let Ok(mut clone) = clone else { return };
        let mut buf = [0u8; 1024];
        while !ended.load(Ordering::SeqCst) {
            match clone.read(&mut buf) {
                Ok(0) => {
                    control.cancel();
                    return;
                }
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(_) => {
                    control.cancel();
                    return;
                }
            }
        }
    })
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
