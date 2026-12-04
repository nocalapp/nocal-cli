//! Exit codes, error codes and `CliError` (port of `src/errors.ts`).
//!
//! Exit codes and error codes are a public contract: add new ones, never
//! change the meaning of an existing one.

use serde_json::{Map, Value};
use std::fmt;

/// The command worked.
pub const EXIT_OK: i32 = 0;
/// An unexpected error.
pub const EXIT_ERROR: i32 = 1;
/// Bad arguments or flags.
pub const EXIT_USAGE: i32 = 2;
/// Not logged in, the login failed, or the API answered 401.
pub const EXIT_AUTH: i32 = 3;
/// The API answered with an error status (4xx or 5xx, except 401).
pub const EXIT_API: i32 = 4;
/// The CLI could not reach the API or the auth server.
pub const EXIT_NETWORK: i32 = 5;
/// A write was refused because the data changed since it was read.
pub const EXIT_CONFLICT: i32 = 6;

/// An error the CLI expects. `main` prints it and exits with `exit_code`.
#[derive(Debug, Clone, PartialEq)]
pub struct CliError {
    pub message: String,
    pub code: &'static str,
    pub exit_code: i32,
    /// HTTP status, when the error came from an HTTP response.
    pub status: Option<u16>,
    /// The API's error body, when there was one. Printed as `details`.
    pub details: Option<Box<Value>>,
    /// More fields for the JSON error object, such as `current_last_modified`.
    /// Boxed to keep `Result<T, CliError>` small.
    pub fields: Box<Map<String, Value>>,
    /// Exit with the code and print nothing more (`SilentExit`).
    pub silent: bool,
}

