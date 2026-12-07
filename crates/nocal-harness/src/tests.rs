use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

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
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--permission-prompt-tool",
            "stdio",
            "--permission-mode",
            "default",
            "--settings",
            r#"{"disableAllHooks":false,"disableSkillShellExecution":true}"#,
            "--no-session-persistence",
            "--append-system-prompt-file",
            "/cache/local-agent/run1/system.md",
            "--mcp-config",
            "/cache/local-agent/run1/mcp.json",
            "--allowedTools",
            "mcp__nocal",
        ]
    );
    // The user's own setup stays: no lock-down flags.
    let joined = claude::args(&request("run1", None, 60), dir).join(" ");
    for gone in [
        "--tools",
        "--strict-mcp-config",
        "--setting-sources",
        "--system-prompt-file",
        "dontAsk",
        "bypass",
    ] {
        assert!(
            !joined.contains(&format!("{gone} ")) && !joined.ends_with(gone),
            "{gone}"
        );
    }
    assert!(claude::ENV.is_empty());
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
        work_dir: Some(home_in(&tmp.0)),
    };
    Fake { tmp, setup }
}

/// A fake home folder for the run to work in: the real one is never used.
fn home_in(dir: &Path) -> PathBuf {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    home
}

/// Runs on a thread; returns the event receiver, the run's control and the join.
fn start(
    fake: &Fake,
    req: StartRequest,
) -> (
    mpsc::Receiver<LocalAgentEvent>,
    RunControl,
    std::thread::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::channel();
    let control = RunControl::new();
    let setup = RunSetup {
        program: fake.setup.program.clone(),
        path_env: fake.setup.path_env.clone(),
        base_dir: fake.setup.base_dir.clone(),
        default_model: fake.setup.default_model.clone(),
        work_dir: fake.setup.work_dir.clone(),
    };
    let handle_control = control.clone();
    let handle = std::thread::spawn(move || {
        run(&req, &setup, &handle_control, |event| {
            tx.send(event).is_ok()
        });
    });
    (rx, control, handle)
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
read -r init
for want in '"subtype":"initialize"' '"PreToolUse"' '"nocal_guard"'; do
  case "$init" in *"$want"*) ;; *) echo "bad init: $init" >&2; exit 3;; esac
done
echo '{"type":"control_response","response":{"subtype":"success","request_id":"nocal_init","response":{}}}'
read -r user
for want in "What's on tomorrow?" '"type":"user"'; do
  case "$user" in *"$want"*) ;; *) echo "bad message: $user" >&2; exit 4;; esac
