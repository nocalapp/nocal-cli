use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use super::claude::{self, parse_line};
use super::*;

/// A fresh folder under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "nocal-local-agent-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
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

fn request(run_id: &str, model: Option<&str>, budget_seconds: u64) -> StartRequest {
    StartRequest {
        run_id: run_id.into(),
        harness: Harness::ClaudeCode,
        model: model.map(String::from),
        system_prompt: "You are nocal.".into(),
        first_message: "What's on tomorrow?".into(),
        mcp_url: "http://127.0.0.1:9/mcp".into(),
        run_token: "nocal_run_secret".into(),
        budget_seconds,
    }
}

fn launch(program: PathBuf) -> program::Launch {
    program::Launch {
        program,
        args: vec![],
    }
}

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn done_code(event: &LocalAgentEvent) -> Option<String> {
    match event {
        LocalAgentEvent::Done { error_code, .. } => error_code.clone(),
        _ => panic!("not a done event: {event:?}"),
    }
}

fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

// --- parse_line -------------------------------------------------------------

#[test]
fn parse_system_init_gives_started_with_model() {
    let events = parse_line(
        r#"{"type":"system","subtype":"init","session_id":"abc","model":"claude-sonnet-4-5","tools":[]}"#,
    );
    assert_eq!(
        events,
        vec![LocalAgentEvent::Started {
            model: Some("claude-sonnet-4-5".into())
        }]
    );
}

#[test]
fn parse_assistant_keeps_text_and_drops_tool_use() {
    let events = parse_line(
        r#"{"type":"assistant","message":{"content":[
            {"type":"text","text":"Looking at tomorrow."},
            {"type":"tool_use","id":"t1","name":"mcp__nocal__events_list","input":{"day":"2026-12-02"}},
            {"type":"text","text":"You have 3 meetings."}
        ]}}"#
            .replace('\n', "")
            .as_str(),
    );
    assert_eq!(
        events,
        vec![
            LocalAgentEvent::Text {
                text: "Looking at tomorrow.".into()
            },
            LocalAgentEvent::Text {
                text: "You have 3 meetings.".into()
            }
        ]
    );
    // A tool result line gives nothing.
    assert!(
        parse_line(
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#
        )
        .is_empty()
    );
}

#[test]
fn parse_result_success() {
    let events = parse_line(
        r#"{"type":"result","subtype":"success","is_error":false,"result":"You have 3 meetings.","usage":{"input_tokens":120,"output_tokens":45}}"#,
    );
    assert_eq!(
        events,
        vec![LocalAgentEvent::Done {
            ok: true,
            error: None,
            error_code: None,
            result_text: Some("You have 3 meetings.".into()),
            input_tokens: Some(120),
            output_tokens: Some(45),
        }]
    );
}