impl CliError {
    pub fn new(message: impl Into<String>, code: &'static str, exit_code: i32) -> Self {
        CliError {
            message: message.into(),
            code,
            exit_code,
            status: None,
            details: None,
            fields: Box::default(),
            silent: false,
        }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub fn with_details(mut self, details: Option<Value>) -> Self {
        self.details = details.map(Box::new);
        self
    }

    pub fn with_field(mut self, key: &str, value: Value) -> Self {
        self.fields.insert(key.to_string(), value);
        self
    }

    /// Exit with a code without printing anything more.
    pub fn silent_exit(exit_code: i32) -> Self {
        let mut err = CliError::new(format!("exit {exit_code}"), "error", exit_code);
        err.silent = true;
        err
    }

    /// The JSON error object: `code` and `message` always, `status` and
    /// `details` when they apply, then the extra fields.
    pub fn to_json(&self) -> Value {
        let mut payload = Map::new();
        payload.insert("code".into(), Value::String(self.code.into()));
        payload.insert("message".into(), Value::String(self.message.clone()));
        if let Some(status) = self.status {
            payload.insert("status".into(), Value::from(status));
        }
        if let Some(details) = self.details.as_deref() {
            payload.insert("details".into(), details.clone());
        }
        for (key, value) in self.fields.iter() {
            if !payload.contains_key(key) {
                payload.insert(key.clone(), value.clone());
            }
        }
        let mut outer = Map::new();
        outer.insert("error".into(), Value::Object(payload));
        Value::Object(outer)
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

pub type Result<T> = std::result::Result<T, CliError>;

pub fn usage_error(message: impl Into<String>) -> CliError {
    CliError::new(message, "usage", EXIT_USAGE)
}

pub fn auth_error(message: impl Into<String>, code: &'static str) -> CliError {
    CliError::new(message, code, EXIT_AUTH)
}

/// An unexpected error (`error`, exit 1).
pub fn plain_error(message: impl Into<String>) -> CliError {
    CliError::new(message, "error", EXIT_ERROR)
}

/// An API error that did not come with an error status (a body that is not JSON).
pub fn api_error(message: impl Into<String>, status: Option<u16>) -> CliError {
    let mut err = CliError::new(message, "api_error", EXIT_API);
    err.status = status;
    err
}

/// Map an HTTP error status: 401 is `auth_required`, 429 is `rate_limited`,
/// the rest are `api_error`.
pub fn http_status_error(
    status: u16,
    message: impl Into<String>,
    details: Option<Value>,
) -> CliError {
    let (code, exit) = match status {
        401 => ("auth_required", EXIT_AUTH),
        429 => ("rate_limited", EXIT_API),
        _ => ("api_error", EXIT_API),
    };
    CliError::new(message, code, exit)
        .with_status(status)
        .with_details(details)
}

/// One API error: from the drf-standardized `errors` list, or the flat agent
/// body `{"error_code","message",...}`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApiErrorItem {
    pub code: Option<Value>,
    pub detail: Option<Value>,
    pub details: Option<Value>,
}

/// The first error of an API error body. Reads both shapes.
pub fn first_api_error(body: Option<&Value>) -> Option<ApiErrorItem> {
    let record = body?.as_object()?;
    if let Some(Value::Array(errors)) = record.get("errors")
        && let Some(Value::Object(first)) = errors.first()
    {
        return Some(ApiErrorItem {
            code: first.get("code").cloned(),
            detail: first.get("detail").cloned(),
            details: first.get("details").cloned(),
        });
    }
    let code = record.get("error_code")?.as_str()?.to_string();
    let detail = match record.get("message") {
        Some(Value::String(m)) => m.clone(),
        _ => code.clone(),
    };
    let rest: Map<String, Value> = record
        .iter()
        .filter(|(k, _)| k.as_str() != "error_code" && k.as_str() != "message")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Some(ApiErrorItem {
        code: Some(Value::String(code)),
        detail: Some(Value::String(detail)),
        details: Some(Value::Object(rest)),
    })
}

/// The same error with a new message (`withMessage`): the code, exit
/// code, status, details and extra fields stay.
pub fn with_message(err: &CliError, message: impl Into<String>) -> CliError {
    let mut out = err.clone();
    out.message = message.into();
    out
}

/// A `conflict` error: the API refused a write because the data changed.
pub fn conflict_error(
    message: impl Into<String>,
    current_last_modified: Option<String>,
    details: Option<Value>,
) -> CliError {
    CliError::new(message, "conflict", EXIT_CONFLICT)
        .with_status(409)
        .with_details(details)
        .with_field(
            "current_last_modified",
            current_last_modified
                .map(Value::String)
                .unwrap_or(Value::Null),
        )
}

/// Turn an HTTP 409 `content_conflict` into a `conflict` error. `None` for
/// any other error.
pub fn to_conflict_error(
    err: &CliError,
    message: impl Fn(Option<&str>) -> String,
) -> Option<CliError> {
    if err.status != Some(409) {
        return None;
    }
    let item = first_api_error(err.details.as_deref())?;
    if item.code.as_ref().and_then(Value::as_str) != Some("content_conflict") {
        return None;
    }
    let current = item
        .details
        .as_ref()
        .and_then(|d| d.get("current_last_modified"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let shown = current.as_deref().map(strip_control);
    Some(conflict_error(
        message(shown.as_deref()),
        current,
        err.details.as_deref().cloned(),
    ))
}

/// C0/C1 controls, line and paragraph separators, and bidi overrides and isolates.
fn unsafe_char(c: char, keep_tab_newline: bool) -> bool {
    if keep_tab_newline && (c == '\t' || c == '\n') {
        return false;
    }
    matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Drop control characters from one-line text a server sent: tab and line
/// breaks become spaces, other controls and bidi marks go.
pub fn strip_control(text: &str) -> String {
    text.chars()
        .map(|c| {
            if matches!(c, '\t' | '\n' | '\r') {
                ' '
            } else {
                c
            }
        })
        .filter(|&c| !unsafe_char(c, false))
        .collect()
}

/// Make multi-line text safe for a terminal. Keeps tabs and newlines.
pub fn sanitize_body(text: &str) -> String {
    text.chars().filter(|&c| !unsafe_char(c, true)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strip_control_drops_escapes_and_bidi() {
        assert_eq!(strip_control("a\tb\nc\rd"), "a b c d");
        assert_eq!(
            strip_control("x\u{1b}[31my\u{202e}z\u{7f}\u{85}"),
            "x[31myz"
        );
        assert_eq!(sanitize_body("a\tb\nc\r\u{1b}d\u{2066}"), "a\tb\ncd");
    }

    #[test]
    fn error_json_has_code_message_then_status_details_fields() {
        let err = http_status_error(400, "HTTP 400: bad", Some(json!({"a": 1})))
            .with_field("extra", json!(true));
        assert_eq!(
            serde_json::to_string(&err.to_json()).unwrap(),
            r#"{"error":{"code":"api_error","message":"HTTP 400: bad","status":400,"details":{"a":1},"extra":true}}"#
        );
        let plain = usage_error("nope").to_json();
        assert_eq!(
            plain,
            json!({"error": {"code": "usage", "message": "nope"}})
        );
    }

    #[test]
    fn status_maps_to_codes() {
        assert_eq!(http_status_error(401, "", None).code, "auth_required");
        assert_eq!(http_status_error(401, "", None).exit_code, EXIT_AUTH);
        assert_eq!(http_status_error(429, "", None).code, "rate_limited");
        assert_eq!(http_status_error(429, "", None).exit_code, EXIT_API);
        assert_eq!(http_status_error(404, "", None).code, "api_error");
    }

    #[test]
    fn first_api_error_reads_both_shapes() {
        let drf =
            json!({"type": "client_error", "errors": [{"code": "x", "detail": "d", "attr": null}]});
        let item = first_api_error(Some(&drf)).unwrap();
        assert_eq!(item.code, Some(json!("x")));
        assert_eq!(item.detail, Some(json!("d")));
        let flat = json!({"error_code": "insufficient_scope", "missing_scopes": ["a"]});
        let item = first_api_error(Some(&flat)).unwrap();
        assert_eq!(item.detail, Some(json!("insufficient_scope")));
        assert_eq!(item.details, Some(json!({"missing_scopes": ["a"]})));
        assert!(first_api_error(Some(&json!([1]))).is_none());
        assert!(first_api_error(Some(&json!({"detail": "x"}))).is_none());
    }

    #[test]
    fn conflict_error_carries_current_value() {
        let details = json!({"errors": [{"code": "content_conflict", "details": {"current_last_modified": "T2\u{1b}"}}]});
        let err = http_status_error(409, "HTTP 409", Some(details));
        let conflict = to_conflict_error(&err, |c| format!("now {}", c.unwrap_or("?"))).unwrap();
        assert_eq!(conflict.code, "conflict");
        assert_eq!(conflict.exit_code, EXIT_CONFLICT);
        assert_eq!(conflict.message, "now T2");
        assert_eq!(conflict.fields["current_last_modified"], json!("T2\u{1b}"));
        assert!(to_conflict_error(&http_status_error(409, "", None), |_| String::new()).is_none());
    }
}
