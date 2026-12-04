//! `nocal needs-you list` and `dismiss` (port of `src/commands/needs-you.ts`).

use crate::args::{Action, Arg, Cmd, Opt, OptMap, OptMapExt};
use crate::commands::events::to_event_summary;
use crate::commands::proposals::review_line;
use crate::commands::working_on::{clean, copy, map_list, or, truthy};
use crate::context::Ctx;
use crate::dates::{Edge, iso_string, now_ms, parse_time_bound};
use crate::errors::{Result, strip_control, usage_error};
use crate::paging::list_text;
use crate::request::request;
use serde_json::{Map, Value, json};

/// The item kinds this CLI knows. The API may add more.
pub const NEEDS_YOU_KINDS: [&str; 7] = [
    "rsvp",
    "held",
    "conflict",
    "proposal",
    "task",
    "ai",
    "org_invite",
];

// The subtitle the API's agent view gives an org invite with no inviter name.
const INVITE_NO_NAME: &str = "You're invited to join";

const KEY_MAX: usize = 200;

fn kind(item: &Value) -> Option<&str> {
    item.get("kind").and_then(Value::as_str)
}

fn data(item: &Value) -> &Value {
    item.get("data").unwrap_or(&Value::Null)
}

fn is_high_risk(event: Option<&Value>) -> bool {
    event
        .and_then(|e| e.get("sender_trust"))
        .and_then(|t| t.get("level"))
        .and_then(Value::as_str)
        == Some("high-risk")
}

/// The agent-safe view of a feed item, or None to drop it. On the
/// first-party feed (an app token, or an older API) the CLI drops high-risk
/// rsvp and held invites and removes inviter emails.
pub fn agent_safe(item: &Value) -> Option<Value> {
    match kind(item) {
        Some("rsvp" | "held") => (!is_high_risk(data(item).get("event"))).then(|| item.clone()),
        Some("org_invite") => {
            let by = data(item).get("invited_by");
            let email = crate::js::truthy(by)
                && by.and_then(Value::as_str).is_some_and(|s| s.contains('@'));
            if !email {
                return Some(item.clone());
            }
            let mut out = item.clone();
            if let Value::Object(map) = &mut out {
                map.insert("subtitle".into(), Value::String(INVITE_NO_NAME.into()));
                if let Some(Value::Object(d)) = map.get_mut("data") {
                    d.insert("invited_by".into(), Value::Null);
                }
            }
            Some(out)
        }
        _ => Some(item.clone()),
    }
}

/// `data` for a known kind, or null for a kind this CLI does not know.
pub fn to_needs_you_data(item: &Value) -> Value {
    let d = data(item);
    let mut out = Map::new();
    match kind(item) {
        Some("rsvp" | "held") => {
            out.insert(
                "event".into(),
                to_event_summary(d.get("event").unwrap_or(&Value::Null)),
            );
            copy(&mut out, d, "next_occurrence");
            out.insert(
                "conflicts".into(),
                map_list(d, "conflicts", to_event_summary),
            );
        }
        Some("conflict") => {
            out.insert("events".into(), map_list(d, "events", to_event_summary));
            copy(&mut out, d, "overlap_start");
            copy(&mut out, d, "overlap_end");
        }
        Some("proposal") => {
            for key in ["proposal_id", "item_count", "source_client", "expires_at"] {
                copy(&mut out, d, key);
            }
            or(&mut out, d, "review_url", Value::Null);
        }
        Some("task") => {
            for key in [
                "lineage_id",
                "task_uuid",
                "text",
                "note_id",
                "week_start",
                "rolled_over_count",
            ] {
                copy(&mut out, d, key);
            }
        }
        Some("ai") => {
            copy(&mut out, d, "note_id");
            copy(&mut out, d, "note_title");
            or(&mut out, d, "sources", json!([]));
        }
        // Never the accept token: only the person accepts, in the nocal app.
        Some("org_invite") => {
            for key in ["invite_id", "org_id", "org_name", "role"] {
                copy(&mut out, d, key);
            }
            or(&mut out, d, "invited_by", Value::Null);
            copy(&mut out, d, "expires_at");
        }
        _ => return Value::Null,
    }
    Value::Object(out)
}

