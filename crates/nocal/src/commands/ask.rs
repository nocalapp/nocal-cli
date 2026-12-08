//! `nocal ask`: start a run on the API, run it through a local
//! coding-agent CLI, and report it with the run token. The nocal CLI never
//! runs nocal's cloud AI.

use super::agent::{ask_runs_dir, refuse_in_run};
use super::conversations::{conversation_not_found, conversation_runs, latest_ask, parse_run_id};
use crate::agent::ask::{
    harness_error, harness_id, launch_of, parse_engine, parse_model, pick_harness, with_interrupt,
};
use crate::agent::report::{FLUSH_MS, HEARTBEAT_MS, REPORT_TIMEOUT_MS, RunReporter, finish_for};
use crate::agent::server::validate_start;
use crate::args::{Action, Arg, Cmd, Opt, OptMap, OptMapExt};
use crate::auth::session::Session;
use crate::context::Ctx;
use crate::errors::{
    CliError, EXIT_API, Result, first_api_error, sanitize_body, strip_control, usage_error,
};
use crate::http::{ApiClient, ApiRequest, RequestBody, error_detail};
use crate::output::Mode;
use nocal_harness::program::Launch;
use nocal_harness::{
    CODE_BUDGET, CODE_NOT_LOGGED_IN, CODE_STOPPED, Harness, LocalAgentEvent, RunControl,
};
use serde_json::{Map, Value, json};
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::sync::{Arc, mpsc};

const ASK_HELP: &str = "
nocal ask runs nocal's agent through a coding-agent CLI on this computer:
Claude Code, Codex or Gemini CLI, run headless with your own login and
setup, plus nocal's tools. The model runs in that CLI. Shell commands, file
edits, web requests and other MCP servers' tools ask first on the terminal;
without one they are denied. The nocal CLI never runs nocal's cloud AI.

Examples:
  nocal ask \"What's on my calendar tomorrow?\"
  nocal ask --engine codex --model gpt-5.5 \"Who am I meeting this week?\"
  nocal ask --continue \"And on Friday?\"
  nocal ask --conversation <conversation_id> \"Move the 1:1 to the afternoon?\"

The answer goes to stdout as it arrives. The conversation id goes to
stderr at the end; list conversations with `nocal conversations list`.
--json prints {run_id, conversation_id, previous_run_id, executor, model,
status, answer} once the run ends. `nocal agent engines` lists the
engines; `nocal agent test` checks one.

Error codes: harness_missing, harness_not_logged_in, harness_failed,
budget_exceeded, run_cancelled (exit 1); agent_not_allowed (exit 2);
insufficient_scope, agent_runs_not_entitled, run_in_progress,
rate_limited, invalid_previous_run_id, conversation_not_found (exit 4).";

pub fn command() -> Cmd {
    let mut cmd = Cmd::new(
        "ask",
        "Ask nocal's agent a question. It runs through Claude Code, Codex or Gemini CLI on this computer, with your own login.",
    )
    .arg(Arg::new("[question...]", "What to ask"))
    .option(Opt::new(
        "--engine <name>",
        "The CLI to run it: claude, codex or gemini (default: the first ready one, in that order)",
    ))
    .option(Opt::new(
        "--model <name>",
        "The model the CLI uses, such as sonnet (default: the CLI's own)",
    ))
    .option(Opt::new(
        "--continue",
        "Follow up your most recent conversation",
    ))
    .option(Opt::new(
        "--conversation <conversation_id>",
        "Follow up this conversation (ids from `nocal conversations list`)",
    ))
    .after(ASK_HELP)
    .action(Action::Run(run));
    cmd.summary = "Ask nocal's agent, run through your own Claude Code, Codex or Gemini CLI".into();
    cmd
}

fn run(ctx: &Ctx, args: &[Vec<String>], opts: &OptMap) -> Result<()> {
    if opts.flag("continue") && opts.str("conversation").is_some() {
        return Err(usage_error("Pass --continue or --conversation, not both."));
    }
    refuse_in_run(&ctx.env, "nocal ask")?;
    let question = args.first().map(|w| w.join(" ")).unwrap_or_default();
    let question = question.trim();
    if question.is_empty() {
        return Err(usage_error("Ask a question: nocal ask \"<question>\"."));
    }
    ask(ctx, question, opts)
}