#[test]
fn parse_result_error_uses_errors_list() {
    let events = parse_line(
        r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["MCP server nocal failed","Second reason"]}"#,
    );
    assert_eq!(events.len(), 1);
    match &events[0] {
        LocalAgentEvent::Done {
            ok,
            error,
            error_code,
            result_text,
            ..
        } => {
            assert!(!ok);
            assert_eq!(
                error.as_deref(),
                Some("MCP server nocal failed\nSecond reason")
            );
            assert_eq!(error_code.as_deref(), Some(CODE_FAILED));
            assert_eq!(result_text, &None);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn parse_result_login_error_is_not_logged_in() {
    let events = parse_line(
        r#"{"type":"result","subtype":"success","is_error":true,"result":"Invalid API key · Please run /login"}"#,
    );
    assert_eq!(done_code(&events[0]).as_deref(), Some(CODE_NOT_LOGGED_IN));
}

#[test]
fn parse_ignores_non_json_lines() {
    assert!(parse_line("not json at all").is_empty());
    assert!(parse_line("").is_empty());
    assert!(parse_line(r#"{"type":"stream_event"}"#).is_empty());
}

#[test]
fn events_serialize_in_contract_shape() {
    let done = serde_json::to_value(LocalAgentEvent::failed("x".into(), CODE_BUDGET)).unwrap();
    assert_eq!(
        done,
        serde_json::json!({"type":"done","ok":false,"error":"x","errorCode":"budget_exceeded",
            "resultText":null,"inputTokens":null,"outputTokens":null})
    );
    let started = serde_json::to_value(LocalAgentEvent::Started { model: None }).unwrap();
    assert_eq!(started, serde_json::json!({"type":"started","model":null}));
}

// --- detection --------------------------------------------------------------

#[test]
fn parse_version_reads_the_number() {
    assert_eq!(
        parse_version("2.1.333 (Claude Code)\n").as_deref(),
        Some("2.1.333")
    );
    assert_eq!(parse_version("claude v1.0.2").as_deref(), Some("1.0.2"));
    assert_eq!(parse_version(""), None);
    assert_eq!(parse_version("no number here"), None);
}

#[test]
fn parse_logged_in_reads_the_flag() {
    assert_eq!(
        parse_logged_in(r#"{"loggedIn": true, "authMethod": "claude.ai"}"#),
        Some(true)
    );
    assert_eq!(parse_logged_in(r#"{"loggedIn": false}"#), Some(false));
    assert_eq!(parse_logged_in(r#"{"other": 1}"#), None);
    assert_eq!(parse_logged_in("Not logged in"), None);
}

#[test]
fn which_finds_a_binary_in_an_extra_folder() {
    let tmp = TempDir::new();
    let empty = tmp.0.join("empty");
    let extra = tmp.0.join("extra");
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::create_dir_all(&extra).unwrap();
    // Not executable: skipped.
    std::fs::write(empty.join("claude"), "x").unwrap();
    let fake = write_script(&extra, "claude", "exit 0");
    assert_eq!(
        which_in("claude", &[empty.clone(), extra.clone()]).map(|l| l.path().to_path_buf()),
        Some(fake)
    );
    assert_eq!(which_in("claude", &[empty]), None);
}

#[test]
fn extra_dirs_include_the_install_folders() {
    let dirs = extra_dirs(Some(Path::new("/Users/me")));
    for expected in [
        "/Users/me/.local/bin",
        "/Users/me/.claude/local",
        "/Users/me/.npm-global/bin",
        "/Users/me/.bun/bin",
        "/Users/me/.volta/bin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ] {
        assert!(dirs.contains(&PathBuf::from(expected)), "{expected}");
    }
}

// --- claude::args -----------------------------------------------------------

#[test]
fn args_without_model() {
    let dir = Path::new("/cache/local-agent/run1");
    assert_eq!(
        claude::args(&request("run1", None, 60), dir),
        [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--tools",
            "",
            "--strict-mcp-config",
            "--mcp-config",
            "/cache/local-agent/run1/mcp.json",
            "--allowedTools",
            "mcp__nocal",
            "--permission-mode",
            "dontAsk",
            "--setting-sources",
            "project",
            "--no-session-persistence",
            "--system-prompt-file",
            "/cache/local-agent/run1/system.md",
        ]
    );
}

#[test]
fn args_with_model() {
    let dir = Path::new("/d");
    let args = claude::args(&request("run1", Some("opus"), 60), dir);
    assert_eq!(&args[args.len() - 2..], ["--model", "opus"]);
    assert!(!args.contains(&"--bare".to_string()));
    // A blank model means the CLI default.
    let blank = claude::args(&request("run1", Some(" "), 60), dir);
    assert!(!blank.contains(&"--model".to_string()));
}

#[test]
fn write_files_writes_private_prompt_and_mcp_config() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new();
    claude::write_files(&request("run1", None, 60), &tmp.0).unwrap();
    assert_eq!(
        std::fs::read_to_string(tmp.0.join("system.md")).unwrap(),
        "You are nocal."
    );
    let config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(tmp.0.join("mcp.json")).unwrap()).unwrap();
    assert_eq!(
        config,
        serde_json::json!({"mcpServers":{"nocal":{"type":"http","url":"http://127.0.0.1:9/mcp",
            "headers":{"Authorization":"Bearer nocal_run_secret"}}}})
    );
    for name in ["system.md", "mcp.json"] {
        let mode = std::fs::metadata(tmp.0.join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
}

// --- the run thread ---------------------------------------------------------

struct Fake {
    tmp: TempDir,
    setup: RunSetup,
}

fn fake_cli(body: &str) -> Fake {
    let tmp = TempDir::new();
    let bin = tmp.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = write_script(&bin, "claude", body);
    let setup = RunSetup {
        program: launch(program),
        path_env: std::env::var_os("PATH").unwrap_or_default(),
        base_dir: tmp.0.join("local-agent"),
        default_model: None,
    };
    Fake { tmp, setup }
}

/// Runs on a thread; returns the event receiver, the cancel flag and the join.
fn start(
    fake: &Fake,
    req: StartRequest,
) -> (
    mpsc::Receiver<LocalAgentEvent>,
    Arc<AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let setup = RunSetup {
        program: fake.setup.program.clone(),
        path_env: fake.setup.path_env.clone(),
        base_dir: fake.setup.base_dir.clone(),
        default_model: fake.setup.default_model.clone(),
    };
    let flag = cancel.clone();
    let handle = std::thread::spawn(move || {
        run(&req, &setup, &flag, |event| tx.send(event).is_ok());
    });
    (rx, cancel, handle)
}

fn collect(rx: &mpsc::Receiver<LocalAgentEvent>) -> Vec<LocalAgentEvent> {
    let mut events = vec![];
    while let Ok(event) = rx.recv_timeout(Duration::from_secs(10)) {
        let last = matches!(event, LocalAgentEvent::Done { .. });
        events.push(event);
        if last {
            break;
        }
    }
    events
}

#[test]
fn run_sends_events_in_order_and_removes_its_folder() {
    // Checks its folder, files and stdin, then prints a stream.
    let fake = fake_cli(
        r#"
input=$(cat)
[ "$input" = "What's on tomorrow?" ] || { echo "bad stdin: $input" >&2; exit 3; }
[ -f mcp.json ] && [ -f system.md ] && [ -f pid ] || { echo "missing files" >&2; exit 4; }
case "$*" in *"--system-prompt-file "*"/run-ok/system.md"*) ;; *) echo "bad args: $*" >&2; exit 5;; esac
[ "$CLAUDE_CODE_DISABLE_CLAUDE_MDS" = "1" ] || { echo "CLAUDE.md not disabled" >&2; exit 6; }
case "$*" in *--bare*|*--safe-mode*) echo "bad flag: $*" >&2; exit 7;; esac
echo '{"type":"system","subtype":"init","model":"claude-haiku"}'
echo 'not json'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"One"},{"type":"tool_use","name":"mcp__nocal__events_list","input":{}}]}}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Two"}]}}'
echo '{"type":"result","subtype":"success","is_error":false,"result":"Two","usage":{"input_tokens":5,"output_tokens":7}}'
"#,
    );
    let (rx, _cancel, handle) = start(&fake, request("run-ok", None, 30));
    let events = collect(&rx);
    handle.join().unwrap();
    assert_eq!(
        events,
        vec![
            LocalAgentEvent::Started {
                model: Some("claude-haiku".into())
            },
            LocalAgentEvent::Text { text: "One".into() },
            LocalAgentEvent::Text { text: "Two".into() },
            LocalAgentEvent::Done {
                ok: true,
                error: None,
                error_code: None,
                result_text: Some("Two".into()),
                input_tokens: Some(5),
                output_tokens: Some(7),
            },
        ]
    );
    assert!(!fake.setup.base_dir.join("run-ok").exists());
    drop(fake.tmp);
}

#[test]
fn run_without_result_reports_the_stderr_tail() {
    let fake = fake_cli(
        r#"
cat >/dev/null
for i in 1 2 3 4 5 6; do echo "line $i" >&2; done
exit 1
"#,
    );
    let (rx, _cancel, handle) = start(&fake, request("run-fail", None, 30));
    let events = collect(&rx);
    handle.join().unwrap();
    let tail = "line 3\nline 4\nline 5\nline 6";
    assert_eq!(events[0], LocalAgentEvent::Stderr { tail: tail.into() });
    assert_eq!(events[1], LocalAgentEvent::failed(tail.into(), CODE_FAILED));
}

#[test]
fn stop_kills_the_whole_group() {
    // A background child in the same group, and its pid on stdout.
    let fake = fake_cli(
        r#"
cat >/dev/null
sleep 60 &
echo "{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"$!\"}"
wait
"#,
    );
    let (rx, cancel, handle) = start(&fake, request("run-stop", None, 60));
    let first = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let LocalAgentEvent::Started { model: Some(child) } = first else {
        panic!("{first:?}")
    };
    let child: u32 = child.parse().unwrap();
    assert!(pid_alive(child));
    let stopped_at = Instant::now();
    cancel.store(true, Ordering::Relaxed);
    let events = collect(&rx);
    handle.join().unwrap();
    assert!(stopped_at.elapsed() < Duration::from_secs(5));
    assert_eq!(
        done_code(events.last().unwrap()).as_deref(),
        Some(CODE_STOPPED)
    );
    // Reaped by init after the group died; give it a moment.
    let deadline = Instant::now() + Duration::from_secs(3);
    while pid_alive(child) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!pid_alive(child), "the background child survived the stop");
    assert!(!fake.setup.base_dir.join("run-stop").exists());
}

#[test]
fn stop_escalates_to_sigkill() {
    // Ignores SIGTERM, so only the SIGKILL after the grace period ends it.
    let fake = fake_cli(
        r#"
trap '' TERM
cat >/dev/null
echo '{"type":"system","subtype":"init"}'
while :; do sleep 1; done
"#,
    );
    let (rx, cancel, handle) = start(&fake, request("run-kill", None, 60));
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let stopped_at = Instant::now();
    cancel.store(true, Ordering::Relaxed);
    let events = collect(&rx);
    handle.join().unwrap();
    let took = stopped_at.elapsed();
    assert!(
        took >= KILL_GRACE && took < KILL_GRACE + Duration::from_secs(3),
        "{took:?}"
    );
    assert_eq!(
        done_code(events.last().unwrap()).as_deref(),
        Some(CODE_STOPPED)
    );
}

#[test]
fn budget_kills_the_run() {
    let fake = fake_cli(
        r#"
cat >/dev/null
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Working"}]}}'
sleep 60
"#,
    );
    let started = Instant::now();
    let (rx, _cancel, handle) = start(&fake, request("run-budget", None, 1));
    let events = collect(&rx);
    handle.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        events[0],
        LocalAgentEvent::Text {
            text: "Working".into()
        }
    );
    match events.last().unwrap() {
        LocalAgentEvent::Done { ok, error_code, .. } => {
            assert!(!ok);
            assert_eq!(error_code.as_deref(), Some(CODE_BUDGET));
        }
        other => panic!("{other:?}"),
    }
    assert!(!fake.setup.base_dir.join("run-budget").exists());
}

