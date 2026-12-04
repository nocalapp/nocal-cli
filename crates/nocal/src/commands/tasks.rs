//! `nocal tasks list`, `add`, `done` and `undo` (port of
//! `src/commands/tasks.ts`). `add` is not idempotent: never retry it.

use crate::args::{Action, Arg, Cmd, Opt, OptMap, OptMapExt};
use crate::commands::notes::{NOTE_REF_HELP, resolve_note_ref};
use crate::context::Ctx;
use crate::errors::{
    CliError, Result, first_api_error, strip_control, to_conflict_error, usage_error, with_message,
};
use crate::paging::{list_text, parse_limit};
use crate::request::request;
use serde_json::{Map, Value, json};

/// The most tasks the API lists in one call.
pub const TASKS_MAX_LIMIT: u64 = 50;
/// The longest task text the API takes, in characters, after whitespace is collapsed.
pub const TASK_TEXT_MAX: usize = 2000;

/// A task in `tasks list` and `tasks add` output. Public contract: add fields only.
pub fn to_task_output(task: &Value) -> Value {
    let mut out = Map::new();
    for (key, nullable) in [
        ("uuid", false),
        ("lineage_id", false),
        ("text", true),
        ("is_completed", true),
        ("reset_period", true),
        ("modified_at", false),
        ("created_at", false),
        ("note_id", true),
        ("note_title", true),
        ("cascade_to", true),
    ] {
        match task.get(key) {
            Some(Value::Null) | None if nullable => {
                out.insert(key.into(), Value::Null);
            }
            Some(v) => {
                out.insert(key.into(), v.clone());
            }
            // A missing required field is left out, as JSON.stringify drops undefined.
            None => {}
        }
    }
    Value::Object(out)
}

