//! Profiles and `config.json` (port of `src/config-file.ts`).
//!
//! ```json
//! {"version": 1, "profiles": {"default": {"output": "json"}, "work": {"api_url": "https://..."}}}
//! ```
//!
//! Unknown top-level keys, profiles and profile keys are kept on write.

use crate::config::{Env, TIMEOUT_RULE, is_valid_timeout_seconds, normalize_base_url};
use crate::errors::{CliError, Result, plain_error, usage_error};
use crate::private_file::write_private_json;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub const DEFAULT_PROFILE: &str = "default";
pub const CONFIG_FILE_VERSION: i64 = 1;

/// The keys `nocal config` knows. Public contract: add keys only.
pub const CONFIG_KEYS: [&str; 4] = ["api_url", "output", "org", "timeout"];
pub const OUTPUT_PREFERENCES: [&str; 3] = ["json", "text", "auto"];

pub const CONFIG_KEY_HELP: [(&str, &str); 4] = [
    (
        "api_url",
        "API base URL. NOCAL_API_URL and --api-url win over it.",
    ),
    (
        "output",
        "json, text or auto (the default: text on a terminal, JSON otherwise). --json wins over it.",
    ),
    (
        "org",
        "Organization id that commands with --org use when you leave out --org.",
    ),
    (
        "timeout",
        "Seconds to wait for each HTTP request. NOCAL_TIMEOUT wins over it.",
    ),
];

/// One profile's checked settings. A key that is not set is `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProfileConfig {
    pub api_url: Option<String>,
    pub output: Option<String>,
    pub org: Option<String>,
    pub timeout: Option<f64>,
}

impl ProfileConfig {
    /// A key's value as JSON (`null` when not set).
    pub fn get(&self, key: &str) -> Value {
        match key {
            "api_url" => self.api_url.clone().map(Value::String),
            "output" => self.output.clone().map(Value::String),
            "org" => self.org.clone().map(Value::String),
            "timeout" => self.timeout.map(crate::js::json_number),
            _ => None,
        }
        .unwrap_or(Value::Null)
    }
}

