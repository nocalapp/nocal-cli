//! `nocal notes list`, `get`, `create`, `edit` (Markdown, `--create` for
//! `d:`, `w:` and `e:` ids), `pin`, `unpin`, `trash restore` and `trash
//! empty`, and the `d:`, `w:` and `e:` note ids (port of
//! `src/commands/notes.ts`). The other note commands are generated.

use crate::args::{Action, Arg, Cmd, Opt, OptMap, OptMapExt};
use crate::commands::folders::{notes_in_tree, read_folder_tree};
use crate::confirm::confirm_action;
use crate::context::Ctx;
use crate::errors::{
    CliError, Result, api_error, plain_error, sanitize_body, strip_control, to_conflict_error,
    usage_error,
};
use crate::http::{ApiClient, ApiRequest, RequestBody};
use crate::input::read_text_input;
use crate::paging::{
    MAX_LIMIT, add_page_options, list_text, page_pairs, page_query, to_list_output,
};
use crate::request::request;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// A note in list, create and edit output. Public contract: add fields only.
///
/// `last_modified_date` is the API's string, unchanged. Pass it back to
/// `nocal notes edit --expected-last-modified` as is.
pub fn to_note_summary(note: &Value) -> Value {
    let mut out = Map::new();
    let mut copy = |key: &str, nullable: bool| match note.get(key) {
        Some(v) => {
            out.insert(key.into(), v.clone());
        }
        None if nullable => {
            out.insert(key.into(), Value::Null);
        }
        // A missing required field is left out, as JSON.stringify drops undefined.
        None => {}
    };
    copy("id", false);
    copy("title", false);
    copy("type", false);
    copy("folder_id", true);
    copy("creation_date", false);
    copy("last_modified_date", false);
    copy("associated_date", true);
    copy("associated_week", true);
    copy("associated_event", true);
    copy("is_pinned", false);
    Value::Object(out)
}

