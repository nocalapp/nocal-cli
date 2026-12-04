//! The OAuth client (port of `src/auth/oauth.ts`): the authorize URL, the
//! code exchange, refresh and revoke. The CLI is a public client with no
//! secret; PKCE protects the code exchange.
//!
//! The CLI does not send `scope` in the authorize request. The auth server
//! then grants the default scopes it sets for the `nocal-cli` client, which
//! include `agent:run` (for `nocal ask`) on an API that has it. Naming a
//! scope an older auth server does not know would fail the whole login.

use crate::errors::{CliError, EXIT_AUTH, Result, api_error, auth_error, strip_control};
use crate::http::{SendError, network_error, read_error, send_raw};
use serde_json::{Map, Value};
use std::io::Read;

/// The CLI's public OAuth client id.
pub const CLIENT_ID: &str = "nocal-cli";

/// The OAuth endpoints under an auth server base URL.
pub fn authorize_url(auth_url: &str) -> String {
    format!("{auth_url}/oauth/authorize/")
}

pub fn revoke_url(auth_url: &str) -> String {
    format!("{auth_url}/oauth/revoke_token/")
}

/// Where token requests go, and how.
#[derive(Debug, Clone)]
pub struct TokenClient {
    pub token_url: String,
    pub revoke_url: String,
    pub user_agent: String,
    pub timeout_ms: u64,
}

impl TokenClient {
    pub fn for_auth_url(auth_url: &str, user_agent: &str, timeout_ms: u64) -> TokenClient {
        TokenClient {
            token_url: crate::config::token_url(auth_url),
            revoke_url: revoke_url(auth_url),
            user_agent: user_agent.to_string(),
            timeout_ms,
        }
    }
}

/// The authorize URL for a browser login, as `URL.searchParams.set` builds it.
pub fn build_authorize_url(
    authorize: &str,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> String {
    let mut url = url::Url::parse(authorize).expect("authorize URL is checked");
    // searchParams.set replaces a parameter the base URL already has.
    let keys = [
        "response_type",
        "client_id",
        "redirect_uri",
        "state",
        "code_challenge",
        "code_challenge_method",
    ];
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| !keys.contains(&k.as_ref()))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut query = url.query_pairs_mut();
        query.clear();
        query.extend_pairs(kept);
        query.append_pair("response_type", "code");
        query.append_pair("client_id", CLIENT_ID);
        query.append_pair("redirect_uri", redirect_uri);
        query.append_pair("state", state);
        query.append_pair("code_challenge", code_challenge);
        query.append_pair("code_challenge_method", "S256");
    }
    url.to_string()
}

/// How a token request can fail.
#[derive(Debug)]
pub enum TokenError {
    /// The server refused these credentials (RFC 6749 section 5.2).
    OAuth {
        error: String,
        description: Option<String>,
        status: u16,
    },
    Other(CliError),
}

impl TokenError {
    /// The error to print: an OAuth refusal is `auth_failed` (exit 3).
    pub fn into_cli_error(self) -> CliError {
        match self {
            TokenError::OAuth {
                error,
                description,
                status,
            } => {
                let description = description
                    .filter(|d| !d.is_empty())
                    .map(|d| format!(" ({})", strip_control(&d)))
                    .unwrap_or_default();
                CliError::new(
                    format!(
                        "The nocal auth server refused the request: {}{description}",
                        strip_control(&error)
                    ),
                    "auth_failed",
                    EXIT_AUTH,
                )
                .with_status(status)
            }
            TokenError::Other(err) => err,
        }
    }
}

/// `application/x-www-form-urlencoded`, as URLSearchParams writes it.
pub fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        out.append_pair(k, v);
    }
    out.finish()
}

