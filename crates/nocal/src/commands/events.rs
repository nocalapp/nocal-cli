//! `nocal events list` and `nocal events get` (port of `src/commands/events.ts`).
//! Read only.

use crate::args::{Action, Arg, Cmd, Opt, OptMap, OptMapExt, OptValue};
use crate::context::Ctx;
use crate::dates::{Edge, iso_string, local_fields, parse_iso, parse_time_bound};
use crate::errors::{Result, strip_control, usage_error};
use crate::js::{to_js_string, truthy};
use crate::paging::{
    MAX_LIMIT, add_page_options, list_text, page_pairs, page_query, to_list_output,
};
use crate::request::{Query, request};
use serde_json::{Map, Value, json};

/// The `--view` values of `nocal events list`. More may be added.
pub const EVENT_VIEWS: [&str; 6] = [
    "one-on-ones",
    "recurring",
    "internal",
    "external",
    "notable",
    "unanswered",
];

/// `value ?? null`.
fn or_null(v: &Value, key: &str) -> Value {
    match v.get(key) {
        Some(x) => x.clone(),
        None => Value::Null,
    }
}

/// `value ?? fallback`: a missing or null value is the fallback.
fn or(v: &Value, key: &str, fallback: Value) -> Value {
    match v.get(key) {
        Some(Value::Null) | None => fallback,
        Some(x) => x.clone(),
    }
}

/// Insert a field only when the API sent it (JSON.stringify drops undefined).
fn put(out: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(v) = value {
        out.insert(key.into(), v.clone());
    }
}

/// An attendee in event output. Public contract: add fields only.
pub fn to_attendee(a: &Value) -> Value {
    let mut out = Map::new();
    put(&mut out, "email", a.get("email"));
    out.insert("name".into(), or_null(a, "name"));
    put(&mut out, "rsvp_status", a.get("rsvp_status"));
    put(&mut out, "is_organizer", a.get("is_organizer"));
    put(&mut out, "is_self", a.get("is_self"));
    out.insert(
        "is_optional".into(),
        or(a, "is_optional", Value::Bool(false)),
    );
    Value::Object(out)
}

fn attendees(list: Option<&Value>) -> Value {
    match list {
        Some(Value::Array(items)) => Value::Array(items.iter().map(to_attendee).collect()),
        _ => Value::Array(Vec::new()),
    }
}

/// An event in `nocal events list` output. Public contract: add fields only.
pub fn to_event_summary(event: &Value) -> Value {
    let mut out = Map::new();
    put(&mut out, "id", event.get("id"));
    put(&mut out, "uid", event.get("uid"));
    out.insert("title".into(), or_null(event, "title"));
    put(&mut out, "start_time", event.get("start_time"));
    put(&mut out, "end_time", event.get("end_time"));
    out.insert("start_time_zone".into(), or_null(event, "start_time_zone"));
    out.insert("end_time_zone".into(), or_null(event, "end_time_zone"));
    out.insert(
        "is_all_day".into(),
        or(event, "is_all_day", Value::Bool(false)),
    );
    put(&mut out, "status", event.get("status"));
    out.insert("location".into(), or_null(event, "location"));
    let join = event
        .get("conferencing_details")
        .filter(|c| !c.is_null())
        .map(|c| or_null(c, "join_url"))
        .unwrap_or(Value::Null);
    out.insert("join_url".into(), join);
    out.insert("organizer".into(), or_null(event, "organizer"));
    put(&mut out, "calendar_id", event.get("calendar"));
    out.insert("series_id".into(), or_null(event, "series"));
    out.insert("recurrence_id".into(), or_null(event, "recurrence_id"));
    out.insert(
        "attendees".into(),
        attendees(event.get("attendees").filter(|a| !a.is_null())),
    );
    Value::Object(out)
}

/// `nocal events get --json` output. Public contract: add fields only.
pub fn to_event_output(event: &Value) -> Value {
    let mut out = to_event_summary(event);
    if let Value::Object(map) = &mut out {
        map.insert("description".into(), or_null(event, "description"));
    }
    out
}

