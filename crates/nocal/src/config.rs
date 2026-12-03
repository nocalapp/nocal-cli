//! API and auth URLs, the https rule, the config folder and `NOCAL_TIMEOUT`
//! (port of `src/config.ts`).

use crate::errors::{Result, usage_error};
use std::collections::HashMap;
use std::path::PathBuf;

pub type Env = HashMap<String, String>;

pub const DEFAULT_API_URL: &str = "https://api.nocal.app";
pub const DEFAULT_AUTH_URL: &str = "https://auth.nocal.app";

/// A variable's value, or `None` when it is unset or empty (JS `env.X || undefined`).
pub fn env_value<'a>(env: &'a Env, key: &str) -> Option<&'a str> {
    env.get(key).map(String::as_str).filter(|v| !v.is_empty())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Endpoints {
    /// REST API base URL, no trailing slash.
    pub api_url: String,
    /// OAuth server base URL, no trailing slash.
    pub auth_url: String,
}

/// Where the API URL can come from, lowest to highest: profile, env, flag.
pub struct UrlOptions<'a> {
    pub api_url_flag: Option<&'a str>,
    pub env: &'a Env,
    pub api_url_config: Option<&'a str>,
}

impl UrlOptions<'_> {
    fn flag(&self) -> Option<&str> {
        self.api_url_flag.filter(|v| !v.is_empty())
    }
}

/// API URL: `--api-url`, `NOCAL_API_URL`, the profile's `api_url`, the
/// default. Auth URL: `NOCAL_AUTH_URL`, then the API URL if it was
/// overridden, then the default.
pub fn resolve_endpoints(options: &UrlOptions) -> Result<Endpoints> {
    let env_api = env_value(options.env, "NOCAL_API_URL");
    let config = options.api_url_config.filter(|v| !v.is_empty());
    let over = options.flag().or(env_api).or(config);
    let api_url = match over {
        Some(value) => {
            let source = if options.flag().is_some() {
                "--api-url"
            } else if env_api.is_some() {
                "NOCAL_API_URL"
            } else {
                "api_url in config.json"
            };
            normalize_base_url(value, source)?
        }
        None => DEFAULT_API_URL.to_string(),
    };
    let auth_url = match env_value(options.env, "NOCAL_AUTH_URL") {
        Some(value) => normalize_base_url(value, "NOCAL_AUTH_URL")?,
        None if over.is_some() => api_url.clone(),
        None => DEFAULT_AUTH_URL.to_string(),
    };
    Ok(Endpoints { api_url, auth_url })
}

/// The auth server for a saved login that has no `auth_url`.
pub fn legacy_auth_url(api_url: &str) -> String {
    if api_url == DEFAULT_API_URL {
        DEFAULT_AUTH_URL
    } else {
        api_url
    }
    .to_string()
}

pub fn token_url(auth_url: &str) -> String {
    format!("{auth_url}/oauth/token/")
}