fn form_headers(user_agent: &str) -> Vec<(String, String)> {
    vec![
        (
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
        ("Accept".to_string(), "application/json".to_string()),
        ("User-Agent".to_string(), user_agent.to_string()),
    ]
}

/// A redirect is never followed: the body holds a code or a token.
fn redirect_error() -> CliError {
    let mut err = network_error("", SendError::Other(String::new()));
    err.message = "The auth server answered with a redirect, which nocal does not follow.".into();
    err
}

/// POST a form to the token endpoint and return the token response.
pub fn token_request(
    client: &TokenClient,
    form: &[(&str, &str)],
) -> std::result::Result<Map<String, Value>, TokenError> {
    let other = TokenError::Other;
    let url = &client.token_url;
    let mut raw = send_raw(
        "POST",
        url,
        &form_headers(&client.user_agent),
        Some(form_encode(form).into_bytes()),
        client.timeout_ms,
    )
    .map_err(|e| other(network_error(url, e)))?;
    if matches!(raw.status, 301 | 302 | 303 | 307 | 308) {
        return Err(other(redirect_error()));
    }
    let mut bytes = Vec::new();
    raw.body
        .read_to_end(&mut bytes)
        .map_err(|e| other(read_error(url, &e)))?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let body: Option<Value> = if text.is_empty() {
        None
    } else {
        crate::js::parse(text)
    };
    if !(200..300).contains(&raw.status) {
        // Only a 400 or 401 with an OAuth error body is the server refusing
        // these credentials. Anything else means the auth server is not
        // working right now.
        if matches!(raw.status, 400 | 401)
            && let Some(Value::String(error)) = body.as_ref().and_then(|b| b.get("error"))
        {
            let description = body
                .as_ref()
                .and_then(|b| b.get("error_description"))
                .and_then(Value::as_str)
                .map(str::to_string);
            return Err(TokenError::OAuth {
                error: error.clone(),
                description,
                status: raw.status,
            });
        }
        let message = if raw.status >= 500 {
            format!(
                "The nocal auth server is unavailable (HTTP {} from {url}). Try again later.",
                raw.status
            )
        } else {
            format!(
                "The nocal auth server returned an unexpected response (HTTP {} from {url}).",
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

/// Trade an authorization code for tokens.
pub fn exchange_code(
    client: &TokenClient,
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
) -> Result<Map<String, Value>> {
    token_request(
        client,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", CLIENT_ID),
            ("code", code),
            ("code_verifier", code_verifier),
            ("redirect_uri", redirect_uri),
        ],
    )
    .map_err(TokenError::into_cli_error)
}

/// Refresh tokens rotate: the answer carries a new refresh token.
pub fn refresh_tokens(
    client: &TokenClient,
    refresh_token: &str,
) -> std::result::Result<Map<String, Value>, TokenError> {
    token_request(
        client,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", CLIENT_ID),
            ("refresh_token", refresh_token),
        ],
    )
}

/// Revoke a token (RFC 7009). False on any failure; logout goes on regardless.
pub fn revoke_token(client: &TokenClient, token: &str, hint: &str) -> bool {
    let body = form_encode(&[
        ("token", token),
        ("token_type_hint", hint),
        ("client_id", CLIENT_ID),
    ]);
    let Ok(mut raw) = send_raw(
        "POST",
        &client.revoke_url,
        &form_headers(&client.user_agent),
        Some(body.into_bytes()),
        client.timeout_ms,
    ) else {
        return false;
    };
    // Read the body so the connection is released; its content does not matter.
    let mut sink = Vec::new();
    let _ = raw.body.read_to_end(&mut sink);
    (200..300).contains(&raw.status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorize_url_has_pkce_and_no_scope() {
        let url = build_authorize_url(
            "https://auth.nocal.app/oauth/authorize/",
            "http://127.0.0.1:5000/callback",
            "st",
            "ch",
        );
        assert_eq!(
            url,
            "https://auth.nocal.app/oauth/authorize/?response_type=code&client_id=nocal-cli&redirect_uri=http%3A%2F%2F127.0.0.1%3A5000%2Fcallback&state=st&code_challenge=ch&code_challenge_method=S256"
        );
    }

    #[test]
    fn oauth_refusal_message() {
        let err = TokenError::OAuth {
            error: "invalid_grant".into(),
            description: Some("bad\ncode".into()),
            status: 400,
        }
        .into_cli_error();
        assert_eq!(
            err.message,
            "The nocal auth server refused the request: invalid_grant (bad code)"
        );
        assert_eq!(
            (err.code, err.exit_code, err.status),
            ("auth_failed", 3, Some(400))
        );
    }
}
