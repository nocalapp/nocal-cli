//! `nocal calendars list` and `nocal calendars get` (port of
//! `src/commands/calendars.ts`). Read only.

use crate::args::{Action, Arg, Cmd, OptMap, OptMapExt};
use crate::context::Ctx;
use crate::errors::{Result, strip_control, usage_error};
use crate::js::{to_js_string, truthy};
use crate::paging::{
    MAX_LIMIT, add_page_options, list_text, page_pairs, page_query, to_list_output,
};
use crate::request::request;
use serde_json::{Map, Value};

/// A calendar in `nocal calendars list` output. Public contract: add fields only.
pub fn to_calendar_output(c: &Value) -> Value {
    let mut out = Map::new();
    let mut put = |key: &str, from: &str, fallback: Option<Value>| {
        let value = match (c.get(from), fallback) {
            (Some(Value::Null) | None, Some(f)) => Some(f),
            (v, _) => v.cloned(),
        };
        if let Some(v) = value {
            out.insert(key.into(), v);
        }
    };
    put("id", "id", None);
    put("name", "name", Some(Value::Null));
    put("is_primary", "is_primary", Some(Value::Bool(false)));
    put("time_zone", "time_zone", None);
    put("color", "color", Some(Value::Null));
    put("writeable", "writeable", Some(Value::Bool(false)));
    put("is_owned", "is_owned", Some(Value::Bool(false)));
    put("calendar_account", "calendar_account", None);
    put("remote_id", "remote_id", None);
    Value::Object(out)
}

fn js(v: &Value, key: &str) -> String {
    v.get(key)
        .map(to_js_string)
        .unwrap_or_else(|| "undefined".into())
}

/// `name ?? remote_id`, cleaned, then "  (primary)" for the primary calendar.
fn heading(c: &Value) -> String {
    let name = match c.get("name") {
        Some(Value::Null) | None => js(c, "remote_id"),
        Some(n) => to_js_string(n),
    };
    let primary = if truthy(c.get("is_primary")) {
        "  (primary)"
    } else {
        ""
    };
    format!("{}{primary}", strip_control(&name))
}

fn run_list(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let page = page_query(opts.str("limit"), opts.str("cursor"), MAX_LIMIT)?;
    let body = request(
        &ctx.api()?,
        "GET",
        "/calendars/",
        &[],
        page_pairs(&page),
        None,
    )?;
    let result = to_list_output(&body, to_calendar_output, &page)?;
    ctx.output().result(&result, |r| {
        list_text(r, "No calendars.", |c| {
            format!("{}  {}", strip_control(&js(c, "id")), heading(c))
        })
    });
    Ok(())
}

fn run_get(ctx: &Ctx, args: &[Vec<String>], _: &OptMap) -> Result<()> {
    let id = args
        .first()
        .and_then(|v| v.first())
        .map(String::as_str)
        .unwrap_or("primary");
    if crate::js::trim(id).is_empty() {
        return Err(usage_error(
            "Pass a calendar id, or leave it out for your primary calendar.",
        ));
    }
    let calendar = request(
        &ctx.api()?,
        "GET",
        "/calendars/{calendar_id}/",
        &[("calendar_id", id)],
        Vec::new(),
        None,
    )?;
    let result = to_calendar_output(&calendar);
    ctx.output().result(&result, |c| {
        [
            heading(c),
            format!("Id: {}", strip_control(&js(c, "id"))),
            format!("Provider id: {}", strip_control(&js(c, "remote_id"))),
            format!("Time zone: {}", strip_control(&js(c, "time_zone"))),
            format!(
                "Writeable: {}",
                if truthy(c.get("writeable")) {
                    "yes"
                } else {
                    "no"
                }
            ),
        ]
        .join("\n")
    });
    Ok(())
}

const GET_HELP: &str = "
Without an id it shows your primary calendar.

Output: the same calendar object as one item of `nocal calendars list`.

Examples:
  nocal calendars get
  nocal calendars get <id> --json";

/// `nocal calendars`.
pub fn command() -> Cmd {
    let list = add_page_options(
        Cmd::new("list", "List the calendars nocal syncs for you"),
        "Calendars",
        MAX_LIMIT,
    )
    .action(Action::Run(run_list));
    let get = Cmd::new("get", "Show one calendar")
        .arg(Arg::new(
            "[id]",
            // Commander adds the default to the argument's description.
            "A calendar id from `nocal calendars list`, the provider's calendar id (often an email address), or primary (default: \"primary\")",
        ))
        .after(GET_HELP)
        .action(Action::Run(run_get));
    let mut calendars = Cmd::new("calendars", "List and read your calendars (read only)");
    calendars.commands = vec![list, get];
    calendars
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn output_defaults() {
        let c = to_calendar_output(&json!({"id": "c1", "remote_id": "a@x", "name": null}));
        assert_eq!(
            crate::js::stringify(&c),
            r#"{"id":"c1","name":null,"is_primary":false,"color":null,"writeable":false,"is_owned":false,"remote_id":"a@x"}"#
        );
        assert_eq!(heading(&c), "a@x");
    }
}