#[test]
fn run_ends_when_a_program_outside_the_group_holds_stdout() {
    // The CLI starts a program in its own process group that keeps stdout
    // open. Once the CLI is killed, its exit ends the run.
    let fake = fake_cli(HOLDS_STDOUT);
    let started = Instant::now();
    let (rx, _cancel, handle) = start(&fake, request("run-held", None, 1));
    let events = collect(&rx);
    handle.join().unwrap();
    let took = started.elapsed();
    assert!(
        took < Duration::from_secs(1) + KILL_GRACE + Duration::from_secs(3),
        "{took:?}"
    );
    assert_eq!(
        done_code(events.last().unwrap()).as_deref(),
        Some(CODE_BUDGET)
    );
    kill_escaped(&events);
}

/// The CLI for the held-stdout tests: a program in its own process group
/// keeps stdout open and prints its pid on stderr.
const HOLDS_STDOUT: &str = r#"
cat >/dev/null
perl -e 'setpgrp(0, 0); print STDERR "$$\n"; sleep 30' &
sleep 60
"#;

/// Kills the program a held-stdout test left outside the run's group.
fn kill_escaped(events: &[LocalAgentEvent]) {
    for event in events {
        if let LocalAgentEvent::Stderr { tail } = event {
            for pid in tail.lines().filter_map(|l| l.trim().parse::<i32>().ok()) {
                // SAFETY: only sends a signal.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
    }
}

#[test]
fn stop_ends_the_run_when_a_program_outside_the_group_holds_stdout() {
    // Cancelled well inside its budget: the killed CLI's exit ends the run.
    let fake = fake_cli(HOLDS_STDOUT);
    let (rx, cancel, handle) = start(&fake, request("run-held-stop", None, 60));
    std::thread::sleep(Duration::from_millis(500));
    let stopped_at = Instant::now();
    cancel.store(true, Ordering::Relaxed);
    let events = collect(&rx);
    handle.join().unwrap();
    let took = stopped_at.elapsed();
    assert!(took < KILL_GRACE + Duration::from_secs(2), "{took:?}");
    assert_eq!(
        done_code(events.last().unwrap()).as_deref(),
        Some(CODE_STOPPED)
    );
    kill_escaped(&events);
}

#[test]
fn run_checks_the_budget_and_mcp_url() {
    // The fake CLI leaves a marker if it ever starts: a bad request must
    // fail before the CLI runs.
    let marker = std::env::temp_dir().join(format!("nocal-started-{}", std::process::id()));
    let _ = std::fs::remove_file(&marker);
    let fake = fake_cli(&format!("touch '{}'\ncat >/dev/null\n", marker.display()));
    for (budget, url, error) in [
        (0, "http://127.0.0.1:9/mcp", "budget"),
        (MAX_BUDGET_SECONDS + 1, "http://127.0.0.1:9/mcp", "budget"),
        (30, "http://example.com/mcp", "MCP URL"),
        (30, "https://api.nocal.app/other", "MCP URL"),
        (30, "file:///mcp", "MCP URL"),
    ] {
        let mut req = request("run-bad", None, budget);
        req.mcp_url = url.into();
        let (rx, _cancel, handle) = start(&fake, req);
        let events = collect(&rx);
        handle.join().unwrap();
        assert_eq!(events.len(), 1, "{budget} {url}");
        match &events[0] {
            LocalAgentEvent::Done {
                ok: false,
                error: Some(text),
                error_code,
                ..
            } => {
                assert!(text.contains(error), "{url}: {text}");
                assert_eq!(error_code.as_deref(), Some(CODE_FAILED));
            }
            other => panic!("{other:?}"),
        }
        assert!(!marker.exists(), "the CLI started for {budget} {url}");
    }
    // The marker works: a good request starts the CLI.
    let (rx, _cancel, handle) = start(&fake, request("run-good", None, 30));
    collect(&rx);
    handle.join().unwrap();
    assert!(marker.exists());
    let _ = std::fs::remove_file(&marker);
}

#[test]
fn mcp_url_rule() {
    for ok in [
        "https://api.nocal.app/mcp",
        "https://api.nocal.app/mcp/",
        "http://127.0.0.1:8000/mcp",
        "http://localhost:9/mcp",
        "http://[::1]:9/mcp",
    ] {
        assert!(mcp_url_allowed(ok), "{ok}");
    }
    for bad in [
        "http://api.nocal.app/mcp",
        "https://api.nocal.app/mcpx",
        "https://u:p@api.nocal.app/mcp",
        "https://api.nocal.app/mcp?x=1",
        "https://api.nocal.app/mcp#x",
        "ftp://127.0.0.1/mcp",
        "nope",
    ] {
        assert!(!mcp_url_allowed(bad), "{bad}");
    }
}

#[test]
fn closed_channel_stops_the_run() {
    let fake = fake_cli(
        r#"
cat >/dev/null
echo '{"type":"system","subtype":"init"}'
sleep 60
"#,
    );
    let started = Instant::now();
    let mut seen = vec![];
    run(
        &request("run-gone", None, 60),
        &fake.setup,
        &AtomicBool::new(false),
        |event| {
            seen.push(event);
            false
        },
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    // Started, then done; a stderr tail from the stopped shell may come between.
    let kinds: Vec<_> = seen
        .iter()
        .filter(|e| !matches!(e, LocalAgentEvent::Stderr { .. }))
        .collect();
    assert_eq!(kinds.len(), 2, "{seen:?}");
    assert!(
        matches!(kinds[0], LocalAgentEvent::Started { .. }),
        "{seen:?}"
    );
    assert!(matches!(kinds[1], LocalAgentEvent::Done { .. }), "{seen:?}");
}

#[test]
fn bad_run_id_never_starts() {
    let fake = fake_cli("exit 0");
    let mut events = vec![];
    run(
        &request("../escape", None, 60),
        &fake.setup,
        &AtomicBool::new(false),
        |e| {
            events.push(e);
            true
        },
    );
    assert_eq!(done_code(&events[0]).as_deref(), Some(CODE_FAILED));
    assert!(!fake.setup.base_dir.exists());
}

#[test]
fn stop_leftover_runs_kills_only_matching_groups_and_clears_folders() {
    use std::os::unix::process::CommandExt;
    let tmp = TempDir::new();
    let base = tmp.0.join("local-agent");
    let live = base.join("live-run");
    let stale = base.join("stale-run");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::create_dir_all(&stale).unwrap();
    // A leftover whose command line names its folder, as a real run's does.
    // After its first child the shell starts another, so a shell that
    // outlives its child does not exit on its own: the sweep must kill both.
    let mut child = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "sleep 30; sleep 30",
            &live.join("mcp.json").display().to_string(),
        ])
        .process_group(0)
        .spawn()
        .unwrap();
    let pgid = child.id();
    std::fs::write(live.join(PID_FILE), format!("{pgid}\n/bin/sh\n")).unwrap();
    // A pid that is this test process: alive, but not a leftover run.
    std::fs::write(stale.join(PID_FILE), format!("{}\n", std::process::id())).unwrap();
    // Reap the shell as soon as it dies, as init does for a real leftover, so
    // no zombie stays in its group.
    let waiter = std::thread::spawn(move || child.wait().unwrap());

    assert_eq!(stop_leftover_runs(&base), 1);
    let status = waiter.join().unwrap();
    assert!(!status.success());
    assert!(
        !group_alive(pgid),
        "a process in the leftover group survived"
    );
    assert!(!live.exists());
    assert!(!stale.exists());
}

// --- shared helpers for Codex and Gemini ------------------------------------

fn request_for(harness: Harness, run_id: &str, model: Option<&str>) -> StartRequest {
    StartRequest {
        harness,
        ..request(run_id, model, 30)
    }
}

/// Every line of a fixture through one harness parser.
fn parse_fixture(harness: Harness, model: Option<&str>, fixture: &str) -> Vec<LocalAgentEvent> {
    let req = request_for(harness, "r", model);
    let mut parser = harness.parser(&req);
    fixture.lines().flat_map(|l| parser.line(l)).collect()
}

/// A fake CLI named `program` in a fresh folder.
fn fake_named(program: &str, body: &str) -> Fake {
    let tmp = TempDir::new();
    let bin = tmp.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = write_script(&bin, program, body);
    let setup = RunSetup {
        program: launch(program),
        path_env: std::env::var_os("PATH").unwrap_or_default(),
        base_dir: tmp.0.join("local-agent"),
        default_model: None,
    };
    Fake { tmp, setup }
}

// --- Codex ------------------------------------------------------------------

const CODEX_SUCCESS: &str = include_str!("../fixtures/codex-success.jsonl");
const CODEX_NOT_LOGGED_IN: &str = include_str!("../fixtures/codex-not-logged-in.jsonl");

#[test]
fn harness_ids_serialize_as_the_api_executor_names() {
    let ids: Vec<_> = Harness::ALL
        .iter()
        .map(|h| serde_json::to_value(h).unwrap())
        .collect();
    assert_eq!(ids, ["claude_code", "codex", "gemini_cli"]);
    let back: Harness = serde_json::from_str("\"gemini_cli\"").unwrap();
    assert_eq!(back, Harness::GeminiCli);
}

#[test]
fn codex_args_lock_the_run_down() {
    let dir = Path::new("/cache/local-agent/run1");
    let args = codex::args(&request_for(Harness::Codex, "run1", None), dir);
    let joined = args.join(" ");
    for expected in [
        "exec --json --ephemeral --skip-git-repo-check --ignore-user-config --ignore-rules",
        "--sandbox read-only --cd /cache/local-agent/run1",
        "-c approval_policy=\"never\"",
        "-c model_instructions_file=\"/cache/local-agent/run1/system.md\"",
        "-c web_search=\"disabled\"",
        "-c mcp_servers.nocal.url=\"http://127.0.0.1:9/mcp\"",
        "-c mcp_servers.nocal.bearer_token_env_var=\"NOCAL_RUN_TOKEN\"",
        "-c mcp_servers.nocal.default_tools_approval_mode=\"approve\"",
        "--disable shell_tool --disable unified_exec",
    ] {
        assert!(joined.contains(expected), "missing {expected}: {joined}");
    }
    for feature in codex::DISABLED_FEATURES {
        assert!(
            joined.contains(&format!("--disable {feature}")),
            "{feature}"
        );
    }
    // The prompt comes from stdin, and the token never reaches the args.
    assert_eq!(args.last().map(String::as_str), Some("-"));
    assert!(!joined.contains("nocal_run_secret"));
    assert!(!joined.contains("--model"));
    assert!(!joined.contains("danger"));
    // The code-mode host stays: the default model calls MCP tools through it.
    assert!(!joined.contains("code_mode_host"));
}

#[test]
fn codex_args_with_model_and_quoted_paths() {
    let dir = Path::new("/a dir/with \"quote\"");
    let args = codex::args(&request_for(Harness::Codex, "r", Some("gpt-5")), dir);
    assert_eq!(&args[args.len() - 3..], ["--model", "gpt-5", "-"]);
    assert!(
        args.contains(&r#"model_instructions_file="/a dir/with \"quote\"/system.md""#.to_string())
    );
}

#[test]
fn codex_env_carries_the_token() {
    let req = request_for(Harness::Codex, "r", None);
    assert_eq!(
        Harness::Codex.env(&req, Path::new("/d")),
        [(
            "NOCAL_RUN_TOKEN".to_string(),
            "nocal_run_secret".to_string()
        )]
    );
}

#[test]
fn codex_parses_a_real_run() {
    let events = parse_fixture(Harness::Codex, Some("gpt-5"), CODEX_SUCCESS);
    assert_eq!(
        events,
        vec![
            LocalAgentEvent::Started {
                model: Some("gpt-5".into())
            },
            LocalAgentEvent::Text {
                text: "You have one meeting today: Standup at 09:00.".into()
            },
            LocalAgentEvent::Done {
                ok: true,
                error: None,
                error_code: None,
                result_text: Some("You have one meeting today: Standup at 09:00.".into()),
                input_tokens: Some(34979),
                output_tokens: Some(355),
            },
        ]
    );
}

#[test]
fn codex_logged_out_run_is_not_logged_in() {
    let events = parse_fixture(Harness::Codex, None, CODEX_NOT_LOGGED_IN);
    assert_eq!(events[0], LocalAgentEvent::Started { model: None });
    // Retries give nothing; only turn.failed ends the run.
    assert_eq!(events.len(), 2);
    assert_eq!(done_code(&events[1]).as_deref(), Some(CODE_NOT_LOGGED_IN));
}

#[test]
fn codex_login_status() {
    assert_eq!(
        codex::parse_logged_in(true, "\nLogged in using ChatGPT\n"),
        Some(true)
    );
    assert_eq!(
        codex::parse_logged_in(false, "\nNot logged in\n"),
        Some(false)
    );
    assert_eq!(
        codex::parse_logged_in(false, "Error loading configuration"),
        None
    );
    assert_eq!(
        parse_version("codex-cli 0.169.0\n").as_deref(),
        Some("0.169.0")
    );
}

#[test]
fn codex_run_uses_env_token_and_stdin_and_reports_the_last_error() {
    let fake = fake_named(
        "codex",
        r#"
input=$(cat)
[ "$input" = "What's on tomorrow?" ] || { echo "bad stdin" >&2; exit 3; }
[ "$NOCAL_RUN_TOKEN" = "nocal_run_secret" ] || { echo "no token" >&2; exit 4; }
[ -f system.md ] && [ ! -f mcp.json ] || { echo "bad files" >&2; exit 5; }
case "$*" in *nocal_run_secret*) echo "token in args" >&2; exit 6;; esac
echo '{"type":"thread.started","thread_id":"t"}'
echo '{"type":"error","message":"Reconnecting... 1/5 (stream disconnected)"}'
echo "codex: lost the stream" >&2
exit 1
"#,
    );
    let (rx, _cancel, handle) = start(&fake, request_for(Harness::Codex, "run-codex", None));
    let events = collect(&rx);
    handle.join().unwrap();
    assert_eq!(events[0], LocalAgentEvent::Started { model: None });
    assert_eq!(
        events.last().unwrap(),
        &LocalAgentEvent::failed(
            "Reconnecting... 1/5 (stream disconnected)".into(),
            CODE_FAILED
        )
    );
    assert!(!fake.setup.base_dir.join("run-codex").exists());
}

// --- Gemini CLI ---------------------------------------------------------------

const GEMINI_SUCCESS: &str = include_str!("../fixtures/gemini-success.jsonl");
const GEMINI_ERROR: &str = include_str!("../fixtures/gemini-error.jsonl");

#[test]
fn gemini_args_are_few_and_fixed() {
    let req = request_for(Harness::GeminiCli, "r", None);
    assert_eq!(
        gemini::args(&req, Path::new("/d")),
        [
            "--output-format",
            "stream-json",
            "--allowed-mcp-server-names",
            "nocal",
            "--extensions",
            "none"
        ]
    );
    let with_model = gemini::args(
        &request_for(Harness::GeminiCli, "r", Some("pro")),
        Path::new("/d"),
    );
    assert_eq!(&with_model[with_model.len() - 2..], ["--model", "pro"]);
    for arg in &with_model {
        assert!(!arg.contains("yolo") && !arg.contains("sandbox"), "{arg}");
    }
}

#[test]
fn gemini_env_points_at_the_private_home() {
    let env = Harness::GeminiCli.env(
        &request_for(Harness::GeminiCli, "r", None),
        Path::new("/run"),
    );
    let get = |k: &str| {
        env.iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(get("GEMINI_CLI_HOME"), Some("/run/home"));
    assert_eq!(get("GEMINI_SYSTEM_MD"), Some("/run/system.md"));
    assert_eq!(get("NO_BROWSER"), Some("true"));
    assert!(env.iter().all(|(_, v)| !v.contains("nocal_run_secret")));
}

#[test]
fn gemini_files_hold_only_nocal_settings_and_a_link_to_the_login() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new();
    let home = tmp.0.join("user");
    std::fs::create_dir_all(home.join(".gemini")).unwrap();
    std::fs::write(home.join(".gemini/oauth_creds.json"), "{}").unwrap();
    std::fs::write(home.join(".gemini/GEMINI.md"), "user memory").unwrap();
    std::fs::write(
        home.join(".gemini/settings.json"),
        r#"{"security":{"auth":{"selectedType":"oauth-personal"}},"mcpServers":{"mine":{"command":"x"}},"hooks":{"x":1}}"#,
    )
    .unwrap();
    let run = tmp.0.join("run");
    std::fs::create_dir_all(&run).unwrap();
    gemini::write_files_for(
        &request_for(Harness::GeminiCli, "r", None),
        &run,
        Some(&home),
    )
    .unwrap();

    let gem = run.join("home/.gemini");
    let mut names: Vec<_> = std::fs::read_dir(&gem)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["oauth_creds.json", "settings.json"]);
    // A link, not a copy of the login.
    assert_eq!(
        std::fs::read_link(gem.join("oauth_creds.json")).unwrap(),
        home.join(".gemini/oauth_creds.json")
    );
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&gem.join("settings.json")), 0o600);
    assert_eq!(mode(&gem), 0o700);
    assert_eq!(mode(&run.join("system.md")), 0o600);

    let s: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(gem.join("settings.json")).unwrap()).unwrap();
    assert_eq!(
        s["mcpServers"],
        serde_json::json!({"nocal":{"httpUrl":"http://127.0.0.1:9/mcp",
            "headers":{"Authorization":"Bearer nocal_run_secret"},"trust":true}})
    );
    assert_eq!(s["mcp"]["allowed"], serde_json::json!(["nocal"]));
    assert_eq!(s["tools"]["core"], serde_json::json!(["mcp_nocal_*"]));
    let excluded = s["tools"]["exclude"].as_array().unwrap();
    for tool in [
        "run_shell_command",
        "read_file",
        "write_file",
        "web_fetch",
        "google_web_search",
    ] {
        assert!(excluded.contains(&serde_json::json!(tool)), "{tool}");
    }
    assert_eq!(s["security"]["auth"]["selectedType"], "oauth-personal");
    assert_eq!(s["privacy"]["usageStatisticsEnabled"], false);
    assert!(s.get("hooks").is_none());
}