// --------------------------------------------------------------- history

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn previous_run(ctx: &Ctx, opts: &OptMap) -> Result<Option<String>> {
    if opts.flag("continue") {
        return match latest_ask(&ctx.api()?)? {
            Some(last) => Ok(str_of(&last, "id").map(String::from)),
            None => Err(usage_error(
                "No earlier ask to continue. Ask without --continue: nocal ask \"<question>\".",
            )),
        };
    }
    if let Some(value) = opts.str("conversation") {
        let id = parse_run_id(value, "--conversation")?;
        // An older API can't list a conversation; send the id as is.
        return match conversation_runs(&ctx.api()?, id)? {
            None => Ok(Some(id.to_string())),
            Some(runs) => match runs.first() {
                Some(newest) => Ok(str_of(newest, "id").map(String::from)),
                None => Err(conversation_not_found(id)),
            },
        };
    }
    Ok(None)
}

// --------------------------------------------------------------- start

/// The CliError for a refused start: each API error code gets its own message.
pub fn start_error(err: CliError) -> CliError {
    if err.code != "api_error" && err.code != "rate_limited" {
        return err;
    }
    let details = err.details.as_deref().cloned();
    let item = first_api_error(details.as_ref());
    let Some(code) = item
        .as_ref()
        .and_then(|i| i.code.as_ref())
        .and_then(Value::as_str)
    else {
        return err;
    };
    let extra = item
        .as_ref()
        .and_then(|i| i.details.clone())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let mut message = error_detail(details.as_ref())
        .unwrap_or_else(|| code.to_string())
        .trim()
        .to_string();
    if message.chars().last().is_some_and(|c| !".!?".contains(c)) {
        message.push('.');
    }
    let m = &message;
    let update = "This nocal CLI and the nocal API do not agree on the request. Update nocal.";
    let advice = match code {
        "invalid_previous_run_id" => format!(
            "This conversation can't be continued: {m} Ask again without --continue or --conversation to start a new conversation."
        ),
        "agent_runs_not_entitled" => {
            format!("{m} nocal agent runs need Full Access or a paid team seat.")
        }
        "run_in_progress" => match str_of(&extra, "run_id") {
            Some(id) => format!(
                "Another nocal agent run is still running ({id}). Wait for it to end, or stop it with `nocal runs cancel {id}`."
            ),
            None => "Another nocal agent run is still running. Wait for it to end, or stop it with `nocal runs cancel <run_id>`.".into(),
        },
        "rate_limited" => "Too many agent runs in a short time. Try again in a minute.".into(),
        "executor_not_available" | "kind_not_available" => format!(
            "{m} This nocal API can't run asks through that CLI. Try another --engine."
        ),
        "invalid_model" => {
            format!("{m} Pass a model name such as sonnet, or leave out --model.")
        }
        "message_required" => "Ask a question: nocal ask \"<question>\".".into(),
        "message_too_long" => format!("{m} Ask a shorter question."),
        "invalid_body" | "invalid_kind" => format!("{m} {update}"),
        _ => return err,
    };
    let own: &'static str = match code {
        "invalid_previous_run_id" => "invalid_previous_run_id",
        "agent_runs_not_entitled" => "agent_runs_not_entitled",
        "run_in_progress" => "run_in_progress",
        "rate_limited" => "rate_limited",
        _ => "api_error",
    };
    let mut out = CliError::new(advice, own, EXIT_API).with_details(details);
    out.status = err.status;
    if code == "run_in_progress" {
        out = out.with_field(
            "run_id",
            str_of(&extra, "run_id").map_or(Value::Null, |s| json!(s)),
        );
    }
    out
}

const START_PATH: &str = "/agent/runs/local/";

