//! `nocal working-on get` and `update` (port of `src/commands/working-on.ts`).
//!
//! The CLI reports one thread per update. It never sets the card's
//! narrative or `team_visible`: the person does that in the nocal app.

use crate::args::{Action, Arg, Cmd, Opt, OptMap, OptMapExt};
use crate::context::Ctx;
use crate::errors::{CliError, Result, sanitize_body, strip_control, usage_error};
use crate::request::request;
use serde_json::{Map, Value, json};

// ---- Field helpers shared with `team` ------------------------------------

/// `key: obj.key`: copied when present (even null). A missing key is left
/// out, as `JSON.stringify` drops undefined.
pub(crate) fn copy(out: &mut Map<String, Value>, src: &Value, key: &str) {
    if let Some(v) = src.get(key) {
        out.insert(key.to_string(), v.clone());
    }
}

/// `key: obj.key ?? fallback`.
pub(crate) fn or(out: &mut Map<String, Value>, src: &Value, key: &str, fallback: Value) {
    let v = match src.get(key) {
        None | Some(Value::Null) => fallback,
        Some(v) => v.clone(),
    };
    out.insert(key.to_string(), v);
}

/// `(obj.key ?? []).map(f)`.
pub(crate) fn map_list(src: &Value, key: &str, f: impl Fn(&Value) -> Value) -> Value {
    Value::Array(
        src.get(key)
            .and_then(Value::as_array)
            .map(|items| items.iter().map(f).collect())
            .unwrap_or_default(),
    )
}

/// `String(value)` for a field, "undefined" when it is missing.
pub(crate) fn text(src: &Value, key: &str) -> String {
    src.get(key)
        .map(crate::js::to_js_string)
        .unwrap_or_else(|| "undefined".into())
}

/// `strip_control(String(value))`.
pub(crate) fn clean(src: &Value, key: &str) -> String {
    strip_control(&text(src, key))
}

pub(crate) fn truthy(src: &Value, key: &str) -> bool {
    crate::js::truthy(src.get(key))
}

/// `text.split(/\r\n|\r|\n/)`.
pub(crate) fn split_lines(text: &str) -> Vec<String> {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(str::to_string)
        .collect()
}

// ---- Output shapes -------------------------------------------------------

/// An assistant that reported work in the last 7 days. Public contract: add fields only.
pub fn to_reporter_output(r: &Value) -> Value {
    let mut out = Map::new();
    copy(&mut out, r, "source_client");
    copy(&mut out, r, "occurred_at");
    Value::Object(out)
}

/// A thread on your own card. Public contract: add fields only.
fn to_thread_output(t: &Value) -> Value {
    let mut out = Map::new();
    for key in ["id", "title", "status", "summary", "last_activity_at"] {
        copy(&mut out, t, key);
    }
    or(&mut out, t, "links", json!([]));
    or(&mut out, t, "pinned", json!(false));
    or(&mut out, t, "hidden_from_team", json!(false));
    or(&mut out, t, "sources", json!([]));
    Value::Object(out)
}

/// `nocal working-on get --json` output. Public contract: add fields only.
pub fn to_working_on_output(card: &Value) -> Value {
    let mut out = Map::new();
    copy(&mut out, card, "narrative");
    or(&mut out, card, "team_visible", json!(false));
    or(&mut out, card, "updated_at", Value::Null);
    copy(&mut out, card, "updated_by");
    out.insert(
        "threads".into(),
        map_list(card, "threads", to_thread_output),
    );
    out.insert(
        "reporters".into(),
        map_list(card, "reporters", to_reporter_output),
    );
    Value::Object(out)
}

/// "  [active] Title: summary  <id>" for a terminal.
pub fn thread_line(t: &Value) -> String {
    let summary = if truthy(t, "summary") {
        format!(": {}", clean(t, "summary"))
    } else {
        String::new()
    };
    format!(
        "  [{}] {}{summary}  {}",
        clean(t, "status"),
        clean(t, "title"),
        clean(t, "id")
    )
}

fn card_text(card: &Value) -> String {
    let threads = card["threads"].as_array().cloned().unwrap_or_default();
    if !truthy(card, "narrative") && threads.is_empty() {
        return "Your Working on card is empty.".into();
    }
    let mut lines: Vec<String> = Vec::new();
    if truthy(card, "narrative") {
        lines.push(sanitize_body(&text(card, "narrative")));
        lines.push(String::new());
    }
    if threads.is_empty() {
        lines.push("No threads.".into());
    } else {
        lines.push("Threads:".into());
        lines.extend(threads.iter().map(thread_line));
    }
    let shared = if truthy(card, "team_visible") {
        "yes"
    } else {
        "no"
    };
    lines.push(format!("Shared with your team: {shared}"));
    if truthy(card, "updated_at") {
        let by = if truthy(card, "updated_by") {
            format!(" by {}", clean(card, "updated_by"))
        } else {
            String::new()
        };
        lines.push(format!("Updated {}{by}", clean(card, "updated_at")));
    }
    lines.join("\n")
}