/// "2026-10-09 14:00" in local time, or "2026-10-09 (all day)".
pub fn local_start(event: &Value) -> String {
    let start = event
        .get("start_time")
        .map(to_js_string)
        .unwrap_or_else(|| "undefined".into());
    let Some(ms) = event
        .get("start_time")
        .and_then(Value::as_str)
        .and_then(parse_iso)
    else {
        return strip_control(&start);
    };
    if truthy(event.get("is_all_day")) {
        return format!(
            "{} (all day)",
            strip_control(&crate::js::utf16_prefix(&start, 10))
        );
    }
    let f = local_fields(ms);
    format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        f.year, f.month, f.day, f.hour, f.minute
    )
}

fn title_of(e: &Value) -> String {
    match e.get("title") {
        Some(Value::Null) | None => "(no title)".into(),
        Some(t) => strip_control(&to_js_string(t)),
    }
}

/// Split on `\r\n`, `\r` or `\n`, as `text.split(/\r\n|\r|\n/)`.
pub fn split_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push(std::mem::take(&mut current));
            }
            '\n' => lines.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    lines.push(current);
    lines
}

/// The text after an event's title for a view, such as "(external, new guests)".
fn view_suffix(e: &Value) -> String {
    let Some(d) = e.get("view_details") else {
        return String::new();
    };
    if let Some(Value::Array(reasons)) = d.get("reasons")
        && !reasons.is_empty()
    {
        let listed: Vec<String> = reasons
            .iter()
            .map(|r| strip_control(&to_js_string(r)))
            .collect();
        return format!("  ({})", listed.join(", "));
    }
    if let Some(Value::Array(conflicts)) = d.get("conflicts")
        && !conflicts.is_empty()
    {
        let n = conflicts.len();
        return format!("  ({n} conflict{})", if n == 1 { "" } else { "s" });
    }
    String::new()
}

fn js(e: &Value, key: &str) -> String {
    e.get(key)
        .map(to_js_string)
        .unwrap_or_else(|| "undefined".into())
}

fn event_text(e: &Value) -> String {
    let start = js(e, "start_time");
    let when = if truthy(e.get("is_all_day")) {
        format!(
            "{} (all day)",
            strip_control(&crate::js::utf16_prefix(&start, 10))
        )
    } else {
        format!(
            "{} to {}",
            strip_control(&start),
            strip_control(&js(e, "end_time"))
        )
    };
    let mut lines = vec![title_of(e), format!("When: {when}")];
    if truthy(e.get("location")) {
        lines.push(format!("Where: {}", strip_control(&js(e, "location"))));
    }
    if truthy(e.get("join_url")) {
        lines.push(format!("Join: {}", strip_control(&js(e, "join_url"))));
    }
    if truthy(e.get("organizer")) {
        lines.push(format!("Organizer: {}", strip_control(&js(e, "organizer"))));
    }
    if let Some(Value::Array(list)) = e.get("attendees")
        && !list.is_empty()
    {
        lines.push("Attendees:".into());
        for a in list {
            let name = match a.get("name") {
                Some(Value::Null) | None => js(a, "email"),
                Some(n) => to_js_string(n),
            };
            lines.push(format!(
                "  {} <{}> {}",
                strip_control(&name),
                strip_control(&js(a, "email")),
                strip_control(&js(a, "rsvp_status"))
            ));
        }
    }
    lines.push(format!("Id: {}", strip_control(&js(e, "id"))));
    if truthy(e.get("description")) {
        lines.push(String::new());
        for line in split_lines(&js(e, "description")) {
            lines.push(strip_control(&line));
        }
    }
    lines.join("\n")
}

/// An event id: `^\w+$`.
pub fn is_event_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Check `--from`, `--to`, `--view` and `--no-expand`. Returns the API's
/// `after` and `before`.
fn list_bounds(opts: &OptMap) -> Result<(Option<String>, Option<String>)> {
    let view = opts.str("view");
    let no_expand = matches!(opts.get("expand"), Some(OptValue::Bool(false)));
    if view.is_some() && no_expand {
        return Err(usage_error("Pass --view or --no-expand, not both."));
    }
    let (from, to) = (opts.str("from"), opts.str("to"));
    if view == Some("recurring") {
        if from.is_some() || to.is_some() {
            return Err(usage_error(
                "--view recurring takes no --from or --to: it lists the recurring events you have now.",
            ));
        }
        return Ok((None, None));
    }
    if view != Some("unanswered") {
        if from.is_none() {
            return Err(usage_error("--from is required."));
        }
        if to.is_none() {
            return Err(usage_error("--to is required."));
        }
    }
    let from = from
        .map(|v| parse_time_bound(v, "--from", Edge::Start))
        .transpose()?;
    let to = to
        .map(|v| parse_time_bound(v, "--to", Edge::End))
        .transpose()?;
    if let (Some(f), Some(t)) = (from, to)
        && f >= t
    {
        return Err(usage_error("--to must be after --from."));
    }
    Ok((from.map(iso_string), to.map(iso_string)))
}

