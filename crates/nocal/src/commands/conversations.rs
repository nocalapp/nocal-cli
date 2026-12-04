//! `nocal conversations list` and `get` (port of
//! `src/commands/conversations.ts` and the conversation lookups in
//! `src/agent/ask.ts`).
//!
//! Conversations with nocal's agent: ask runs grouped by `conversation_id`.
//! They hold the asks from `nocal ask` and the asks made in the nocal app
//! (executor `cloud`).
//!
//! The TS CLI reads the runs of a conversation 4 at a time. This port reads
//! them one after another: the output is the same, and each command sends
//! a handful of requests at most.

use super::working_on::{or, text};
use crate::args::{Action, Arg, Cmd, OptMap, OptMapExt, arg};
use crate::context::Ctx;
use crate::errors::{CliError, EXIT_API, Result, sanitize_body, strip_control, usage_error};
use crate::http::{ApiClient, ApiRequest};
use crate::paging::{add_page_options, before_query, encode_before_cursor, list_text};
use crate::request::request;
use serde_json::{Map, Value, json};

// ---- Conversation lookups (from src/agent/ask.ts) -------------------------

/// How many pages of runs `nocal conversations` reads at most.
const MAX_RUN_PAGES: usize = 4;
const RUN_PAGE: usize = 50;

/// One page of `/agent/runs/`.
struct RunPage {
    runs: Vec<Value>,
    has_more: bool,
}

fn page_of(body: &Value) -> RunPage {
    RunPage {
        runs: body
            .get("runs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        has_more: crate::js::truthy(body.get("has_more")),
    }
}

/// A run or conversation id the CLI passes to the API.
pub(crate) fn parse_run_id<'a>(value: &'a str, flag: &str) -> Result<&'a str> {
    let ok = (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if ok {
        Ok(value)
    } else {
        Err(usage_error(format!(
            "{flag} must be an id that nocal printed: {value}"
        )))
    }
}

/// The error for a conversation id that matches no ask.
pub(crate) fn conversation_not_found(id: &str) -> CliError {
    CliError::new(
        format!("No conversation has id {id}. List them with `nocal conversations list`."),
        "conversation_not_found",
        EXIT_API,
    )
}

/// A run's conversation: its `conversation_id`, or its own id (an older API,
/// or a first ask).
fn conversation_of(run: &Value) -> Value {
    match run.get("conversation_id") {
        Some(v) if crate::js::truthy(Some(v)) => v.clone(),
        _ => run.get("id").cloned().unwrap_or(Value::Null),
    }
}

fn is_ask(run: &Value) -> bool {
    run.get("kind").and_then(Value::as_str) == Some("ask")
}

fn id_text(value: &Value) -> String {
    crate::js::to_js_string(value)
}

fn list_runs(api: &ApiClient, before: Option<&str>) -> Result<RunPage> {
    let mut query = vec![("limit".to_string(), RUN_PAGE.to_string())];
    if let Some(b) = before.filter(|b| !b.is_empty()) {
        query.push(("before".to_string(), b.to_string()));
    }
    Ok(page_of(&request(
        api,
        "GET",
        "/agent/runs/",
        &[],
        query,
        None,
    )?))
}

/// One page of a conversation's runs, newest first.
fn conversation_page(
    api: &ApiClient,
    conversation_id: &str,
    limit: usize,
    before: Option<&str>,
) -> Result<RunPage> {
    let mut req = ApiRequest::new("GET", "/agent/runs/");
    req.query = vec![
        ("conversation_id".to_string(), conversation_id.to_string()),
        ("limit".to_string(), limit.to_string()),
    ];
    if let Some(b) = before.filter(|b| !b.is_empty()) {
        req.query.push(("before".to_string(), b.to_string()));
    }
    let body = api.request_json(&req, false)?.unwrap_or(Value::Null);
    Ok(page_of(&body))
}