/// An item in `nocal needs-you list` output. Public contract: add fields only.
pub fn to_needs_you_item(item: &Value) -> Value {
    let mut out = Map::new();
    for key in ["kind", "key", "title", "subtitle"] {
        copy(&mut out, item, key);
    }
    or(&mut out, item, "due_at", Value::Null);
    copy(&mut out, item, "created_at");
    out.insert("data".into(), to_needs_you_data(item));
    Value::Object(out)
}

fn to_counts(counts: Option<&Value>) -> Value {
    let mut out = Map::new();
    out.insert("total".into(), json!(0));
    if let Some(Value::Object(map)) = counts {
        for (k, v) in crate::js::js_entries(map) {
            if v.is_number() {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(out)
}

fn item_text(item: &Value) -> String {
    let subtitle = if truthy(item, "subtitle") {
        format!(": {}", clean(item, "subtitle"))
    } else {
        String::new()
    };
    let due = if truthy(item, "due_at") {
        format!("  due {}", clean(item, "due_at"))
    } else {
        String::new()
    };
    let line = format!(
        "[{}] {}{subtitle}{due}  {}",
        clean(item, "kind"),
        clean(item, "title"),
        clean(item, "key")
    );
    if kind(item) != Some("proposal") {
        return line;
    }
    let url = item
        .get("data")
        .and_then(|d| d.get("review_url"))
        .filter(|u| !u.is_null());
    format!("{line}\n  {}", review_line(url, "Review in nocal"))
}

/// An item key is "<kind>:<id>" (`/^[a-z_]+:\S+$/`). The API checks the rest.
fn is_item_key(key: &str) -> bool {
    let Some((head, rest)) = key.split_once(':') else {
        return false;
    };
    !head.is_empty()
        && head.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        && !rest.is_empty()
        && !rest.chars().any(crate::js::is_space)
}

const LIST_HELP: &str = "
Output: {\"items\":[item...],\"counts\":{\"total\":N,\"<kind>\":N...},\"next\":null}.
Each item has kind, key, title, subtitle, due_at, created_at and data (one
shape per kind). counts is the server's count for the whole feed, even with
--kind.

A proposal item's data has review_url: give that link to the user. Only the
user can approve or reject a proposal, in nocal. This CLI has no command to
approve or reject, and `nocal api` refuses those routes.";

const DISMISS_HELP: &str = "
Without --until, the item stays hidden until its source changes (for
example, the invite's time moves). With --until, it comes back at that time.

Dismissing does not answer an invite or decide a proposal. It only hides the
item from the feed.

Output: {\"key\",\"until\"}. until is null without --until.";

/// `nocal needs-you`.
pub fn command() -> Cmd {
    let mut cmd = Cmd::new(
        "needs-you",
        "Read what needs you (invites, conflicts, proposals and more) and dismiss items",
    );
    cmd.commands.push(
        Cmd::new("list", "List the items that need you, most urgent first")
            .option(
                Opt::new(
                    "--kind <kind>",
                    &format!(
                        "Only items of this kind: {}. Repeat for more",
                        NEEDS_YOU_KINDS.join(", ")
                    ),
                )
                .collect(),
            )
            .after(LIST_HELP)
            .action(Action::Run(list)),
    );
    cmd.commands.push(
        Cmd::new(
            "dismiss",
            "Hide one item, until its source changes or until a time",
        )
        .arg(Arg::new(
            "<key>",
            "The item's key from `nocal needs-you list`, such as rsvp:<event-id>",
        ))
        .option(Opt::new(
            "--until <when>",
            "Hide it until this time, which must be in the future: a date (YYYY-MM-DD, the start of that local day) or an ISO 8601 date and time",
        ))
        .after(DISMISS_HELP)
        .action(Action::Run(dismiss)),
    );
    cmd
}

fn list(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let kinds = opts.list("kind");
    for k in &kinds {
        if !NEEDS_YOU_KINDS.contains(&k.as_str()) {
            return Err(usage_error(format!(
                "--kind must be one of: {}. Got \"{}\".",
                NEEDS_YOU_KINDS.join(", "),
                strip_control(k)
            )));
        }
    }
    let api = ctx.api()?;
    let feed = request(&api, "GET", "/agent/needs-you/", &[], Vec::new(), None)?;
    let items: Vec<Value> = feed
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(agent_safe)
        .filter(|item| kinds.is_empty() || kind(item).is_some_and(|k| kinds.iter().any(|x| x == k)))
        .map(|item| to_needs_you_item(&item))
        .collect();
    let result = json!({
        "items": items,
        "counts": to_counts(feed.get("counts")),
        "next": null,
    });
    let empty = if kinds.is_empty() {
        "Nothing needs you."
    } else {
        "Nothing of that kind needs you."
    };
    ctx.output()
        .result(&result, |r| list_text(r, empty, item_text));
    Ok(())
}

fn dismiss(ctx: &Ctx, args: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let key = crate::args::arg(args, 0);
    if crate::js::utf16_len(key) > KEY_MAX || !is_item_key(key) {
        return Err(usage_error(format!(
            "\"{}\" is not an item key. Use a key from `nocal needs-you list`, such as rsvp:<event-id>.",
            strip_control(key)
        )));
    }
    let until = match opts.str("until") {
        None => Value::Null,
        Some(u) => {
            let when = parse_time_bound(u, "--until", Edge::Start)?;
            // A past time would hide nothing, and it would replace an earlier
            // dismissal that hid the item until it changed.
            if when <= now_ms() {
                return Err(usage_error(
                    "--until must be in the future. A date means the start of that local day; use the next day to hide an item through today.",
                ));
            }
            Value::String(iso_string(when))
        }
    };
    let api = ctx.api()?;
    let body = request(
        &api,
        "POST",
        "/agent/needs-you/dismiss/",
        &[],
        Vec::new(),
        Some(json!({"key": key, "until": until})),
    )?;
    let mut result = Map::new();
    copy(&mut result, &body, "key");
    or(&mut result, &body, "until", Value::Null);
    let result = Value::Object(result);
    ctx.output().result(&result, |r| {
        if truthy(r, "until") {
            format!("Dismissed {} until {}.", clean(r, "key"), clean(r, "until"))
        } else {
            format!("Dismissed {} until it changes.", clean(r, "key"))
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_keys() {
        assert!(is_item_key("rsvp:abc"));
        assert!(is_item_key("org_invite:a:b"));
        assert!(!is_item_key("rsvp:"));
        assert!(!is_item_key(":abc"));
        assert!(!is_item_key("Rsvp:abc"));
        assert!(!is_item_key("rsvp:a b"));
        assert!(!is_item_key("rsvp:a\u{a0}b"));
        assert!(is_item_key("rsvp:a\u{85}b"));
        assert!(!is_item_key("rsvp"));
    }

    #[test]
    fn drops_high_risk_and_emails() {
        let item =
            json!({"kind": "rsvp", "data": {"event": {"sender_trust": {"level": "high-risk"}}}});
        assert!(agent_safe(&item).is_none());
        let item = json!({"kind": "org_invite", "subtitle": "Invited by a@b.c", "data": {"invited_by": "a@b.c"}});
        let safe = agent_safe(&item).unwrap();
        assert_eq!(safe["subtitle"], json!(INVITE_NO_NAME));
        assert_eq!(safe["data"]["invited_by"], Value::Null);
    }

    #[test]
    fn counts_keep_numbers_only() {
        let c = to_counts(Some(&json!({"rsvp": 2, "x": "3", "total": 5})));
        assert_eq!(crate::js::stringify(&c), r#"{"total":5,"rsvp":2}"#);
        assert_eq!(crate::js::stringify(&to_counts(None)), r#"{"total":0}"#);
    }

    #[test]
    fn unknown_kind_has_null_data() {
        let item = json!({"kind": "new", "key": "new:1", "title": "t", "subtitle": "", "created_at": "x", "data": {"a": 1}});
        assert_eq!(to_needs_you_item(&item)["data"], Value::Null);
    }
}