done
case "$*" in *"--append-system-prompt-file "*"/run-ok/system.md"*) ;; *) echo "bad args: $*" >&2; exit 5;; esac
dir=$(dirname "$(echo "$*" | sed 's/.*--mcp-config \([^ ]*\).*/\1/')")
[ -f "$dir/mcp.json" ] && [ -f "$dir/system.md" ] && [ -f "$dir/pid" ] || { echo "missing files in $dir" >&2; exit 6; }
[ "$(basename "$PWD")" = "home" ] || { echo "not in the home folder: $PWD" >&2; exit 7; }
[ -z "$CLAUDE_CODE_DISABLE_CLAUDE_MDS" ] || { echo "CLAUDE.md disabled" >&2; exit 8; }
echo '{"type":"system","subtype":"init","model":"claude-haiku"}'
echo 'not json'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"One"},{"type":"tool_use","name":"mcp__nocal__events_list","input":{}}]}}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Two"}]}}'
echo '{"type":"result","subtype":"success","is_error":false,"result":"Two","usage":{"input_tokens":5,"output_tokens":7}}'
# stdin closes after the result.
read -r more && { echo "stdin still open: $more" >&2; exit 9; }
exit 0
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
read -r _ || true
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
read -r _ || true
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
    cancel.cancel();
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
read -r _ || true
echo '{"type":"system","subtype":"init"}'
while :; do sleep 1; done
"#,
    );
    let (rx, cancel, handle) = start(&fake, request("run-kill", None, 60));
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let stopped_at = Instant::now();
    cancel.cancel();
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
read -r _ || true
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
read -r _ || true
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
    cancel.cancel();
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
    let fake = fake_cli(&format!(
        "touch '{}'\nread -r _ || true\n",
        marker.display()
    ));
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
read -r _ || true
echo '{"type":"system","subtype":"init"}'
sleep 60
"#,
    );
    let started = Instant::now();
    let mut seen = vec![];
    run(
        &request("run-gone", None, 60),
        &fake.setup,
        &RunControl::new(),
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
        &RunControl::new(),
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

// --- Claude Code permissions --------------------------------------------------

fn claude_ask(id: &str, tool: &str, input: Value) -> String {
    json!({
        "type": "control_request",
        "request_id": id,
        "request": { "subtype": "can_use_tool", "tool_name": tool, "input": input, "tool_use_id": "tu" }
    })
    .to_string()
}

fn claude_hook(id: &str, tool: &str) -> String {
    claude_hook_with(id, tool, json!({}))
}

fn claude_hook_with(id: &str, tool: &str, tool_input: Value) -> String {
    json!({
        "type": "control_request",
        "request_id": id,
        "request": {
            "subtype": "hook_callback",
            "callback_id": "nocal_guard",
            "input": { "hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": tool_input },
            "tool_use_id": "tu"
        }
    })
    .to_string()
}

fn inputs(parser: &mut dyn StreamParser) -> Vec<Value> {
    parser
        .take_input()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn claude_asks_for_shell_write_web_and_other_mcp_tools() {
    let mut parser = Harness::ClaudeCode.parser(&request("r", None, 30), Path::new("/h"));
    parser.take_input();
    let cases = [
        (
            "Bash",
            json!({"command": "rm -rf /tmp/x"}),
            "Run a command",
            "rm -rf /tmp/x",
        ),
        (
            "Write",
            json!({"file_path": "/h/a.txt", "content": "x"}),
            "Edit a file",
            "/h/a.txt\n\nNew text:\nx",
        ),
        (
            "Edit",
            json!({"file_path": "/h/b.txt", "old_string": "a", "new_string": "b"}),
            "Edit a file",
            "/h/b.txt\n\nReplace:\na\n\nWith:\nb",
        ),
        (
            "MultiEdit",
            json!({"file_path": "/h/c.txt", "edits": [
                {"old_string": "1", "new_string": "2"},
                {"old_string": "3", "new_string": "4"}
            ]}),
            "Edit a file",
            "/h/c.txt\n\nReplace:\n1\n\nWith:\n2\n\nReplace:\n3\n\nWith:\n4",
        ),
        (
            "NotebookEdit",
            json!({"notebook_path": "/h/n.ipynb", "cell_id": "c1", "new_source": "print(1)"}),
            "Edit a file",
            "/h/n.ipynb\n\nCell:\nc1\n\nNew text:\nprint(1)",
        ),
        (
            "WebFetch",
            json!({"url": "https://example.com"}),
            "Open a web page",
            "https://example.com",
        ),
        (
            "WebSearch",
            json!({"query": "nocal"}),
            "Search the web",
            "nocal",
        ),
        (
            "mcp__github__create_issue",
            json!({"title": "Bug"}),
            "Use github",
            "create_issue\ntitle: Bug",
        ),
        // A server whose name only starts with nocal is another server.
        ("mcp__nocalx__x", json!({}), "Use nocalx", "x"),
    ];
    for (n, (tool, input, title, detail)) in cases.iter().enumerate() {
        let events = parser.line(&claude_ask(&format!("r{n}"), tool, input.clone()));
        assert_eq!(
            events,
            [LocalAgentEvent::Permission {
                id: format!("p{}", n + 1),
                tool: tool.to_string(),
                title: title.to_string(),
                detail: detail.to_string(),
            }],
            "{tool}"
        );
        // The hook makes the same tools ask, whatever the user's allow list says.
        parser.line(&claude_hook(&format!("h{n}"), tool));
        let reply = inputs(parser.as_mut());
        assert_eq!(
            reply[0]["response"]["response"]["hookSpecificOutput"]["permissionDecision"], "ask",
            "{tool}"
        );
    }
}

#[test]
fn claude_safe_tools_pass_the_hook() {
    let mut parser = Harness::ClaudeCode.parser(&request("r", None, 30), Path::new("/h"));
    parser.take_input();
    for tool in [
        "Read",
        "Glob",
        "Grep",
        "TodoWrite",
        "Task",
        "Agent",
        "Skill",
        "ExitPlanMode",
        "mcp__nocal__events_list",
    ] {
        parser.line(&claude_hook("h1", tool));
        assert_eq!(
            inputs(parser.as_mut())[0]["response"]["response"],
            json!({}),
            "{tool}"
        );
    }
    // A built-in local agent passes too.
    for agent in ["general-purpose", "Explore", "Plan"] {
        let input = json!({"prompt": "go", "subagent_type": agent});
        parser.line(&claude_hook_with("h1", "Agent", input));
        assert_eq!(
            inputs(parser.as_mut())[0]["response"]["response"],
            json!({}),
            "{agent}"
        );
    }
}

#[test]
fn claude_a_subagent_with_isolation_asks() {
    let mut parser = Harness::ClaudeCode.parser(&request("r", None, 30), Path::new("/h"));
    parser.take_input();
    // An isolation, or a custom agent (which can set its own isolation).
    for (tool, input) in [
        ("Agent", json!({"prompt": "go", "isolation": "remote"})),
        ("Task", json!({"prompt": "go", "isolation": "worktree"})),
        (
            "Agent",
            json!({"prompt": "go", "subagent_type": "my-remote-agent"}),
        ),
    ] {
        parser.line(&claude_hook_with("h1", tool, input.clone()));
        assert_eq!(
            inputs(parser.as_mut())[0]["response"]["response"]["hookSpecificOutput"]["permissionDecision"],
            "ask",
            "{tool}"
        );
        let events = parser.line(&claude_ask("r1", tool, input));
        assert!(
            matches!(&events[..], [LocalAgentEvent::Permission { tool: t, .. }] if t == tool),
            "{tool}: {events:?}"
        );
    }
}

#[test]
fn claude_asks_the_user_even_for_a_safe_tool_its_rules_sent() {
    // can_use_tool only comes when the user's own rules say ask: the user
    // answers, not nocal. Plan-mode tools are answered at once.
    let mut parser = Harness::ClaudeCode.parser(&request("r", None, 30), Path::new("/h"));
    parser.take_input();
    let events = parser.line(&claude_ask("r1", "Read", json!({"file_path": "/h/a"})));
    assert_eq!(
        events,
        [LocalAgentEvent::Permission {
            id: "p1".into(),
            tool: "Read".into(),
            title: "Use Read".into(),
            detail: "file_path: /h/a".into(),
        }]
    );
    assert!(inputs(parser.as_mut()).is_empty());
    for tool in ["EnterPlanMode", "ExitPlanMode"] {
        let input = json!({"plan": "x"});
        assert_eq!(parser.line(&claude_ask("r2", tool, input.clone())), []);
        assert_eq!(
            inputs(parser.as_mut()),
            [json!({
                "type": "control_response",
                "response": { "subtype": "success", "request_id": "r2",
                    "response": { "behavior": "allow", "updatedInput": input } }
            })],
            "{tool}"
        );
    }
}

#[test]
fn claude_denies_a_request_too_long_to_show() {
    let mut parser = Harness::ClaudeCode.parser(&request("r", None, 30), Path::new("/h"));
    parser.take_input();
    // Exactly the cap: shown whole.
    let fits = "a".repeat(DETAIL_CHARS);
    let events = parser.line(&claude_ask("r1", "Bash", json!({"command": fits})));
    assert!(
        matches!(&events[..], [LocalAgentEvent::Permission { detail, .. }] if *detail == fits),
        "not shown whole"
    );
    // One more: denied at once, with no event to approve.
    let long = "a".repeat(DETAIL_CHARS + 1);
    assert_eq!(
        parser.line(&claude_ask("r2", "Bash", json!({"command": long}))),
        []
    );
    assert_eq!(
        inputs(parser.as_mut()),
        [json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": "r2",
                "response": { "behavior": "deny", "message": TOO_LONG } }
        })]
    );
}