/// One conversation's runs, newest first, up to `MAX_RUN_PAGES` pages.
/// `None` when this API can't list a conversation (an older API ignores
/// `conversation_id` and sends no `conversation_id` on its runs).
pub(crate) fn conversation_runs(
    api: &ApiClient,
    conversation_id: &str,
) -> Result<Option<Vec<Value>>> {
    let mut runs: Vec<Value> = Vec::new();
    let mut before: Option<String> = None;
    for i in 0..MAX_RUN_PAGES {
        let page = conversation_page(api, conversation_id, RUN_PAGE, before.as_deref())?;
        if i == 0
            && !page.runs.is_empty()
            && !page.runs.iter().any(|r| r.get("conversation_id").is_some())
        {
            return Ok(None);
        }
        let last = page.runs.last().map(|r| text(r, "id"));
        let done = !page.has_more || page.runs.is_empty();
        runs.extend(page.runs);
        if done {
            break;
        }
        before = last;
    }
    let wanted = Value::String(conversation_id.to_string());
    Ok(Some(
        runs.into_iter()
            .filter(|r| is_ask(r) && conversation_of(r) == wanted)
            .collect(),
    ))
}

/// The newest ask run, for `nocal ask --continue`. `None` when there is
/// none in the recent runs.
pub(crate) fn latest_ask(api: &ApiClient) -> Result<Option<Value>> {
    let mut before: Option<String> = None;
    for _ in 0..MAX_RUN_PAGES {
        let page = list_runs(api, before.as_deref())?;
        if let Some(ask) = page.runs.iter().find(|r| is_ask(r)) {
            return Ok(Some(ask.clone()));
        }
        if !page.has_more || page.runs.is_empty() {
            return Ok(None);
        }
        before = page.runs.last().map(|r| text(r, "id"));
    }
    Ok(None)
}

/// The id of a conversation's newest turn, or `None` when there is none.
fn newest_turn_id(api: &ApiClient, conversation_id: &str) -> Result<Option<Value>> {
    let page = conversation_page(api, conversation_id, 1, None)?;
    Ok(page
        .runs
        .first()
        .and_then(|r| r.get("id"))
        .filter(|v| !v.is_null())
        .cloned())
}

// ---- Commands ------------------------------------------------------------

const DEFAULT_CONVERSATIONS: u64 = 20;
const MAX_CONVERSATIONS: u64 = 50;

/// `nocal conversations` and its subcommands.
pub fn command() -> Cmd {
    let list = add_page_options(
        Cmd::new(
            "list",
            "List your recent conversations with nocal's agent, newest first: the first ask, where it ran, the model, and when it last ran. Includes asks made in the nocal app (executor cloud). Reads up to 200 runs per page.",
        ),
        "Conversations",
        MAX_CONVERSATIONS,
    )
    .action(Action::Run(run_list));
    let get = Cmd::new(
        "get",
        "Show one conversation with nocal's agent: each question and its answer, oldest first",
    )
    .arg(Arg::new(
        "<conversation_id>",
        "From `nocal conversations list` or `nocal ask`",
    ))
    .action(Action::Run(run_get));
    let mut group = Cmd::new(
        "conversations",
        "Your conversations with nocal's agent, from `nocal ask` and the nocal app: list them, or read one",
    );
    group.summary = "Your conversations with nocal's agent".into();
    group.commands = vec![list, get];
    group
}

/// `value || null`.
fn or_null(v: Option<&Value>) -> Value {
    match v {
        Some(v) if crate::js::truthy(Some(v)) => v.clone(),
        _ => Value::Null,
    }
}

/// `value ?? null`.
fn nullish(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| !v.is_null())
}

