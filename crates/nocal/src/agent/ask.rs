//! What `nocal ask`, `nocal agent engines` and `nocal agent test` share
//! (port of `src/agent/ask.ts`): engine and model flags, picking a ready
//! CLI, how to start it, and the headless test run.

use crate::errors::{CliError, EXIT_ERROR, Result, usage_error};
use nocal_harness::program::{Launch, Located};
use nocal_harness::{
    CODE_MISSING, CODE_NOT_LOGGED_IN, CODE_STOPPED, Harness, LocalAgentEvent, LocalHarness,
};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// The CLIs in the order `nocal ask` tries them.
pub const HARNESS_IDS: [Harness; 3] = [Harness::ClaudeCode, Harness::Codex, Harness::GeminiCli];

/// The executor id the API uses: `claude_code`, `codex` or `gemini_cli`.
pub fn harness_id(h: Harness) -> &'static str {
    match h {
        Harness::ClaudeCode => "claude_code",
        Harness::Codex => "codex",
        Harness::GeminiCli => "gemini_cli",
    }
}

/// What to pass to `--engine`.
pub fn engine_flag(h: Harness) -> &'static str {
    match h {
        Harness::ClaudeCode => "claude",
        Harness::Codex => "codex",
        Harness::GeminiCli => "gemini",
    }
}

/// The models each CLI offers, besides its own default (`HARNESS_MODELS`
/// in `src/agent/types.ts`; a test checks them against the harness golden
/// file).
pub fn harness_models(h: Harness) -> &'static [&'static str] {
    match h {
        Harness::ClaudeCode => &[
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-fable-5-2",
        ],
        Harness::Codex => &["gpt-6.2-sol", "gpt-6.2-astra", "gpt-6-luna"],
        Harness::GeminiCli => &["pro", "flash", "flash-lite"],
    }
}

/// `--engine` values: the short name, the executor id, or the id with a dash.
pub fn parse_engine(value: &str) -> Result<Harness> {
    let v = value.trim().to_lowercase().replace('-', "_");
    HARNESS_IDS
        .into_iter()
        .find(|h| v == harness_id(*h) || v == engine_flag(*h))
        .ok_or_else(|| usage_error(format!("--engine must be claude, codex or gemini: {value}")))
}

/// `MODEL_RE`: `^[A-Za-z0-9][A-Za-z0-9._:[\]-]{0,63}$`.
pub fn model_ok(model: &str) -> bool {
    let bytes = model.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._:[]-".contains(b))
}

pub fn parse_model(value: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = value else { return Ok(None) };
    let model = raw.trim();
    if model.is_empty() {
        return Ok(None);
    }
    if !model_ok(model) {
        return Err(usage_error(format!(
            "--model must be a plain model name, such as sonnet: {raw}"
        )));
    }
    Ok(Some(model.to_string()))
}

