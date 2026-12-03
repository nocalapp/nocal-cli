//! `nocal config list|get|set|unset` (port of `src/commands/config.ts`).

use crate::args::{Action, Arg, Cmd, arg};
use crate::config_file::{
    CONFIG_KEY_HELP, CONFIG_KEYS, is_config_key, parse_config_value, unknown_key_error,
};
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

/// `nocal config` and its subcommands.
pub fn command() -> Cmd {
    let keys: Vec<&str> = CONFIG_KEYS.to_vec();
    let key_lines: Vec<String> = CONFIG_KEY_HELP
        .iter()
        .map(|(k, h)| format!("  {k:<8} {h}"))
        .collect();
    let after = format!(
        "
Keys:
{}

Settings belong to a profile: --profile <name>, else NOCAL_PROFILE, else
\"default\". Each profile also has its own saved logins (`nocal login --profile <name>`).
A flag or environment variable wins over a saved setting.

The file is config.json in the config directory: NOCAL_CONFIG_DIR, else
$XDG_CONFIG_HOME/nocal, else ~/.config/nocal (%APPDATA%\\nocal on Windows).
An unknown key exits 2.

Examples:
  nocal config set output json
  nocal config set api_url https://staging.example.com --profile staging
  nocal config get org
  nocal config list --json",
        key_lines.join("\n")
    );
    let key = || Arg::new("<key>", "The setting").choices(&keys);
    let mut config = Cmd::new(
        "config",
        "Show and change CLI settings for a profile (config.json)",
    )
    .after(&after);
    config.commands = vec![
        Cmd::new("list", "List the settings of the profile")
            .after("\nOutput: {\"profile\",\"values\":{\"api_url\",\"output\",\"org\",\"timeout\"}}. A key that is not set is null.")
            .action(Action::Run(|ctx, _, _| list(ctx))),
        Cmd::new("get", "Print one setting of the profile")
            .arg(key())
            .after("\nOutput: {\"profile\",\"key\",\"value\"}. value is null when the key is not set; text mode then prints an empty line.")
            .action(Action::Run(|ctx, a, _| get(ctx, arg(a, 0)))),
        Cmd::new("set", "Save one setting in the profile")
            .arg(key())
            .arg(Arg::new("<value>", "The value"))
            .after("\nOutput: {\"profile\",\"key\",\"value\"}.")
            .action(Action::Run(|ctx, a, _| set(ctx, arg(a, 0), arg(a, 1)))),
        Cmd::new("unset", "Remove one setting from the profile")
            .arg(key())
            .after("\nOutput: {\"profile\",\"key\",\"value\":null}. Removing a key that is not set is not an error.")
            .action(Action::Run(|ctx, a, _| unset(ctx, arg(a, 0)))),
    ];
    config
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