fn run_list(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let query = before_query(opts.str("limit"), opts.str("cursor"), MAX_CONVERSATIONS)?;
    let limit = query.limit.unwrap_or(DEFAULT_CONVERSATIONS) as usize;
    let api = ctx.api()?;
    let mut scanned: Vec<Value> = Vec::new();
    let mut before: Option<String> = query.before.clone();
    let mut has_more = true;
    let mut i = 0;
    while i < MAX_RUN_PAGES && has_more {
        let page = list_runs(&api, before.as_deref())?;
        has_more = page.has_more && !page.runs.is_empty();
        before = page.runs.last().map(|r| text(r, "id"));
        scanned.extend(page.runs);
        let mut seen: Vec<Value> = Vec::new();
        for r in scanned.iter().filter(|r| is_ask(r)) {
            let id = conversation_of(r);
            if !seen.contains(&id) {
                seen.push(id);
            }
        }
        if seen.len() > limit {
            break;
        }
        i += 1;
    }
    // (conversation id, its runs newest first), in the order first seen.
    let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
    let mut cut: Option<usize> = None;
    for (index, run) in scanned.iter().enumerate() {
        if !is_ask(run) {
            continue;
        }
        let id = conversation_of(run);
        let slot = match groups.iter().position(|(g, _)| *g == id) {
            Some(slot) => slot,
            None => {
                if groups.len() == limit {
                    // The next page starts at the first conversation not shown here.
                    cut.get_or_insert(index);
                    continue;
                }
                groups.push((id, Vec::new()));
                groups.len() - 1
            }
        };
        // Older turns of a shown conversation still join it, past the cut.
        groups[slot].1.push(run.clone());
    }
    // On a later page, a conversation whose newest turn is newer than the
    // cursor was shown on an earlier page: leave it out.
    let knows_conversations = scanned.iter().any(|r| r.get("conversation_id").is_some());
    if query.before.as_deref().is_some_and(|b| !b.is_empty()) && knows_conversations {
        let mut kept = Vec::new();
        for (id, runs) in groups {
            let newest = newest_turn_id(&api, &id_text(&id))?;
            let first = runs[0].get("id").cloned().unwrap_or(Value::Null);
            if newest.is_none_or(|n| n == first) {
                kept.push((id, runs));
            }
        }
        groups = kept;
    }
    let items: Vec<Value> = groups
        .iter()
        .map(|(id, runs)| {
            let newest = &runs[0];
            let first = runs
                .iter()
                .find(|r| r.get("id") == Some(id))
                .unwrap_or(&runs[runs.len() - 1]);
            let mut out = Map::new();
            out.insert("conversation_id".into(), id.clone());
            if let Some(t) = first.get("title") {
                out.insert("title".into(), t.clone());
            }
            or(&mut out, newest, "executor", Value::Null);
            out.insert("model".into(), or_null(newest.get("model")));
            if let Some(v) = newest.get("id") {
                out.insert("last_run_id".into(), v.clone());
            }
            if let Some(v) = newest.get("started_at") {
                out.insert("last_started_at".into(), v.clone());
            }
            Value::Object(out)
        })
        .collect();
    let next = if let Some(cut) = cut {
        Value::String(encode_before_cursor(
            &text(&scanned[cut - 1], "id"),
            query.limit,
        ))
    } else {
        match before.filter(|b| has_more && !b.is_empty()) {
            Some(b) => Value::String(encode_before_cursor(&b, query.limit)),
            None => Value::Null,
        }
    };
    let list = json!({"items": items, "next": next});
    ctx.output().result(&list, |l| {
        list_text(
            l,
            "No conversations yet. Start one with `nocal ask \"<question>\"`.",
            |c| {
                let executor = match c.get("executor") {
                    None | Some(Value::Null) => "-".to_string(),
                    Some(v) => crate::js::to_js_string(v),
                };
                [
                    strip_control(&text(c, "conversation_id")),
                    strip_control(&text(c, "last_started_at")),
                    strip_control(&executor),
                    strip_control(&text(c, "title")),
                ]
                .join("  ")
            },
        )
    });
    Ok(())
}

