//! `nocal brief today` (port of `src/commands/brief.ts`). Read only.

use crate::args::{Action, Cmd, OptMap};
use crate::commands::events::split_lines;
use crate::context::Ctx;
use crate::errors::{Result, sanitize_body, strip_control};
use crate::js::{to_js_string, truthy};
use crate::request::request;
use serde_json::{Map, Value, json};

/// The API stores sections as free JSON. Keep only well-formed ones.
pub fn to_sections(value: Option<&Value>) -> Value {
    let Some(Value::Array(list)) = value else {
        return json!([]);
    };
    let sections: Vec<Value> = list
        .iter()
        // typeof [] is "object" too: an array becomes an empty section.
        .filter(|s| s.is_object() || s.is_array())
        .map(|s| {
            let heading = match s.get("heading") {
                Some(Value::String(h)) => h.clone(),
                _ => String::new(),
            };
            let items: Vec<Value> = match s.get("items") {
                Some(Value::Array(items)) => {
                    items.iter().filter(|i| i.is_string()).cloned().collect()
                }
                _ => Vec::new(),
            };
            json!({"heading": heading, "items": items})
        })
        .collect();
    Value::Array(sections)
}

/// A morning brief or an evening close. Public contract: add fields only.
pub fn to_brief_output(brief: Option<&Value>) -> Value {
    let Some(b) = brief.filter(|b| truthy(Some(b))) else {
        return Value::Null;
    };
    let mut out = Map::new();
    for key in ["id", "date", "kind", "summary"] {
        if let Some(v) = b.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    out.insert("sections".into(), to_sections(b.get("sections")));
    out.insert(
        "run_id".into(),
        b.get("run_id").cloned().unwrap_or(Value::Null),
    );
    if let Some(v) = b.get("updated_at") {
        out.insert("updated_at".into(), v.clone());
    }
    Value::Object(out)
}

fn brief_text(label: &str, brief: &Value) -> Vec<String> {
    if brief.is_null() {
        return vec![format!("{label}: none yet.")];
    }
    let mut lines = vec![format!("{label}:")];
    if truthy(brief.get("summary")) {
        let summary = sanitize_body(&to_js_string(&brief["summary"]));
        lines.extend(split_lines(&summary).into_iter().map(|l| format!("  {l}")));
    }
    for section in brief["sections"].as_array().into_iter().flatten() {
        let heading = strip_control(section["heading"].as_str().unwrap_or(""));
        let heading = if heading.is_empty() {
            "(no heading)".to_string()
        } else {
            heading
        };
        lines.push(String::new());
        lines.push(format!("  {heading}"));
        for item in section["items"].as_array().into_iter().flatten() {
            lines.push(format!(
                "    - {}",
                strip_control(item.as_str().unwrap_or(""))
            ));
        }
    }
    lines
}

fn run_today(ctx: &Ctx, _: &[Vec<String>], _: &OptMap) -> Result<()> {
    let body = request(
        &ctx.api()?,
        "GET",
        "/agent/briefs/today/",
        &[],
        Vec::new(),
        None,
    )?;
    let mut result = Map::new();
    if let Some(date) = body.get("date") {
        result.insert("date".into(), date.clone());
    }
    result.insert("brief".into(), to_brief_output(body.get("brief")));
    result.insert("close".into(), to_brief_output(body.get("close")));
    let result = Value::Object(result);
    ctx.output().result(&result, |r| {
        let date = r
            .get("date")
            .map(to_js_string)
            .unwrap_or_else(|| "undefined".into());
        let mut lines = vec![format!("Today: {}", strip_control(&date)), String::new()];
        lines.extend(brief_text("Brief", &r["brief"]));
        lines.push(String::new());
        lines.extend(brief_text("Close", &r["close"]));
        lines.join("\n")
    });
    Ok(())
}

const TODAY_HELP: &str = "
The nocal agent writes a brief in the morning and a close in the evening.
\"Today\" is today's date in your nocal time zone. Each one is null until the
agent has written it.

Output: {\"date\",\"brief\",\"close\"}. brief and close are each
{\"id\",\"date\",\"kind\",\"summary\",\"sections\":[{\"heading\",\"items\":[...]}],\"run_id\",\"updated_at\"}
or null.

Example:
  nocal brief today --json";

/// `nocal brief`.
pub fn command() -> Cmd {
    let today = Cmd::new("today", "Show today's morning brief and evening close")
        .after(TODAY_HELP)
        .action(Action::Run(run_today));
    let mut brief = Cmd::new(
        "brief",
        "Read today's brief and close from the nocal agent (read only)",
    );
    brief.commands = vec![today];
    brief
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections() {
        let s = to_sections(Some(&json!([
            {"heading": "Today", "items": ["a", 1, "b"]},
            null,
            "x",
            [],
            {"heading": 3}
        ])));
        assert_eq!(
            s,
            json!([
                {"heading": "Today", "items": ["a", "b"]},
                {"heading": "", "items": []},
                {"heading": "", "items": []}
            ])
        );
        assert_eq!(to_sections(Some(&json!({}))), json!([]));
        assert_eq!(to_brief_output(None), Value::Null);
    }
}