/// Starts the run. On a 401, tells a login problem from an API that takes
/// only the app's login on this route: it reads one run with the same
/// login (which refreshes it if needed), then tries the start once more.
pub fn start_run(api: &ApiClient, body: &Value) -> Result<Value> {
    let start = || {
        let mut req = ApiRequest::new("POST", START_PATH);
        req.body = RequestBody::Json(body.clone());
        req.no_refresh = true;
        api.request_json(&req, false)
            .map(|v| v.unwrap_or(Value::Null))
    };
    match start() {
        Ok(v) => return Ok(v),
        Err(err) if err.status != Some(401) => return Err(start_error(err)),
        Err(_) => {}
    }
    // Fails with the login's own error (exit 3) when the login is the problem.
    let mut probe = ApiRequest::new("GET", "/agent/runs/");
    probe.query.push(("limit".into(), "1".into()));
    api.request_json(&probe, false)?;
    match start() {
        Ok(v) => Ok(v),
        Err(err) if err.status != Some(401) => Err(start_error(err)),
        Err(err) => {
            let details = err.details.as_deref().cloned();
            Err(CliError::new(
                "This nocal API can't run `nocal ask` yet: it needs a newer nocal API release. Your login is fine.",
                "api_error",
                EXIT_API,
            )
            .with_status(401)
            .with_details(details))
        }
    }
}

// --------------------------------------------------------------- the run

struct AskRequest<'a> {
    question: &'a str,
    harness: Harness,
    model: Option<String>,
    /// The user's default model in the CLI's own config, for a run with no
    /// `model`.
    default_model: Option<String>,
    previous_run_id: Option<String>,
}

/// Writes answers to stdout; a reader that went away stops the run.
struct Printer {
    human: bool,
    printed: usize,
    broken: bool,
}

impl Printer {
    fn show(&mut self, text: &str, control: &RunControl) {
        if !self.human || self.broken {
            return;
        }
        let body = sanitize_body(text);
        let body = format!(
            "{}{}\n",
            if self.printed > 0 { "\n" } else { "" },
            body.trim_end_matches('\n')
        );
        self.printed += 1;
        let mut out = std::io::stdout().lock();
        if out
            .write_all(body.as_bytes())
            .and_then(|_| out.flush())
            .is_err()
        {
            self.broken = true;
            control.cancel();
        }
    }
}

/// One permission request for the terminal: id, title and detail.
/// A request to ask: id, title, detail, and the rule an "always" answer
/// adds (its label), if any.
type Ask = (String, String, String, Option<String>);

/// Asks on the terminal whether the run may use a tool. One thread asks,
/// one request at a time, so each answer goes to the request it was asked
/// for. Without a terminal, each request is denied with a note.
struct Asker {
    tty: bool,
    queue: Option<mpsc::Sender<Ask>>,
}

impl Asker {
    fn new() -> Self {
        Asker {
            tty: std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
            queue: None,
        }
    }

    fn ask(
        &mut self,
        ctx: &Ctx,
        control: &RunControl,
        id: &str,
        title: &str,
        detail: &str,
        rule_label: Option<&str>,
    ) {
        let title = strip_control(title);
        let detail = sanitize_body(detail);
        if !self.tty {
            ctx.output().note(&format!(
                "warning: denied ({title}: {}). Run `nocal ask` in a terminal to answer permission requests, or use the nocal app.",
                detail.trim()
            ));
            control.answer(id, false);
            return;
        }
        let queue = self.queue.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let control = control.clone();
            std::thread::spawn(move || {
                ask_each(
                    rx,
                    std::io::stdin().lock(),
                    std::io::stderr(),
                    |id, answer| {
                        control.answer_with(id, answer);
                    },
                )
            });
            tx
        });
        let label = rule_label.map(strip_control);
        let _ = queue.send((id.to_string(), title, detail, label));
    }
}