// ---- Update checks -------------------------------------------------------

/// The statuses an update may set. Removing a thread is the person's choice
/// in the nocal app, so the CLI does not offer "dropped".
const UPDATE_STATUSES: [&str; 3] = ["active", "waiting", "done"];

/// The API's limits for a thread link. The API drops a bad link without
/// saying so, so the CLI refuses it first.
const LINKS_MAX: usize = 5;
const LINK_MAX_CHARS: usize = 2048;

/// Refuse a `--link` the API would drop: not HTTPS, user info, not ASCII,
/// spaces, or too long.
pub fn check_link(value: &str) -> Result<()> {
    let bad = |why: &str| -> CliError {
        usage_error(format!(
            "--link {} {why}. Send an https:// URL with a punycode host and a percent-encoded path.",
            crate::js::stringify(&Value::String(strip_control(value)))
        ))
    };
    if value.is_empty() {
        return Err(bad("is empty"));
    }
    if crate::js::utf16_len(value) > LINK_MAX_CHARS {
        return Err(bad(&format!("is longer than {LINK_MAX_CHARS} characters")));
    }
    if !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(bad(
            "has spaces, control characters or characters that are not ASCII",
        ));
    }
    // URL() repairs "https:host", "https:/host" and backslashes; the API does not.
    let starts = value.len() > 8
        && value[..8].eq_ignore_ascii_case("https://")
        && !matches!(value.as_bytes()[8], b'/' | b'\\');
    if !starts {
        return Err(bad("does not start with https:// and a host"));
    }
    let Ok(url) = url::Url::parse(value) else {
        return Err(bad("is not a URL"));
    };
    if url.scheme() != "https" {
        return Err(bad("is not an HTTPS link"));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(bad("has no host"));
    }
    let authority = value.split(['/', '?', '#']).nth(2).unwrap_or("");
    if !url.username().is_empty() || url.password().is_some() || authority.contains('@') {
        return Err(bad("has a user name or password"));
    }
    Ok(())
}

// ---- Commands ------------------------------------------------------------

const GET_AFTER: &str = r#"
Output: {"narrative","team_visible","updated_at","updated_by",
"threads":[thread...],"reporters":[...]}. When team_visible is false, your
teammates cannot see the card. Share it in the nocal app.
Threads are active and waiting work, then work done in the last 7 days."#;

const UPDATE_AFTER: &str = r#"
Which thread it updates:
  1. --thread with one of your thread ids: that thread. A title then renames
     it, unless you renamed it yourself in the nocal app.
  2. Else your thread with the same title that is not done (case and spaces
     do not matter), even one you removed from the card.
  3. Else a new thread. With --thread and no title, an unknown id is an error
     (thread_not_found).

An update that succeeds may still change less than you sent. Fields you
edited yourself in the nocal app win, and a thread you removed stays removed.
To confirm a change such as --status done, check `nocal working-on get`.

nocal shows the update as coming from "nocal CLI".

The CLI never changes your card's summary text or who can see it. Set those in
the nocal app.

Output: {"updated","created","thread_ids","thread_id"}.

Examples:
  nocal working-on update "Ship the CLI team command" --summary "Tests pass, PR in review"
  nocal working-on update --thread <id> --status done"#;

/// `nocal working-on` and its subcommands.
pub fn command() -> Cmd {
    let get = Cmd::new("get", "Show your own Working on card")
        .after(GET_AFTER)
        .action(Action::Run(run_get));
    let update = Cmd::new(
        "update",
        "Report work on one thread of your Working on card",
    )
    .arg(Arg::new(
        "[title]",
        "The thread title, one line (at most 120 characters). Needed unless you pass --thread",
    ))
    .option(Opt::new(
        "--summary <text>",
        "One line on where the work stands (at most 280 characters)",
    ))
    .option(Opt::new(
        "--status <status>",
        &format!("The thread status: {}", UPDATE_STATUSES.join(", ")),
    ))
    .option(Opt::new(
        "--thread <id>",
        "Update this thread: an id from `nocal working-on get` or an earlier update's thread_id",
    ))
    .option(
        Opt::new(
            "--link <url>",
            &format!(
                "An https:// link for the thread, ASCII only. Repeat for more, at most {LINKS_MAX}"
            ),
        )
        .collect(),
    )
    .after(UPDATE_AFTER)
    .action(Action::Run(run_update));
    let mut group = Cmd::new(
        "working-on",
        "Read your Working on card and report what you are working on",
    );
    group.commands = vec![get, update];
    group
}