pub fn config_path(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

fn valid_profile_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

/// The profile: `--profile`, then `NOCAL_PROFILE`, then `default`.
pub fn resolve_profile_name(flag: Option<&str>, env: &Env) -> Result<String> {
    let name = match flag {
        Some(f) => f,
        None => crate::config::env_value(env, "NOCAL_PROFILE").unwrap_or(DEFAULT_PROFILE),
    };
    if !valid_profile_name(name) {
        return Err(usage_error(format!(
            "{} must be a profile name: letters, digits, - and _, starting with a letter or digit, at most 64 characters. Got: {}",
            if flag.is_some() {
                "--profile"
            } else {
                "NOCAL_PROFILE"
            },
            crate::js::stringify(&Value::String(name.into()))
        )));
    }
    Ok(name.to_string())
}

pub fn is_config_key(key: &str) -> bool {
    CONFIG_KEYS.contains(&key)
}

/// Check a value for a key and return what to save. `source` names where
/// it came from, for the error message.
pub fn parse_config_value(key: &str, raw: &Value, source: &str) -> Result<Value> {
    match key {
        "api_url" => match raw {
            Value::String(s) if !s.is_empty() => Ok(Value::String(normalize_base_url(s, source)?)),
            _ => Err(usage_error(format!("{source} must be a URL."))),
        },
        "output" => match raw {
            Value::String(s) if OUTPUT_PREFERENCES.contains(&s.as_str()) => Ok(raw.clone()),
            _ => Err(usage_error(format!(
                "{source} must be one of: {}.",
                OUTPUT_PREFERENCES.join(", ")
            ))),
        },
        "org" => {
            let text = match raw {
                Value::Number(_) => crate::js::to_js_string(raw),
                Value::String(s) => s.clone(),
                _ => String::new(),
            };
            let trimmed = crate::js::trim(&text);
            if trimmed.is_empty() {
                return Err(usage_error(format!("{source} must be an organization id.")));
            }
            Ok(Value::String(trimmed.to_string()))
        }
        "timeout" => {
            let seconds = match raw {
                Value::String(s) if !crate::js::trim(s).is_empty() => crate::js::number(s),
                Value::Number(n) => n.as_f64(),
                _ => None,
            };
            match seconds {
                Some(s) if is_valid_timeout_seconds(s) => Ok(crate::js::json_number(s)),
                _ => Err(usage_error(format!("{source} {TIMEOUT_RULE}."))),
            }
        }
        _ => Err(unknown_key_error(key)),
    }
}

pub fn unknown_key_error(key: &str) -> CliError {
    usage_error(format!(
        "Unknown config key {}. Use one of: {}.",
        crate::js::stringify(&Value::String(key.into())),
        CONFIG_KEYS.join(", ")
    ))
}

/// Reads and writes `config.json`.
pub struct ConfigFile {
    pub path: PathBuf,
}

impl ConfigFile {
    pub fn new(path: PathBuf) -> Self {
        ConfigFile { path }
    }

    /// A profile's settings, checked. A bad value is a usage error that
    /// names the file.
    pub fn profile(&self, name: &str) -> Result<ProfileConfig> {
        let data = self.read()?;
        let saved = saved_profile(&data, name);
        let mut config = ProfileConfig::default();
        for key in CONFIG_KEYS {
            let Some(raw) = saved.and_then(|s| s.get(key)) else {
                continue;
            };
            if raw.is_null() {
                continue;
            }
            let source = format!("{key} in profile {name} of {}", self.path.display());
            let value = parse_config_value(key, raw, &source)?;
            match key {
                "api_url" => config.api_url = value.as_str().map(str::to_string),
                "output" => config.output = value.as_str().map(str::to_string),
                "org" => config.org = value.as_str().map(str::to_string),
                _ => config.timeout = value.as_f64(),
            }
        }
        Ok(config)
    }

    /// Save one checked value.
    pub fn set(&self, profile: &str, key: &str, value: Value) -> Result<()> {
        let mut data = self.read()?;
        self.assert_version(&data)?;
        let profiles = data
            .get_mut("profiles")
            .and_then(Value::as_object_mut)
            .expect("profiles");
        if !profiles.get(profile).is_some_and(Value::is_object) {
            profiles.insert(profile.to_string(), Value::Object(Map::new()));
        }
        profiles[profile]
            .as_object_mut()
            .expect("object")
            .insert(key.to_string(), value);
        write_private_json(&self.path, &Value::Object(data))
    }

    /// Remove one value. Returns true if it was set. Deletes the file when
    /// nothing is left.
    pub fn unset(&self, profile: &str, key: &str) -> Result<bool> {
        let mut data = self.read()?;
        if !saved_profile(&data, profile).is_some_and(|p| p.contains_key(key)) {
            return Ok(false);
        }
        self.assert_version(&data)?;
        let profiles = data
            .get_mut("profiles")
            .and_then(Value::as_object_mut)
            .expect("profiles");
        let saved = profiles[profile].as_object_mut().expect("object");
        saved.shift_remove(key);
        if saved.is_empty() {
            profiles.shift_remove(profile);
        }
        let empty = profiles.is_empty() && data.keys().all(|k| k == "version" || k == "profiles");
        if empty {
            match std::fs::remove_file(&self.path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(plain_error(e.to_string())),
            }
        } else {
            write_private_json(&self.path, &Value::Object(data))?;
        }
        Ok(true)
    }

    fn read(&self) -> Result<Map<String, Value>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut data = Map::new();
                data.insert("version".into(), Value::from(CONFIG_FILE_VERSION));
                data.insert("profiles".into(), Value::Object(Map::new()));
                return Ok(data);
            }
            Err(e) => return Err(plain_error(e.to_string())),
        };
        let parsed: Value =
            serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| {
                plain_error(format!(
                    "The config file is not valid JSON: {}. Fix it or delete it.",
                    self.path.display()
                ))
            })?;
        let Value::Object(mut data) = parsed else {
            return Err(plain_error(format!(
                "The config file is not a JSON object: {}. Fix it or delete it.",
                self.path.display()
            )));
        };
        if !data.get("version").is_some_and(Value::is_number) {
            data.insert("version".into(), Value::from(CONFIG_FILE_VERSION));
        }
        if !data.get("profiles").is_some_and(Value::is_object) {
            data.insert("profiles".into(), Value::Object(Map::new()));
        }
        Ok(data)
    }

    fn assert_version(&self, data: &Map<String, Value>) -> Result<()> {
        let version = data.get("version").and_then(Value::as_f64).unwrap_or(1.0);
        if version > CONFIG_FILE_VERSION as f64 {
            return Err(plain_error(format!(
                "The config file {} was saved by a newer nocal CLI (format {}). Upgrade nocal to change it.",
                self.path.display(),
                crate::js::to_js_string(&data["version"])
            )));
        }
        Ok(())
    }
}

fn saved_profile<'a>(data: &'a Map<String, Value>, name: &str) -> Option<&'a Map<String, Value>> {
    data.get("profiles")?.get(name)?.as_object()
}