/// A run or conversation id the CLI passes to the API.
pub fn parse_run_id(value: &str, flag: &str) -> Result<String> {
    let ok = (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !ok {
        return Err(usage_error(format!(
            "{flag} must be an id that nocal printed: {value}"
        )));
    }
    Ok(value.to_string())
}

pub fn harness_error(
    code: &str,
    message: impl Into<String>,
    fields: Option<Map<String, Value>>,
) -> CliError {
    let code = match code {
        "harness_missing" => "harness_missing",
        "harness_not_logged_in" => "harness_not_logged_in",
        "budget_exceeded" => "budget_exceeded",
        "run_cancelled" => "run_cancelled",
        _ => "harness_failed",
    };
    let mut err = CliError::new(message, code, EXIT_ERROR);
    if let Some(fields) = fields {
        for (k, v) in fields {
            err = err.with_field(&k, v);
        }
    }
    err
}

/// Ready to run: installed, startable, and not logged out.
pub fn is_ready(h: &LocalHarness) -> bool {
    h.path.is_some() && h.problems.is_empty()
}

fn problem_line(h: &LocalHarness) -> String {
    match h.problems.first() {
        Some(p) => format!("{} {}", p.text, p.fix),
        None => format!("{} is not ready.", h.name),
    }
}

fn not_ready(h: &LocalHarness) -> CliError {
    let code = if h.path.is_some() && h.logged_in == Some(false) {
        CODE_NOT_LOGGED_IN
    } else {
        CODE_MISSING
    };
    harness_error(code, problem_line(h), None)
}

/// The CLI to run: `wanted`, or the first ready one in the order Claude
/// Code, Codex, Gemini CLI. It stops at the first ready one.
pub fn pick_harness(
    wanted: Option<Harness>,
    check: &dyn Fn(Harness) -> LocalHarness,
) -> Result<LocalHarness> {
    if let Some(wanted) = wanted {
        let h = check(wanted);
        return if is_ready(&h) {
            Ok(h)
        } else {
            Err(not_ready(&h))
        };
    }
    let mut seen = Vec::new();
    for id in HARNESS_IDS {
        let h = check(id);
        if is_ready(&h) {
            return Ok(h);
        }
        seen.push(h);
    }
    let logged_out = seen
        .iter()
        .any(|h| h.path.is_some() && h.logged_in == Some(false));
    let lines: Vec<String> = seen.iter().map(problem_line).collect();
    Err(harness_error(
        if logged_out {
            CODE_NOT_LOGGED_IN
        } else {
            CODE_MISSING
        },
        format!(
            "No coding-agent CLI is ready to run nocal's agent. {}",
            lines.join(" ")
        ),
        None,
    ))
}

/// How to start the CLI, or the harness error.
pub fn launch_of(h: Harness, located: Option<Located>) -> Result<Launch> {
    match located {
        None => Err(harness_error(
            CODE_MISSING,
            format!("{} is not installed. {}", h.name(), h.install_fix()),
            None,
        )),
        Some(Located::Unrunnable { why, .. }) => Err(harness_error(
            CODE_MISSING,
            format!(
                "{} is installed, but nocal can't start it: {why} {}",
                h.name(),
                h.install_fix()
            ),
            None,
        )),
        Some(Located::Ok { launch, .. }) => Ok(launch),
    }
}

/// Where the test's MCP server points: a closed loopback port, so the
/// test never reaches nocal.
pub const TEST_MCP_URL: &str = "http://127.0.0.1:9/mcp";
const TEST_SYSTEM: &str = "You check that this command-line tool runs. Do not use any tool. Reply with the single word OK.";

/// `Math.round(ms / 100) / 10`: seconds with one decimal.
pub fn tenths(ms: u128) -> Value {
    crate::js::json_number(((ms as f64) / 100.0).round() / 10.0)
}

/// Runs the CLI headless exactly as an ask does, with a tiny prompt and
/// no nocal server. Returns `nocal agent test --json` output.
pub fn test_harness(
    harness: Harness,
    model: Option<String>,
    launch: Launch,
    runs_dir: &Path,
    cancel: &AtomicBool,
) -> Value {
    let req = nocal_harness::StartRequest {
        run_id: format!("test-{}", crate::private_file::random_hex(6)),
        harness,
        model,
        system_prompt: TEST_SYSTEM.into(),
        first_message: "Reply with OK.".into(),
        mcp_url: TEST_MCP_URL.into(),
        run_token: format!("nocal_run_{}", "test".repeat(5)),
        budget_seconds: 90,
    };
    let setup = nocal_harness::RunSetup {
        program: launch,
        path_env: nocal_harness::run_path(),
        base_dir: runs_dir.to_path_buf(),
    };
    let start = Instant::now();
    let mut texts: Vec<String> = Vec::new();
    let mut done = None;
    nocal_harness::run(&req, &setup, cancel, |event| {
        match event {
            LocalAgentEvent::Text { text } => texts.push(text),
            end @ LocalAgentEvent::Done { .. } => done = Some(end),
            _ => {}
        }
        true
    });
    let seconds = tenths(start.elapsed().as_millis());
    let joined = texts.join("\n\n");
    let (ok, error, error_code, result_text) = match done {
        Some(LocalAgentEvent::Done {
            ok,
            error,
            error_code,
            result_text,
            ..
        }) => (ok, error, error_code, result_text),
        _ => (false, None, None, None),
    };
    let answer = Some(joined.trim().to_string())
        .filter(|a| !a.is_empty())
        .or_else(|| {
            result_text
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty())
        });
    let stopped = error_code.as_deref() == Some(CODE_STOPPED);
    let code = if stopped {
        "run_cancelled".to_string()
    } else {
        error_code.unwrap_or_else(|| "harness_failed".into())
    };
    json!({
        "executor": harness_id(harness),
        "name": harness.name(),
        "ok": ok,
        "seconds": seconds,
        "answer": answer,
        "error": if ok { None } else if stopped { Some("The test was stopped.".to_string()) } else { Some(error.unwrap_or_else(|| "The CLI ended without an answer.".into())) },
        "error_code": if ok { None } else { Some(code) },
    })
}

/// Watch for Ctrl-C while `work` runs, and set `cancel` when it comes.
pub fn with_interrupt<T>(cancel: &AtomicBool, work: impl FnOnce() -> T) -> T {
    crate::signals::catch_stop_signals();
    let finished = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !finished.load(Ordering::SeqCst) {
                if crate::signals::stop_requested() {
                    cancel.store(true, Ordering::SeqCst);
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        });
        let out = work();
        finished.store(true, Ordering::SeqCst);
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_match_the_harness_golden_file() {
        let golden: Value = serde_json::from_str(include_str!(
            "../../../nocal-harness/fixtures/harness-golden.json"
        ))
        .unwrap();
        let text = serde_json::to_string(&golden).unwrap();
        for h in HARNESS_IDS {
            for m in harness_models(h) {
                assert!(text.contains(&format!("\"id\":\"{m}\"")), "{m}");
            }
        }
    }

    #[test]
    fn engine_and_model_flags() {
        assert_eq!(parse_engine(" Claude-Code ").unwrap(), Harness::ClaudeCode);
        assert_eq!(parse_engine("gemini").unwrap(), Harness::GeminiCli);
        assert_eq!(
            parse_engine("gpt").unwrap_err().message,
            "--engine must be claude, codex or gemini: gpt"
        );
        assert_eq!(parse_model(Some("  ")).unwrap(), None);
        assert_eq!(
            parse_model(Some("claude-opus-4-1[1m]")).unwrap().as_deref(),
            Some("claude-opus-4-1[1m]")
        );
        assert!(parse_model(Some("-x")).is_err());
        assert!(parse_model(Some("a b")).is_err());
        assert!(parse_run_id("abc_1-2", "--conversation").is_ok());
        assert_eq!(
            parse_run_id("a/b", "--conversation").unwrap_err().message,
            "--conversation must be an id that nocal printed: a/b"
        );
    }

    #[test]
    fn pick_reports_every_problem() {
        let missing = |h: Harness| LocalHarness {
            id: h,
            name: h.name(),
            path: None,
            version: None,
            logged_in: None,
            problems: vec![nocal_harness::Problem {
                text: format!("{} is not installed.", h.name()),
                fix: "Install it.".into(),
            }],
        };
        let err = pick_harness(None, &missing).unwrap_err();
        assert_eq!(err.code, "harness_missing");
        assert!(err.message.starts_with(
            "No coding-agent CLI is ready to run nocal's agent. Claude Code is not installed. Install it. Codex"
        ));
    }
}
