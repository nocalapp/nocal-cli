//! The session (port of `src/auth/session.ts` and the refresh half of
//! `src/auth/oauth.ts`): gives the API client a bearer token, and refreshes
//! a saved login when it is about to expire or the API answers 401.

use super::store::{FileTokenStore, StoredTokens, TokenUpdate};
use crate::config::{legacy_auth_url, normalize_base_url, token_url};
use crate::errors::{CliError, Result, api_error, auth_error};
use crate::http::{SendError, network_error, read_error, send_raw};
use serde_json::Value;
use std::io::Read;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Refresh this long before the access token expires.
const EXPIRY_MARGIN_MS: f64 = 60_000.0;
/// After the auth server rejects our refresh token, re-read the store this
/// many times, this far apart: another process may be saving a new one.
const ROTATION_RETRIES: usize = 5;
const ROTATION_RETRY_DELAY: Duration = Duration::from_millis(200);
const CLIENT_ID: &str = "nocal-cli";

pub const ENV_TOKEN_IGNORED: &str = "NOCAL_TOKEN is ignored with --api-url or a profile api_url. Set NOCAL_API_URL instead, or run `nocal login`.";

pub fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

/// Where the token comes from.
pub enum Session {
    /// `NOCAL_TOKEN`: never refreshed.
    Env(String),
    /// A saved login in `credentials.json`.
    Stored(StoredSession),
}

pub struct StoredSession {
    pub api_url: String,
    pub env_token_ignored: bool,
    pub store: FileTokenStore,
    pub profile: String,
    pub user_agent: String,
    pub timeout_ms: u64,
}

impl Session {
    pub fn is_env(&self) -> bool {
        matches!(self, Session::Env(_))
    }

    pub fn get_access_token(&self) -> Result<String> {
        match self {
            Session::Env(token) => Ok(token.clone()),
            Session::Stored(s) => s.get_access_token(),
        }
    }

    /// A new access token after a 401, or `None` if refresh is not possible.
    pub fn refresh_after_unauthorized(&self, rejected: &str) -> Result<Option<String>> {
        match self {
            Session::Env(_) => Ok(None),
            Session::Stored(s) => s.refresh_after_unauthorized(rejected),
        }
    }

    /// The scopes the saved login was granted, when known.
    pub fn granted_scopes(&self) -> Option<Vec<String>> {
        match self {
            Session::Env(_) => None,
            Session::Stored(s) => {
                let tokens = s.store.get(&s.api_url).ok()??;
                let scope = tokens.get("scope")?.as_str()?.trim().to_string();
                if scope.is_empty() {
                    None
                } else {
                    Some(scope.split_whitespace().map(str::to_string).collect())
                }
            }
        }
    }
}

fn str_field<'a>(tokens: &'a StoredTokens, key: &str) -> Option<&'a str> {
    tokens.get(key).and_then(Value::as_str)
}

/// JS truthiness of a saved string field.
fn has(tokens: &StoredTokens, key: &str) -> bool {
    crate::js::truthy(tokens.get(key))
}

impl StoredSession {
    fn load(&self) -> Result<StoredTokens> {
        if let Some(tokens) = self.store.get(&self.api_url)? {
            return Ok(tokens);
        }
        let named = self.profile != "default";
        let place = if named {
            format!("{} in profile {}", self.api_url, self.profile)
        } else {
            self.api_url.clone()
        };
        let login = if named {
            format!("nocal login --profile {}", self.profile)
        } else {
            "nocal login".into()
        };
        Err(auth_error(
            if self.env_token_ignored {
                format!("Not logged in to {place}. {ENV_TOKEN_IGNORED}")
            } else {
                format!("Not logged in to {place}. Run `{login}`, or set NOCAL_TOKEN.")
            },
            "auth_required",
        ))
    }

    fn get_access_token(&self) -> Result<String> {
        let tokens = self.load()?;
        if has(&tokens, "refresh_token")
            && let Some(expires_at) = tokens.get("expires_at").and_then(Value::as_f64)
            && now_ms() >= expires_at - EXPIRY_MARGIN_MS
        {
            return self.refresh(&tokens);
        }
        Ok(access_token(&tokens))
    }

