//! `nocal proposals list` and `get` (port of `src/commands/proposals.ts`).
//!
//! Read only. The CLI never approves or rejects a proposal: the person does
//! that in nocal, and the HTTP client refuses those routes.

use super::working_on::{clean, copy, or, split_lines, text, truthy};
use crate::args::{Action, Arg, Cmd, Opt, OptMap, OptMapExt, arg};
use crate::context::Ctx;
use crate::errors::{Result, sanitize_body, strip_control, usage_error};
use crate::paging::list_text;
use crate::request::request;
use serde_json::{Map, Value, json};

/// `typeof o[key] === "string" ? o[key] : null`.
fn str_or_null(o: &Value, key: &str) -> Value {
    match o.get(key) {
        Some(v @ Value::String(_)) => v.clone(),
        _ => Value::Null,
    }
}

/// `typeof o[key] === "number" ? o[key] : null`.
fn num_or_null(o: &Value, key: &str) -> Value {
    match o.get(key) {
        Some(v @ Value::Number(_)) => v.clone(),
        _ => Value::Null,
    }
}

fn pick(p: &Value, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .map(|k| (k.to_string(), str_or_null(p, k)))
        .collect()
}

fn organizer_of(value: Option<&Value>) -> Value {
    let Some(v @ Value::Object(_)) = value else {
        return Value::Null;
    };
    match str_or_null(v, "email") {
        Value::Null => Value::Null,
        email => json!({"email": email, "name": str_or_null(v, "name")}),
    }
}

/// What a change does, one shape per kind. Null for a kind this CLI does
/// not know yet, or a preview that is not an object.
pub fn to_preview(kind: &Value, preview: Option<&Value>) -> Value {
    let Some(p @ Value::Object(_)) = preview else {
        return Value::Null;
    };
    let out = match kind.as_str() {
        Some("focus_block") => pick(
            p,
            &["title", "start", "end", "calendar_id", "calendar_name"],
        ),
        Some("event_move") => {
            let mut m = pick(
                p,
                &[
                    "event_id",
                    "title",
                    "old_start",
                    "old_end",
                    "new_start",
                    "new_end",
                ],
            );
            m.insert("attendee_count".into(), num_or_null(p, "attendee_count"));
            m.insert(
                "notifies_attendees".into(),
                json!(p.get("notifies_attendees") == Some(&json!(true))),
            );
            m
        }
        Some("decline") => {
            let mut m = pick(p, &["event_id", "title", "start", "end", "comment"]);
            m.insert("organizer".into(), organizer_of(p.get("organizer")));
            m
        }
        Some("weekly_note_section") => pick(p, &["week_start", "heading", "markdown", "note_id"]),
        _ => return Value::Null,
    };
    Value::Object(out)
}

/// One change in a proposal. Public contract: add fields only.
fn to_item_output(item: &Value) -> Value {
    let mut out = Map::new();
    copy(&mut out, item, "id");
    copy(&mut out, item, "kind");
    copy(&mut out, item, "status");
    or(&mut out, item, "reason", json!(""));
    let kind = item.get("kind").cloned().unwrap_or(Value::Null);
    out.insert("preview".into(), to_preview(&kind, item.get("preview")));
    or(&mut out, item, "error_code", json!(""));
    or(&mut out, item, "applied_ref", json!(""));
    or(&mut out, item, "decided_at", Value::Null);
    Value::Object(out)
}

/// A proposal in `nocal proposals list` and `get` output. Public contract: add fields only.
pub fn to_proposal_output(p: &Value) -> Value {
    let mut out = Map::new();
    copy(&mut out, p, "id");
    copy(&mut out, p, "title");
    or(&mut out, p, "rationale", json!(""));
    copy(&mut out, p, "status");
    or(&mut out, p, "source_client", json!(""));
    or(&mut out, p, "run_id", Value::Null);
    copy(&mut out, p, "created_at");
    copy(&mut out, p, "expires_at");
    or(&mut out, p, "review_url", Value::Null);
    let items = p
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(to_item_output).collect())
        .unwrap_or_default();
    out.insert("items".into(), Value::Array(items));
    Value::Object(out)
}

/// `stripControl(value ?? fallback)` for a preview field.
fn preview_text(p: &Value, key: &str, fallback: &str) -> String {
    match p.get(key) {
        None | Some(Value::Null) => strip_control(fallback),
        Some(v) => strip_control(&crate::js::to_js_string(v)),
    }
}