/// Find `--profile <name>` or `--profile=<name>` in raw arguments.
pub fn profile_from_argv(argv: &[String]) -> Option<String> {
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        if arg == "--" {
            return None;
        }
        if arg == "--profile" {
            return argv.get(i + 1).cloned();
        }
        if let Some(rest) = arg.strip_prefix("--profile=") {
            return Some(rest.to_string());
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nocal-cfg-{name}-{}",
            crate::private_file::random_hex(6)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn profile_names() {
        let env = Env::new();
        assert_eq!(resolve_profile_name(None, &env).unwrap(), "default");
        let mut e = Env::new();
        e.insert("NOCAL_PROFILE".into(), "work".into());
        assert_eq!(resolve_profile_name(None, &e).unwrap(), "work");
        assert_eq!(resolve_profile_name(Some("a_b-1"), &e).unwrap(), "a_b-1");
        assert_eq!(
            resolve_profile_name(Some("bad name"), &e)
                .unwrap_err()
                .message,
            "--profile must be a profile name: letters, digits, - and _, starting with a letter or digit, at most 64 characters. Got: \"bad name\""
        );
        assert!(resolve_profile_name(Some("-x"), &e).is_err());
        assert!(resolve_profile_name(Some(&"a".repeat(65)), &e).is_err());
        e.insert("NOCAL_PROFILE".into(), "".into());
        assert_eq!(resolve_profile_name(None, &e).unwrap(), "default");
    }

    #[test]
    fn values_are_checked() {
        assert_eq!(
            parse_config_value("timeout", &json!("2.5"), "timeout").unwrap(),
            json!(2.5)
        );
        assert_eq!(
            parse_config_value("timeout", &json!("30.0"), "timeout").unwrap(),
            json!(30)
        );
        assert_eq!(
            parse_config_value("timeout", &json!("abc"), "timeout")
                .unwrap_err()
                .message,
            "timeout must be a number of seconds from 0.001 to 2147483.647."
        );
        assert_eq!(
            parse_config_value("org", &json!(12), "org").unwrap(),
            json!("12")
        );
        assert_eq!(
            parse_config_value("org", &json!(" 7 "), "org").unwrap(),
            json!("7")
        );
        assert!(parse_config_value("org", &json!("  "), "org").is_err());
        assert_eq!(
            parse_config_value("output", &json!("yaml"), "output")
                .unwrap_err()
                .message,
            "output must be one of: json, text, auto."
        );
        assert_eq!(
            parse_config_value("api_url", &json!("https://x.example/"), "api_url").unwrap(),
            json!("https://x.example")
        );
        assert_eq!(
            unknown_key_error("foo").message,
            "Unknown config key \"foo\". Use one of: api_url, output, org, timeout."
        );
    }

    #[test]
    fn set_unset_keep_unknown_keys_and_delete_empty_file() {
        let dir = temp("rw");
        let file = ConfigFile::new(config_path(&dir));
        file.set("default", "output", json!("json")).unwrap();
        file.set("work", "org", json!("12")).unwrap();
        assert_eq!(file.profile("work").unwrap().org.as_deref(), Some("12"));
        assert_eq!(file.profile("nope").unwrap(), ProfileConfig::default());
        let text = std::fs::read_to_string(&file.path).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"version": 1, "profiles": {"default": {"output": "json"}, "work": {"org": "12"}}})
        );
        assert!(file.unset("work", "org").unwrap());
        assert!(!file.unset("work", "org").unwrap());
        assert!(file.unset("default", "output").unwrap());
        assert!(!file.path.exists());

        std::fs::write(
            &file.path,
            r#"{"x":1,"profiles":{"default":{"keep":true}}}"#,
        )
        .unwrap();
        file.set("default", "timeout", json!(5)).unwrap();
        let data: Value =
            serde_json::from_str(&std::fs::read_to_string(&file.path).unwrap()).unwrap();
        assert_eq!(
            data,
            json!({"x": 1, "profiles": {"default": {"keep": true, "timeout": 5}}, "version": 1})
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bad_files() {
        let dir = temp("bad");
        let file = ConfigFile::new(config_path(&dir));
        std::fs::write(&file.path, "{").unwrap();
        assert!(
            file.profile("default")
                .unwrap_err()
                .message
                .starts_with("The config file is not valid JSON")
        );
        std::fs::write(&file.path, "[]").unwrap();
        assert!(
            file.profile("default")
                .unwrap_err()
                .message
                .starts_with("The config file is not a JSON object")
        );
        std::fs::write(
            &file.path,
            r#"{"version":2,"profiles":{"default":{"output":"bad"}}}"#,
        )
        .unwrap();
        let err = file.profile("default").unwrap_err();
        assert_eq!(err.code, "usage");
        assert!(err.message.starts_with("output in profile default of "));
        assert!(
            file.set("default", "org", json!("1"))
                .unwrap_err()
                .message
                .contains("newer nocal CLI (format 2)")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn profile_in_argv() {
        let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            profile_from_argv(&argv(&["x", "--profile", "w"])),
            Some("w".into())
        );
        assert_eq!(profile_from_argv(&argv(&["--profile=w"])), Some("w".into()));
        assert_eq!(profile_from_argv(&argv(&["--", "--profile", "w"])), None);
    }
}