/// A page of wrapped items, such as `{event, reasons, score}`.
fn wrapped(body: &Value, details: impl Fn(&Value) -> Value) -> Value {
    let results: Vec<Value> = body
        .get("results")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|w| {
                    let mut e = to_event_summary(w.get("event").unwrap_or(&Value::Null));
                    if let Value::Object(m) = &mut e {
                        m.insert("view_details".into(), details(w));
                    }
                    e
                })
                .collect()
        })
        .unwrap_or_default();
    json!({"results": results, "next": or_null(body, "next")})
}

fn plain(body: &Value) -> Value {
    let results: Vec<Value> = body
        .get("results")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().map(to_event_summary).collect())
        .unwrap_or_default();
    json!({"results": results, "next": or_null(body, "next")})
}

fn details(w: &Value, keys: &[&str]) -> Value {
    let mut out = Map::new();
    for key in keys {
        put(&mut out, key, w.get(*key));
    }
    Value::Object(out)
}

/// Read one page of a calendar's events: the schedule, the raw events or a view.
fn read_events(ctx: &Ctx, calendar: &str, source: &str, query: Query) -> Result<Value> {
    let api = ctx.api()?;
    let path = [("calendar_id", calendar)];
    let get = |route: &str, query: Query| request(&api, "GET", route, &path, query, None);
    Ok(match source {
        "schedule" => plain(&get("/calendars/{calendar_id}/schedule/", query)?),
        "raw" => plain(&get("/calendars/{calendar_id}/events/", query)?),
        "internal" => plain(&get("/calendars/{calendar_id}/internal/", query)?),
        "external" => plain(&get("/calendars/{calendar_id}/external/", query)?),
        "one-on-ones" => wrapped(&get("/calendars/{calendar_id}/one-on-ones/", query)?, |w| {
            let mut out = Map::new();
            out.insert(
                "participants".into(),
                attendees(w.get("participants").filter(|p| !p.is_null())),
            );
            put(
                &mut out,
                "recurrence_frequency",
                w.get("recurrence_frequency"),
            );
            Value::Object(out)
        }),
        "notable" => wrapped(&get("/calendars/{calendar_id}/notable/", query)?, |w| {
            details(w, &["reasons", "score"])
        }),
        "unanswered" => {
            let rest = query
                .into_iter()
                .filter(|(k, _)| k != "include_cancelled")
                .collect();
            wrapped(
                &get("/calendars/{calendar_id}/unresponded-rsvps/", rest)?,
                |w| {
                    let mut out = Map::new();
                    put(&mut out, "next_occurrence", w.get("next_occurrence"));
                    let conflicts = match w.get("conflicts") {
                        Some(Value::Array(c)) => c.iter().map(to_event_summary).collect(),
                        _ => Vec::new(),
                    };
                    out.insert("conflicts".into(), Value::Array(conflicts));
                    Value::Object(out)
                },
            )
        }
        _ => {
            // recurring: the schema says a page, but the API sends a bare array. Read both.
            let body = get("/calendars/{calendar_id}/recurring/", query)?;
            let page = match body {
                Value::Array(rows) => json!({"results": rows, "next": null}),
                other => other,
            };
            wrapped(&page, |w| {
                details(
                    w,
                    &[
                        "cancellation_rate",
                        "acceptance_rate",
                        "user_acceptance_rate",
                    ],
                )
            })
        }
    })
}