fn run_get(ctx: &Ctx, args: &[Vec<String>], _: &OptMap) -> Result<()> {
    let id = parse_run_id(arg(args, 0), "conversation_id")?;
    let api = ctx.api()?;
    let Some(runs) = conversation_runs(&api, id)? else {
        return Err(CliError::new(
            "This nocal API can't list a conversation yet: it needs a newer nocal API. Read one run with `nocal runs get`.",
            "api_error",
            EXIT_API,
        ));
    };
    if runs.is_empty() {
        return Err(conversation_not_found(id));
    }
    let oldest_first: Vec<Value> = runs.into_iter().rev().collect();
    let mut turns = Vec::new();
    for item in &oldest_first {
        let run_id = text(item, "id");
        let run = request(
            &api,
            "GET",
            "/agent/runs/{run_id}/",
            &[("run_id", &run_id)],
            vec![],
            None,
        )?;
        let mut out = Map::new();
        if let Some(v) = item.get("id") {
            out.insert("run_id".into(), v.clone());
        }
        if let Some(v) = item.get("title") {
            out.insert("question".into(), v.clone());
        }
        let answer = nullish(run.get("output_text")).cloned();
        out.insert("answer".into(), answer.unwrap_or(json!("")));
        if let Some(v) = nullish(run.get("status")).or(item.get("status")) {
            out.insert("status".into(), v.clone());
        }
        out.insert("error_code".into(), or_null(run.get("error_code")));
        let executor = nullish(run.get("executor"))
            .or(nullish(item.get("executor")))
            .cloned()
            .unwrap_or(Value::Null);
        out.insert("executor".into(), executor);
        let model = if crate::js::truthy(run.get("model")) {
            run["model"].clone()
        } else {
            or_null(item.get("model"))
        };
        out.insert("model".into(), model);
        if let Some(v) = item.get("started_at") {
            out.insert("started_at".into(), v.clone());
        }
        or(&mut out, &run, "finished_at", Value::Null);
        turns.push(Value::Object(out));
    }
    let result = json!({"conversation_id": id, "turns": turns});
    ctx.output().result(&result, |o| {
        let turns = o["turns"].as_array().cloned().unwrap_or_default();
        turns
            .iter()
            .map(|t| {
                let who: Vec<String> = ["executor", "model"]
                    .iter()
                    .filter(|k| crate::js::truthy(t.get(**k)))
                    .map(|k| strip_control(&text(t, k)))
                    .collect();
                let who = if who.is_empty() {
                    String::new()
                } else {
                    format!("  {}", who.join(", "))
                };
                let head = format!(
                    "> {}\n  {}{who}",
                    strip_control(&text(t, "question")),
                    strip_control(&text(t, "started_at"))
                );
                let body = if crate::js::truthy(t.get("answer")) {
                    sanitize_body(&text(t, "answer"))
                } else if t.get("status").and_then(Value::as_str) == Some("completed") {
                    "(no answer)".to_string()
                } else {
                    let code = if crate::js::truthy(t.get("error_code")) {
                        format!(": {}", strip_control(&text(t, "error_code")))
                    } else {
                        String::new()
                    };
                    format!("({}{code})", strip_control(&text(t, "status")))
                };
                format!("{head}\n\n{body}")
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_ids() {
        assert_eq!(parse_run_id("abc_DEF-1", "x").unwrap(), "abc_DEF-1");
        assert_eq!(parse_run_id(&"a".repeat(64), "x").unwrap().len(), 64);
        for bad in ["", "bad/id", "a b", "../x", &"a".repeat(65)] {
            assert_eq!(
                parse_run_id(bad, "conversation_id").unwrap_err().message,
                format!("conversation_id must be an id that nocal printed: {bad}")
            );
        }
    }

    #[test]
    fn conversation_ids() {
        assert_eq!(
            conversation_of(&json!({"id": "r2", "conversation_id": "r1"})),
            json!("r1")
        );
        assert_eq!(
            conversation_of(&json!({"id": "r2", "conversation_id": ""})),
            json!("r2")
        );
        assert_eq!(conversation_of(&json!({"id": "r2"})), json!("r2"));
    }
}