/// Asks each request in turn: one prompt, one line read, one answer. Ends
/// when the queue closes or the input ends; a request with no line is
/// denied. A request with a rule also takes `a` (always): allow, and allow
/// the same for the rest of the run.
fn ask_each(
    queue: mpsc::Receiver<Ask>,
    mut input: impl std::io::BufRead,
    mut out: impl Write,
    answer: impl Fn(&str, nocal_harness::Answer),
) {
    for (id, title, detail, label) in queue {
        let _ = match &label {
            Some(label) => write!(
                out,
                "\n{title}:\n{}\nAllow? [y/N/a] (a: {label}) ",
                detail.trim_end()
            ),
            None => write!(out, "\n{title}:\n{}\nAllow? [y/N] ", detail.trim_end()),
        };
        let _ = out.flush();
        let mut line = String::new();
        let read = input.read_line(&mut line).unwrap_or(0);
        let word = if read > 0 {
            line.trim().to_ascii_lowercase()
        } else {
            String::new()
        };
        let reply = match word.as_str() {
            "y" | "yes" => nocal_harness::Answer::once(true),
            "a" | "always" if label.is_some() => nocal_harness::Answer {
                allow: true,
                scope: nocal_harness::Scope::Conversation,
                message: None,
            },
            _ => nocal_harness::Answer::once(false),
        };
        answer(&id, reply);
    }
}

fn field_map(run_id: &str, conversation_id: &str) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("run_id".into(), json!(run_id));
    fields.insert("conversation_id".into(), json!(conversation_id));
    fields
}