#[test]
fn gemini_files_without_a_login_set_no_auth() {
    let tmp = TempDir::new();
    let run = tmp.0.join("run");
    std::fs::create_dir_all(&run).unwrap();
    gemini::write_files_for(
        &request_for(Harness::GeminiCli, "r", None),
        &run,
        Some(&tmp.0.join("nobody")),
    )
    .unwrap();
    let s: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(run.join("home/.gemini/settings.json")).unwrap(),
    )
    .unwrap();
    assert!(s["security"].get("auth").is_none());
    assert!(!run.join("home/.gemini/oauth_creds.json").exists());
}

#[test]
fn gemini_login_check() {
    let tmp = TempDir::new();
    let none = |_: &str| None;
    // Nothing at all: not logged in.
    assert_eq!(gemini::logged_in(Some(&tmp.0), &none), Some(false));
    // An API key in the env is enough.
    let key = |k: &str| (k == "GEMINI_API_KEY").then(|| "abc".to_string());
    assert_eq!(gemini::logged_in(Some(&tmp.0), &key), Some(true));
    // A saved Google login.
    std::fs::create_dir_all(tmp.0.join(".gemini")).unwrap();
    std::fs::write(tmp.0.join(".gemini/oauth_creds.json"), "{}").unwrap();
    assert_eq!(gemini::logged_in(Some(&tmp.0), &none), Some(true));
    // An API key chosen in settings but not in the env: cannot tell (.env files).
    std::fs::write(
        tmp.0.join(".gemini/settings.json"),
        r#"{"security":{"auth":{"selectedType":"gemini-api-key"}}}"#,
    )
    .unwrap();
    assert_eq!(gemini::logged_in(Some(&tmp.0), &none), None);
    // An unknown auth type is not passed on.
    std::fs::write(
        tmp.0.join(".gemini/settings.json"),
        r#"{"security":{"auth":{"selectedType":"\"evil"}}}"#,
    )
    .unwrap();
    assert_eq!(gemini::user_auth_type(&tmp.0), None);
}

