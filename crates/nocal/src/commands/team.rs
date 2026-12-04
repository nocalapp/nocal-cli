//! `nocal team list` (port of `src/commands/team.ts`). Read only.

use super::working_on::{
    clean, copy, map_list, or, split_lines, text, thread_line, to_reporter_output, truthy,
};
use crate::args::{Action, Cmd, Opt, OptMap, OptMapExt};
use crate::context::Ctx;
use crate::errors::{CliError, Result, first_api_error, sanitize_body, usage_error};
use crate::http::{error_detail, organization_required_message};
use crate::request::request;
use serde_json::{Map, Value, json};

/// A thread as a teammate sees it. Public contract: add fields only.
fn to_team_thread(t: &Value) -> Value {
    let mut out = Map::new();
    for key in ["id", "title", "status", "summary", "last_activity_at"] {
        copy(&mut out, t, key);
    }
    or(&mut out, t, "pinned", json!(false));
    Value::Object(out)
}

/// A teammate in `nocal team list` output. Public contract: add fields only.
pub fn to_team_member(m: &Value) -> Value {
    let user = m.get("user").cloned().unwrap_or(Value::Null);
    let mut u = Map::new();
    for key in ["id", "name", "email"] {
        copy(&mut u, &user, key);
    }
    or(&mut u, &user, "avatar_url", Value::Null);
    let mut out = Map::new();
    out.insert("user".into(), Value::Object(u));
    copy(&mut out, m, "is_self");
    copy(&mut out, m, "narrative");
    or(&mut out, m, "updated_at", Value::Null);
    copy(&mut out, m, "updated_by");
    out.insert(
        "reporters".into(),
        map_list(m, "reporters", to_reporter_output),
    );
    out.insert("threads".into(), map_list(m, "threads", to_team_thread));
    Value::Object(out)
}

fn team_text(team: &Value) -> String {
    let org = &team["organization"];
    let header = format!("{} ({})", clean(org, "name"), clean(org, "id"));
    let items = team["items"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        return format!("{header}\nNo teammates share their Working on card yet.");
    }
    let mut blocks = vec![header];
    for m in &items {
        let user = &m["user"];
        let you = if truthy(m, "is_self") { " (you)" } else { "" };
        let mut lines = vec![format!(
            "{} <{}>{you}",
            clean(user, "name"),
            clean(user, "email")
        )];
        // Indent each line of the narrative under the name.
        if truthy(m, "narrative") {
            lines.extend(
                split_lines(&sanitize_body(&text(m, "narrative")))
                    .into_iter()
                    .map(|l| format!("  {l}")),
            );
        }
        if let Some(threads) = m["threads"].as_array() {
            lines.extend(threads.iter().map(thread_line));
        }
        if truthy(m, "updated_at") {
            lines.push(format!("  Updated {}", clean(m, "updated_at")));
        }
        blocks.push(lines.join("\n"));
    }
    blocks.join("\n\n")
}

/// An `organization_required` error with "Pass --org <id>" as its advice.
/// The code, exit code, status and details stay the same.
fn with_org_advice(err: CliError) -> CliError {
    if err.code != "organization_required" {
        return err;
    }
    let status = err.status.unwrap_or(400);
    let details = err.details.as_deref();
    let extra = first_api_error(details).and_then(|i| i.details);
    let message = organization_required_message(
        status,
        error_detail(details).as_deref(),
        extra.as_ref(),
        Some("Pass --org <id>"),
    );
    CliError { message, ..err }
}

const LIST_AFTER: &str = r#"
Only teammates who share their card are listed, you included. Each card shows
active and waiting threads, and threads done in the last 3 days. Threads a
teammate hid from the team are never listed.

Without --org, it reads your active organization. If you have no active
organization and are in more than one, the command exits 4 with error code
organization_required. error.details.choices lists {"id","name"}. Pass one id
with --org.

If your own card is not listed, it is not shared with your team. Share it in
the nocal app; the CLI cannot change that.

Output: {"organization":{"id","name"},"items":[member...],"next":null}."#;

/// `nocal team` and `team list`.
pub fn command() -> Cmd {
    let list = Cmd::new("list", "List your teammates' shared Working on cards")
        .option(Opt::new(
            "--org <id>",
            "The organization (default: the profile's org setting, else your active organization). Needed only when you have no active organization and are in more than one",
        ))
        .after(LIST_AFTER)
        .action(Action::Run(run_list));
    let mut group = Cmd::new("team", "See what your teammates are working on (read only)");
    group.commands = vec![list];
    group
}

fn run_list(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let flag = opts.str("org");
    if flag.is_some_and(|o| crate::js::trim(o).is_empty()) {
        return Err(usage_error("--org needs an organization id."));
    }
    let org = match flag {
        Some(o) => Some(o.to_string()),
        None => ctx.setting()?.org,
    };
    let mut query = Vec::new();
    if let Some(org) = org {
        query.push(("organization_id".to_string(), org));
    }
    let body =
        request(&ctx.api()?, "GET", "/agent/team/", &[], query, None).map_err(with_org_advice)?;
    let org = body.get("organization").cloned().unwrap_or(Value::Null);
    let mut organization = Map::new();
    copy(&mut organization, &org, "id");
    copy(&mut organization, &org, "name");
    let result = json!({
        "organization": Value::Object(organization),
        "items": map_list(&body, "members", to_team_member),
        "next": null,
    });
    ctx.output().result(&result, team_text);
    Ok(())
}