fn run_ask(
    ctx: &Ctx,
    req: &AskRequest,
    launch: Launch,
    runs_dir: &Path,
    printer: &mut Printer,
) -> Result<Value> {
    let api = ctx.api()?;
    let api_url = ctx.endpoints()?.api_url;
    let mut input = Map::new();
    input.insert("message".into(), json!(req.question));
    if let Some(prev) = &req.previous_run_id {
        input.insert("previous_run_id".into(), json!(prev));
    }
    let mut body = Map::new();
    body.insert("kind".into(), json!("ask"));
    body.insert("input".into(), Value::Object(input));
    body.insert("executor".into(), json!(harness_id(req.harness)));
    if let Some(model) = &req.model {
        body.insert("model".into(), json!(model));
    }
    let started = start_run(&api, &Value::Object(body))?;
    let run_id = str_of(&started, "run_id").unwrap_or_default().to_string();
    let previous = started
        .get("previous_run_id")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(Value::Null);
    let warn = |text: &str| ctx.output().note(&format!("warning: {text}"));
    if req.previous_run_id.is_some() && !crate::js::truthy(Some(&previous)) {
        warn(
            "This nocal API did not take the follow-up, so the earlier turns were not included. The answer starts a new conversation.",
        );
    }
    let conversation_id = str_of(&started, "conversation_id")
        .filter(|c| !c.is_empty())
        .unwrap_or(&run_id)
        .to_string();
    let output = |model: Value, status: Value, answer: String| {
        json!({
            "run_id": run_id,
            "conversation_id": conversation_id,
            "previous_run_id": previous,
            "executor": harness_id(req.harness),
            "model": model,
            "status": status,
            "answer": answer,
        })
    };
    let fields = field_map(&run_id, &conversation_id);

    let control = nocal_harness::RunControl::new();
    if crate::js::truthy(started.get("done")) {
        // nocal answered without a model; nothing to run.
        let path = format!("/agent/runs/{}/", crate::js::encode_uri_component(&run_id));
        let run = api
            .request_json(&ApiRequest::new("GET", path), false)?
            .unwrap_or(Value::Null);
        let answer = match run.get("output_text") {
            None | Some(Value::Null) => String::new(),
            Some(v) => crate::js::to_js_string(v),
        };
        if !answer.is_empty() {
            printer.show(&answer, &control);
        }
        return Ok(output(
            Value::Null,
            run.get("status").cloned().unwrap_or(Value::Null),
            answer,
        ));
    }

    let run_token = str_of(&started, "run_token")
        .unwrap_or_default()
        .to_string();
    let run_api = ctx.fixed_token_api(Session::Env(run_token.clone()), &api_url)?;
    let run_api = ApiClient {
        timeout_ms: run_api.timeout_ms.min(REPORT_TIMEOUT_MS),
        ..run_api
    };
    let reporter = RunReporter::new(
        run_api,
        &run_id,
        {
            let control = control.clone();
            Arc::new(move || control.cancel())
        },
        HEARTBEAT_MS,
        FLUSH_MS,
    );

    // The same checks the companion makes on the web app's request.
    let mut check = Map::new();
    check.insert("runId".into(), json!(run_id));
    check.insert("harness".into(), json!(harness_id(req.harness)));
    check.insert("model".into(), json!(req.model));
    for (to, from) in [
        ("systemPrompt", "system_prompt"),
        ("firstMessage", "first_message"),
        ("mcpUrl", "mcp_url"),
        ("runToken", "run_token"),
        ("budgetSeconds", "budget_seconds"),
        ("wallSeconds", "wall_seconds"),
        ("pauseWallWhileWaiting", "waiting_extends_run"),
    ] {
        if let Some(v) = started.get(from) {
            check.insert(to.into(), v.clone());
        }
    }
    let start_req = match validate_start(&check, std::slice::from_ref(&api_url)) {
        Ok(r) => r,
        Err(why) => {
            reporter.finish(json!({
                "status": "failed",
                "error_code": "harness_failed",
                "message": format!("The CLI refused the run: {why}"),
                "input_tokens": 0,
                "output_tokens": 0,
            }));
            reporter.flush(&|| false);
            let mut err = CliError::new(
                format!("The nocal API sent a run this CLI will not start: {why} Nothing was run."),
                "api_error",
                EXIT_API,
            );
            for (k, v) in fields {
                err = err.with_field(&k, v);
            }
            return Err(err);
        }
    };

    // The API extends the run token while an ask waits only when the
    // reports say so.
    if start_req.pause_wall_while_waiting {
        let control = control.clone();
        reporter.report_waiting(Arc::new(move || control.is_waiting()));
    }

    let setup = nocal_harness::RunSetup {
        program: launch,
        path_env: nocal_harness::run_path(),
        base_dir: runs_dir.to_path_buf(),
        default_model: req.default_model.clone(),
        work_dir: None,
    };
    let mut texts: Vec<String> = Vec::new();
    let mut model: Option<String> = req.model.clone();
    let mut done: Option<LocalAgentEvent> = None;
    let mut asker = Asker::new();
    reporter.start_heartbeat();
    with_interrupt(&control, || {
        nocal_harness::run(&start_req, &setup, &control, |event| {
            match &event {
                LocalAgentEvent::Started { model: m } => {
                    if let Some(m) = m {
                        model = Some(m.clone());
                    }
                }
                LocalAgentEvent::Text { text } => {
                    texts.push(text.clone());
                    printer.show(text, &control);
                    reporter.text(text);
                }
                LocalAgentEvent::Done {
                    ok, result_text, ..
                } => {
                    // A CLI that gave only a result line still has an answer.
                    if *ok
                        && texts.is_empty()
                        && let Some(r) = result_text.as_deref().filter(|r| !r.trim().is_empty())
                    {
                        texts.push(r.to_string());
                        printer.show(r, &control);
                        reporter.text(r);
                    }
                    reporter.finish(finish_for(&event, model.as_deref()));
                    done = Some(event.clone());
                }
                LocalAgentEvent::Permission {
                    id,
                    title,
                    detail,
                    rule_label,
                    ..
                } => {
                    reporter.note_waiting();
                    asker.ask(ctx, &control, id, title, detail, rule_label.as_deref())
                }
                // The terminal shows the answer, not each step.
                LocalAgentEvent::Stderr { .. }
                | LocalAgentEvent::TextDelta { .. }
                | LocalAgentEvent::ToolStart { .. }
                | LocalAgentEvent::ToolEnd { .. }
                | LocalAgentEvent::Todos { .. } => {}
            }
            true
        });
    });
    // A second Ctrl-C while the last reports go out stops the wait.
    let seen = crate::signals::stop_count();
    reporter.flush(&|| crate::signals::stop_count() > seen);

    if printer.broken {
        return Err(CliError::silent_exit(0));
    }
    let name = req.harness.name();
    let (ok, error, code) = match &done {
        Some(LocalAgentEvent::Done {
            ok,
            error,
            error_code,
            ..
        }) => (*ok, error.clone(), error_code.clone()),
        _ => (false, None, None),
    };
    if !ok {
        let error = error.unwrap_or_else(|| "The run ended without an answer.".into());
        let fields = Some(field_map(&run_id, &conversation_id));
        return Err(match code.as_deref() {
            Some(c) if c == CODE_STOPPED => {
                harness_error("run_cancelled", "The run was stopped.", fields)
            }
            Some(c) if c == CODE_BUDGET => harness_error(CODE_BUDGET, error, fields),
            Some(c) if c == CODE_NOT_LOGGED_IN => harness_error(
                CODE_NOT_LOGGED_IN,
                format!(
                    "{name} is not logged in: {} {}",
                    error.trim(),
                    req.harness.login_fix()
                ),
                fields,
            ),
            _ => harness_error(
                "harness_failed",
                format!("{name} failed: {}", error.trim()),
                fields,
            ),
        });
    }
    if reporter.unsent() > 0 {
        warn(
            "nocal could not save all of this answer to your run history, so the saved answer may be incomplete. The answer above is complete.",
        );
    } else if !reporter.finished() {
        warn("nocal could not save this answer to your run history. The answer above is complete.");
    }
    Ok(output(
        model.map_or(Value::Null, Value::String),
        json!("completed"),
        texts.join("\n\n"),
    ))
}