#[test]
fn gemini_parses_deltas_into_one_text_per_turn() {
    let events = parse_fixture(Harness::GeminiCli, None, GEMINI_SUCCESS);
    assert_eq!(
        events,
        vec![
            LocalAgentEvent::Started {
                model: Some("auto".into())
            },
            LocalAgentEvent::Text {
                text: "Let me check your calendar.".into()
            },
            LocalAgentEvent::Text {
                text: "You have one meeting today: Standup at 09:00.".into()
            },
            LocalAgentEvent::Done {
                ok: true,
                error: None,
                error_code: None,
                result_text: Some("You have one meeting today: Standup at 09:00.".into()),
                input_tokens: Some(1400),
                output_tokens: Some(130),
            },
        ]
    );
}

#[test]
fn gemini_error_result_fails_the_run() {
    let events = parse_fixture(Harness::GeminiCli, None, GEMINI_ERROR);
    match events.last().unwrap() {
        LocalAgentEvent::Done {
            ok,
            error,
            error_code,
            ..
        } => {
            assert!(!ok);
            assert_eq!(
                error.as_deref(),
                Some("Reached max session turns for this session.")
            );
            assert_eq!(error_code.as_deref(), Some(CODE_FAILED));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn gemini_auth_failure_on_stderr_is_not_logged_in() {
    // Exit 41 with plain text on stderr and no result line.
    let fake = fake_named(
        "gemini",
        r#"
cat >/dev/null
[ -n "$GEMINI_CLI_HOME" ] && [ -f "$GEMINI_CLI_HOME/.gemini/settings.json" ] || { echo "no home" >&2; exit 3; }
[ "$GEMINI_SYSTEM_MD" = "$PWD/system.md" ] || [ -f "$GEMINI_SYSTEM_MD" ] || { echo "no system md" >&2; exit 4; }
[ "$NO_BROWSER" = "true" ] || { echo "would prompt" >&2; exit 5; }
echo "Please set an Auth method in your settings.json or specify one of the following environment variables before running: GEMINI_API_KEY" >&2
exit 41
"#,
    );
    let (rx, _cancel, handle) = start(&fake, request_for(Harness::GeminiCli, "run-gem", None));
    let events = collect(&rx);
    handle.join().unwrap();
    assert_eq!(
        done_code(events.last().unwrap()).as_deref(),
        Some(CODE_NOT_LOGGED_IN)
    );
    assert!(!fake.setup.base_dir.join("run-gem").exists());
}

#[test]
fn gemini_run_streams_the_fixture() {
    let fixture = std::env::temp_dir().join(format!("gemini-fixture-{}.jsonl", std::process::id()));
    std::fs::write(&fixture, GEMINI_SUCCESS).unwrap();
    let fake = fake_named(
        "gemini",
        &format!("cat >/dev/null\ncat '{}'\n", fixture.display()),
    );
    let (rx, _cancel, handle) = start(&fake, request_for(Harness::GeminiCli, "run-gem2", None));
    let events = collect(&rx);
    handle.join().unwrap();
    let _ = std::fs::remove_file(&fixture);
    assert_eq!(events.len(), 4, "{events:?}");
    assert!(matches!(events[3], LocalAgentEvent::Done { ok: true, .. }));
}

#[test]
fn stop_leftover_runs_matches_a_working_folder_too() {
    use std::os::unix::process::CommandExt;
    let tmp = TempDir::new();
    let base = tmp.0.join("local-agent");
    let run = base.join("gem-run");
    std::fs::create_dir_all(&run).unwrap();
    // Its command line does not name the folder; its working folder is it.
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("60")
        .current_dir(&run)
        .process_group(0)
        .spawn()
        .unwrap();
    std::fs::write(run.join(PID_FILE), format!("{}\n/bin/sleep\n", child.id())).unwrap();
    // Reaped as soon as it dies, so no zombie stays in its group.
    let waiter = std::thread::spawn(move || child.wait().unwrap());
    assert_eq!(stop_leftover_runs(&base), 1);
    assert!(!waiter.join().unwrap().success());
    assert!(!run.exists());
}

#[test]
fn error_code_knows_every_harness_login_message() {
    for text in [
        "Not logged in",
        "unexpected status 401 Unauthorized: Missing bearer",
        "Please set an Auth method in your settings.json",
        "Invalid API key · Please run /login",
    ] {
        assert_eq!(error_code(text), CODE_NOT_LOGGED_IN, "{text}");
    }
    assert_eq!(error_code("Reached max session turns"), CODE_FAILED);
}

#[test]
fn a_model_must_be_a_plain_name() {
    for good in [
        None,
        Some(""),
        Some("opus"),
        Some("gpt-5.1-codex"),
        Some("claude-opus-4-1[1m]"),
        Some("gemini-2.5-pro"),
    ] {
        assert!(safe_model(good), "{good:?}");
    }
    for bad in [
        "--dangerously-skip-permissions",
        "-c",
        "a b",
        "x;y",
        "gemini\npro",
        "a".repeat(65).as_str(),
    ] {
        assert!(!safe_model(Some(bad)), "{bad}");
    }
}

#[test]
fn a_run_with_a_flag_for_a_model_never_starts() {
    let req = request("bad-model", Some("--dangerously-skip-permissions"), 30);
    let setup = RunSetup {
        program: launch(PathBuf::from("/nonexistent")),
        path_env: Default::default(),
        base_dir: std::env::temp_dir(),
        default_model: None,
    };
    let mut events = vec![];
    run(&req, &setup, &AtomicBool::new(false), |e| {
        events.push(e);
        true
    });
    assert!(matches!(
        events.as_slice(),
        [LocalAgentEvent::Done { ok: false, .. }]
    ));
}

#[cfg(unix)]
#[test]
fn dead_owner_sweep_keeps_live_owners_and_new_folders() {
    let base = TempDir::new();
    let write = |name: &str, pid_file: Option<String>| {
        let dir = base.0.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        if let Some(text) = pid_file {
            std::fs::write(dir.join(PID_FILE), text).unwrap();
        }
    };
    // No process has pid 2147483646, so nothing is signalled.
    write(
        "live",
        Some(format!("2147483646\nclaude\n{}\n", std::process::id())),
    );
    write("dead", Some("2147483646\nclaude\n2147483646\n".into()));
    write("starting", None);
    write("old-format", Some("2147483646\nclaude\n".into()));
    assert_eq!(stop_dead_owner_runs(&base.0), 0);
    let left: std::collections::BTreeSet<String> = std::fs::read_dir(&base.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left.into_iter().collect::<Vec<_>>(), ["live", "starting"]);
    // The companion's sweep takes everything.
    stop_leftover_runs(&base.0);
    assert_eq!(std::fs::read_dir(&base.0).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_result_behind_a_full_queue_still_counts_after_a_stop() {
    // More lines than the stdout queue holds, then the result. It ignores
    // SIGTERM, so all its output is written before the kill.
    let fake = fake_cli(
        r#"
trap '' TERM
cat >/dev/null
echo '{"type":"system","subtype":"init"}'
i=0
while [ $i -lt 300 ]; do
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"line"}]}}'
  i=$((i+1))
done
# Lines that are not JSON: the run reads them fast, the reader must keep up.
i=0
while [ $i -lt 3000 ]; do
  echo x
  i=$((i+1))
done
echo '{"type":"result","subtype":"success","is_error":false,"result":"Done.","usage":{"input_tokens":1,"output_tokens":1}}'
"#,
    );
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let mut done = None;
    run(
        &request("run-full", None, 60),
        &fake.setup,
        &cancel,
        |event| {
            if matches!(event, LocalAgentEvent::Done { .. }) {
                done = Some(event);
                return true;
            }
            // Slow at first, so the queue fills and the stop comes with lines
            // still unread; fast once the run is ending.
            cancel.store(true, Ordering::SeqCst);
            if started.elapsed() < Duration::from_millis(3050) {
                std::thread::sleep(Duration::from_millis(30));
            }
            true
        },
    );
    match done {
        Some(LocalAgentEvent::Done {
            ok, result_text, ..
        }) => {
            assert!(ok, "the result line was lost");
            assert_eq!(result_text.as_deref(), Some("Done."));
        }
        other => panic!("no done: {other:?}"),
    }
}

// --- The user's default model ------------------------------------------------

fn no_env(_: &str) -> Option<String> {
    None
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn claude_default_model_comes_from_env_then_settings() {
    let home = TempDir::new();
    let at = |var: &dyn Fn(&str) -> Option<String>| {
        default_model_in(Harness::ClaudeCode, Some(&home.0), var)
    };
    assert_eq!(at(&no_env), None);
    write(&home.0.join(".claude/settings.json"), r#"{"model":"opus"}"#);
    assert_eq!(at(&no_env).as_deref(), Some("opus"));
    let env = |k: &str| (k == "ANTHROPIC_MODEL").then(|| " claude-sonnet-5-5 ".to_string());
    assert_eq!(at(&env).as_deref(), Some("claude-sonnet-5-5"));
    // A blank env var is unset.
    let blank = |k: &str| (k == "ANTHROPIC_MODEL").then(|| " ".to_string());
    assert_eq!(at(&blank).as_deref(), Some("opus"));
    // CLAUDE_CONFIG_DIR replaces ~/.claude.
    let other = home.0.join("cc");
    write(&other.join("settings.json"), r#"{"model":"haiku"}"#);
    let dir = other.display().to_string();
    let env = move |k: &str| (k == "CLAUDE_CONFIG_DIR").then(|| dir.clone());
    assert_eq!(at(&env).as_deref(), Some("haiku"));
}

#[test]
fn codex_default_model_comes_from_config_toml() {
    let home = TempDir::new();
    let at =
        |var: &dyn Fn(&str) -> Option<String>| default_model_in(Harness::Codex, Some(&home.0), var);
    assert_eq!(at(&no_env), None);
    write(
        &home.0.join(".codex/config.toml"),
        "# mine\nmodel_provider = \"openai\"\nmodel = \"gpt-6.2-sol\" # fast\n\n[profiles.x]\nmodel = \"other\"\n",
    );
    assert_eq!(at(&no_env).as_deref(), Some("gpt-6.2-sol"));
    let other = home.0.join("ch");
    write(&other.join("config.toml"), "model = 'gpt-6-luna'\n");
    let dir = other.display().to_string();
    let env = move |k: &str| (k == "CODEX_HOME").then(|| dir.clone());
    assert_eq!(at(&env).as_deref(), Some("gpt-6-luna"));
}

#[test]
fn codex_config_model_reads_only_a_top_level_string() {
    use super::codex::config_model;
    assert_eq!(config_model("model=\"a\""), Some("a".into()));
    assert_eq!(config_model("  model  =  \"a\"  "), Some("a".into()));
    // Inside a table, it is not the default.
    assert_eq!(config_model("[profiles.x]\nmodel = \"a\""), None);
    assert_eq!(config_model("[mcp_servers]\n"), None);
    assert_eq!(config_model("models = \"a\""), None);
    assert_eq!(config_model("model = 5"), None);
    assert_eq!(config_model("model = \"a"), None);
    assert_eq!(config_model("model = \"a\" junk"), None);
    assert_eq!(config_model(""), None);
}

#[test]
fn gemini_default_model_comes_from_env_then_settings() {
    let home = TempDir::new();
    let at = |var: &dyn Fn(&str) -> Option<String>| {
        default_model_in(Harness::GeminiCli, Some(&home.0), var)
    };
    assert_eq!(at(&no_env), None);
    let settings = home.0.join(".gemini/settings.json");
    write(&settings, r#"{"model":{"name":"gemini-2.5-pro"}}"#);
    assert_eq!(at(&no_env).as_deref(), Some("gemini-2.5-pro"));
    write(&settings, r#"{"model":"flash"}"#);
    assert_eq!(at(&no_env).as_deref(), Some("flash"));
    let env = |k: &str| (k == "GEMINI_MODEL").then(|| "pro".to_string());
    assert_eq!(at(&env).as_deref(), Some("pro"));
}

#[test]
fn a_default_model_is_none_when_missing_bad_or_unsafe() {
    // No home at all.
    for h in Harness::ALL {
        assert_eq!(default_model_in(h, None, &no_env), None);
    }
    let home = TempDir::new();
    let claude = home.0.join(".claude/settings.json");
    for text in [
        "not json",
        r#"{"model":5}"#,
        r#"{"model":""}"#,
        r#"{"model":"--dangerously-skip-permissions"}"#,
        r#"{"model":"a b"}"#,
    ] {
        write(&claude, text);
        assert_eq!(
            default_model_in(Harness::ClaudeCode, Some(&home.0), &no_env),
            None,
            "{text}"
        );
    }
    // A folder where the file should be.
    std::fs::remove_file(&claude).unwrap();
    std::fs::create_dir_all(&claude).unwrap();
    assert_eq!(
        default_model_in(Harness::ClaudeCode, Some(&home.0), &no_env),
        None
    );
    let env = |k: &str| (k == "GEMINI_MODEL").then(|| "-m".to_string());
    assert_eq!(
        default_model_in(Harness::GeminiCli, Some(&home.0), &env),
        None
    );
}

/// A request with no model runs the setup's default; one with a model runs it.
#[cfg(unix)]
#[test]
fn a_run_uses_the_default_model_only_when_the_request_names_none() {
    let mut fake = fake_cli(
        r#"printf '%s\n' "$@" > "$(dirname "$0")/args.txt"
cat >/dev/null
echo '{"type":"result","subtype":"success","is_error":false,"result":"OK"}'"#,
    );
    fake.setup.default_model = Some("opus".into());
    fn model_arg(fake: &Fake, req: StartRequest) -> Option<String> {
        let (rx, _cancel, handle) = start(fake, req);
        handle.join().unwrap();
        drop(rx);
        let args = std::fs::read_to_string(fake.tmp.0.join("bin/args.txt")).unwrap();
        let args: Vec<String> = args.lines().map(String::from).collect();
        let at = args.iter().position(|a| a == "--model")?;
        args.get(at + 1).cloned()
    }
    assert_eq!(
        model_arg(&fake, request("d1", None, 30)).as_deref(),
        Some("opus")
    );
    assert_eq!(
        model_arg(&fake, request("d2", Some(" "), 30)).as_deref(),
        Some("opus")
    );
    assert_eq!(
        model_arg(&fake, request("d3", Some("sonnet"), 30)).as_deref(),
        Some("sonnet")
    );
    fake.setup.default_model = None;
    assert_eq!(model_arg(&fake, request("d4", None, 30)), None);
}

#[test]
fn claude_settings_model_is_skipped_when_its_env_picks_another_provider() {
    let home = TempDir::new();
    let settings = home.0.join(".claude/settings.json");
    for key in [
        "ANTHROPIC_BASE_URL",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "ANTHROPIC_MODEL",
    ] {
        write(
            &settings,
            &format!(r#"{{"model":"opus","env":{{"{key}":"1"}}}}"#),
        );
        assert_eq!(
            default_model_in(Harness::ClaudeCode, Some(&home.0), &no_env),
            None,
            "{key}"
        );
    }
    // Other env keys, or a blank value, keep the model.
    write(
        &settings,
        r#"{"model":"opus","env":{"DISABLE_TELEMETRY":"1","ANTHROPIC_BASE_URL":""}}"#,
    );
    assert_eq!(
        default_model_in(Harness::ClaudeCode, Some(&home.0), &no_env).as_deref(),
        Some("opus")
    );
    // The process env still counts: the run inherits it.
    write(
        &settings,
        r#"{"model":"opus","env":{"CLAUDE_CODE_USE_BEDROCK":"1"}}"#,
    );
    let env = |k: &str| (k == "ANTHROPIC_MODEL").then(|| "sonnet".to_string());
    assert_eq!(
        default_model_in(Harness::ClaudeCode, Some(&home.0), &env).as_deref(),
        Some("sonnet")
    );
}

#[test]
fn codex_config_model_is_none_for_another_provider_a_profile_or_oss() {
    use super::codex::config_model;
    let model = "model = \"gpt-6.2-sol\"\n";
    assert_eq!(
        config_model(&format!("model_provider = \"openai\"\n{model}")),
        Some("gpt-6.2-sol".into())
    );
    assert_eq!(
        config_model(&format!("oss = false\n{model}")),
        Some("gpt-6.2-sol".into())
    );
    for setting in [
        "model_provider = \"ollama\"",
        "model_provider = \"azure\" # work",
        "model_provider = 5",
        "profile = \"fast\"",
        "oss = true",
    ] {
        assert_eq!(
            config_model(&format!("{model}{setting}\n")),
            None,
            "{setting}"
        );
        assert_eq!(
            config_model(&format!("{setting}\n{model}")),
            None,
            "{setting}"
        );
    }
    // Inside a table, they are not the top level.
    assert_eq!(
        config_model(&format!(
            "{model}[model_providers.x]\nprofile = \"a\"\noss = true\n"
        )),
        Some("gpt-6.2-sol".into())
    );
}

#[test]
fn codex_config_model_is_none_after_a_top_level_multi_line_string() {
    use super::codex::config_model;
    for open in ["\"\"\"", "'''"] {
        let text = format!("notes = {open}\nmodel = \"fake\"\n{open}\nmodel = \"gpt-6.2-sol\"\n");
        assert_eq!(config_model(&text), None, "{open}");
    }
    // One in a table does not count.
    assert_eq!(
        config_model("model = \"gpt-6.2-sol\"\n[x]\nnotes = \"\"\"\n"),
        Some("gpt-6.2-sol".into())
    );
}