/// Check and normalize an API or auth base URL: https, or http for a
/// loopback host only. No trailing slash.
pub fn normalize_base_url(value: &str, source: &str) -> Result<String> {
    let url = url::Url::parse(value)
        .map_err(|_| usage_error(format!("{source} is not a valid URL: {value}")))?;
    let scheme = url.scheme();
    if scheme != "https" && scheme != "http" {
        return Err(usage_error(format!(
            "{source} must be an http or https URL: {value}"
        )));
    }
    if scheme == "http" && !is_loopback_host(url.host_str().unwrap_or("")) {
        return Err(usage_error(format!(
            "{source} must use https. Plain http is allowed only for localhost and 127.0.0.1: {value}"
        )));
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// localhost, 127.0.0.0/8 and ::1.
pub fn is_loopback_host(hostname: &str) -> bool {
    let host = hostname.to_lowercase();
    if host == "localhost" || host == "[::1]" {
        return true;
    }
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts
            .iter()
            .all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

pub const DEFAULT_TIMEOUT_SECONDS: f64 = 30.0;
/// The least time a file upload or download gets: 10 minutes.
pub const LONG_TIMEOUT_SECONDS: f64 = 600.0;
/// The longest timeout Node.js timers allow (2^31 - 1 ms). Kept for the same rule.
pub const MAX_TIMEOUT_MS: f64 = 2_147_483_647.0;
pub const TIMEOUT_RULE: &str = "must be a number of seconds from 0.001 to 2147483.647";

pub fn is_valid_timeout_seconds(seconds: f64) -> bool {
    if !seconds.is_finite() {
        return false;
    }
    let ms = seconds * 1000.0;
    (1.0..=MAX_TIMEOUT_MS).contains(&ms)
}

/// One HTTP request's timeout in ms: `NOCAL_TIMEOUT`, the profile's
/// `timeout`, then 30 seconds.
pub fn request_timeout_ms(env: &Env, config_seconds: Option<f64>) -> Result<u64> {
    let Some(raw) = env.get("NOCAL_TIMEOUT").filter(|v| !v.is_empty()) else {
        return Ok((config_seconds.unwrap_or(DEFAULT_TIMEOUT_SECONDS) * 1000.0).round() as u64);
    };
    match crate::js::number(raw) {
        Some(seconds) if is_valid_timeout_seconds(seconds) => Ok((seconds * 1000.0).round() as u64),
        _ => Err(usage_error(format!("NOCAL_TIMEOUT {TIMEOUT_RULE}: {raw}"))),
    }
}

/// The folder for config and credentials: `NOCAL_CONFIG_DIR`, then
/// `$XDG_CONFIG_HOME/nocal`, then `%APPDATA%\nocal` on Windows, then
/// `~/.config/nocal`.
pub fn config_dir(env: &Env) -> PathBuf {
    if let Some(dir) = env_value(env, "NOCAL_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(xdg) = env_value(env, "XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("nocal");
    }
    if cfg!(windows)
        && let Some(appdata) = env_value(env, "APPDATA")
    {
        return PathBuf::from(appdata).join("nocal");
    }
    home_dir(env).join(".config").join("nocal")
}

/// The home folder, as `os.homedir()`: `HOME` (or `USERPROFILE` on Windows).
pub fn home_dir(env: &Env) -> PathBuf {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    env_value(env, key)
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .unwrap_or_default()
}

/// True when NOCAL_TOKEN must not be sent: `--api-url`, or a profile
/// `api_url` for another API, turns it off.
pub fn env_token_ignored_for(options: &UrlOptions) -> bool {
    if options.flag().is_some() {
        return true;
    }
    if env_value(options.env, "NOCAL_API_URL").is_some() {
        return false;
    }
    options.api_url_config.is_some_and(|c| c != DEFAULT_API_URL)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Env {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn https_rule() {
        assert_eq!(
            normalize_base_url("https://API.nocal.app/", "x").unwrap(),
            "https://api.nocal.app"
        );
        assert_eq!(
            normalize_base_url("http://localhost:8000", "x").unwrap(),
            "http://localhost:8000"
        );
        assert_eq!(
            normalize_base_url("http://127.0.0.1:9/api//", "x").unwrap(),
            "http://127.0.0.1:9/api"
        );
        assert_eq!(
            normalize_base_url("http://[::1]:9", "x").unwrap(),
            "http://[::1]:9"
        );
        assert_eq!(
            normalize_base_url("http://example.com", "--api-url")
                .unwrap_err()
                .message,
            "--api-url must use https. Plain http is allowed only for localhost and 127.0.0.1: http://example.com"
        );
        assert_eq!(
            normalize_base_url("nope", "S").unwrap_err().message,
            "S is not a valid URL: nope"
        );
        assert_eq!(
            normalize_base_url("ftp://x", "S").unwrap_err().message,
            "S must be an http or https URL: ftp://x"
        );
    }

    #[test]
    fn endpoints_precedence() {
        let e = env(&[]);
        let d = resolve_endpoints(&UrlOptions {
            api_url_flag: None,
            env: &e,
            api_url_config: None,
        })
        .unwrap();
        assert_eq!(
            d,
            Endpoints {
                api_url: DEFAULT_API_URL.into(),
                auth_url: DEFAULT_AUTH_URL.into()
            }
        );
        let e = env(&[("NOCAL_API_URL", "http://localhost:1")]);
        let o = UrlOptions {
            api_url_flag: Some("https://flag.example"),
            env: &e,
            api_url_config: Some("https://cfg.example"),
        };
        let r = resolve_endpoints(&o).unwrap();
        assert_eq!(r.api_url, "https://flag.example");
        assert_eq!(r.auth_url, "https://flag.example");
        assert!(env_token_ignored_for(&o));
        let o = UrlOptions {
            api_url_flag: Some(""),
            env: &e,
            api_url_config: None,
        };
        assert_eq!(resolve_endpoints(&o).unwrap().api_url, "http://localhost:1");
        assert!(!env_token_ignored_for(&o));
        let e = env(&[("NOCAL_AUTH_URL", "https://auth.example/")]);
        let o = UrlOptions {
            api_url_flag: None,
            env: &e,
            api_url_config: Some("https://cfg.example"),
        };
        let r = resolve_endpoints(&o).unwrap();
        assert_eq!(
            (r.api_url.as_str(), r.auth_url.as_str()),
            ("https://cfg.example", "https://auth.example")
        );
        assert!(env_token_ignored_for(&o));
    }

    #[test]
    fn timeout() {
        assert_eq!(request_timeout_ms(&env(&[]), None).unwrap(), 30_000);
        assert_eq!(request_timeout_ms(&env(&[]), Some(2.5)).unwrap(), 2_500);
        assert_eq!(
            request_timeout_ms(&env(&[("NOCAL_TIMEOUT", "0.001")]), Some(9.0)).unwrap(),
            1
        );
        assert_eq!(
            request_timeout_ms(&env(&[("NOCAL_TIMEOUT", "0")]), None)
                .unwrap_err()
                .message,
            "NOCAL_TIMEOUT must be a number of seconds from 0.001 to 2147483.647: 0"
        );
        assert!(request_timeout_ms(&env(&[("NOCAL_TIMEOUT", "2147484")]), None).is_err());
    }

    #[test]
    fn config_folder() {
        assert_eq!(
            config_dir(&env(&[
                ("NOCAL_CONFIG_DIR", "/a"),
                ("XDG_CONFIG_HOME", "/b")
            ])),
            PathBuf::from("/a")
        );
        assert_eq!(
            config_dir(&env(&[("XDG_CONFIG_HOME", "/b")])),
            PathBuf::from("/b/nocal")
        );
        if !cfg!(windows) {
            assert_eq!(
                config_dir(&env(&[("HOME", "/h")])),
                PathBuf::from("/h/.config/nocal")
            );
        }
    }

    #[test]
    fn loopback() {
        assert!(is_loopback_host("127.10.0.1"));
        assert!(is_loopback_host("LOCALHOST"));
        assert!(!is_loopback_host("127.0.0.1.example.com"));
        assert!(!is_loopback_host("10.0.0.1"));
    }
}