/// One line that says what an item does, for a terminal.
fn item_summary(item: &Value) -> String {
    let p = &item["preview"];
    if p.is_null() {
        return clean(item, "kind");
    }
    let t = |key: &str| preview_text(p, key, "?");
    let title = || preview_text(p, "title", "(no title)");
    match item["kind"].as_str() {
        Some("focus_block") => {
            format!("Focus block \"{}\" {} to {}", title(), t("start"), t("end"))
        }
        Some("event_move") => format!(
            "Move \"{}\" from {} to {}",
            title(),
            t("old_start"),
            t("new_start")
        ),
        Some("decline") => format!("Decline \"{}\" at {}", title(), t("start")),
        Some("weekly_note_section") => format!(
            "Add \"{}\" to the weekly note for {}",
            preview_text(p, "heading", ""),
            t("week_start")
        ),
        _ => clean(item, "kind"),
    }
}

/// The line that sends the person to nocal, shared by `needs-you list` and
/// `proposals`: "<lead>: <review_url>", or a sentence when the API sent no
/// link (an older API).
pub fn review_line(url: Option<&Value>, lead: &str) -> String {
    if crate::js::truthy(url) {
        let url = url.map(crate::js::to_js_string).unwrap_or_default();
        format!("{lead}: {}", strip_control(&url))
    } else {
        format!("{lead}: open it in the nocal app.")
    }
}

/// True for a pending proposal whose review time is over.
fn is_expired(p: &Value, now: i64) -> bool {
    let expires = p["expires_at"].as_str().and_then(crate::dates::parse_iso);
    p["status"].as_str() == Some("pending") && expires.is_some_and(|e| e <= now)
}

fn status_text(p: &Value, expired: bool) -> String {
    if expired {
        "expired".into()
    } else {
        clean(p, "status")
    }
}

fn items_of(p: &Value) -> Vec<Value> {
    p["items"].as_array().cloned().unwrap_or_default()
}

fn proposal_line(p: &Value, now: i64) -> String {
    let n = items_of(p).len();
    let count = if n == 1 {
        "1 change".to_string()
    } else {
        format!("{n} changes")
    };
    format!(
        "{}  {}  {} ({count})\n  {}",
        clean(p, "id"),
        status_text(p, is_expired(p, now)),
        clean(p, "title"),
        review_line(p.get("review_url"), "Review in nocal")
    )
}

fn proposal_text(p: &Value, now: i64) -> String {
    let mut lines = vec![clean(p, "title")];
    // Indent the agent's text, so no line of it can pass for a CLI line.
    if truthy(p, "rationale") {
        lines.extend(
            split_lines(&sanitize_body(&text(p, "rationale")))
                .into_iter()
                .map(|l| format!("  {l}")),
        );
    }
    let expired = is_expired(p, now);
    lines.push(format!("Status: {}", status_text(p, expired)));
    lines.push(format!("Expires: {}", clean(p, "expires_at")));
    if truthy(p, "source_client") {
        lines.push(format!("From: {}", clean(p, "source_client")));
    }
    lines.push(format!("Id: {}", clean(p, "id")));
    lines.push("Changes:".into());
    for item in items_of(p) {
        let reason = if truthy(&item, "reason") {
            format!("  ({})", clean(&item, "reason"))
        } else {
            String::new()
        };
        lines.push(format!(
            "  [{}] {}{reason}",
            clean(&item, "status"),
            item_summary(&item)
        ));
    }
    lines.push(String::new());
    lines.push(if expired {
        review_line(
            p.get("review_url"),
            "This proposal expired. It can no longer be approved. See it in nocal",
        )
    } else {
        review_line(p.get("review_url"), "Approve or reject it in nocal")
    });
    lines.join("\n")
}

/// The API returns at most this many proposals, newest first.
const LIST_MAX: usize = 50;
const STATUSES: [&str; 3] = ["pending", "resolved", "all"];