    fn refresh_after_unauthorized(&self, rejected: &str) -> Result<Option<String>> {
        let Some(tokens) = self.store.get(&self.api_url)? else {
            return Ok(None);
        };
        let current = access_token(&tokens);
        if current != rejected {
            return Ok(Some(current));
        }
        if !has(&tokens, "refresh_token") {
            return Ok(None);
        }
        self.refresh(&tokens).map(Some)
    }

    fn refresh(&self, tokens: &StoredTokens) -> Result<String> {
        let refresh_token = str_field(tokens, "refresh_token")
            .unwrap_or_default()
            .to_string();
        let auth_url = match saved_auth_url(tokens)? {
            Some(url) => url,
            None => legacy_auth_url(&self.api_url),
        };
        // A refresh rotates the refresh token on the server. If we cannot
        // save the new one, the login would be dead, so check first.
        self.store.assert_writable()?;
        match refresh_tokens(
            &token_url(&auth_url),
            &refresh_token,
            &self.user_agent,
            self.timeout_ms,
        ) {
            Ok(response) => {
                let mut next = to_stored_tokens(&response, now_ms(), Some(&refresh_token));
                let access = next
                    .iter()
                    .find(|(k, _)| k == "access_token")
                    .and_then(|(_, v)| v.as_ref())
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                next.push(("auth_url".into(), Some(Value::String(auth_url))));
                self.store.set(&self.api_url, &next)?;
                Ok(access)
            }
            Err(RefreshError::OAuth) => {
                if let Some(latest) = self.wait_for_rotation(&refresh_token)? {
                    return Ok(access_token(&latest));
                }
                Err(auth_error(
                    "Your nocal login has expired. Run `nocal login`.",
                    "auth_expired",
                ))
            }
            Err(RefreshError::Other(err)) => Err(err),
        }
    }

    fn wait_for_rotation(&self, used: &str) -> Result<Option<StoredTokens>> {
        for attempt in 0..=ROTATION_RETRIES {
            if attempt > 0 {
                std::thread::sleep(ROTATION_RETRY_DELAY);
            }
            let Some(latest) = self.store.get(&self.api_url)? else {
                return Ok(None);
            };
            if has(&latest, "refresh_token") && str_field(&latest, "refresh_token") != Some(used) {
                return Ok(Some(latest));
            }
        }
        Ok(None)
    }
}

fn access_token(tokens: &StoredTokens) -> String {
    tokens
        .get("access_token")
        .map(crate::js::to_js_string)
        .unwrap_or_else(|| "undefined".into())
}

/// The auth server a saved login came from, checked like a configured URL.
pub fn saved_auth_url(tokens: &StoredTokens) -> Result<Option<String>> {
    match str_field(tokens, "auth_url") {
        Some(url) if !url.is_empty() => {
            normalize_base_url(url, "The auth_url saved with this login").map(Some)
        }
        _ => Ok(None),
    }
}

/// The new saved fields from a token response. `None` removes a field.
pub fn to_stored_tokens(
    response: &serde_json::Map<String, Value>,
    now: f64,
    previous_refresh: Option<&str>,
) -> TokenUpdate {
    let field = |k: &str| response.get(k).filter(|v| !v.is_null()).cloned();
    let expires_at = response
        .get("expires_in")
        .and_then(Value::as_f64)
        .map(|s| crate::js::json_number(now + s * 1000.0));
    let refresh =
        field("refresh_token").or_else(|| previous_refresh.map(|r| Value::String(r.into())));
    let scope = response
        .get("scope")
        .filter(|v| crate::js::truthy(Some(v)))
        .cloned();
    vec![
        ("access_token".into(), field("access_token")),
        (
            "token_type".into(),
            Some(field("token_type").unwrap_or_else(|| Value::String("Bearer".into()))),
        ),
        ("expires_at".into(), expires_at),
        ("refresh_token".into(), refresh),
        ("scope".into(), scope),
    ]
}

enum RefreshError {
    /// The server refused these credentials (RFC 6749 section 5.2).
    OAuth,
    Other(CliError),
}

/// `application/x-www-form-urlencoded`, as URLSearchParams writes it.
fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        out.append_pair(k, v);
    }
    out.finish()
}

