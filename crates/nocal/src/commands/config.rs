//! `nocal config list|get|set|unset` (port of `src/commands/config.ts`).

use crate::config_file::{CONFIG_KEYS, is_config_key, parse_config_value, unknown_key_error};
use crate::context::Ctx;
use crate::errors::{Result, strip_control};
use serde_json::{Map, Value, json};

/// The environment variable that wins over a key, if there is one.
fn env_for_key(key: &str) -> Option<&'static str> {
    match key {
        "api_url" => Some("NOCAL_API_URL"),
        "timeout" => Some("NOCAL_TIMEOUT"),
        _ => None,
    }
}

fn check_key(key: &str) -> Result<()> {
    if is_config_key(key) {
        Ok(())
    } else {
        Err(unknown_key_error(key))
    }
}

fn key_text(r: &Value) -> String {
    match &r["value"] {
        Value::Null => String::new(),
        v => strip_control(&crate::js::to_js_string(v)),
    }
}

pub fn list(ctx: &Ctx) -> Result<()> {
    let profile = ctx.profile()?;
    let values = ctx.values()?;
    let mut map = Map::new();
    for key in CONFIG_KEYS {
        map.insert(key.into(), values.get(key));
    }
    let result = json!({"profile": profile, "values": map});
    ctx.output().result(&result, |r| {
        let lines: Vec<String> = CONFIG_KEYS
            .iter()
            .filter(|k| !r["values"][**k].is_null())
            .map(|k| {
                format!(
                    "{k}={}",
                    strip_control(&crate::js::to_js_string(&r["values"][*k]))
                )
            })
            .collect();
        if lines.is_empty() {
            format!(
                "No settings in profile {}.",
                crate::js::to_js_string(&r["profile"])
            )
        } else {
            lines.join("\n")
        }
    });
    Ok(())
}

pub fn get(ctx: &Ctx, key: &str) -> Result<()> {
    check_key(key)?;
    let profile = ctx.profile()?;
    let value = ctx.values()?.get(key);
    let result = json!({"profile": profile, "key": key, "value": value});
    ctx.output().result(&result, key_text);
    Ok(())
}

pub fn set(ctx: &Ctx, key: &str, raw: &str) -> Result<()> {
    check_key(key)?;
    let value = parse_config_value(key, &Value::String(raw.into()), key)?;
    let profile = ctx.profile()?;
    ctx.config_file().set(&profile, key, value.clone())?;
    let out = ctx.output();
    if let Some(env) = env_for_key(key)
        && crate::config::env_value(&ctx.env, env).is_some()
    {
        out.note(&format!(
            "Note: {env} is set, and it wins over this setting until you unset it."
        ));
    }
    let result = json!({"profile": profile, "key": key, "value": value});
    out.result(&result, |r| {
        format!(
            "Set {key} to {} in profile {}.",
            key_text(r),
            crate::js::to_js_string(&r["profile"])
        )
    });
    Ok(())
}

pub fn unset(ctx: &Ctx, key: &str) -> Result<()> {
    check_key(key)?;
    let profile = ctx.profile()?;
    let removed = ctx.config_file().unset(&profile, key)?;
    let result = json!({"profile": profile, "key": key, "value": null});
    ctx.output().result(&result, |_| {
        if removed {
            format!("Removed {key} from profile {profile}.")
        } else {
            format!("{key} is not set in profile {profile}.")
        }
    });
    Ok(())
}