fn run_list(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let (after, before) = list_bounds(opts)?;
    let calendar = opts.str("calendar").unwrap_or("primary");
    if crate::js::trim(calendar).is_empty() {
        return Err(usage_error("--calendar needs a calendar id."));
    }
    let page = page_query(opts.str("limit"), opts.str("cursor"), MAX_LIMIT)?;
    let source = match opts.str("view") {
        Some(v) => v,
        None if matches!(opts.get("expand"), Some(OptValue::Bool(false))) => "raw",
        None => "schedule",
    };
    let mut query: Query = Vec::new();
    crate::request::push(&mut query, "after", after);
    crate::request::push(&mut query, "before", before);
    if opts.flag("includeCancelled") {
        query.push(("include_cancelled".into(), "true".into()));
    }
    query.extend(page_pairs(&page));
    let body = read_events(ctx, calendar, source, query)?;
    let result = to_list_output(&body, Value::clone, &page)?;
    let which = match opts.str("calendar") {
        None => "your primary calendar".to_string(),
        Some(_) => format!("calendar {}", strip_control(calendar)),
    };
    ctx.output().result(&result, |r| {
        list_text(r, &format!("No events on {which}."), |e| {
            format!(
                "{}  {}  {}{}",
                local_start(e),
                title_of(e),
                strip_control(&js(e, "id")),
                view_suffix(e)
            )
        })
    });
    Ok(())
}