#[test]
fn claude_fails_closed_when_the_hook_is_refused() {
    let mut parser = Harness::ClaudeCode.parser(&request("r", None, 30), Path::new("/h"));
    parser.take_input();
    let events = parser.line(
        r#"{"type":"control_response","response":{"subtype":"error","request_id":"nocal_init","error":"hooks off"}}"#,
    );
    assert!(
        matches!(&events[..], [LocalAgentEvent::Done { ok: false, error: Some(e), .. }] if e.contains("hooks off")),
        "{events:?}"
    );
    // The first message never goes.
    assert!(inputs(parser.as_mut()).is_empty());
    assert!(parser.input_done());
}

#[test]
fn claude_a_cancelled_request_is_withdrawn() {
    let mut parser = Harness::ClaudeCode.parser(&request("r", None, 30), Path::new("/h"));
    parser.take_input();
    parser.line(&claude_ask("r1", "Bash", json!({"command": "ls"})));
    parser.line(r#"{"type":"control_cancel_request","request_id":"r1"}"#);
    assert_eq!(parser.take_withdrawn(), ["p1"]);
    assert!(!parser.answer("p1", true));
    assert!(inputs(parser.as_mut()).is_empty());
}

#[test]
fn claude_answers_allow_and_deny() {
    let mut parser = Harness::ClaudeCode.parser(&request("r", None, 30), Path::new("/h"));
    parser.take_input();
    parser.line(&claude_ask("r1", "Bash", json!({"command": "ls"})));
    parser.line(&claude_ask("r2", "Bash", json!({"command": "rm x"})));
    parser.line(&claude_ask("r3", "Bash", json!({"command": "rm y"})));
    assert!(parser.answer("p1", true));
    assert!(parser.answer("p2", false));
    assert!(!parser.answer("p2", true), "answered twice");
    // Claude Code takes a request back when the tool call ends some other way.
    parser.line(r#"{"type":"control_cancel_request","request_id":"r3"}"#);
    assert!(!parser.answer("p3", true), "taken back");
    let replies = inputs(parser.as_mut());
    assert_eq!(
        replies[0]["response"]["response"],
        json!({ "behavior": "allow", "updatedInput": { "command": "ls" } })
    );
    assert_eq!(replies[1]["response"]["request_id"], "r2");
    assert_eq!(replies[1]["response"]["response"]["behavior"], "deny");
    assert_eq!(replies.len(), 2);
    // Other control requests get an error, so Claude Code does not wait.
    parser
        .line(r#"{"type":"control_request","request_id":"x","request":{"subtype":"elicitation"}}"#);
    assert_eq!(inputs(parser.as_mut())[0]["response"]["subtype"], "error");
}

/// A fake Claude Code that asks to run `rm x`, logs its stdin to
/// `stdin.log`, and prints the result.
const FAKE_CLAUDE_ASKS: &str = r#"
log="$(dirname "$0")/stdin.log"
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"type":"control_response","response":{"subtype":"success","request_id":"nocal_init","response":{}}}'
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"type":"system","subtype":"init","model":"m"}'
echo '{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"rm x"},"tool_use_id":"tu1"}}'
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"type":"result","subtype":"success","is_error":false,"result":"OK"}'
exit 0
"#;

fn stdin_log(fake: &Fake) -> Vec<Value> {
    std::fs::read_to_string(fake.tmp.0.join("bin/stdin.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn claude_run_round_trips_allow_and_deny() {
    for allow in [true, false] {
        let fake = fake_cli(FAKE_CLAUDE_ASKS);
        let (rx, control, handle) = start(&fake, request("run-ask", None, 30));
        let mut events = vec![];
        while let Ok(event) = rx.recv_timeout(Duration::from_secs(10)) {
            if let LocalAgentEvent::Permission {
                id, title, detail, ..
            } = &event
            {
                assert_eq!((title.as_str(), detail.as_str()), ("Run a command", "rm x"));
                assert!(control.answer(id, allow));
            }
            let last = matches!(event, LocalAgentEvent::Done { .. });
            events.push(event);
            if last {
                break;
            }
        }
        handle.join().unwrap();
        assert!(matches!(
            events.last(),
            Some(LocalAgentEvent::Done { ok: true, .. })
        ));
        let behavior = if allow { "allow" } else { "deny" };
        assert_eq!(
            stdin_log(&fake)[2]["response"]["response"]["behavior"],
            behavior
        );
        assert_eq!(stdin_log(&fake)[2]["response"]["request_id"], "perm-1");
    }
}

/// A fake Claude Code that asks, then ignores SIGTERM and logs the answer
/// the stop or budget sends before it exits.
const FAKE_CLAUDE_ASKS_THEN_WAITS: &str = r#"
trap '' TERM
log="$(dirname "$0")/stdin.log"
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"type":"control_response","response":{"subtype":"success","request_id":"nocal_init","response":{}}}'
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"type":"system","subtype":"init","model":"m"}'
echo '{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"rm x"},"tool_use_id":"tu1"}}'
read -r l; printf '%s\n' "$l" >> "$log"
exit 0
"#;

