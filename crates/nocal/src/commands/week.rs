//! `nocal week start`: create the week's note, blank or copied from the
//! last weekly note (port of `src/commands/week.ts`). Never overwrites
//! text (`weekly_note_exists`).

use crate::args::{Action, Cmd, Opt, OptMap, OptMapExt};
use crate::commands::notes::to_note_summary;
use crate::context::Ctx;
use crate::dates::parse_day;
use crate::errors::{
    CliError, EXIT_CONFLICT, Result, first_api_error, strip_control, with_message,
};
use crate::request::request;
use serde_json::{Map, Value};

/// `nocal week start --json` output: the note summary plus how it was
/// started. Public contract: add fields only.
pub fn to_week_start_output(note: &Value) -> Value {
    let mut out = match to_note_summary(note) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    for key in ["week_start", "template"] {
        if let Some(v) = note.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    out.insert(
        "copied_from".into(),
        note.get("copied_from").cloned().unwrap_or(Value::Null),
    );
    if let Some(v) = note.get("created") {
        out.insert("created".into(), v.clone());
    }
    Value::Object(out)
}

fn week_start_text(r: &Value) -> String {
    let id = strip_control(&crate::js::template(r.get("id")));
    let week = strip_control(&crate::js::template(r.get("week_start")));
    let verb = if crate::js::truthy(r.get("created")) {
        "Created weekly note"
    } else {
        "Used the empty weekly note"
    };
    let copied = if crate::js::truthy(r.get("copied_from")) {
        format!(
            ", copied from note {}",
            strip_control(&crate::js::to_js_string(&r["copied_from"]))
        )
    } else {
        String::new()
    };
    let title = r
        .get("title")
        .map(|t| strip_control(&crate::js::to_js_string(t)))
        .unwrap_or_default();
    let title = if title.is_empty() {
        "(untitled)".to_string()
    } else {
        title
    };
    format!("{verb} {id} for the week of {week}{copied}: {title}")
}

/// The error for a failed `week start`. A 409 weekly_note_exists becomes a
/// `weekly_note_exists` error (exit 6) with the note's id as `note_id`.
fn start_error(err: CliError) -> CliError {
    let item = first_api_error(err.details.as_deref());
    let code = item
        .as_ref()
        .and_then(|i| i.code.as_ref())
        .and_then(Value::as_str)
        .map(str::to_string);
    let message = match (err.status, code.as_deref()) {
        (Some(409), Some("weekly_note_exists")) => {
            let note_id = item
                .as_ref()
                .and_then(|i| i.details.as_ref())
                .and_then(|d| d.get("note_id"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let read = match note_id.as_deref().map(strip_control) {
                Some(id) if !id.is_empty() => {
                    format!(" Its id is {id}. Run `nocal notes get {id}` to read it.")
                }
                _ => String::new(),
            };
            return CliError::new(
                format!(
                    "HTTP 409: the weekly note for this week already has text. It was not changed.{read}"
                ),
                "weekly_note_exists",
                EXIT_CONFLICT,
            )
            .with_status(409)
            .with_details(err.details.as_deref().cloned())
            .with_field("note_id", note_id.map(Value::String).unwrap_or(Value::Null));
        }
        (Some(404), Some("no_previous_week")) => {
            "HTTP 404: there is no earlier weekly note with text to copy. Nothing was stored. \
Run `nocal week start` without --copy-previous for a blank note."
        }
        (Some(404), Some("note_not_found")) => {
            "HTTP 404: the week's empty note was deleted during the call. Nothing was stored. Run the command again."
        }
        (Some(400), Some("ydoc_sync_failed" | "note_too_large")) => {
            "HTTP 400: nocal cannot copy the previous weekly note (it cannot be converted, or the copy is too large). \
Nothing was stored. Running it again will not help."
        }
        (Some(503), Some("ydoc_sync_failed")) => {
            "HTTP 503: nocal could not reach its note service. Nothing was stored. Try again later."
        }
        (Some(405), _) => {
            "HTTP 405: this nocal API does not support `nocal week start` yet. \
It needs nocal API 4.0.0 or later."
        }
        _ => return err,
    };
    with_message(&err, message)
}

const START_HELP: &str = "
This does what the nocal app offers on an empty weekly note: start blank or
copy last week. The CLI has no \"generate\" option: it never runs a model.

The week follows your week start setting. Without --week, it is the week of
today in your nocal time zone.

--copy-previous copies your nearest earlier weekly note that has text. Every
copied task, done or not, gets a new id and keeps its link to the task it
came from (the same lineage_id).

If the week's note exists but is empty (for example, `nocal tasks add`
made it), the command uses it: created is false. A blank start leaves it as
it is; --copy-previous fills it.

The command never overwrites text. If the week's note already has text, it
exits 6 with error code \"weekly_note_exists\" and the note's id as note_id.
Read it with `nocal notes get <note_id>`. So a retry after a timeout is
safe.

For these errors, nothing was stored:
- No earlier weekly note with text to copy (404 no_previous_week): exits 4.
  Run it without --copy-previous for a blank note.
- The week's empty note was deleted during the call (404 note_not_found):
  exits 4. Run it again.
- nocal cannot copy the previous note (400 ydoc_sync_failed or
  note_too_large): exits 4. Running it again will not help.
- nocal could not reach its note service (503 ydoc_sync_failed): exits 4.
  Try again later.

A nocal API without this endpoint answers 405: exits 4. It needs a newer
nocal API.

Output: the note, the same shape as `nocal notes create` output, plus
week_start, template, copied_from and created.";

/// `nocal week`.
pub fn command() -> Cmd {
    let mut week = Cmd::new("week", "Start your weekly note");
    week.commands.push(
        Cmd::new(
            "start",
            "Create your weekly note for this week, blank or copied from your last weekly note",
        )
        .option(Opt::new(
            "--copy-previous",
            "Copy your most recent earlier weekly note that has text (default: a blank note)",
        ))
        .option(Opt::new(
            "--week <date>",
            "Start the note for the week that has this day, as YYYY-MM-DD (default: today)",
        ))
        .after(START_HELP)
        .action(Action::Run(start)),
    );
    week
}

fn start(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let date = opts
        .str("week")
        .map(|w| parse_day(w, "--week"))
        .transpose()?;
    let mut body = Map::new();
    let template = if opts.flag("copyPrevious") {
        "copy_previous"
    } else {
        "blank"
    };
    body.insert("template".into(), Value::String(template.into()));
    if let Some(d) = date {
        body.insert("date".into(), Value::String(d.into()));
    }
    let note = ctx
        .api()
        .and_then(|api| {
            request(
                &api,
                "POST",
                "/notes/weekly/",
                &[],
                Vec::new(),
                Some(Value::Object(body)),
            )
        })
        .map_err(start_error)?;
    let result = to_week_start_output(&note);
    ctx.output().result(&result, week_start_text);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::http_status_error;
    use serde_json::json;

    #[test]
    fn weekly_note_exists() {
        let details = json!({"type": "client_error", "errors": [{"code": "weekly_note_exists", "detail": "x", "details": {"note_id": "n1"}}]});
        let err = start_error(http_status_error(409, "HTTP 409: x", Some(details)));
        assert_eq!(err.code, "weekly_note_exists");
        assert_eq!(err.exit_code, EXIT_CONFLICT);
        assert_eq!(err.fields["note_id"], json!("n1"));
        assert!(
            err.message
                .ends_with("Run `nocal notes get n1` to read it.")
        );
    }

    #[test]
    fn text() {
        let r = json!({"id": "n1", "title": "", "week_start": "2026-11-30", "copied_from": "n0", "created": true});
        assert_eq!(
            week_start_text(&r),
            "Created weekly note n1 for the week of 2026-11-30, copied from note n0: (untitled)"
        );
    }
}