/// The API's routes take only letters and digits for a task id, up to 32.
fn is_task_uuid(text: &str) -> bool {
    (1..=32).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// A folder id: letters and digits, up to 64.
fn is_folder_id(text: &str) -> bool {
    (1..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The task text as the API stores it: every run of whitespace (newlines
/// too) becomes one space.
pub fn clean_task_text(text: &str) -> String {
    text.split(crate::js::is_space)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `stripControl(value ?? "")`, for text that may be null.
fn text_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(v) => strip_control(&crate::js::to_js_string(v)),
    }
}

fn task_line(task: &Value) -> String {
    let box_ = if crate::js::truthy(task.get("is_completed")) {
        "[x]"
    } else {
        "[ ]"
    };
    let text = text_or_empty(task.get("text"));
    let text = if text.is_empty() {
        "(no text)".to_string()
    } else {
        text
    };
    let note = if crate::js::truthy(task.get("note_title")) {
        format!("  ({})", text_or_empty(task.get("note_title")))
    } else {
        String::new()
    };
    format!(
        "{box_} {text}{note}  {}",
        strip_control(&crate::js::template(task.get("uuid")))
    )
}

fn list_tasks_text(list: &Value) -> String {
    let text = list_text(list, "No open tasks.", task_line);
    if list["truncated"] != Value::Bool(true) {
        return text;
    }
    let n = list["items"].as_array().map_or(0, Vec::len);
    format!("{text}\nShowing the first {n} open tasks. There may be more.")
}

/// `message.replace(/\.?$/, ".")`: end the message with one full stop.
fn with_stop(message: &str) -> String {
    format!("{}.", message.strip_suffix('.').unwrap_or(message))
}

fn api_code(err: &CliError) -> Option<String> {
    first_api_error(err.details.as_deref())
        .and_then(|i| i.code)
        .and_then(|c| c.as_str().map(str::to_string))
}

// The advice for an add that may or may not have stored the task.
const MAY_HAVE_ADDED: &str =
    "The task may have been added. Run `nocal tasks list` before you add it again.";

/// The error for a failed `tasks add`. Says when nothing was stored (a 409
/// conflict, or a 503 ydoc_sync_failed) and when the task may have been
/// added (a network error or any other 5xx).
fn add_error(err: CliError) -> CliError {
    if let Some(conflict) = to_conflict_error(&err, |_| {
        "The note kept changing while the task was added. Nothing was stored. \
Run `nocal tasks list` to check, then add the task again."
            .into()
    }) {
        return conflict;
    }
    if err.status == Some(503) && api_code(&err).as_deref() == Some("ydoc_sync_failed") {
        return with_message(
            &err,
            "HTTP 503: nocal could not reach its note service, so the task was not added. Nothing was stored. Try again later.",
        );
    }
    if err.code == "network_error" || err.status.is_some_and(|s| s >= 500) {
        let message = format!("{} {MAY_HAVE_ADDED}", with_stop(&err.message));
        return with_message(&err, message);
    }
    err
}

/// The error for a failed `tasks done` or `tasks undo`. Each error mapped
/// here means nothing was stored.
fn toggle_error(err: CliError, uuid: &str) -> CliError {
    if let Some(conflict) = to_conflict_error(&err, |_| {
        "The note changed while the task was updated. Nothing was stored. Run the command again."
            .into()
    }) {
        return conflict;
    }
    let code = api_code(&err);
    let task = strip_control(uuid);
    let message = match (err.status, code.as_deref()) {
        (Some(409), Some("task_not_in_note")) => format!(
            "HTTP 409: task {task} is no longer in its note. Nothing was stored. Run `nocal tasks list` to get the current tasks."
        ),
        (Some(503), Some("ydoc_sync_failed")) => {
            "HTTP 503: nocal could not update the note. Nothing was stored. Try again later.".into()
        }
        (Some(400), Some("ydoc_sync_failed" | "note_too_large")) => {
            "HTTP 400: nocal cannot update this note (it cannot be converted or is too large). Nothing was stored. \
Running it again will not help."
                .into()
        }
        (Some(404), Some("task_not_found")) => format!(
            "HTTP 404: task {task} was removed from its note. Nothing was stored. Run `nocal tasks list` to get the current tasks."
        ),
        (Some(404), Some("note_not_found")) => {
            format!("HTTP 404: the note of task {task} was deleted. Nothing was stored.")
        }
        _ => return err,
    };
    with_message(&err, message)
}

/// The error when the note `--note` names cannot be found.
fn note_ref_error(err: CliError, note: &str) -> CliError {
    let dwe = ["d:", "w:", "e:"].iter().any(|p| note.starts_with(p));
    if err.status != Some(404) || !dwe {
        return err;
    }
    let message = format!(
        "{} The note {} does not exist. A d:, w: or e: note must already exist. \
Leave out --note to use this week's weekly note, which is created if needed.",
        with_stop(&err.message),
        strip_control(note)
    );
    with_message(&err, message)
}

fn list_help() -> String {
    format!(
        "
Output: {{\"items\":[task...],\"next\":null,\"truncated\":true|false}}.
Only open (not completed) tasks are listed. The API lists at most
{TASKS_MAX_LIMIT} tasks and has no next page, so next is always null.
truncated is true when the API sent as many tasks as --limit asked for:
there may be more."
    )
}

fn add_help() -> String {
    let mut chars = NOTE_REF_HELP.chars();
    let first = chars
        .next()
        .map(|c| c.to_lowercase().to_string())
        .unwrap_or_default();
    let note_ref = format!("{first}{}", chars.as_str());
    format!(
        "
The task goes at the end of the note. Line breaks and runs of spaces become
one space. The text can be up to {TASK_TEXT_MAX} characters after that. Put
-- before text that starts with \"-\".

Open editors get the new note content pushed to them, so text typed in that
note in the last few seconds can be lost.

Not idempotent: each call adds a task. Run `nocal tasks list` first so you
do not add a task that is already there. The CLI never retries. After a
timeout, list the tasks before you add it again.

If the note keeps changing while the task is added, the command exits 6
with error code \"conflict\". Nothing was stored; list the tasks and add it
again.

--note takes {note_ref}

A d:, w: or e: note must already exist. Only the default weekly note is
created when it is missing.

When this week's note does not exist, the command creates a blank one. To
start from last week's note instead, run `nocal week start --copy-previous`
first.

Output: the new task, the same shape as an item of `nocal tasks list`."
    )
}

const TOGGLE_HELP: &str = "
Open editors get the new note content pushed to them, so text typed in that
note in the last few seconds can be lost.

The task changes in its note. If it already has the new state, the note
does not change and open editors get no push. A retry is safe.

For these errors, nothing was stored:
- The note changed during the call: exits 6 with error code \"conflict\".
  Run the command again.
- The task is no longer in its note (409 task_not_in_note): exits 4. Run
  `nocal tasks list` again.
- nocal could not update the note (503 ydoc_sync_failed): exits 4. Try
  again later.
- nocal cannot update this note (400 ydoc_sync_failed or note_too_large):
  exits 4. Running it again will not help.
- An unknown task, or a task or note removed during the call (404): exits 4.

For other errors, the task may or may not have changed. The toggle sets a
value, so running it again is safe.

Output: {\"uuid\",\"is_completed\"}.";

const UUID_HELP: &str = "The task's uuid from `nocal tasks list`, `nocal tasks add` or `nocal tasks done` (list shows open tasks only)";

/// `nocal tasks`.
pub fn command() -> Cmd {
    let mut tasks = Cmd::new(
        "tasks",
        "List, add and check off tasks (tasks live inside notes)",
    );
    tasks.commands.push(
        Cmd::new("list", "List your open tasks, most recently changed first")
            .option(Opt::new(
                "--limit <n>",
                &format!(
                    "The most tasks to list, 1 to {TASKS_MAX_LIMIT} (default: {TASKS_MAX_LIMIT})"
                ),
            ))
            .option(Opt::new(
                "--folder <id>",
                "Only tasks in notes in this folder (space) and its subfolders",
            ))
            .after(&list_help())
            .action(Action::Run(list)),
    );
    tasks.commands.push(
        Cmd::new(
            "add",
            "Add an open task to a note (default: this week's weekly note)",
        )
        .arg(Arg::new(
            "<text...>",
            "The task text. The words are joined with spaces",
        ))
        .option(Opt::new(
            "--note <id>",
            "Add the task to this note, which must already exist (default: your weekly note for this week, created if needed)",
        ))
        .after(&add_help())
        .action(Action::Run(add)),
    );
    tasks.commands.push(
        Cmd::new("done", "Check off a task")
            .arg(Arg::new("<uuid>", UUID_HELP))
            .after(TOGGLE_HELP)
            .action(Action::Run(done)),
    );
    tasks.commands.push(
        Cmd::new("undo", "Mark a checked-off task as not done")
            .arg(Arg::new("<uuid>", UUID_HELP))
            .after(TOGGLE_HELP)
            .action(Action::Run(undo)),
    );
    tasks
}

fn list(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let limit = match opts.str("limit") {
        None => TASKS_MAX_LIMIT,
        Some(l) => parse_limit(l, TASKS_MAX_LIMIT)?,
    };
    let folder = opts.str("folder");
    if let Some(f) = folder
        && !is_folder_id(f)
    {
        return Err(usage_error(format!(
            "\"{}\" is not a folder id. A folder id has only letters and digits.",
            strip_control(f)
        )));
    }
    let api = ctx.api()?;
    let query = vec![("limit".to_string(), limit.to_string())];
    let body = match folder {
        Some(f) => request(
            &api,
            "GET",
            "/folders/{folder_id}/tasks/",
            &[("folder_id", f)],
            query,
            None,
        )?,
        None => request(&api, "GET", "/tasks/", &[], query, None)?,
    };
    let items: Vec<Value> = body
        .as_array()
        .map(|a| a.iter().map(to_task_output).collect())
        .unwrap_or_default();
    let truncated = items.len() as u64 >= limit;
    let result = json!({"items": items, "next": null, "truncated": truncated});
    ctx.output().result(&result, list_tasks_text);
    Ok(())
}

fn add(ctx: &Ctx, args: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let text = clean_task_text(&args[0].join(" "));
    if text.is_empty() {
        return Err(usage_error(
            "The task text is blank. Pass some text to add.",
        ));
    }
    let length = text.chars().count();
    if length > TASK_TEXT_MAX {
        return Err(usage_error(format!(
            "The task text is {length} characters. The most is {TASK_TEXT_MAX}."
        )));
    }
    let api = ctx.api()?;
    let mut body = Map::new();
    body.insert("text".into(), Value::String(text));
    if let Some(note) = opts.str("note") {
        let id = resolve_note_ref(&api, note, false)
            .map_err(|e| note_ref_error(e, note))?
            .id;
        // The id as the API sent it: left out when missing, as TS does.
        if let Some(id) = id {
            body.insert("note_id".into(), id);
        }
    }
    let task = request(
        &api,
        "POST",
        "/tasks/",
        &[],
        Vec::new(),
        Some(Value::Object(body)),
    )
    .map_err(add_error)?;
    let result = to_task_output(&task);
    ctx.output().result(&result, |r| {
        let wher = if crate::js::truthy(r.get("note_title")) {
            format!(" to {}", text_or_empty(r.get("note_title")))
        } else {
            String::new()
        };
        format!(
            "Added task {}{wher}: {}",
            strip_control(&crate::js::template(r.get("uuid"))),
            text_or_empty(r.get("text"))
        )
    });
    Ok(())
}

fn toggle(ctx: &Ctx, uuid: &str, is_completed: bool) -> Result<()> {
    if !is_task_uuid(uuid) {
        return Err(usage_error(format!(
            "\"{}\" is not a task id. Use a uuid from `nocal tasks list`.",
            strip_control(uuid)
        )));
    }
    let body = json!({
        "is_completed": is_completed,
        "modified_at": crate::dates::iso_string(crate::dates::now_ms()),
    });
    let api = ctx.api().map_err(|e| toggle_error(e, uuid))?;
    request(
        &api,
        "PATCH",
        "/tasks/{task_uuid}/",
        &[("task_uuid", uuid)],
        Vec::new(),
        Some(body),
    )
    .map_err(|e| toggle_error(e, uuid))?;
    let result = json!({"uuid": uuid, "is_completed": is_completed});
    ctx.output().result(&result, |_| {
        if is_completed {
            format!("Checked off task {}.", strip_control(uuid))
        } else {
            format!("Marked task {} as not done.", strip_control(uuid))
        }
    });
    Ok(())
}

fn done(ctx: &Ctx, args: &[Vec<String>], _: &OptMap) -> Result<()> {
    toggle(ctx, crate::args::arg(args, 0), true)
}

fn undo(ctx: &Ctx, args: &[Vec<String>], _: &OptMap) -> Result<()> {
    toggle(ctx, crate::args::arg(args, 0), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_text() {
        assert_eq!(clean_task_text("  a\n\tb  c "), "a b c");
        assert_eq!(clean_task_text("a\u{a0}b\u{feff}c\u{2028}d"), "a b c d");
        // JavaScript's \s does not take U+0085.
        assert_eq!(clean_task_text("a\u{85}b"), "a\u{85}b");
        assert_eq!(clean_task_text(" \n "), "");
    }

    #[test]
    fn ids() {
        assert!(is_task_uuid("abc123"));
        assert!(is_task_uuid(&"a".repeat(32)));
        assert!(!is_task_uuid(&"a".repeat(33)));
        assert!(!is_task_uuid("a-b"));
        assert!(!is_task_uuid(""));
        assert!(is_folder_id(&"F".repeat(64)));
        assert!(!is_folder_id(&"F".repeat(65)));
        assert!(!is_folder_id("../x"));
    }

    #[test]
    fn stops() {
        assert_eq!(with_stop("HTTP 500: boom"), "HTTP 500: boom.");
        assert_eq!(with_stop("HTTP 500: boom."), "HTTP 500: boom.");
        assert_eq!(with_stop(""), ".");
    }

    #[test]
    fn lines() {
        let task = json!({"uuid": "u1", "text": "Call\u{1b}", "is_completed": false, "note_title": "Week"});
        assert_eq!(task_line(&task), "[ ] Call  (Week)  u1");
        let task = json!({"uuid": "u2", "text": null, "is_completed": true, "note_title": ""});
        assert_eq!(task_line(&task), "[x] (no text)  u2");
    }
}