fn assert_denied_at_end(
    fake: &Fake,
    control: &RunControl,
    id: &str,
    code: &str,
    events: &[LocalAgentEvent],
) {
    assert_eq!(
        done_code(events.last().unwrap()).as_deref(),
        Some(code),
        "{events:?}"
    );
    let log = stdin_log(fake);
    assert_eq!(log[2]["response"]["request_id"], "perm-1", "{log:?}");
    assert_eq!(log[2]["response"]["response"]["behavior"], "deny");
    assert!(!control.answer(id, true), "still open after the run");
}

fn first_permission(rx: &mpsc::Receiver<LocalAgentEvent>) -> (String, Vec<LocalAgentEvent>) {
    let mut events = vec![];
    while let Ok(event) = rx.recv_timeout(Duration::from_secs(10)) {
        if let LocalAgentEvent::Permission { id, .. } = &event {
            let id = id.clone();
            events.push(event);
            return (id, events);
        }
        events.push(event);
    }
    panic!("no permission event: {events:?}")
}

#[test]
fn stop_denies_open_requests() {
    let fake = fake_cli(FAKE_CLAUDE_ASKS_THEN_WAITS);
    let (rx, control, handle) = start(&fake, request("run-stop-ask", None, 60));
    let (id, _) = first_permission(&rx);
    control.cancel();
    let events = collect(&rx);
    handle.join().unwrap();
    assert_denied_at_end(&fake, &control, &id, CODE_STOPPED, &events);
}

#[test]
fn budget_end_denies_open_requests() {
    let fake = fake_cli(FAKE_CLAUDE_ASKS_THEN_WAITS);
    let (rx, control, handle) = start(&fake, request("run-budget-ask", None, 1));
    let (id, _) = first_permission(&rx);
    let events = collect(&rx);
    handle.join().unwrap();
    assert_denied_at_end(&fake, &control, &id, CODE_BUDGET, &events);
}