fn run_get(ctx: &Ctx, args: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let ids: Vec<String> = args.first().cloned().unwrap_or_default();
    for id in &ids {
        if !is_event_id(id) {
            return Err(usage_error(format!(
                "\"{id}\" is not an event id. Use an id from `nocal events list`."
            )));
        }
    }
    let many = opts.flag("many");
    if !many && ids.len() > 1 {
        return Err(usage_error(
            "Pass --many to read more than one event: nocal events get --many <id> <id>...",
        ));
    }
    if !many {
        let event = request(
            &ctx.api()?,
            "GET",
            "/events/{event_id}/",
            &[("event_id", ids[0].as_str())],
            Vec::new(),
            None,
        )?;
        let result = to_event_output(&event);
        ctx.output().result(&result, event_text);
        return Ok(());
    }
    let body = request(
        &ctx.api()?,
        "POST",
        "/events/batch-get/",
        &[],
        Vec::new(),
        Some(json!({"event_ids": ids})),
    )?;
    let rows: Vec<Value> = body
        .get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let items: Vec<Value> = ids
        .iter()
        .map(|id| {
            // A Map keeps the last row for an id.
            let row = rows
                .iter()
                .rev()
                .find(|r| r.get("event_id").and_then(Value::as_str) == Some(id));
            let event = match row {
                Some(r) if truthy(r.get("exists")) && truthy(r.get("event")) => {
                    to_event_output(&r["event"])
                }
                _ => Value::Null,
            };
            json!({"id": id, "found": !event.is_null(), "event": event})
        })
        .collect();
    let missing = items
        .iter()
        .filter(|i| i["found"] == Value::Bool(false))
        .count();
    let total = items.len();
    let result = json!({"items": items, "next": null});
    let out = ctx.output();
    if missing > 0 {
        out.note(&format!("{missing} of {total} events were not found."));
    }
    out.result(&result, |r| {
        r["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|i| {
                        let id = strip_control(&js(i, "id"));
                        if i["event"].is_null() {
                            format!("{id}  (not found)")
                        } else {
                            format!(
                                "{}  {}  {id}",
                                local_start(&i["event"]),
                                title_of(&i["event"])
                            )
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    });
    Ok(())
}

const LIST_HELP: &str = "
It reads one calendar: your primary calendar unless you pass --calendar (see
`nocal calendars list`). To get fewer events, narrow --from and --to instead
of paging with a small --limit.

Time zones: a date such as 2026-10-09 means that whole day in your local time
zone (set TZ to change it). --to with a date includes that day. A date and time
with an offset (2026-10-09T09:00:00Z, 2026-10-09T09:00-04:00) is exact; one
without an offset is local time. Event times in the output are the API's
ISO 8601 strings. Events you declined are not listed.

Views (--view):
  one-on-ones  Your 1:1 meetings (recurring series with one other person).
  recurring    Your recurring meetings that still run, with how often they are
               cancelled and accepted. Takes no --from or --to, and no pages.
  internal     Meetings with only people from your own email domains.
  external     Meetings with at least one guest from another domain.
  notable      Meetings nocal thinks matter, with the reasons.
  unanswered   Invites you have not answered, newest first, with the events
               they overlap. --from and --to are optional (default: from now).
Each event in a view has a \"view_details\" object with what that view adds.
one-on-ones, recurring and external list a recurring series once, not once per
occurrence. So does --no-expand.

Output: {\"items\":[event...],\"next\":<cursor or null>}, sorted by start time
(views and --no-expand keep the API's order).

Examples:
  nocal events list --from 2026-10-09 --to 2026-10-09
  nocal events list --from 2026-10-05 --to 2026-10-11 --calendar <id>
  nocal events list --from 2026-10-05 --to 2026-10-11 --view external
  nocal events list --view unanswered";

const GET_HELP: &str = "
Without --many it takes one id, reads that event on your primary calendar and
prints the event. Ids from `nocal events list --calendar <other>` need --many.

With --many it reads every id in one request, from any of your synced
calendars, and prints {\"items\":[{\"id\",\"found\",\"event\"}...],\"next\":null} in the
order given, even for one id. An id nocal does not know has \"found\": false
and \"event\": null; the command still exits 0.

Examples:
  nocal events get <id>
  nocal events get --many <id> <id> <id> --json";

/// `nocal events`.
pub fn command() -> Cmd {
    let views: Vec<String> = EVENT_VIEWS.iter().map(|v| v.to_string()).collect();
    let list = Cmd::new("list", "List events between two times, one row per occurrence")
        .option(Opt::new(
            "--from <when>",
            "Start: a date (YYYY-MM-DD) or an ISO 8601 date and time. Required, except with --view unanswered or recurring",
        ))
        .option(Opt::new(
            "--to <when>",
            "End: a date (YYYY-MM-DD, the whole day is included) or an ISO 8601 date and time. Required, except with --view unanswered or recurring",
        ))
        .option(Opt::new(
            "--calendar <id>",
            "A calendar id from `nocal calendars list` (default: your primary calendar)",
        ))
        .option(Opt::new("--include-cancelled", "Also list cancelled events"))
        .option(Opt::new("--view <name>", "Only one kind of event (see below)").choices(&views))
        .option(Opt::new(
            "--no-expand",
            "List a recurring series as one row, as nocal stores it, instead of one row per occurrence",
        ));
    let list = add_page_options(list, "Events", MAX_LIMIT)
        .after(LIST_HELP)
        .action(Action::Run(run_list));
    let get = Cmd::new("get", "Show one event, or several with --many")
        .arg(Arg::new(
            "<ids...>",
            "Event ids from `nocal events list`. More than one needs --many",
        ))
        .option(Opt::new(
            "--many",
            "Read every id in one request, from any of your calendars, and print {\"items\":[...],\"next\":null}",
        ))
        .after(GET_HELP)
        .action(Action::Run(run_get));
    let mut events = Cmd::new("events", "List and read calendar events (read only)");
    events.commands = vec![list, get];
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_ids() {
        assert!(is_event_id("ev1_20250312T140000Z"));
        assert!(!is_event_id(""));
        assert!(!is_event_id("../x"));
        assert!(!is_event_id("a-b"));
        assert!(!is_event_id("é"));
    }

    #[test]
    fn lines() {
        assert_eq!(split_lines("a\r\nb\rc\nd"), ["a", "b", "c", "d"]);
        assert_eq!(split_lines(""), [""]);
        assert_eq!(split_lines("a\n"), ["a", ""]);
    }

    #[test]
    fn summary_defaults() {
        let e =
            to_event_summary(&json!({"id": "e1", "title": null, "attendees": [{"email": "a@x"}]}));
        assert_eq!(
            crate::js::stringify(&e),
            r#"{"id":"e1","title":null,"start_time_zone":null,"end_time_zone":null,"is_all_day":false,"location":null,"join_url":null,"organizer":null,"series_id":null,"recurrence_id":null,"attendees":[{"email":"a@x","name":null,"is_optional":false}]}"#
        );
    }

    #[test]
    fn starts() {
        let all_day = json!({"start_time": "2025-03-12T00:00:00Z", "is_all_day": true});
        assert_eq!(local_start(&all_day), "2025-03-12 (all day)");
        assert_eq!(local_start(&json!({"start_time": "soon"})), "soon");
    }
}