/// A note id is 32 hex characters (a UUID without dashes). This also keeps
/// the API's own routes (recent, trash, search, pins, export) out.
pub fn is_note_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `\d{4}-\d{2}-\d{2}`, shape only.
fn day_shape(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// What a `d:`, `w:` or `e:` id names: the API route and its parameter.
#[derive(Debug, PartialEq, Eq)]
pub enum NoteRef<'a> {
    Id(&'a str),
    Day(&'a str),
    Week(&'a str),
    Event(&'a str),
}

/// Read a note id argument. A usage error for anything else.
pub fn parse_note_ref(text: &str) -> Result<NoteRef<'_>> {
    if is_note_id(text) {
        return Ok(NoteRef::Id(text));
    }
    if let Some(day) = text.strip_prefix("d:")
        && day_shape(day)
    {
        return Ok(NoteRef::Day(day));
    }
    if let Some(day) = text.strip_prefix("w:")
        && day_shape(day)
    {
        return Ok(NoteRef::Week(day));
    }
    if let Some(event) = text.strip_prefix("e:")
        && !event.is_empty()
        && event
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Ok(NoteRef::Event(event));
    }
    Err(usage_error(format!(
        "\"{}\" is not a note id. Pass a 32-character note id, or d:YYYY-MM-DD, w:YYYY-MM-DD or e:<event-ref>.",
        strip_control(text)
    )))
}

/// The note id forms the CLI takes: help text for a note id argument or flag.
pub const NOTE_REF_HELP: &str = "A note id, or one of:
  d:YYYY-MM-DD   the daily note for that day
  w:YYYY-MM-DD   the weekly note for the week that starts that day
                 (a Monday, Sunday or Saturday, as your week starts)
  e:<event-ref>  the meeting note for an event: the note's associated_event
                 value. `nocal events list` cannot give you this ref yet.";

const CREATE_PLAIN_ID: &str =
    "--create works only with a d:, w: or e: note id. A plain note id must exist.";

/// A note id, resolved.
#[derive(Debug, Default)]
pub struct Resolved {
    /// The id as the API sent it: `None` when the note had no `id`. A plain
    /// id from the command line is always a string.
    pub id: Option<Value>,
    /// The note, when a `d:`, `w:` or `e:` lookup read it.
    pub note: Option<Value>,
    /// True when this call created the note (`create`).
    pub created: bool,
}

/// Find the note an id names. A plain id is returned as is. A daily, weekly
/// or event id is looked up without a redirect, so the result has the real
/// id and the note.
///
/// With `create`, a missing daily, weekly or event note is created (the
/// API's `create_if_not_found`), and `created` is true. A plain id with
/// `create` is a usage error.
pub fn resolve_note_ref(api: &ApiClient, text: &str, create: bool) -> Result<Resolved> {
    let (template, name, value) = match parse_note_ref(text)? {
        NoteRef::Id(id) => {
            if create {
                return Err(usage_error(CREATE_PLAIN_ID));
            }
            return Ok(Resolved {
                id: Some(Value::String(id.to_string())),
                ..Resolved::default()
            });
        }
        NoteRef::Day(d) => ("/notes/d:{date_str}/", "date_str", d),
        NoteRef::Week(w) => ("/notes/w:{week_str}/", "week_str", w),
        NoteRef::Event(e) => ("/notes/e:{encoded_event_id}/", "encoded_event_id", e),
    };
    let get = |create_if_not_found: bool| {
        let mut query = vec![("redirect".to_string(), "false".to_string())];
        if create_if_not_found {
            query.push(("create_if_not_found".into(), "true".into()));
        }
        let note = request(api, "GET", template, &[(name, value)], query, None)?;
        let id = note.get("id").cloned();
        Ok::<_, CliError>((id, note))
    };
    match get(false) {
        Ok((id, note)) => {
            return Ok(Resolved {
                id,
                note: Some(note),
                created: false,
            });
        }
        // Look first, so `created` is true only for a note this call made.
        Err(err) if create && err.status == Some(404) => {}
        Err(err) => return Err(err),
    }
    let (id, note) = get(true)?;
    Ok(Resolved {
        id,
        note: Some(note),
        created: true,
    })
}

impl Resolved {
    /// The id for a `/notes/{id}/` path, as the TS `fillPath` makes it: a
    /// missing or null id fails (exit 1), any other value is `String(id)`.
    pub fn path_id(&self) -> Result<String> {
        match &self.id {
            None | Some(Value::Null) => Err(plain_error(
                "Missing path parameter \"id\" for /notes/{id}/",
            )),
            Some(Value::Object(_)) => Ok("[object Object]".into()),
            Some(v) => Ok(crate::js::to_js_string(v)),
        }
    }

    /// `${id}` in a template string.
    pub fn id_text(&self) -> String {
        crate::js::template(self.id.as_ref())
    }
}

/// The Markdown body of a note read with `content_format=markdown`. An API
/// without Markdown support leaves the field out; that is an error.
fn markdown_of(note: &Value) -> Result<String> {
    match note.get("content_markdown") {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(api_error(
            "This nocal API does not support Markdown notes yet. Update the server or try again later.",
            None,
        )),
    }
}

fn note_line(note: &Value) -> String {
    let title = note
        .get("title")
        .map(|t| strip_control(&crate::js::to_js_string(t)))
        .unwrap_or_default();
    format!(
        "{}  {}  {}",
        strip_control(&crate::js::template(note.get("id"))),
        strip_control(&crate::js::template(note.get("last_modified_date"))),
        if title.is_empty() {
            "(untitled)"
        } else {
            &title
        }
    )
}

const LIST_HELP: &str = "
Output: {\"items\":[note...],\"next\":<cursor or null>}. Pass next back with --cursor.
--query searches with the API's search, and does not combine with --folder,
--unfiled or --include-trash.";

const GET_HELP: &str = "
On a terminal this prints the Markdown body. With --json (or when piped) it
prints the note with content_markdown and last_modified_date. Pass that
last_modified_date to `nocal notes edit --expected-last-modified` unchanged.";

const EDIT_HELP: &str = "
The new body replaces the whole note. To write a body, pass the
last_modified_date you read with `nocal notes get <id> --json` as
--expected-last-modified. The API refuses the write if the note changed since
then, so you never overwrite a change you have not seen.

--force skips that check: the CLI reads the note just before the write and
uses its current last_modified_date. This can overwrite changes made since you
read the note. Use it only when you do not care about those changes.

If the note changed, the command exits 6 with error code \"conflict\" and
current_last_modified in the error. It never retries. Read the note again,
merge, and edit again.

--create (d:, w: and e: ids only) creates a missing daily, weekly or meeting
note, then writes to it. A new note needs no --expected-last-modified. If the
note already exists, --file still needs --expected-last-modified or --force.
It never replaces a note with a new id. A meeting note can be created only
for an event on your primary calendar.

  nocal notes edit d:2026-12-02 --create --file today.md";

const PIN_HELP: &str = "
A note that is already pinned keeps its place. The API keeps up to 10 pins.

Output: {\"items\":[note],\"next\":null}: every pinned note, in pin order.

The CLI reads your pins, adds these notes and sends the whole list back. A
pin someone makes in that moment can be lost.

API: GET /folders/?include_notes=true, then PUT /notes/pins/
Needs scope: folders:read notes:write";

const UNPIN_HELP: &str = "
A note that is not pinned is skipped.

Output: {\"items\":[note],\"next\":null}: the notes still pinned, in pin order.

The CLI reads your pins, removes these notes and sends the whole list back.
A pin someone makes in that moment can be lost.

API: GET /folders/?include_notes=true, then PUT /notes/pins/
Needs scope: folders:read notes:write";

const RESTORE_HELP: &str = "
An id that is not in the trash is left as it was.

Output: {\"ok\":true,\"note_ids\":[...]}: the ids you passed.

API: POST /notes/trash/ with operation=restore (notes_trash_create)
Needs scope: notes:write";

const EMPTY_HELP: &str = "
This cannot be undone. Asks first on a terminal. In a script, pass --yes, or
it exits 2 (confirmation_required) and sends nothing.

Output: {\"ok\":true}

API: POST /notes/trash/ with operation=delete_all (notes_trash_create)
Needs scope: notes:write";

/// `nocal notes`: the curated commands. The generated note commands join it.
pub fn command() -> Cmd {
    let mut notes = Cmd::new("notes", "List, read, create and edit notes (Markdown)");
    let list = Cmd::new("list", "List your notes")
        .option(Opt::new("--folder <id>", "Only notes in this folder"))
        .option(Opt::new("--unfiled", "Only notes that are in no folder"))
        .option(Opt::new(
            "--query <text>",
            "Search notes for this text (title and body)",
        ))
        .option(Opt::new("--include-trash", "Also list notes in the trash"));
    notes.commands.push(
        add_page_options(list, "Notes", MAX_LIMIT)
            .after(LIST_HELP)
            .action(Action::Run(list_notes)),
    );
    notes.commands.push(
        Cmd::new("get", "Print a note as Markdown")
            .arg(Arg::new("<id>", NOTE_REF_HELP))
            .after(GET_HELP)
            .action(Action::Run(get)),
    );
    notes.commands.push(
        Cmd::new("create", "Create a note from Markdown")
            .option(Opt::new("--title <title>", "The note title").required())
            .option(Opt::new(
                "--folder <id>",
                "Create the note in this folder (default: no folder)",
            ))
            .option(Opt::new(
                "--file <path>",
                "Read the Markdown body from a file, or \"-\" for stdin (default: an empty note)",
            ))
            .action(Action::Run(create)),
    );
    notes.commands.push(
        Cmd::new("edit", "Replace a note's Markdown body, its title, or both")
            .arg(Arg::new("<id>", NOTE_REF_HELP))
            .option(Opt::new(
                "--file <path>",
                "Read the new Markdown body from a file, or \"-\" for stdin",
            ))
            .option(Opt::new("--title <title>", "Set a new title"))
            .option(Opt::new(
                "--expected-last-modified <value>",
                "Write only if the note's last_modified_date is still this value. Required with --file unless you pass --force",
            ))
            .option(Opt::new(
                "--force",
                "With --file: write without --expected-last-modified. This can overwrite changes made since you read the note",
            ))
            .option(Opt::new(
                "--create",
                "With a d:, w: or e: id: create the daily, weekly or meeting note first if it does not exist",
            ))
            .after(EDIT_HELP)
            .action(Action::Run(edit)),
    );
    notes.commands.push(
        Cmd::new("pin", "Pin notes. New pins go after the ones you have")
            .arg(Arg::new(
                "<id...>",
                "Note ids to pin (d:, w: and e: ids work too)",
            ))
            .after(PIN_HELP)
            .action(Action::Run(pin)),
    );
    notes.commands.push(
        Cmd::new("unpin", "Unpin notes. The other pins keep their order")
            .arg(Arg::new(
                "<id...>",
                "Note ids to unpin (d:, w: and e: ids work too)",
            ))
            .after(UNPIN_HELP)
            .action(Action::Run(unpin)),
    );
    let mut trash = Cmd::new("trash", "Notes in the trash");
    trash.commands.push(
        Cmd::new("restore", "Move notes out of the trash")
            .arg(Arg::new(
                "<id...>",
                "Ids of notes in the trash (from `nocal notes trash list`)",
            ))
            .after(RESTORE_HELP)
            .action(Action::Run(trash_restore)),
    );
    trash.commands.push(
        Cmd::new("empty", "Delete every note in the trash for good")
            .option(Opt::new(
                "--yes",
                "Do it without asking. Scripts must pass it",
            ))
            .after(EMPTY_HELP)
            .action(Action::Run(trash_empty)),
    );
    notes.commands.push(trash);
    notes
}

fn list_notes(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let folder = opts.str("folder");
    let unfiled = opts.flag("unfiled");
    let query = opts.str("query");
    if folder.is_some() && unfiled {
        return Err(usage_error("Pass --folder or --unfiled, not both."));
    }
    if query.is_some() && (folder.is_some() || unfiled || opts.flag("includeTrash")) {
        return Err(usage_error(
            "--query does not combine with --folder, --unfiled or --include-trash.",
        ));
    }
    if query.is_some_and(|q| crate::js::trim(q).is_empty()) {
        return Err(usage_error("--query needs some text to search for."));
    }
    let page = page_query(opts.str("limit"), opts.str("cursor"), MAX_LIMIT)?;
    let api = ctx.api()?;
    let result = if let Some(q) = query {
        let mut pairs = vec![
            ("q".to_string(), q.to_string()),
            ("hide_marks".to_string(), "true".to_string()),
        ];
        pairs.extend(page_pairs(&page));
        let body = request(&api, "GET", "/notes/search/", &[], pairs, None)?;
        to_list_output(
            &body,
            |r| to_note_summary(r.get("note").unwrap_or(&Value::Null)),
            &page,
        )?
    } else {
        let mut pairs = Vec::new();
        if unfiled {
            pairs.push(("folder_id".to_string(), String::new()));
        } else if let Some(f) = folder {
            pairs.push(("folder_id".to_string(), f.to_string()));
        }
        if opts.flag("includeTrash") {
            pairs.push(("include_trash".to_string(), "true".to_string()));
        }
        pairs.extend(page_pairs(&page));
        let body = request(&api, "GET", "/notes/", &[], pairs, None)?;
        to_list_output(&body, to_note_summary, &page)?
    };
    ctx.output()
        .result(&result, |r| list_text(r, "No notes.", note_line));
    Ok(())
}

fn get(ctx: &Ctx, args: &[Vec<String>], _: &OptMap) -> Result<()> {
    let api = ctx.api()?;
    let resolved = resolve_note_ref(&api, crate::args::arg(args, 0), false)?;
    let note = request(
        &api,
        "GET",
        "/notes/{id}/",
        &[("id", &resolved.path_id()?)],
        vec![("content_format".into(), "markdown".into())],
        None,
    )?;
    let mut result = to_note_summary(&note);
    let markdown = markdown_of(&note)?;
    if let Value::Object(map) = &mut result {
        map.insert("content_markdown".into(), Value::String(markdown));
    }
    ctx.output().result(&result, |r| {
        sanitize_body(r["content_markdown"].as_str().unwrap_or(""))
    });
    Ok(())
}

/// Read the Markdown body from `--file`: a path, or "-" for stdin.
fn read_body(file: Option<&str>) -> Result<Option<String>> {
    file.map(|f| read_text_input(f, "--file")).transpose()
}

fn create(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let markdown = read_body(opts.str("file"))?;
    let api = ctx.api()?;
    let mut body = Map::new();
    body.insert(
        "title".into(),
        Value::String(opts.str("title").unwrap_or("").into()),
    );
    if let Some(m) = markdown {
        body.insert("content_markdown".into(), Value::String(m));
    }
    if let Some(f) = opts.str("folder") {
        body.insert("folder_id".into(), Value::String(f.into()));
    }
    let note = request(
        &api,
        "POST",
        "/notes/",
        &[],
        Vec::new(),
        Some(Value::Object(body)),
    )?;
    let result = to_note_summary(&note);
    ctx.output().result(&result, |r| {
        format!(
            "Created note {}: {}",
            strip_control(&crate::js::template(r.get("id"))),
            strip_control(&crate::js::template(r.get("title")))
        )
    });
    Ok(())
}

fn edit(ctx: &Ctx, args: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let text = crate::args::arg(args, 0);
    let file = opts.str("file");
    let title = opts.str("title");
    let expected = opts.str("expectedLastModified");
    let force = opts.flag("force");
    let create = opts.flag("create");
    if file.is_none() && title.is_none() {
        return Err(usage_error(
            "Pass --file (the new Markdown body), --title, or both.",
        ));
    }
    if expected.is_some() && force {
        return Err(usage_error(
            "Pass --expected-last-modified or --force, not both.",
        ));
    }
    if file.is_none() && (expected.is_some() || force) {
        let flag = if force {
            "--force"
        } else {
            "--expected-last-modified"
        };
        return Err(usage_error(format!("{flag} applies only with --file.")));
    }
    let needs_check = file.is_some() && expected.is_none() && !force;
    let check_message = "--file needs --expected-last-modified: the last_modified_date from `nocal notes get <id> --json`. \
Or pass --force to write without the check, which can overwrite changes made since you read the note.";
    // With --create, a note this call makes needs no check. Only the API can tell.
    if needs_check && !create {
        return Err(usage_error(check_message));
    }
    if create && is_note_id(text) {
        return Err(usage_error(CREATE_PLAIN_ID));
    }
    let api = ctx.api()?;
    let markdown = read_body(file)?;
    let resolved = resolve_note_ref(&api, text, create)?;
    if needs_check && !resolved.created {
        return Err(usage_error(format!(
            "The note already exists. {check_message}"
        )));
    }

    let mut body = Map::new();
    if let Some(t) = title {
        body.insert("title".into(), Value::String(t.into()));
    }
    if let Some(m) = markdown {
        body.insert("content_markdown".into(), Value::String(m));
        // With --expected-last-modified, that value, unchanged. Else (with
        // --force, or for a note this call just made) the note's value
        // just before the write, as the API sent it.
        let value = match expected {
            Some(e) => Some(Value::String(e.into())),
            None => match resolved
                .note
                .as_ref()
                .and_then(|n| n.get("last_modified_date"))
            {
                Some(v) if !v.is_null() => Some(v.clone()),
                // The API's value, as sent: null stays null, and a missing
                // value is left out of the body (JSON.stringify drops undefined).
                _ => request(
                    &api,
                    "GET",
                    "/notes/{id}/",
                    &[("id", &resolved.path_id()?)],
                    Vec::new(),
                    None,
                )?
                .get("last_modified_date")
                .cloned(),
            },
        };
        if let Some(value) = value {
            body.insert("expected_last_modified".into(), value);
        }
    }
    let since = body
        .get("expected_last_modified")
        .filter(|v| !v.is_null())
        .map(crate::js::to_js_string)
        .unwrap_or_default();
    let note = request(
        &api,
        "PATCH",
        "/notes/{id}/",
        &[("id", &resolved.path_id()?)],
        Vec::new(),
        Some(Value::Object(body)),
    )
    .map_err(|err| {
        to_conflict_error(&err, |current| {
            let now = match current {
                Some(c) if !c.is_empty() => format!(" Its last_modified_date is now {c}."),
                _ => String::new(),
            };
            format!(
                "Note {} changed since {}.{now} Read it again, merge your change, and edit again.",
                resolved.id_text(),
                strip_control(&since)
            )
        })
        .unwrap_or(err)
    })?;
    let result = to_note_summary(&note);
    let verb = if resolved.created {
        "Created and updated"
    } else {
        "Updated"
    };
    ctx.output().result(&result, |r| {
        format!(
            "{verb} note {} (last modified {})",
            strip_control(&crate::js::template(r.get("id"))),
            strip_control(&crate::js::template(r.get("last_modified_date")))
        )
    });
    Ok(())
}

/// Resolve note refs to ids, in order, without repeats.
fn resolve_ids(api: &ApiClient, refs: &[String]) -> Result<Vec<String>> {
    let mut ids: Vec<String> = Vec::new();
    for r in refs {
        let id = resolve_note_ref(api, r, false)?.id_text();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// `a < b` on strings, by UTF-16 code units, as JavaScript compares them.
fn js_less(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// Pin order: the API keeps `ordinal` as each pin's index.
fn by_pin_order(a: &Value, b: &Value) -> std::cmp::Ordering {
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    let ordinal = |v: &Value| match v.get("ordinal") {
        None | Some(Value::Null) => MAX_SAFE,
        Some(o) => o.as_f64().unwrap_or(f64::NAN),
    };
    let (oa, ob) = (ordinal(a), ordinal(b));
    if oa != ob {
        // `oa - ob` as a sort result: NaN counts as equal.
        return oa.partial_cmp(&ob).unwrap_or(std::cmp::Ordering::Equal);
    }
    let key = |v: &Value| match v.get("pin_sort_key") {
        None | Some(Value::Null) => String::new(),
        Some(k) => crate::js::to_js_string(k),
    };
    js_less(&key(a), &key(b))
}

/// The pinned notes, in pin order: their ids without repeats, and each
/// id's note (the last one seen), for `pin_positions` and the output.
fn pinned(ctx: &Ctx) -> Result<(Vec<String>, HashMap<String, Value>)> {
    let tree = read_folder_tree(ctx, true)?;
    let mut notes: Vec<Value> = notes_in_tree(&tree)
        .into_iter()
        .filter(|n| crate::js::truthy(n.get("is_pinned")))
        .collect();
    notes.sort_by(by_pin_order);
    let mut cache = HashMap::new();
    let mut ids: Vec<String> = Vec::new();
    for note in notes {
        let id = crate::js::template(note.get("id"));
        if !ids.contains(&id) {
            ids.push(id.clone());
        }
        cache.insert(id, note);
    }
    Ok((ids, cache))
}

/// The PUT /notes/pins/ list for `ids`, in that order. The first pin keeps
/// its pin_sort_key (or, when it has none, takes ordinal 0, the first
/// place). Each other pin goes after the one before it.
pub fn pin_positions(ids: &[String], known: &HashMap<String, Value>) -> Vec<Value> {
    ids.iter()
        .enumerate()
        .map(|(i, id)| {
            if i > 0 {
                return json!({"note_id": id, "after_id": ids[i - 1]});
            }
            match known.get(id).and_then(|n| n.get("pin_sort_key")) {
                Some(key) if crate::js::truthy(Some(key)) => {
                    json!({"note_id": id, "pin_sort_key": key})
                }
                _ => json!({"note_id": id, "ordinal": 0}),
            }
        })
        .collect()
}

/// Send the new pin list, or with `wanted` None, print the pins as they are.
fn write_pins(
    ctx: &Ctx,
    wanted: Option<Vec<String>>,
    current: &[String],
    cache: &HashMap<String, Value>,
) -> Result<()> {
    let pinned: Vec<Value> = match wanted {
        // Nothing to change: print the pins as read, and write nothing.
        None => current
            .iter()
            .map(|id| cache.get(id).cloned().unwrap_or(Value::Null))
            .collect(),
        Some(wanted) => {
            let body = json!({"pinnedNotes": pin_positions(&wanted, cache)});
            let answer = request(
                &ctx.api()?,
                "PUT",
                "/notes/pins/",
                &[],
                Vec::new(),
                Some(body),
            )?;
            answer.as_array().cloned().unwrap_or_default()
        }
    };
    let result = json!({
        "items": pinned.iter().map(to_note_summary).collect::<Vec<_>>(),
        "next": null,
    });
    ctx.output()
        .result(&result, |r| list_text(r, "No pinned notes.", note_line));
    Ok(())
}

fn pin(ctx: &Ctx, args: &[Vec<String>], _: &OptMap) -> Result<()> {
    let api = ctx.api()?;
    let ids = resolve_ids(&api, &args[0])?;
    let (current, cache) = pinned(ctx)?;
    let mut wanted = current.clone();
    wanted.extend(ids.into_iter().filter(|id| !current.contains(id)));
    let change = (wanted.len() != current.len()).then_some(wanted);
    write_pins(ctx, change, &current, &cache)
}

fn unpin(ctx: &Ctx, args: &[Vec<String>], _: &OptMap) -> Result<()> {
    let api = ctx.api()?;
    let ids = resolve_ids(&api, &args[0])?;
    let (current, cache) = pinned(ctx)?;
    let wanted: Vec<String> = current
        .iter()
        .filter(|id| !ids.contains(id))
        .cloned()
        .collect();
    let change = (wanted.len() != current.len()).then_some(wanted);
    write_pins(ctx, change, &current, &cache)
}

/// POST /notes/trash/. It answers 200 or 204 with no body, so this reads
/// only the status.
fn trash_operation(ctx: &Ctx, body: Value) -> Result<()> {
    let api = ctx.api()?;
    let mut req = ApiRequest::new("POST", "/notes/trash/");
    req.body = RequestBody::Json(body);
    let response = api.request(&req)?;
    if !response.ok {
        return Err(api.error_for(&response));
    }
    Ok(())
}

fn trash_restore(ctx: &Ctx, args: &[Vec<String>], _: &OptMap) -> Result<()> {
    let mut ids: Vec<String> = Vec::new();
    for id in &args[0] {
        if !is_note_id(id) {
            return Err(usage_error(format!(
                "\"{}\" is not a note id. Pass ids from `nocal notes trash list`.",
                strip_control(id)
            )));
        }
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    trash_operation(ctx, json!({"operation": "restore", "note_ids": ids}))?;
    let result = json!({"ok": true, "note_ids": ids});
    ctx.output().result(&result, |_| {
        let n = ids.len();
        format!(
            "Restored {n} note{} from the trash.",
            if n == 1 { "" } else { "s" }
        )
    });
    Ok(())
}

fn trash_empty(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    confirm_action(
        opts.flag("yes"),
        "Delete every note in the trash for good? This cannot be undone.",
        "nocal notes trash empty",
    )?;
    trash_operation(ctx, json!({"operation": "delete_all"}))?;
    ctx.output()
        .result(&json!({"ok": true}), |_| "Emptied the trash.".into());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_refs() {
        let id = "0123456789abcdefABCDEF0123456789";
        assert_eq!(parse_note_ref(id).unwrap(), NoteRef::Id(id));
        assert_eq!(
            parse_note_ref("d:2026-12-02").unwrap(),
            NoteRef::Day("2026-12-02")
        );
        // Shape only: the API checks the date.
        assert_eq!(
            parse_note_ref("w:2026-99-99").unwrap(),
            NoteRef::Week("2026-99-99")
        );
        assert_eq!(
            parse_note_ref("e:abc_D-9").unwrap(),
            NoteRef::Event("abc_D-9")
        );
        for bad in [
            "",
            "recent",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdeg",
            "d:2026-1-02",
            "d:2026-12-02x",
            "x:2026-12-02",
            "e:",
            "e:a/b",
            "e:a.b",
        ] {
            assert!(parse_note_ref(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse_note_ref("bad\u{1b}\nid").unwrap_err().message,
            "\"bad id\" is not a note id. Pass a 32-character note id, or d:YYYY-MM-DD, w:YYYY-MM-DD or e:<event-ref>."
        );
    }

    #[test]
    fn summary_keeps_order_and_nulls() {
        let note =
            json!({"is_pinned": false, "title": "T", "id": "a", "folder_id": null, "extra": 1});
        assert_eq!(
            crate::js::stringify(&to_note_summary(&note)),
            r#"{"id":"a","title":"T","folder_id":null,"associated_date":null,"associated_week":null,"associated_event":null,"is_pinned":false}"#
        );
    }

    #[test]
    fn pin_order_and_positions() {
        let mut notes = [
            json!({"id": "c"}),
            json!({"id": "b", "ordinal": 1, "pin_sort_key": "b"}),
            json!({"id": "a", "ordinal": 1, "pin_sort_key": "a"}),
            json!({"id": "z", "ordinal": 0}),
        ];
        notes.sort_by(by_pin_order);
        let ids: Vec<&str> = notes.iter().map(|n| n["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["z", "a", "b", "c"]);

        let mut known = HashMap::new();
        known.insert("a".to_string(), json!({"pin_sort_key": "k"}));
        let ids = vec!["a".to_string(), "b".to_string()];
        assert_eq!(
            pin_positions(&ids, &known),
            vec![
                json!({"note_id": "a", "pin_sort_key": "k"}),
                json!({"note_id": "b", "after_id": "a"})
            ]
        );
        assert_eq!(
            pin_positions(&["n".to_string()], &known),
            vec![json!({"note_id": "n", "ordinal": 0})]
        );
    }
}