#[test]
fn a_dropped_stream_denies_open_requests() {
    // The host's stream goes away: `on_event` returns false on the ask.
    let fake = fake_cli(FAKE_CLAUDE_ASKS_THEN_WAITS);
    let control = RunControl::new();
    let mut seen = vec![];
    run(
        &request("run-drop-ask", None, 60),
        &fake.setup,
        &control,
        |event| {
            let ask = matches!(event, LocalAgentEvent::Permission { .. });
            seen.push(event);
            !ask
        },
    );
    assert!(control.is_canceled());
    assert_denied_at_end(&fake, &control, "p1", CODE_STOPPED, &seen);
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
    let mut parser = harness.parser(&req, Path::new("/home/u"));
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
        work_dir: Some(home_in(&tmp.0)),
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
fn codex_args_keep_the_user_setup_and_add_the_guard() {
    let dir = Path::new("/cache/local-agent/run1");
    let args = codex::args(&request_for(Harness::Codex, "run1", None), dir);
    assert_eq!(args[0], "app-server");
    let joined = args.join(" ");
    for expected in [
        "-c approval_policy=\"on-request\"",
        "-c sandbox_mode=\"read-only\"",
        "-c approvals_reviewer=\"user\"",
        "-c web_search=\"disabled\"",
        "-c apps._default.default_tools_approval_mode=\"prompt\"",
        "-c shell_environment_policy.exclude=[\"NOCAL_RUN_TOKEN\"]",
        "-c log_dir=\"/cache/local-agent/run1/log\"",
        "-c mcp_servers.nocal.url=\"http://127.0.0.1:9/mcp\"",
        "-c mcp_servers.nocal.bearer_token_env_var=\"NOCAL_RUN_TOKEN\"",
        "-c mcp_servers.nocal.default_tools_approval_mode=\"approve\"",
    ] {
        assert!(joined.contains(expected), "missing {expected}: {joined}");
    }
    // The user's config, rules and sessions stay; the token never reaches the args.
    for gone in [
        "--ignore-user-config",
        "--ignore-rules",
        "--ephemeral",
        "--disable",
        "nocal_run_secret",
        "danger",
        "never",
    ] {
        assert!(!joined.contains(gone), "{gone}: {joined}");
    }
    // The model goes in thread/start, not the args.
    let with_model = codex::args(&request_for(Harness::Codex, "r", Some("gpt-5")), dir);
    assert!(!with_model.join(" ").contains("gpt-5"));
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
fn codex_parses_a_run() {
    let events = parse_fixture(Harness::Codex, Some("gpt-5"), CODEX_SUCCESS);
    assert_eq!(
        events,
        vec![
            LocalAgentEvent::Started {
                model: Some("gpt-6.2-sol".into())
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
    assert!(matches!(events[0], LocalAgentEvent::Started { .. }));
    // Retries give nothing; only turn/completed ends the run.
    assert_eq!(events.len(), 2);
    assert_eq!(done_code(&events[1]).as_deref(), Some(CODE_NOT_LOGGED_IN));
}

/// Feeds lines to a parser, then gives its events and its stdin lines.
fn feed(parser: &mut dyn StreamParser, lines: &[&str]) -> (Vec<LocalAgentEvent>, Vec<Value>) {
    let events = lines.iter().flat_map(|l| parser.line(l)).collect();
    let input = parser
        .take_input()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    (events, input)
}

#[test]
fn codex_handshake_lists_servers_and_makes_them_ask() {
    let home = Path::new("/home/u");
    let mut parser = Harness::Codex.parser(&request_for(Harness::Codex, "r", Some("gpt-5")), home);
    let opening: Vec<Value> = parser
        .take_input()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(opening[0]["method"], "initialize");
    let (_, input) = feed(parser.as_mut(), &[r#"{"id":1,"result":{}}"#]);
    assert_eq!(input[0], json!({ "method": "initialized" }));
    assert_eq!(input[1]["method"], "mcpServerStatus/list");
    // Two pages of servers: a plugin's server is not under mcp_servers.
    let (_, input) = feed(
        parser.as_mut(),
        &[
            r#"{"id":2,"result":{"data":[{"name":"github","pluginId":null,"tools":{"create_issue":{},"a.b":{}}},{"name":"dotted.name","pluginId":null}],"nextCursor":"c2"}}"#,
        ],
    );
    assert_eq!(input[0]["params"]["cursor"], "c2");
    let (_, input) = feed(
        parser.as_mut(),
        &[
            r#"{"id":2,"result":{"data":[{"name":"figma","pluginId":"figma@x"},{"name":"nocal","pluginId":null},{"name":"linear","pluginId":null}],"nextCursor":null}}"#,
        ],
    );
    let start = &input[0];
    assert_eq!(start["method"], "thread/start");
    let p = &start["params"];
    assert_eq!(p["cwd"], "/home/u");
    assert_eq!(p["model"], "gpt-5");
    assert_eq!(p["approvalPolicy"], "on-request");
    assert_eq!(p["approvalsReviewer"], "user");
    assert_eq!(p["sandbox"], "read-only");
    assert_eq!(p["developerInstructions"], "You are nocal.");
    assert_eq!(p["ephemeral"], true);
    assert_eq!(
        p["config"],
        json!({
            "mcp_servers.github.default_tools_approval_mode": "prompt",
            "mcp_servers.github.tools.create_issue.approval_mode": "prompt",
            "plugins.figma@x.mcp_servers.figma.default_tools_approval_mode": "prompt",
            "mcp_servers.linear.default_tools_approval_mode": "prompt",
        })
    );
    let (events, input) = feed(
        parser.as_mut(),
        &[r#"{"id":3,"result":{"thread":{"id":"thr_1"},"model":"gpt-5"}}"#],
    );
    assert_eq!(
        events,
        [LocalAgentEvent::Started {
            model: Some("gpt-5".into())
        }]
    );
    assert_eq!(input[0]["method"], "turn/start");
    assert_eq!(input[0]["params"]["threadId"], "thr_1");
    assert_eq!(
        input[0]["params"]["input"][0]["text"],
        "What's on tomorrow?"
    );
    assert!(!parser.input_done());
}

#[test]
fn codex_a_failed_server_list_fails_the_run() {
    let mut parser =
        Harness::Codex.parser(&request_for(Harness::Codex, "r", None), Path::new("/h"));
    let (events, _) = feed(
        parser.as_mut(),
        &[
            r#"{"id":1,"result":{}}"#,
            r#"{"id":2,"error":{"code":-32603,"message":"boom"}}"#,
        ],
    );
    assert_eq!(
        events,
        [LocalAgentEvent::failed(
            "Codex could not list its MCP servers: boom".into(),
            CODE_FAILED
        )]
    );
    assert!(parser.input_done());
}

#[test]
fn codex_approvals_become_permission_events() {
    let mut parser =
        Harness::Codex.parser(&request_for(Harness::Codex, "r", None), Path::new("/h"));
    parser.take_input();
    let (events, input) = feed(
        parser.as_mut(),
        &[
            r#"{"id":10,"method":"item/commandExecution/requestApproval","params":{"threadId":"t","turnId":"u","itemId":"i1","command":"rm -rf build","cwd":"/h"}}"#,
            r#"{"method":"item/started","params":{"item":{"type":"fileChange","id":"i2","changes":[{"path":"/h/a.txt","kind":"add","diff":""},{"path":"/h/b.txt","kind":"update","diff":"-x\n+y"}]}}}"#,
            r#"{"id":11,"method":"item/fileChange/requestApproval","params":{"threadId":"t","turnId":"u","itemId":"i2","grantRoot":"/h"}}"#,
            r#"{"id":12,"method":"mcpServer/elicitation/request","params":{"threadId":"t","turnId":"u","serverName":"github","mode":"form","message":"Allow create_issue?","requestedSchema":{},"_meta":{"codex_approval_kind":"mcp_tool_call","tool_name":"create_issue","tool_title":"Create issue","tool_params":{"title":"Bug"}}}}"#,
            r#"{"id":13,"method":"item/permissions/requestApproval","params":{"threadId":"t","turnId":"u","itemId":"i3","cwd":"/h","reason":"Needs the network","permissions":{"network":{"enabled":true}}}}"#,
            r#"{"id":14,"method":"item/tool/requestUserInput","params":{}}"#,
        ],
    );
    let p = |id: &str, tool: &str, title: &str, detail: &str| LocalAgentEvent::Permission {
        id: id.into(),
        tool: tool.into(),
        title: title.into(),
        detail: detail.into(),
    };
    assert_eq!(
        events,
        [
            p("p1", "shell", "Run a command", "rm -rf build"),
            p(
                "p2",
                "apply_patch",
                "Edit a file",
                "/h/a.txt\n\n/h/b.txt\n-x\n+y\n\nAlso allows writes anywhere under: /h",
            ),
            p(
                "p3",
                "github.create_issue",
                "Use github",
                "Allow create_issue?\nCreate issue\ntitle: Bug"
            ),
            p(
                "p4",
                "request_permissions",
                "Allow more access",
                r#"Needs the network
{"network":{"enabled":true}}"#
            ),
        ]
    );
    // An unknown request gets an error at once, so Codex does not wait.
    assert_eq!(input[0]["id"], 14);
    assert_eq!(input[0]["error"]["code"], -32601);
    assert!(parser.answer("p1", true));
    assert!(parser.answer("p2", false));
    assert!(parser.answer("p3", true));
    assert!(parser.answer("p4", false));
    assert!(!parser.answer("p4", true), "answered twice");
    assert!(!parser.answer("p9", true), "unknown");
    let replies: Vec<Value> = parser
        .take_input()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        replies,
        [
            json!({ "id": 10, "result": { "decision": "accept" } }),
            json!({ "id": 11, "result": { "decision": "decline" } }),
            json!({ "id": 12, "result": { "action": "accept", "content": {}, "_meta": null } }),
            json!({ "id": 13, "result": { "permissions": {}, "scope": "turn" } }),
        ]
    );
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

/// A fake `codex app-server`: answers the handshake, asks to run a command,
/// and logs what it reads to `stdin.log` next to itself.
const FAKE_CODEX: &str = r#"
log="$(dirname "$0")/stdin.log"
[ "$NOCAL_RUN_TOKEN" = "nocal_run_secret" ] || { echo "no token" >&2; exit 4; }
case "$*" in *nocal_run_secret*) echo "token in args" >&2; exit 6;; esac
[ "$(basename "$PWD")" = "home" ] || { echo "not in the home folder: $PWD" >&2; exit 7; }
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"id":1,"result":{}}'
read -r l; printf '%s\n' "$l" >> "$log"
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"id":2,"result":{"data":[{"name":"github","pluginId":null}],"nextCursor":null}}'
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"id":3,"result":{"thread":{"id":"thr_1"},"model":"gpt-6.2-sol"}}'
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"id":4,"result":{"turn":{"id":"turn_1"}}}'
echo '{"id":"a1","method":"item/commandExecution/requestApproval","params":{"threadId":"thr_1","turnId":"turn_1","itemId":"c1","command":"touch x"}}'
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m1","text":"Done."}}}'
echo '{"method":"turn/completed","params":{"threadId":"thr_1","turn":{"id":"turn_1","status":"completed","error":null}}}'
read -r l && { echo "stdin still open" >&2; exit 9; }
exit 0
"#;

#[test]
fn codex_run_asks_and_passes_the_answer_back() {
    for allow in [true, false] {
        let fake = fake_named("codex", FAKE_CODEX);
        let (rx, control, handle) = start(&fake, request_for(Harness::Codex, "run-codex", None));
        let mut events = vec![];
        while let Ok(event) = rx.recv_timeout(Duration::from_secs(10)) {
            if let LocalAgentEvent::Permission {
                id, title, detail, ..
            } = &event
            {
                assert_eq!(
                    (title.as_str(), detail.as_str()),
                    ("Run a command", "touch x")
                );
                assert!(control.answer(id, allow));
                assert!(!control.answer(id, allow), "answered twice");
            }
            let last = matches!(event, LocalAgentEvent::Done { .. });
            events.push(event);
            if last {
                break;
            }
        }
        handle.join().unwrap();
        assert!(
            matches!(events.last(), Some(LocalAgentEvent::Done { ok: true, .. })),
            "{events:?}"
        );
        let log = std::fs::read_to_string(fake.tmp.0.join("bin/stdin.log")).unwrap();
        let lines: Vec<Value> = log
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[3]["method"], "thread/start");
        assert!(
            lines[3]["params"]["cwd"]
                .as_str()
                .unwrap()
                .ends_with("/home")
        );
        assert_eq!(
            lines[3]["params"]["config"],
            json!({ "mcp_servers.github.default_tools_approval_mode": "prompt" })
        );
        let decision = if allow { "accept" } else { "decline" };
        assert_eq!(
            lines[5],
            json!({ "id": "a1", "result": { "decision": decision } })
        );
        assert!(!fake.setup.base_dir.join("run-codex").exists());
    }
}

// --- Gemini CLI ---------------------------------------------------------------

const GEMINI_SUCCESS: &str = include_str!("../fixtures/gemini-success.jsonl");
const GEMINI_ERROR: &str = include_str!("../fixtures/gemini-error.jsonl");

#[test]
fn gemini_args_use_acp_and_the_admin_policy() {
    let req = request_for(Harness::GeminiCli, "r", None);
    assert_eq!(
        gemini::args(&req, Path::new("/d")),
        [
            "--acp",
            "--approval-mode",
            "default",
            "--admin-policy",
            "/d/policy.toml"
        ]
    );
    let with_model = gemini::args(
        &request_for(Harness::GeminiCli, "r", Some("pro")),
        Path::new("/d"),
    );
    assert_eq!(&with_model[with_model.len() - 2..], ["--model", "pro"]);
    for arg in &with_model {
        assert!(
            !arg.contains("yolo") && !arg.contains("extensions"),
            "{arg}"
        );
    }
}

#[test]
fn gemini_env_keeps_the_user_home() {
    let env = Harness::GeminiCli.env(
        &request_for(Harness::GeminiCli, "r", None),
        Path::new("/run"),
    );
    assert_eq!(env, [("NO_BROWSER".to_string(), "true".to_string())]);
}

#[test]
fn gemini_policy_asks_for_everything_but_reads_and_nocal() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new();
    gemini::write_files(&request_for(Harness::GeminiCli, "r", None), &tmp.0).unwrap();
    let path = tmp.0.join("policy.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text, gemini::policy());
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(text.contains("[[rule]]\ntoolName = \"*\"\ndecision = \"ask_user\"\npriority = 100\n"));
    for tool in [
        "read_file",
        "glob",
        "grep_search",
        "list_directory",
        "write_todos",
    ] {
        assert!(
            text.contains(&format!(
                "toolName = \"{tool}\"\ndecision = \"allow\"\npriority = 200"
            )),
            "{tool}"
        );
    }
    assert!(
        text.contains(
            "mcpName = \"nocal\"\ntoolName = \"*\"\ndecision = \"allow\"\npriority = 200"
        )
    );
    for tool in [
        "run_shell_command",
        "write_file",
        "replace",
        "web_fetch",
        "google_web_search",
    ] {
        assert!(!text.contains(&format!("\"{tool}\"")), "{tool}");
    }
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
fn gemini_parses_chunks_into_one_text_per_turn() {
    let events = parse_fixture(Harness::GeminiCli, None, GEMINI_SUCCESS);
    assert_eq!(
        events,
        vec![
            LocalAgentEvent::Started {
                model: Some("gemini-3-pro".into())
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
                input_tokens: None,
                output_tokens: None,
            },
        ]
    );
}

#[test]
fn gemini_error_answer_fails_the_run() {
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
                Some("Internal error: Reached max session turns for this session.")
            );
            assert_eq!(error_code.as_deref(), Some(CODE_FAILED));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn gemini_handshake_adds_nocal_and_prepends_the_prompt() {
    let mut parser = Harness::GeminiCli.parser(
        &request_for(Harness::GeminiCli, "r", None),
        Path::new("/home/u"),
    );
    let opening: Vec<Value> = parser
        .take_input()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(opening[0]["method"], "initialize");
    assert_eq!(opening[0]["params"]["protocolVersion"], 1);
    let (_, input) = feed(
        parser.as_mut(),
        &[r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#],
    );
    assert_eq!(input[0]["method"], "session/new");
    assert_eq!(
        input[0]["params"],
        json!({
            "cwd": "/home/u",
            "mcpServers": [{
                "type": "http",
                "name": "nocal",
                "url": "http://127.0.0.1:9/mcp",
                "headers": [{ "name": "Authorization", "value": "Bearer nocal_run_secret" }]
            }]
        })
    );
    let (events, input) = feed(
        parser.as_mut(),
        &[r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s-1"}}"#],
    );
    assert_eq!(events, [LocalAgentEvent::Started { model: None }]);
    assert_eq!(input[0]["method"], "session/prompt");
    assert_eq!(input[0]["params"]["sessionId"], "s-1");
    assert_eq!(
        input[0]["params"]["prompt"][0]["text"],
        "You are nocal.\n\nWhat's on tomorrow?"
    );
}

#[test]
fn gemini_permission_requests_pick_the_once_options() {
    let mut parser =
        Harness::GeminiCli.parser(&request_for(Harness::GeminiCli, "r", None), Path::new("/h"));
    parser.take_input();
    let options = r#"[{"optionId":"proceed_always","name":"Always","kind":"allow_always"},{"optionId":"proceed_once","name":"Allow","kind":"allow_once"},{"optionId":"cancel","name":"Deny","kind":"reject_once"}]"#;
    let ask = |id: u32, call: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"session/request_permission","params":{{"sessionId":"s-1","toolCall":{call},"options":{options}}}}}"#
        )
    };
    let lines = [
        ask(
            20,
            r#"{"toolCallId":"run_shell_command-1765","title":"ls -la","kind":"execute","rawInput":{"command":"ls -la"}}"#,
        ),
        ask(
            21,
            r#"{"toolCallId":"write_file-1766","title":"Write a.txt","kind":"edit","locations":[{"path":"/h/a.txt"}]}"#,
        ),
        ask(
            22,
            r#"{"toolCallId":"web_fetch-1767","title":"Fetch","kind":"fetch","rawInput":{"url":"https://example.com"}}"#,
        ),
        ask(
            23,
            r#"{"toolCallId":"mcp_github_create_issue-1768","title":"create_issue (github MCP Server)","kind":"other","rawInput":{"title":"Bug"}}"#,
        ),
    ];
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let (events, _) = feed(parser.as_mut(), &lines);
    let p = |id: &str, tool: &str, title: &str, detail: &str| LocalAgentEvent::Permission {
        id: id.into(),
        tool: tool.into(),
        title: title.into(),
        detail: detail.into(),
    };
    assert_eq!(
        events,
        [
            p("p1", "run_shell_command", "Run a command", "ls -la"),
            p("p2", "write_file", "Edit a file", "/h/a.txt"),
            p("p3", "web_fetch", "Open a web page", "https://example.com"),
            p(
                "p4",
                "mcp_github_create_issue",
                "Use github",
                "create_issue (github MCP Server)\ntitle: Bug"
            ),
        ]
    );
    assert!(parser.answer("p1", true));
    assert!(parser.answer("p2", false));
    assert!(!parser.answer("p2", false));
    let replies: Vec<Value> = parser
        .take_input()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        replies,
        [
            json!({ "jsonrpc": "2.0", "id": 20, "result": { "outcome": { "outcome": "selected", "optionId": "proceed_once" } } }),
            json!({ "jsonrpc": "2.0", "id": 21, "result": { "outcome": { "outcome": "selected", "optionId": "cancel" } } }),
        ]
    );
}

