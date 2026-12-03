//! `nocal whoami` (port of `src/commands/whoami.ts` and `user.ts`).

use crate::args::{Action, Cmd, OptMap};
use crate::context::Ctx;
use crate::errors::Result;
use crate::http::ApiRequest;
use serde_json::{Map, Value};

pub const DESCRIPTION: &str = "Show the nocal account you are logged in as";

/// The user object in CLI JSON output. Public contract: add fields only.
pub fn to_user_output(user: &Value) -> Value {
    let mut out = Map::new();
    for key in ["id", "login_email", "email"] {
        // A missing value is left out, as JSON.stringify drops undefined.
        if let Some(v) = user.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    for key in ["first_name", "last_name"] {
        out.insert(key.into(), user.get(key).cloned().unwrap_or(Value::Null));
    }
    Value::Object(out)
}

pub fn describe_user(user: &Value) -> String {
    let name: Vec<String> = ["first_name", "last_name"]
        .iter()
        .filter(|k| crate::js::truthy(user.get(**k)))
        .map(|k| crate::js::to_js_string(&user[*k]))
        .collect();
    let login = user
        .get("login_email")
        .map(crate::js::to_js_string)
        .unwrap_or_else(|| "undefined".into());
    if name.is_empty() {
        login
    } else {
        format!("{} <{login}>", name.join(" "))
    }
}

/// `nocal whoami`.
pub fn command() -> Cmd {
    Cmd::new("whoami", DESCRIPTION).action(Action::Run(|ctx, _, _: &OptMap| run(ctx)))
}

pub fn run(ctx: &Ctx) -> Result<()> {
    let api = ctx.api()?;
    let me = api
        .request_json(&ApiRequest::new("GET", "/me/"), false)?
        .unwrap_or(Value::Null);
    let user = to_user_output(&me);
    let api_url = ctx.endpoints()?.api_url;
    let mut result = Map::new();
    result.insert("user".into(), user);
    result.insert("api_url".into(), Value::String(api_url));
    let result = Value::Object(result);
    ctx.output().result(&result, |r| {
        format!(
            "Logged in to {} as {}",
            crate::js::to_js_string(&r["api_url"]),
            describe_user(&r["user"])
        )
    });
    Ok(())
}