/// `^[0-9a-f]{32}$`.
pub fn is_proposal_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn list_after() -> String {
    format!(
        "
Output: {{\"items\":[proposal...],\"next\":null,\"truncated\":<bool>}}. truncated is
true when the API returned its cap of {LIST_MAX}. Each proposal has
review_url: give that link to the user. Only the user can approve or reject a
proposal, in nocal. This CLI has no command to approve or reject, and
`nocal api` refuses those routes."
    )
}

/// `nocal proposals` and its subcommands.
pub fn command() -> Cmd {
    let list = Cmd::new(
        "list",
        &format!("List agent proposals, newest first (at most {LIST_MAX})"),
    )
    // Commander shows a default value after the description.
    .option(Opt::new(
        "--status <status>",
        "pending, resolved or all (default: \"pending\")",
    ))
    .after(&list_after())
    .action(Action::Run(run_list));
    let get = Cmd::new("get", "Show one proposal and its changes")
        .arg(Arg::new(
            "<id>",
            "A proposal id from `nocal proposals list` or a needs-you proposal item",
        ))
        .action(Action::Run(run_get));
    let mut group = Cmd::new(
        "proposals",
        "Read agent proposals (read only; the person approves or rejects them in nocal)",
    );
    group.commands = vec![list, get];
    group
}

fn run_list(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let status = opts.str("status").unwrap_or("pending");
    if !STATUSES.contains(&status) {
        return Err(usage_error(format!(
            "--status must be one of: {}.",
            STATUSES.join(", ")
        )));
    }
    let query = vec![
        ("status".to_string(), status.to_string()),
        ("limit".to_string(), LIST_MAX.to_string()),
    ];
    let body = request(&ctx.api()?, "GET", "/agent/proposals/", &[], query, None)?;
    let proposals: Vec<Value> = body
        .get("proposals")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let result = json!({
        "items": proposals.iter().map(to_proposal_output).collect::<Vec<_>>(),
        "next": null,
        "truncated": proposals.len() >= LIST_MAX,
    });
    let now = crate::dates::now_ms();
    let empty = if status == "pending" {
        "No proposals wait for review."
    } else {
        "No proposals."
    };
    ctx.output().result(&result, |r| {
        let list = list_text(r, empty, |p| proposal_line(p, now));
        if r["truncated"] == json!(true) {
            format!("{list}\nShowing the {LIST_MAX} newest. Older proposals are not listed.")
        } else {
            list
        }
    });
    Ok(())
}

fn run_get(ctx: &Ctx, args: &[Vec<String>], _: &OptMap) -> Result<()> {
    let id = arg(args, 0);
    if !is_proposal_id(id) {
        return Err(usage_error(format!(
            "\"{}\" is not a proposal id. Use an id from `nocal proposals list`.",
            strip_control(id)
        )));
    }
    let proposal = request(
        &ctx.api()?,
        "GET",
        "/agent/proposals/{proposal_id}/",
        &[("proposal_id", id)],
        vec![],
        None,
    )?;
    let result = to_proposal_output(&proposal);
    let now = crate::dates::now_ms();
    ctx.output().result(&result, |p| proposal_text(p, now));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proposal_ids() {
        assert!(is_proposal_id("0123456789abcdef0123456789abcdef"));
        assert!(!is_proposal_id("0123456789ABCDEF0123456789abcdef"));
        assert!(!is_proposal_id("0123456789abcdef0123456789abcde"));
        assert!(!is_proposal_id("../approve-all/0123456789abcdef01"));
    }

    #[test]
    fn previews() {
        let p = json!({"title": "Focus", "start": 3, "calendar_id": "c"});
        assert_eq!(
            to_preview(&json!("focus_block"), Some(&p)),
            json!({"title": "Focus", "start": null, "end": null, "calendar_id": "c", "calendar_name": null})
        );
        assert_eq!(to_preview(&json!("new_kind"), Some(&p)), Value::Null);
        assert_eq!(
            to_preview(&json!("decline"), Some(&json!([1]))),
            Value::Null
        );
        let d = to_preview(
            &json!("decline"),
            Some(&json!({"organizer": {"email": "a@b", "name": 1}})),
        );
        assert_eq!(d["organizer"], json!({"email": "a@b", "name": null}));
    }

    #[test]
    fn expiry() {
        let p = json!({"status": "pending", "expires_at": "2025-01-01T00:00:00Z"});
        assert!(is_expired(&p, crate::dates::now_ms()));
        let p = json!({"status": "resolved", "expires_at": "2025-01-01T00:00:00Z"});
        assert!(!is_expired(&p, crate::dates::now_ms()));
        let p = json!({"status": "pending", "expires_at": "soon"});
        assert!(!is_expired(&p, crate::dates::now_ms()));
    }

    #[test]
    fn review_lines() {
        assert_eq!(
            review_line(Some(&json!("https://x\u{1b}")), "Review in nocal"),
            "Review in nocal: https://x"
        );
        assert_eq!(
            review_line(Some(&Value::Null), "Review in nocal"),
            "Review in nocal: open it in the nocal app."
        );
    }
}