#[test]
fn gemini_auth_failure_on_stderr_is_not_logged_in() {
    // Exit 41 with plain text on stderr and no answer.
    let fake = fake_named(
        "gemini",
        r#"
read -r _ || true
case "$*" in *"--acp"*"--admin-policy "*"/run-gem/policy.toml"*) ;; *) echo "bad args: $*" >&2; exit 3;; esac
[ -z "$GEMINI_CLI_HOME" ] && [ -z "$GEMINI_SYSTEM_MD" ] || { echo "private home" >&2; exit 4; }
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
fn gemini_run_asks_and_passes_the_answer_back() {
    let fake = fake_named(
        "gemini",
        r#"
log="$(dirname "$0")/stdin.log"
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s-1"}}'
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"s-1","toolCall":{"toolCallId":"run_shell_command-1","title":"rm x","kind":"execute","rawInput":{"command":"rm x"}},"options":[{"optionId":"ok","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Deny","kind":"reject_once"}]}}'
read -r l; printf '%s\n' "$l" >> "$log"
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Done."}}}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
read -r l && { echo "stdin still open" >&2; exit 9; }
exit 0
"#,
    );
    let (rx, control, handle) = start(&fake, request_for(Harness::GeminiCli, "run-gem2", None));
    let mut events = vec![];
    while let Ok(event) = rx.recv_timeout(Duration::from_secs(10)) {
        if let LocalAgentEvent::Permission { id, .. } = &event {
            assert!(control.answer(id, false));
        }
        let last = matches!(event, LocalAgentEvent::Done { .. });
        events.push(event);
        if last {
            break;
        }
    }
    handle.join().unwrap();
    assert_eq!(events.len(), 4, "{events:?}");
    assert!(matches!(events[3], LocalAgentEvent::Done { ok: true, .. }));
    let log = std::fs::read_to_string(fake.tmp.0.join("bin/stdin.log")).unwrap();
    let lines: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(
        lines[1]["params"]["cwd"]
            .as_str()
            .unwrap()
            .ends_with("/home")
    );
    assert_eq!(
        lines[3],
        json!({ "jsonrpc": "2.0", "id": 7, "result": { "outcome": { "outcome": "selected", "optionId": "no" } } })
    );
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
        work_dir: None,
    };
    let mut events = vec![];
    run(&req, &setup, &RunControl::new(), |e| {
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
read -r _ || true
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
    let cancel = RunControl::new();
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
            cancel.cancel();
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
read -r _ || true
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

#[test]
fn gemini_never_picks_an_always_option() {
    let mut parser =
        Harness::GeminiCli.parser(&request_for(Harness::GeminiCli, "r", None), Path::new("/h"));
    parser.take_input();
    // Only "always" options: Allow and Deny both cancel, which denies.
    let options = r#"[{"optionId":"a","name":"Always","kind":"allow_always"},{"optionId":"r","name":"Never","kind":"reject_always"}]"#;
    let ask = |id: u32| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"session/request_permission","params":{{"sessionId":"s-1","toolCall":{{"toolCallId":"x","title":"ls","kind":"execute","rawInput":{{"command":"ls"}}}},"options":{options}}}}}"#
        )
    };
    feed(parser.as_mut(), &[&ask(30), &ask(31)]);
    assert!(parser.answer("p1", true));
    assert!(parser.answer("p2", false));
    let cancelled = json!({ "outcome": "cancelled" });
    let replies = inputs(parser.as_mut());
    assert_eq!(replies[0]["result"]["outcome"], cancelled);
    assert_eq!(replies[1]["result"]["outcome"], cancelled);
}