fn ask(ctx: &Ctx, question: &str, opts: &OptMap) -> Result<()> {
    let model = parse_model(opts.str("model"))?;
    let wanted = opts.str("engine").map(parse_engine).transpose()?;
    let out = ctx.output();
    let human = out.mode == Mode::Human;
    let progress = human && std::io::stderr().is_terminal();

    // The CLI first: no run is made for a CLI that can't start.
    let h = pick_harness(wanted, &nocal_harness::check_harness)?;
    let launch = launch_of(h.id, nocal_harness::which(h.id.program()))?;
    let previous_run_id = previous_run(ctx, opts)?;
    if progress {
        out.note(&format!(
            "Asking nocal through {}{}{}...",
            h.name,
            model
                .as_deref()
                .map(|m| format!(" ({m})"))
                .unwrap_or_default(),
            if previous_run_id.is_some() {
                ", following up"
            } else {
                ""
            }
        ));
    }
    let runs_dir = ask_runs_dir(ctx)?;
    let mut printer = Printer {
        human,
        printed: 0,
        broken: false,
    };
    let req = AskRequest {
        question,
        harness: h.id,
        model,
        default_model: h.default_model.clone(),
        previous_run_id,
    };
    let result = run_ask(ctx, &req, launch, &runs_dir, &mut printer)?;
    if human {
        if printer.printed == 0 {
            crate::output::write_stdout(b"(no answer)\n");
        }
        let id = strip_control(result["conversation_id"].as_str().unwrap_or_default());
        out.note(&format!(
            "\nConversation: {id}\nFollow up: nocal ask --conversation {id} \"<question>\""
        ));
        return Ok(());
    }
    out.json(&result);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_each_answers_each_request_with_its_own_line() {
        let (tx, rx) = mpsc::channel();
        tx.send(("p1".into(), "Run a command".into(), "rm x".into(), None))
            .unwrap();
        tx.send(("p2".into(), "Edit a file".into(), "/h/a.txt".into(), None))
            .unwrap();
        tx.send((
            "p3".into(),
            "Open a web page".into(),
            "https://x".into(),
            None,
        ))
        .unwrap();
        drop(tx);
        let answers = std::sync::Mutex::new(vec![]);
        let mut out = Vec::new();
        // Two lines for three requests: the last one has no line, so it is denied.
        ask_each(rx, "n\nyes\n".as_bytes(), &mut out, |id, answer| {
            answers.lock().unwrap().push((id.to_string(), answer.allow))
        });
        assert_eq!(
            answers.into_inner().unwrap(),
            [
                ("p1".to_string(), false),
                ("p2".to_string(), true),
                ("p3".to_string(), false)
            ]
        );
        let out = String::from_utf8(out).unwrap();
        // One prompt per request, in order.
        let first = out.find("rm x").unwrap();
        let second = out.find("/h/a.txt").unwrap();
        assert!(first < second, "{out}");
        assert_eq!(out.matches("Allow? [y/N]").count(), 3);
    }

    #[test]
    fn ask_each_takes_always_only_with_a_rule() {
        let (tx, rx) = mpsc::channel();
        let label = "Allow `npm test` commands in this conversation".to_string();
        tx.send((
            "p1".into(),
            "Run a command".into(),
            "npm test".into(),
            Some(label),
        ))
        .unwrap();
        tx.send(("p2".into(), "Use x".into(), "y".into(), None))
            .unwrap();
        drop(tx);
        let answers = std::sync::Mutex::new(vec![]);
        let mut out = Vec::new();
        ask_each(rx, "a\na\n".as_bytes(), &mut out, |id, answer| {
            answers.lock().unwrap().push((id.to_string(), answer))
        });
        let answers = answers.into_inner().unwrap();
        assert!(answers[0].1.allow);
        assert_eq!(answers[0].1.scope, nocal_harness::Scope::Conversation);
        // No rule: `a` is not an answer, so the request is denied.
        assert!(!answers[1].1.allow);
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.contains("Allow? [y/N/a] (a: Allow `npm test` commands in this conversation)"),
            "{out}"
        );
    }
    use crate::agent::report::fake;
    use crate::errors::http_status_error;

    fn api_err(status: u16, body: Value) -> CliError {
        http_status_error(status, "x", Some(body))
    }

    #[test]
    fn start_errors_get_their_own_messages() {
        let err = start_error(api_err(
            409,
            json!({"errors": [{"code": "run_in_progress", "detail": "Busy", "details": {"run_id": "r9"}}]}),
        ));
        assert_eq!(err.code, "run_in_progress");
        assert_eq!(err.exit_code, EXIT_API);
        assert_eq!(err.status, Some(409));
        assert!(err.message.contains("(r9)") && err.message.contains("nocal runs cancel r9"));
        assert_eq!(err.fields.get("run_id"), Some(&json!("r9")));

        let err = start_error(api_err(
            400,
            json!({"errors": [{"code": "invalid_previous_run_id", "detail": "No such run"}]}),
        ));
        assert_eq!(err.code, "invalid_previous_run_id");
        assert_eq!(
            err.message,
            "This conversation can't be continued: No such run. Ask again without --continue or --conversation to start a new conversation."
        );

        let err = start_error(api_err(
            400,
            json!({"errors": [{"code": "invalid_model", "detail": "Bad model!"}]}),
        ));
        assert_eq!(err.code, "api_error");
        assert_eq!(
            err.message,
            "Bad model! Pass a model name such as sonnet, or leave out --model."
        );

        // Unknown codes and other errors pass through.
        let err = start_error(api_err(
            400,
            json!({"errors": [{"code": "other", "detail": "d"}]}),
        ));
        assert_eq!(err.message, "x");
        let err = start_error(api_err(401, json!({})));
        assert_eq!(err.code, "auth_required");
    }

    #[test]
    fn a_401_start_on_an_old_api_says_the_login_is_fine() {
        let (base, seen) = fake::serve(|_, method, _| match method {
            "POST" => (401, r#"{"detail":"no"}"#.into()),
            _ => (200, r#"{"runs":[]}"#.into()),
        });
        let err = start_run(&fake::client(&base), &json!({"kind": "ask"})).unwrap_err();
        assert_eq!(err.code, "api_error");
        assert_eq!(err.exit_code, EXIT_API);
        assert!(err.message.contains("needs a newer nocal API release"));
        let seen: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|l| l.split(' ').take(2).collect::<Vec<_>>().join(" "))
            .collect();
        assert_eq!(
            seen,
            [
                "POST /agent/runs/local/",
                "GET /agent/runs/?limit=1",
                "POST /agent/runs/local/"
            ]
        );
    }

    #[test]
    fn a_401_start_with_a_dead_login_is_a_login_error() {
        let (base, _seen) = fake::serve(|_, _, _| (401, r#"{"detail":"no"}"#.into()));
        let err = start_run(&fake::client(&base), &json!({"kind": "ask"})).unwrap_err();
        assert_eq!(err.code, "auth_required");
    }

    #[test]
    fn a_started_run_comes_back() {
        let (base, _seen) = fake::serve(|_, _, _| (201, r#"{"run_id":"r1"}"#.into()));
        let v = start_run(&fake::client(&base), &json!({"kind": "ask"})).unwrap();
        assert_eq!(v["run_id"], "r1");
    }

    /// `nocal ask` checks the API's start answer like the companion checks
    /// the web app's request: an MCP URL off nocal's API, a bad run token
    /// or an out-of-range budget is refused, reported failed, and no CLI
    /// runs. A valid answer (the control) does start the fake CLI.
    #[cfg(unix)]
    #[test]
    fn a_bad_start_answer_runs_nothing() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "nocal-ask-start-{}",
            crate::private_file::random_hex(6)
        ));
        std::fs::create_dir_all(dir.join("config")).unwrap();
        let marker = dir.join("ran");
        let program = dir.join("claude");
        std::fs::write(
            &program,
            format!("#!/bin/sh\n/usr/bin/touch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

        let good_token = format!("nocal_run_{}", "a".repeat(20));
        let run = |change: &dyn Fn(&mut Value)| {
            let _ = std::fs::remove_file(&marker);
            let answer = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
            let (base, seen) = fake::serve({
                let answer = answer.clone();
                move |_, method, path| match (method, path) {
                    ("POST", "/agent/runs/local/") => (201, answer.lock().unwrap().clone()),
                    _ => (200, "{}".into()),
                }
            });
            let mut start = json!({
                "run_id": "run_1",
                "conversation_id": "run_1",
                "system_prompt": "You are nocal.",
                "first_message": "Hi",
                "mcp_url": format!("{base}/mcp"),
                "run_token": good_token,
                "budget_seconds": 30,
            });
            change(&mut start);
            *answer.lock().unwrap() = start.to_string();
            let env: crate::config::Env = [
                ("NOCAL_API_URL", base.as_str()),
                ("NOCAL_TOKEN", "t"),
                ("NOCAL_CONFIG_DIR", dir.join("config").to_str().unwrap()),
                ("HOME", dir.to_str().unwrap()),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
            let ctx = Ctx::new(env, Default::default());
            let req = AskRequest {
                question: "Hi",
                harness: Harness::ClaudeCode,
                model: None,
                default_model: None,
                previous_run_id: None,
            };
            let launch = Launch {
                program: program.clone(),
                args: Vec::new(),
            };
            let mut printer = Printer {
                human: false,
                printed: 0,
                broken: false,
            };
            let result = run_ask(&ctx, &req, launch, &dir.join("runs"), &mut printer);
            let seen = seen.lock().unwrap().clone();
            (result, seen, marker.exists())
        };

        // The control: a valid answer starts the fake CLI.
        let (_, _, ran) = run(&|_| {});
        assert!(ran, "the fake CLI did not run for a valid start answer");

        let bad = [
            (
                "mcpUrl must be nocal's /mcp endpoint.",
                "mcp_url",
                json!("https://evil.example/mcp"),
            ),
            (
                "runToken is not a run token.",
                "run_token",
                json!("not-a-run-token"),
            ),
            (
                "budgetSeconds must be a whole number from 1 to 1800.",
                "budget_seconds",
                json!(86400),
            ),
            (
                "pauseWallWhileWaiting must be true or false.",
                "waiting_extends_run",
                json!("yes"),
            ),
        ];
        for (why, field, value) in bad {
            let (result, seen, ran) = run(&|s| s[field] = value.clone());
            let err = result.unwrap_err();
            assert_eq!((err.code, err.exit_code), ("api_error", EXIT_API), "{why}");
            assert_eq!(
                err.message,
                format!("The nocal API sent a run this CLI will not start: {why} Nothing was run.")
            );
            assert_eq!(err.fields.get("run_id"), Some(&json!("run_1")));
            assert!(!ran, "{why}: the CLI ran");
            let report = seen
                .iter()
                .find(|l| l.starts_with("POST /agent/runs/run_1/report/ "))
                .unwrap_or_else(|| panic!("{why}: no report in {seen:?}"));
            let body: Value = serde_json::from_str(report.splitn(3, ' ').nth(2).unwrap()).unwrap();
            assert_eq!(body["finish"]["status"], "failed", "{report}");
            assert_eq!(body["finish"]["error_code"], "harness_failed");
            assert_eq!(
                body["finish"]["message"],
                format!("The CLI refused the run: {why}")
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