fn run_get(ctx: &Ctx, _: &[Vec<String>], _: &OptMap) -> Result<()> {
    let card = request(&ctx.api()?, "GET", "/agent/working-on/", &[], vec![], None)?;
    let result = to_working_on_output(&card);
    ctx.output().result(&result, card_text);
    Ok(())
}

fn run_update(ctx: &Ctx, args: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let title = args.first().and_then(|v| v.first()).map(String::as_str);
    let thread = opts.str("thread");
    let status = opts.str("status");
    let summary = opts.str("summary");
    if title.is_some_and(|t| crate::js::trim(t).is_empty()) {
        return Err(usage_error("The title must not be empty."));
    }
    if title.is_none() && thread.is_none() {
        return Err(usage_error(
            "Pass a title, or --thread with an id from `nocal working-on get`.",
        ));
    }
    if thread.is_some_and(|t| crate::js::trim(t).is_empty()) {
        return Err(usage_error("--thread needs a thread id."));
    }
    let links = opts.list("link");
    if links.len() > LINKS_MAX {
        return Err(usage_error(format!(
            "Pass at most {LINKS_MAX} --link values."
        )));
    }
    for link in &links {
        check_link(link)?;
    }
    if let Some(s) = status
        && !UPDATE_STATUSES.contains(&s)
    {
        return Err(usage_error(format!(
            "--status must be one of {}.",
            UPDATE_STATUSES.join(", ")
        )));
    }
    let mut entry = Map::new();
    if let Some(t) = thread {
        entry.insert("thread_id".into(), json!(t));
    }
    if let Some(t) = title {
        entry.insert("title".into(), json!(t));
    }
    if let Some(s) = status {
        entry.insert("status".into(), json!(s));
    }
    if let Some(s) = summary {
        entry.insert("summary".into(), json!(s));
    }
    if !links.is_empty() {
        entry.insert("links".into(), json!(links));
    }
    // The API names the source from the OAuth app ("nocal CLI"). The body
    // has no source field, and never carries the narrative or team_visible.
    let body = request(
        &ctx.api()?,
        "POST",
        "/agent/working-on/updates/",
        &[],
        vec![],
        Some(json!({"threads": [Value::Object(entry)]})),
    )?;
    let thread_ids = match body.get("thread_ids") {
        None | Some(Value::Null) => json!([]),
        Some(v) => v.clone(),
    };
    let first = thread_ids
        .get(0)
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(Value::Null);
    let mut result = Map::new();
    or(&mut result, &body, "updated", json!(0));
    or(&mut result, &body, "created", json!(0));
    result.insert("thread_ids".into(), thread_ids);
    result.insert("thread_id".into(), first);
    let result = Value::Object(result);
    ctx.output().result(&result, |r| {
        let id = match &r["thread_id"] {
            Value::Null => String::new(),
            v => format!(" {}", strip_control(&crate::js::to_js_string(v))),
        };
        if truthy(r, "created") {
            format!("Created thread{id}.")
        } else {
            format!("Updated thread{id}.")
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why(link: &str) -> String {
        check_link(link).unwrap_err().message
    }

    #[test]
    fn links() {
        assert!(check_link("https://github.com/nocalapp/nocal-cli/pull/1").is_ok());
        assert!(check_link("HTTPS://example.com").is_ok());
        assert!(why("").contains(" is empty."));
        assert!(why("http://example.com").contains("does not start with https://"));
        assert!(why("https:/example.com").contains("does not start with https://"));
        assert!(why("https:///example.com").contains("does not start with https://"));
        assert!(why("https://\\example.com").contains("does not start with https://"));
        assert!(why("https://exa mple.com").contains("not ASCII"));
        assert!(why("https://bücher.de").contains("not ASCII"));
        assert!(why("https://user:pw@example.com").contains("user name or password"));
        assert!(why("https://@example.com").contains("user name or password"));
        assert!(why(&format!("https://x.com/{}", "a".repeat(2040))).contains("longer than 2048"));
        assert_eq!(
            why("ftp://x"),
            "--link \"ftp://x\" does not start with https:// and a host. Send an https:// URL with a punycode host and a percent-encoded path."
        );
    }

    #[test]
    fn thread_lines() {
        let t = json!({"id": "t1", "title": "A\u{1b}", "status": "active", "summary": ""});
        assert_eq!(thread_line(&t), "  [active] A  t1");
        let t = json!({"id": "t1", "title": "A", "status": "done", "summary": "s\nx"});
        assert_eq!(thread_line(&t), "  [done] A: s x  t1");
    }

    #[test]
    fn lines() {
        assert_eq!(split_lines("a\r\nb\rc\nd"), vec!["a", "b", "c", "d"]);
    }
}