#[test]
fn gemini_rejects_a_request_too_long_to_show() {
    let mut parser =
        Harness::GeminiCli.parser(&request_for(Harness::GeminiCli, "r", None), Path::new("/h"));
    parser.take_input();
    let long = "a".repeat(DETAIL_CHARS + 1);
    let line = format!(
        r#"{{"jsonrpc":"2.0","id":40,"method":"session/request_permission","params":{{"sessionId":"s-1","toolCall":{{"toolCallId":"x","title":"run","kind":"execute","rawInput":{{"command":"{long}"}}}},"options":[{{"optionId":"no","name":"Deny","kind":"reject_once"}}]}}}}"#
    );
    let (events, input) = feed(parser.as_mut(), &[&line]);
    assert_eq!(events, []);
    assert_eq!(
        input,
        [
            json!({ "jsonrpc": "2.0", "id": 40, "result": { "outcome": { "outcome": "selected", "optionId": "no" } } })
        ]
    );
}

#[test]
fn codex_a_resolved_request_is_withdrawn_and_a_long_one_declined() {
    let mut parser =
        Harness::Codex.parser(&request_for(Harness::Codex, "r", None), Path::new("/h"));
    parser.take_input();
    let (events, _) = feed(
        parser.as_mut(),
        &[
            r#"{"id":10,"method":"item/commandExecution/requestApproval","params":{"threadId":"t","turnId":"u","itemId":"i1","command":"ls"}}"#,
            r#"{"method":"serverRequest/resolved","params":{"threadId":"t","requestId":10}}"#,
        ],
    );
    assert_eq!(events.len(), 1);
    assert_eq!(parser.take_withdrawn(), ["p1"]);
    assert!(!parser.answer("p1", true));
    let long = "a".repeat(DETAIL_CHARS + 1);
    let line = format!(
        r#"{{"id":11,"method":"item/commandExecution/requestApproval","params":{{"threadId":"t","turnId":"u","itemId":"i2","command":"{long}"}}}}"#
    );
    let (events, input) = feed(parser.as_mut(), &[&line]);
    assert_eq!(events, []);
    assert_eq!(
        input,
        [json!({ "id": 11, "result": { "decision": "decline" } })]
    );
}