fn refresh_tokens(
    token_url: &str,
    refresh_token: &str,
    user_agent: &str,
    timeout_ms: u64,
) -> std::result::Result<serde_json::Map<String, Value>, RefreshError> {
    let body = form_encode(&[
        ("grant_type", "refresh_token"),
        ("client_id", CLIENT_ID),
        ("refresh_token", refresh_token),
    ]);
    let headers = vec![
        (
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
        ("Accept".to_string(), "application/json".to_string()),
        ("User-Agent".to_string(), user_agent.to_string()),
    ];
    let other = RefreshError::Other;
    let mut raw = send_raw(
        "POST",
        token_url,
        &headers,
        Some(body.into_bytes()),
        timeout_ms,
        false,
    )
    .map_err(|e| other(network_error(token_url, e)))?;
    if matches!(raw.status, 301 | 302 | 303 | 307 | 308) {
        return Err(other(network_error_redirect()));
    }
    let mut bytes = Vec::new();
    raw.body
        .read_to_end(&mut bytes)
        .map_err(|e| other(read_error(token_url, &e)))?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let body: Option<Value> = if text.is_empty() {
        None
    } else {
        serde_json::from_str(text).ok()
    };
    let ok = (200..300).contains(&raw.status);
    if !ok {
        if matches!(raw.status, 400 | 401)
            && body
                .as_ref()
                .and_then(|b| b.get("error"))
                .is_some_and(Value::is_string)
        {
            return Err(RefreshError::OAuth);
        }
        let message = if raw.status >= 500 {
            format!(
                "The nocal auth server is unavailable (HTTP {} from {token_url}). Try again later.",
                raw.status
            )
        } else {
            format!(
                "The nocal auth server returned an unexpected response (HTTP {} from {token_url}).",
                raw.status
            )
        };
        return Err(other(api_error(message, Some(raw.status))));
    }
    match body {
        Some(Value::Object(map)) if map.get("access_token").is_some_and(Value::is_string) => {
            Ok(map)
        }
        _ => Err(other(auth_error(
            "The nocal auth server returned a token response without an access token.",
            "auth_failed",
        ))),
    }
}

fn network_error_redirect() -> CliError {
    let mut err = network_error("", SendError::Other(String::new()));
    err.message = "The auth server answered with a redirect, which nocal does not follow.".into();
    err
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::store::credentials_path;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;

    fn temp_store(profile: &str) -> (PathBuf, FileTokenStore) {
        let dir = std::env::temp_dir().join(format!(
            "nocal-session-{}",
            crate::private_file::random_hex(6)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = credentials_path(&dir);
        (path.clone(), FileTokenStore::new(path, profile))
    }

    /// A one-shot HTTP server on 127.0.0.1 that answers each request in
    /// turn and returns what it got.
    fn serve(answers: Vec<(u16, &'static str)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for (status, body) in answers {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.to_lowercase().starts_with("content-length:") {
                        length = line[15..].trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                let mut body_in = vec![0; length];
                reader.read_exact(&mut body_in).unwrap();
                seen.push(format!(
                    "{}{}",
                    head.lines().next().unwrap(),
                    String::from_utf8_lossy(&body_in)
                ));
                let mut stream = stream;
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            seen
        });
        (url, handle)
    }

    fn session(api_url: &str, store: FileTokenStore) -> Session {
        Session::Stored(StoredSession {
            api_url: api_url.into(),
            env_token_ignored: false,
            store,
            profile: "default".into(),
            user_agent: "test".into(),
            timeout_ms: 5_000,
        })
    }

    #[test]
    fn env_token_never_refreshes() {
        let s = Session::Env("t".into());
        assert_eq!(s.get_access_token().unwrap(), "t");
        assert_eq!(s.refresh_after_unauthorized("t").unwrap(), None);
        assert!(s.is_env());
    }

    #[test]
    fn not_logged_in_messages() {
        let (_, store) = temp_store("work");
        let s = Session::Stored(StoredSession {
            api_url: "https://api.nocal.app".into(),
            env_token_ignored: false,
            store,
            profile: "work".into(),
            user_agent: "t".into(),
            timeout_ms: 1000,
        });
        let err = s.get_access_token().unwrap_err();
        assert_eq!(err.code, "auth_required");
        assert_eq!(err.exit_code, 3);
        assert_eq!(
            err.message,
            "Not logged in to https://api.nocal.app in profile work. Run `nocal login --profile work`, or set NOCAL_TOKEN."
        );
    }

    #[test]
    fn refreshes_an_expired_login_and_saves_it() {
        let (url, server) = serve(vec![(
            200,
            r#"{"access_token":"new","expires_in":3600,"scope":""}"#,
        )]);
        let (path, store) = temp_store("default");
        std::fs::write(
            &path,
            json!({"version": 1, "hosts": {&url: {"access_token": "old", "refresh_token": "r1", "expires_at": 1, "user": {"id": 1}}}}).to_string(),
        )
        .unwrap();
        let s = session(&url, store);
        assert_eq!(s.get_access_token().unwrap(), "new");
        let seen = server.join().unwrap();
        assert_eq!(
            seen[0],
            "POST /oauth/token/ HTTP/1.1grant_type=refresh_token&client_id=nocal-cli&refresh_token=r1"
        );
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let entry = &saved["hosts"][&url];
        assert_eq!(entry["access_token"], "new");
        assert_eq!(entry["refresh_token"], "r1", "keeps the old refresh token");
        assert_eq!(entry["token_type"], "Bearer");
        assert_eq!(entry["auth_url"], json!(url));
        assert_eq!(entry["user"], json!({"id": 1}));
        assert!(entry.get("scope").is_none());
        assert!(entry["expires_at"].as_f64().unwrap() > now_ms());
    }

    #[test]
    fn refused_refresh_is_auth_expired() {
        let (url, server) = serve(vec![(400, r#"{"error":"invalid_grant"}"#)]);
        let (path, store) = temp_store("default");
        std::fs::write(
            &path,
            json!({"version": 1, "hosts": {&url: {"access_token": "old", "refresh_token": "r1"}}})
                .to_string(),
        )
        .unwrap();
        let s = session(&url, store);
        let err = s.refresh_after_unauthorized("old").unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            (
                "auth_expired",
                "Your nocal login has expired. Run `nocal login`."
            )
        );
        server.join().unwrap();
    }

    #[test]
    fn auth_server_errors() {
        let (url, server) = serve(vec![(503, "<html>"), (302, "")]);
        let (path, store) = temp_store("default");
        std::fs::write(
            &path,
            json!({"version": 1, "hosts": {&url: {"access_token": "old", "refresh_token": "r1"}}})
                .to_string(),
        )
        .unwrap();
        let s = session(&url, store);
        let err = s.refresh_after_unauthorized("old").unwrap_err();
        assert_eq!(
            err.message,
            format!(
                "The nocal auth server is unavailable (HTTP 503 from {url}/oauth/token/). Try again later."
            )
        );
        assert_eq!(err.code, "api_error");
        let err = s.refresh_after_unauthorized("old").unwrap_err();
        assert_eq!(
            err.message,
            "The auth server answered with a redirect, which nocal does not follow."
        );
        assert_eq!(err.code, "network_error");
        server.join().unwrap();
    }

    #[test]
    fn another_process_already_refreshed() {
        let (path, store) = temp_store("default");
        std::fs::write(
            &path,
            json!({"version": 1, "hosts": {"http://127.0.0.1:1": {"access_token": "fresh"}}})
                .to_string(),
        )
        .unwrap();
        let s = session("http://127.0.0.1:1", store);
        assert_eq!(
            s.refresh_after_unauthorized("stale").unwrap().as_deref(),
            Some("fresh")
        );
        assert_eq!(
            s.refresh_after_unauthorized("fresh").unwrap(),
            None,
            "no refresh token"
        );
    }

    #[test]
    fn unreachable_auth_server() {
        let (path, store) = temp_store("default");
        // Port 9 on loopback: nothing listens.
        std::fs::write(&path, json!({"version": 1, "hosts": {"http://127.0.0.1:9": {"access_token": "a", "refresh_token": "r"}}}).to_string()).unwrap();
        let err = session("http://127.0.0.1:9", store)
            .refresh_after_unauthorized("a")
            .unwrap_err();
        assert_eq!(err.code, "network_error");
        assert_eq!(
            err.message,
            "Could not reach http://127.0.0.1:9/oauth/token/: fetch failed (ECONNREFUSED)"
        );
    }
}
