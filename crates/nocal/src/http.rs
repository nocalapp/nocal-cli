//! The API client (port of `src/http.ts`): User-Agent, bearer token,
//! timeout, the host guard, the approve guard, and refresh on 401 then one
//! retry. Blocking, on ureq.

use crate::auth::session::Session;
use crate::config::LONG_TIMEOUT_SECONDS;
use crate::errors::{
    CliError, EXIT_API, EXIT_NETWORK, Result, api_error, first_api_error, http_status_error,
    usage_error,
};
use crate::guard::assert_not_approve_route;
use serde_json::Value;
use std::io::Read;
use std::time::Duration;
use url::Url;

pub const HTTP_METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `nocal-cli/0.2.3 (darwin; rust)`. The platform uses Node's names.
pub fn user_agent() -> String {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    format!("nocal-cli/{VERSION} ({platform}; rust)")
}

/// What a request sends as its body.
#[derive(Debug, Clone, Default)]
pub enum RequestBody {
    #[default]
    None,
    /// Sent as JSON.
    Json(Value),
    /// Sent as is, with a JSON content type.
    Raw(String),
    /// A multipart form: content type (with boundary) and bytes.
    Multipart {
        content_type: String,
        bytes: Vec<u8>,
    },
}

#[derive(Debug, Clone)]
pub struct ApiRequest {
    pub method: String,
    /// A path such as `/me/`, or a full URL under the API (a `next` link).
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: RequestBody,
    /// Read the body as bytes, for a file download.
    pub binary: bool,
    /// With `binary`: leave a successful, non-JSON body unread in `stream`.
    pub stream: bool,
    /// Do not refresh the login and retry on a 401.
    pub no_refresh: bool,
    /// A file upload or download: the timeout is at least 10 minutes.
    pub long: bool,
    /// Extra headers (`nocal api -H`). Never Authorization.
    pub headers: Vec<(String, String)>,
}

impl ApiRequest {
    pub fn new(method: &str, path: impl Into<String>) -> Self {
        ApiRequest {
            method: method.to_string(),
            path: path.into(),
            query: Vec::new(),
            body: RequestBody::None,
            binary: false,
            stream: false,
            no_refresh: false,
            long: false,
            headers: Vec::new(),
        }
    }
}

pub struct ApiResponse {
    pub url: String,
    pub status: u16,
    pub ok: bool,
    pub content_type: String,
    pub text: String,
    /// The parsed body if it was JSON.
    pub data: Option<Value>,
    /// The raw body, for a `binary` request.
    pub bytes: Option<Vec<u8>>,
    /// The unread body, for a `stream` request with a successful, non-JSON answer.
    pub stream: Option<Box<dyn Read>>,
    /// The reason phrase, such as "OK".
    pub status_text: String,
    /// Response headers, lowercase names, sorted, repeats joined with ", ".
    pub headers: Vec<(String, String)>,
}

/// Build the request URL. Relative paths resolve under the API base URL
/// (and keep its path prefix). The result must have the base URL's origin
/// and sit under its path, so the bearer token never goes to another host.
pub fn resolve_api_url(base_url: &str, path: &str, query: &[(String, String)]) -> Result<Url> {
    let refuse = || {
        usage_error(format!(
            "Refusing to send credentials to {}. Pass a path, or a URL under {base_url}.",
            crate::js::stringify(&Value::String(path.into()))
        ))
    };
    if path
        .chars()
        .next()
        .is_some_and(|c| c.is_whitespace() || c == '\u{feff}' || c <= '\u{1f}' || c == '\u{7f}')
    {
        return Err(refuse());
    }
    let path_part = path.split(['?', '#']).next().unwrap_or("");
    if path_part.contains('\\') {
        return Err(refuse());
    }
    let base_text = if base_url.ends_with('/') {
        base_url.to_string()
    } else {
        format!("{base_url}/")
    };
    let base = Url::parse(&base_text).map_err(|_| refuse())?;
    let mut url = if has_scheme(path) {
        Url::parse(path)
    } else {
        base.join(path.trim_start_matches('/'))
    }
    .map_err(|_| refuse())?;
    let base_path = base.path();
    let under_base = url.path().starts_with(base_path) || format!("{}/", url.path()) == base_path;
    if url.origin() != base.origin()
        || !under_base
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(refuse());
    }
    if !query.is_empty() {
        // URLSearchParams re-serializes the whole query on append.
        let existing: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        url.set_query(None);
        let mut pairs = url.query_pairs_mut();
        for (k, v) in existing.iter().chain(query) {
            pairs.append_pair(k, v);
        }
    }
    Ok(url)
}

fn has_scheme(path: &str) -> bool {
    let mut chars = path.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    for c in chars {
        if c == ':' {
            return true;
        }
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
            return false;
        }
    }
    false
}

/// The origin of a URL as text, as `url.origin` in JS.
pub fn origin_of(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// A raw HTTP exchange, before the API's rules.
pub struct RawResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Box<dyn Read>,
}

/// The ways sending can fail, mapped to Node's fetch errors.
#[derive(Debug)]
pub enum SendError {
    Timeout,
    Other(String),
}

/// Send one request. A 3xx comes back as is: `ApiClient` follows
/// redirects itself, so it can drop the token and run the approve guard
/// on each hop.
pub fn send_raw(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    timeout_ms: u64,
) -> std::result::Result<RawResponse, SendError> {
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_millis(timeout_ms)))
        .proxy(None)
        .max_redirects(0)
        .user_agent(ureq::config::AutoHeaderValue::None)
        .accept(ureq::config::AutoHeaderValue::None)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut builder = ureq::http::Request::builder().method(method).uri(url);
    for (name, value) in headers {
        let value = ureq::http::HeaderValue::from_bytes(&byte_string(value)?)
            .map_err(|e| SendError::Other(e.to_string()))?;
        builder = builder.header(name.as_str(), value);
    }
    let request = builder
        .body(body.unwrap_or_default())
        .map_err(|e| SendError::Other(e.to_string()))?;
    let response = agent.run(request).map_err(map_ureq_error)?;
    let status = response.status().as_u16();
    let mut list: Vec<(String, String)> = Vec::new();
    for (name, value) in response.headers() {
        let name = name.as_str().to_lowercase();
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        // fetch() joins repeats with ", ", except Set-Cookie: one per line.
        if name == "set-cookie" {
            list.push((name, value));
        } else if let Some(existing) = list.iter_mut().find(|(n, _)| *n == name) {
            existing.1.push_str(", ");
            existing.1.push_str(&value);
        } else {
            list.push((name, value));
        }
    }
    list.sort_by(|a, b| a.0.cmp(&b.0));
    let body = response.into_body().into_reader();
    Ok(RawResponse {
        status,
        headers: list,
        body: Box::new(BodyRead(body)),
    })
}

/// A header value as fetch() sends it: each char up to U+00FF is one
/// byte (Latin-1). A wider char fails as fetch()'s ByteString check does.
fn byte_string(value: &str) -> std::result::Result<Vec<u8>, SendError> {
    let mut out = Vec::with_capacity(value.len());
    for (i, unit) in value.encode_utf16().enumerate() {
        if unit > 0xff {
            return Err(SendError::Other(format!(
                "Cannot convert argument to a ByteString because the character at index {i} has a value of {unit} which is greater than 255."
            )));
        }
        out.push(unit as u8);
    }
    Ok(out)
}

/// Maps read errors from the body: a timeout keeps its kind.
struct BodyRead<R>(R);

impl<R: Read> Read for BodyRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

fn map_ureq_error(err: ureq::Error) -> SendError {
    match err {
        ureq::Error::Timeout(_) => SendError::Timeout,
        ureq::Error::Io(e) => io_reason(&e),
        ureq::Error::HostNotFound => SendError::Other("fetch failed (ENOTFOUND)".into()),
        ureq::Error::ConnectionFailed => SendError::Other("fetch failed (ECONNREFUSED)".into()),
        other => SendError::Other(format!("fetch failed ({other})")),
    }
}

fn io_reason(e: &std::io::Error) -> SendError {
    use std::io::ErrorKind::*;
    let code = match e.kind() {
        TimedOut => return SendError::Timeout,
        ConnectionRefused => "ECONNREFUSED".to_string(),
        ConnectionReset => "ECONNRESET".to_string(),
        ConnectionAborted => "ECONNABORTED".to_string(),
        BrokenPipe => "EPIPE".to_string(),
        UnexpectedEof => "other side closed".to_string(),
        _ => {
            if let Some(inner) = e.get_ref()
                && let Some(ureq_err) = inner.downcast_ref::<ureq::Error>()
                && matches!(ureq_err, ureq::Error::Timeout(_))
            {
                return SendError::Timeout;
            }
            e.to_string()
        }
    };
    SendError::Other(format!("fetch failed ({code})"))
}

/// `Could not reach <where>: <reason>`, or the timeout message.
pub fn network_error(place: &str, err: SendError) -> CliError {
    match err {
        SendError::Timeout => CliError::new(
            format!("Timed out waiting for {place}. Set NOCAL_TIMEOUT (seconds) to wait longer."),
            "network_error",
            EXIT_NETWORK,
        ),
        SendError::Other(reason) => CliError::new(
            format!("Could not reach {place}: {reason}"),
            "network_error",
            EXIT_NETWORK,
        ),
    }
}

/// A read error while the body arrives, as a network error.
pub fn read_error(place: &str, e: &std::io::Error) -> CliError {
    network_error(place, io_reason(e))
}

pub fn reason_phrase(status: u16) -> String {
    ureq::http::StatusCode::from_u16(status)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or("")
        .to_string()
}

pub struct ApiClient {
    pub base_url: String,
    pub session: Session,
    pub user_agent: String,
    pub timeout_ms: u64,
}

const OAUTH_NOT_AVAILABLE: &str = "This endpoint is not available to OAuth clients.";
const MISSING_SCOPE_PREFIX: &str = "Missing required scope:";

impl ApiClient {
    /// Send a request. On a 401, get a fresh token once and retry once.
    /// Returns every HTTP response, including errors.
    pub fn request(&self, req: &ApiRequest) -> Result<ApiResponse> {
        let url = resolve_api_url(&self.base_url, &req.path, &req.query)?;
        assert_not_approve_route(&url)?;
        let token = self.session.get_access_token()?;
        let mut raw = self.send(&url, req, &token)?;
        if raw.status == 401
            && !req.no_refresh
            && let Some(fresh) = self.session.refresh_after_unauthorized(&token)?
        {
            raw = self.send(&url, req, &fresh)?;
        }
        read_response(&url, raw, req.binary, req.stream)
    }

    /// Send a request and return the JSON body. An empty 204 (or any empty
    /// 2xx with `allow_empty`) returns `None`.
    pub fn request_json(&self, req: &ApiRequest, allow_empty: bool) -> Result<Option<Value>> {
        let response = self.request(req)?;
        if !response.ok {
            return Err(self.error_for(&response));
        }
        if response.data.is_some() {
            return Ok(response.data);
        }
        if response.text.is_empty() && (response.status == 204 || allow_empty) {
            return Ok(None);
        }
        let what = if response.text.is_empty() {
            "an empty body".to_string()
        } else {
            let ct = if response.content_type.is_empty() {
                "(none)"
            } else {
                &response.content_type
            };
            format!("content type {ct}")
        };
        Err(api_error(
            format!(
                "Expected JSON from {} but got {what} (HTTP {}).",
                response.url, response.status
            ),
            Some(response.status),
        ))
    }

    /// The CliError for an error response.
    pub fn error_for(&self, response: &ApiResponse) -> CliError {
        let detail = error_detail(response.data.as_ref());
        let details = response.data.clone();
        if response.status == 401 {
            let hint = if self.session.is_env() {
                "The API rejected NOCAL_TOKEN. It may have expired. Set a new token, or unset it to use your saved login."
            } else {
                "The API rejected your login. Run `nocal login`."
            };
            let message = match &detail {
                Some(d) => format!("{hint} ({d})"),
                None => hint.to_string(),
            };
            return http_status_error(401, message, details);
        }
        if response.status == 403
            && let Some(d) = &detail
            && let Some(err) = self.forbidden_error(d, &details)
        {
            return err;
        }
        if let Some(item) = first_api_error(details.as_ref())
            && item.code.as_ref().and_then(Value::as_str) == Some("organization_required")
        {
            let message = organization_required_message(
                response.status,
                detail.as_deref(),
                item.details.as_ref(),
                None,
            );
            return CliError::new(message, "organization_required", EXIT_API)
                .with_status(response.status)
                .with_details(details);
        }
        let message = match &detail {
            Some(d) => format!("HTTP {}: {d}", response.status),
            None => format!("HTTP {}", response.status),
        };
        http_status_error(response.status, message, details)
    }

    fn forbidden_error(&self, detail: &str, details: &Option<Value>) -> Option<CliError> {
        let forbidden = |message: String, code: &'static str| {
            CliError::new(message, code, EXIT_API)
                .with_status(403)
                .with_details(details.clone())
        };
        if detail == OAUTH_NOT_AVAILABLE {
            return Some(forbidden(
                "HTTP 403: This endpoint is not open to apps such as the nocal CLI. Use the nocal app for it.".into(),
                "not_available_to_apps",
            ));
        }
        let flat = first_api_error(details.as_ref())
            .filter(|i| i.code.as_ref().and_then(Value::as_str) == Some("insufficient_scope"))
            .map(|_| scope_list(details.as_ref()));
        if flat.is_none() && !detail.starts_with(MISSING_SCOPE_PREFIX) {
            return None;
        }
        let fix = if self.session.is_env() {
            "Use a NOCAL_TOKEN with that scope, or unset NOCAL_TOKEN and run `nocal login`."
                .to_string()
        } else {
            let missing: Vec<String> = flat.unwrap_or_else(|| {
                detail[MISSING_SCOPE_PREFIX.len()..]
                    .split_whitespace()
                    .map(str::to_string)
                    .collect()
            });
            let granted = self.session.granted_scopes();
            let lacking = granted
                .as_ref()
                .is_some_and(|g| !missing.is_empty() && missing.iter().all(|s| !g.contains(s)));
            if lacking {
                format!(
                    "Your saved nocal login does not include {}. Run `nocal login` once to pick up newer permissions. If this error comes back after a new login, the nocal CLI cannot do this. Use the nocal app for it.",
                    missing.join(" ")
                )
            } else {
                "Run `nocal login` again to get the current scopes.".to_string()
            }
        };
        Some(forbidden(
            format!("HTTP 403: {}. {fix}", detail.trim_end_matches('.')),
            "insufficient_scope",
        ))
    }

    fn send(&self, url: &Url, req: &ApiRequest, token: &str) -> Result<RawResponse> {
        let mut headers: Vec<(String, String)> = vec![
            (
                "Accept".into(),
                if req.binary {
                    "*/*"
                } else {
                    "application/json"
                }
                .into(),
            ),
            ("Authorization".into(), format!("Bearer {token}")),
            ("User-Agent".into(), self.user_agent.clone()),
        ];
        let body = match &req.body {
            RequestBody::None => None,
            RequestBody::Json(value) => Some(crate::js::stringify(value).into_bytes()),
            RequestBody::Raw(text) => Some(text.clone().into_bytes()),
            RequestBody::Multipart {
                content_type,
                bytes,
            } => {
                headers.push(("Content-Type".into(), content_type.clone()));
                Some(bytes.clone())
            }
        };
        if matches!(req.body, RequestBody::Json(_) | RequestBody::Raw(_)) {
            headers.push(("Content-Type".into(), "application/json".into()));
        }
        for (name, value) in &req.headers {
            if name.eq_ignore_ascii_case("authorization") {
                return Err(usage_error(
                    "The Authorization header comes from your login. Do not set it.",
                ));
            }
            headers.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
            headers.push((name.clone(), value.clone()));
        }
        let timeout = if req.long {
            self.timeout_ms.max((LONG_TIMEOUT_SECONDS * 1000.0) as u64)
        } else {
            self.timeout_ms
        };
        follow_redirects(url, &req.method, headers, body, timeout)
    }
}

/// The most redirects a request follows, as fetch().
pub const MAX_REDIRECTS: usize = 20;

/// Request body headers that fetch() drops when a redirect turns the
/// request into a GET.
const BODY_HEADERS: [&str; 4] = [
    "content-type",
    "content-encoding",
    "content-language",
    "content-location",
];

/// Send a request and follow redirects by fetch()'s rules, with two
/// guards fetch() does not have:
///
/// - The Authorization header goes only to the first URL's origin (scheme,
///   host and port). After one hop to another origin it is gone for good.
/// - Every hop runs the approve guard, so a redirect to a route that
///   decides a proposal is refused.
///
/// Method rules: a 303 turns any method but GET and HEAD into a GET with
/// no body; a 301 or 302 does the same only for POST; a 307 or 308 keeps
/// the method and the body. The timeout covers all hops.
pub fn follow_redirects(
    url: &Url,
    method: &str,
    mut headers: Vec<(String, String)>,
    mut body: Option<Vec<u8>>,
    timeout_ms: u64,
) -> Result<RawResponse> {
    let place = origin_of(url);
    let fail =
        |reason: &str| network_error(&place, SendError::Other(format!("fetch failed ({reason})")));
    let start = std::time::Instant::now();
    let mut current = url.clone();
    let mut method = method.to_string();
    for hop in 0..=MAX_REDIRECTS {
        let left = timeout_ms.saturating_sub(start.elapsed().as_millis() as u64);
        if left == 0 {
            return Err(network_error(&place, SendError::Timeout));
        }
        let raw = send_raw(&method, current.as_str(), &headers, body.clone(), left)
            .map_err(|e| network_error(&place, e))?;
        if !matches!(raw.status, 301 | 302 | 303 | 307 | 308) {
            return Ok(raw);
        }
        let Some(location) = raw
            .headers
            .iter()
            .find(|(n, _)| n == "location")
            .map(|(_, v)| v.clone())
        else {
            return Ok(raw);
        };
        if hop == MAX_REDIRECTS {
            return Err(fail("redirect count exceeded"));
        }
        let next = current.join(&location).map_err(|_| fail("Invalid URL"))?;
        if !matches!(next.scheme(), "http" | "https") {
            return Err(fail("URL scheme must be a HTTP(S) scheme"));
        }
        assert_not_approve_route(&next)?;
        let to_get = (raw.status == 303 && method != "GET" && method != "HEAD")
            || (matches!(raw.status, 301 | 302) && method == "POST");
        if to_get {
            method = "GET".into();
            body = None;
            headers.retain(|(n, _)| !BODY_HEADERS.contains(&n.to_lowercase().as_str()));
        }
        if origin_of(&next) != place {
            headers.retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
        }
        current = next;
    }
    Err(fail("redirect count exceeded"))
}

fn scope_list(details: Option<&Value>) -> Vec<String> {
    details
        .and_then(|d| d.get("missing_scopes"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// "HTTP 400: <message> Add -f organization_id=<id>, with an id from
/// details.choices. Choices: <id> (<name>), ..."
pub fn organization_required_message(
    status: u16,
    detail: Option<&str>,
    extra: Option<&Value>,
    advice: Option<&str>,
) -> String {
    let advice = advice.unwrap_or("Add -f organization_id=<id>");
    let base = format!(
        "HTTP {status}: {} {advice}, with an id from details.choices.",
        detail.unwrap_or("You are in more than one organization.")
    );
    let Some(choices) = extra
        .and_then(|e| e.get("choices"))
        .and_then(Value::as_array)
    else {
        return base;
    };
    let listed: Vec<String> = choices
        .iter()
        .filter_map(|c| {
            let obj = c.as_object()?;
            let id = crate::js::to_js_string(obj.get("id")?);
            Some(match obj.get("name") {
                Some(Value::String(name)) => format!("{id} ({name})"),
                _ => id,
            })
        })
        .collect();
    if listed.is_empty() {
        base
    } else {
        format!("{base} Choices: {}", listed.join(", "))
    }
}

fn read_response(url: &Url, raw: RawResponse, binary: bool, stream: bool) -> Result<ApiResponse> {
    let header = |name: &str| {
        raw.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    };
    let content_type = header("content-type").unwrap_or_default();
    let ok = (200..300).contains(&raw.status);
    let lower = content_type.to_lowercase();
    let textual = !ok || lower.contains("json") || lower.starts_with("text/");
    let mut response = ApiResponse {
        url: url.as_str().to_string(),
        status: raw.status,
        ok,
        content_type,
        text: String::new(),
        data: None,
        bytes: None,
        stream: None,
        status_text: reason_phrase(raw.status),
        headers: raw.headers,
    };
    let mut body = raw.body;
    if binary && stream && !textual {
        response.stream = Some(body);
        return Ok(response);
    }
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes)
        .map_err(|e| read_error(&origin_of(url), &e))?;
    if !binary || textual {
        let text = String::from_utf8_lossy(&bytes);
        response.text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string();
    }
    if binary {
        response.bytes = Some(bytes);
    }
    if !response.text.is_empty() {
        response.data = crate::js::parse(&response.text);
    }
    Ok(response)
}

/// A readable message from an API error body: `detail`, the first API
/// error, `error` (+ `error_description`), then the first field error.
pub fn error_detail(data: Option<&Value>) -> Option<String> {
    let record = data?.as_object()?;
    if let Some(Value::String(d)) = record.get("detail") {
        return Some(d.clone());
    }
    if let Some(Value::String(d)) = first_api_error(data).and_then(|i| i.detail) {
        return Some(d);
    }
    if let Some(Value::String(e)) = record.get("error") {
        return Some(match record.get("error_description") {
            Some(Value::String(desc)) => format!("{e}: {desc}"),
            _ => e.clone(),
        });
    }
    for (field, value) in record {
        let message = match value {
            Value::Array(items) => items.first(),
            other => Some(other),
        };
        let Some(Value::String(message)) = message else {
            continue;
        };
        return Some(if field == "non_field_errors" {
            message.clone()
        } else {
            format!("{field}: {message}")
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// What a fake server saw: "METHOD /path auth=<header or -> body=<body>".
    type Seen = Arc<Mutex<Vec<String>>>;

    /// A fake server on 127.0.0.1. `answer` gets the path and returns the
    /// status and the Location header (empty: a 200 JSON answer).
    fn serve(seen: Seen, answer: impl Fn(&str) -> (u16, String) + Send + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let name = base.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let (mut auth, mut length) = ("-".to_string(), 0);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let lower = line.to_lowercase();
                    if lower.starts_with("authorization:") {
                        auth = line[14..].trim().to_string();
                    }
                    if lower.starts_with("content-length:") {
                        length = line[15..].trim().parse().unwrap();
                    }
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let mut parts = first.split_whitespace();
                let (method, path) = (parts.next().unwrap(), parts.next().unwrap());
                seen.lock().unwrap().push(format!(
                    "{name} {method} {path} auth={auth} body={}",
                    String::from_utf8_lossy(&body)
                ));
                let (status, location) = answer(path);
                let mut stream = stream;
                if location.is_empty() {
                    write!(stream, "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}").unwrap();
                } else {
                    write!(stream, "HTTP/1.1 {status} X\r\nlocation: {location}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").unwrap();
                }
            }
        });
        base
    }

    fn client(base: &str) -> ApiClient {
        ApiClient {
            base_url: base.to_string(),
            session: Session::Env("tok".into()),
            user_agent: "test".into(),
            timeout_ms: 5_000,
        }
    }

    fn json_post(path: &str) -> ApiRequest {
        let mut req = ApiRequest::new("POST", path);
        req.body = RequestBody::Json(json!({"a": 1}));
        req
    }

    #[test]
    fn redirect_to_another_port_drops_the_token() {
        let seen: Seen = Arc::default();
        let other = serve(seen.clone(), |_| (200, String::new()));
        let target = format!("{other}/landed/");
        let base = serve(seen.clone(), move |path| match path {
            "/same/" => (302, "/landed/".into()),
            "/away/" => (302, target.clone()),
            _ => (200, String::new()),
        });
        let api = client(&base);
        let response = api.request(&ApiRequest::new("GET", "/same/")).unwrap();
        assert_eq!(response.status, 200);
        let response = api.request(&ApiRequest::new("GET", "/away/")).unwrap();
        assert_eq!(response.status, 200);
        let seen = seen.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                format!("{base} GET /same/ auth=Bearer tok body="),
                format!("{base} GET /landed/ auth=Bearer tok body="),
                format!("{base} GET /away/ auth=Bearer tok body="),
                format!("{other} GET /landed/ auth=- body="),
            ]
        );
    }

    #[test]
    fn token_stays_gone_after_leaving_the_origin() {
        let seen: Seen = Arc::default();
        let base_cell: Arc<Mutex<String>> = Arc::default();
        let back = base_cell.clone();
        let other = serve(seen.clone(), move |_| {
            (307, format!("{}/back/", back.lock().unwrap()))
        });
        let target = format!("{other}/hop/");
        let base = serve(seen.clone(), move |path| match path {
            "/start/" => (307, target.clone()),
            _ => (200, String::new()),
        });
        *base_cell.lock().unwrap() = base.clone();
        client(&base)
            .request(&ApiRequest::new("GET", "/start/"))
            .unwrap();
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen[2], format!("{base} GET /back/ auth=- body="));
    }

    #[test]
    fn redirect_to_an_approve_route_is_refused() {
        for location in [
            "/agent/proposals/p1/approve-all/",
            "/agent/proposals/p1/items/i1/reject/",
            "/AGENT/proposals/p1/items/i1/%61pprove/",
            "/mcp",
        ] {
            let seen: Seen = Arc::default();
            let to = location.to_string();
            let base = serve(seen.clone(), move |path| {
                if path == "/start/" {
                    (302, to.clone())
                } else {
                    (200, String::new())
                }
            });
            let err = client(&base)
                .request(&ApiRequest::new("GET", "/start/"))
                .err()
                .unwrap();
            assert_eq!(err.code, "approve_requires_nocal", "{location}");
            assert_eq!(seen.lock().unwrap().len(), 1, "{location}");
        }
    }

    #[test]
    fn redirect_method_rules() {
        let cases: [(&str, u16, &str, &str); 9] = [
            ("POST", 303, "GET", ""),
            ("PUT", 303, "GET", ""),
            ("DELETE", 303, "GET", ""),
            ("POST", 301, "GET", ""),
            ("POST", 302, "GET", ""),
            ("POST", 307, "POST", "{\"a\":1}"),
            ("PATCH", 308, "PATCH", "{\"a\":1}"),
            ("DELETE", 302, "DELETE", "{\"a\":1}"),
            ("PUT", 301, "PUT", "{\"a\":1}"),
        ];
        for (method, status, want_method, want_body) in cases {
            let seen: Seen = Arc::default();
            let base = serve(seen.clone(), move |path| {
                if path == "/start/" {
                    (status, "/next/".into())
                } else {
                    (200, String::new())
                }
            });
            let mut req = json_post("/start/");
            req.method = method.into();
            client(&base).request(&req).unwrap();
            let seen = seen.lock().unwrap().clone();
            assert_eq!(
                seen[1],
                format!("{base} {want_method} /next/ auth=Bearer tok body={want_body}"),
                "{method} {status}"
            );
        }
    }

    #[test]
    fn header_values_are_latin1_bytes() {
        assert_eq!(byte_string("aé").unwrap(), vec![b'a', 0xe9]);
        let SendError::Other(message) = byte_string("a€").unwrap_err() else {
            panic!()
        };
        assert_eq!(
            message,
            "Cannot convert argument to a ByteString because the character at index 1 has a value of 8364 which is greater than 255."
        );
    }

    #[test]
    fn redirect_to_a_file_url_is_a_network_error() {
        let seen: Seen = Arc::default();
        let base = serve(seen.clone(), |_| (302, "file:///etc/passwd".into()));
        let err = client(&base)
            .request(&ApiRequest::new("GET", "/start/"))
            .err()
            .unwrap();
        assert_eq!(err.code, "network_error");
        assert!(
            err.message
                .ends_with("fetch failed (URL scheme must be a HTTP(S) scheme)"),
            "{}",
            err.message
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn redirect_without_location_is_returned() {
        let seen: Seen = Arc::default();
        // An empty location in serve() means a plain answer with that status.
        let base = serve(seen.clone(), |_| (302, String::new()));
        let err = client(&base)
            .request_json(&ApiRequest::new("GET", "/start/"), false)
            .err()
            .unwrap();
        assert_eq!(err.code, "api_error");
        assert!(err.message.starts_with("HTTP 302"), "{}", err.message);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn the_timeout_covers_every_hop() {
        let seen: Seen = Arc::default();
        let base = serve(seen.clone(), |path| {
            std::thread::sleep(Duration::from_millis(250));
            if path == "/start/" {
                (302, "/next/".into())
            } else {
                (200, String::new())
            }
        });
        let mut api = client(&base);
        // Each hop alone is under the timeout; both together are over it.
        api.timeout_ms = 400;
        let err = api
            .request(&ApiRequest::new("GET", "/start/"))
            .err()
            .unwrap();
        assert_eq!(err.code, "network_error");
        assert!(
            err.message.starts_with("Timed out waiting for "),
            "{}",
            err.message
        );
    }

    #[test]
    fn too_many_redirects_is_a_network_error() {
        let seen: Seen = Arc::default();
        let base = serve(seen.clone(), |_| (302, "/again/".into()));
        let err = client(&base)
            .request(&ApiRequest::new("GET", "/start/"))
            .err()
            .unwrap();
        assert_eq!(err.code, "network_error");
        assert!(
            err.message
                .ends_with("fetch failed (redirect count exceeded)"),
            "{}",
            err.message
        );
        assert_eq!(seen.lock().unwrap().len(), MAX_REDIRECTS + 1);
    }

    #[test]
    fn resolves_and_guards_hosts() {
        let base = "http://127.0.0.1:9/api";
        assert_eq!(
            resolve_api_url(base, "/me/", &[]).unwrap().as_str(),
            "http://127.0.0.1:9/api/me/"
        );
        assert_eq!(
            resolve_api_url(base, "me/?a=1", &[("b".into(), "x y".into())])
                .unwrap()
                .as_str(),
            "http://127.0.0.1:9/api/me/?a=1&b=x+y"
        );
        assert_eq!(
            resolve_api_url(base, "http://127.0.0.1:9/api/notes/?page=2", &[])
                .unwrap()
                .as_str(),
            "http://127.0.0.1:9/api/notes/?page=2"
        );
        for bad in [
            "https://evil.example/me/",
            "http://127.0.0.1:9/other/",
            " /me/",
            "\u{feff}/me",
            "/\\evil.example/",
            "http://u:p@127.0.0.1:9/api/me/",
            "//evil.example/x",
        ] {
            let err = resolve_api_url(base, bad, &[]);
            if bad == "//evil.example/x" {
                // Leading slashes are dropped, so this is a path under the base.
                assert!(err.is_ok());
                continue;
            }
            let err = err.unwrap_err();
            assert_eq!(err.code, "usage", "{bad}");
            assert!(
                err.message.starts_with("Refusing to send credentials to "),
                "{bad}"
            );
        }
        assert_eq!(
            resolve_api_url("http://127.0.0.1:9", "https://x.example/", &[])
                .unwrap_err()
                .message,
            "Refusing to send credentials to \"https://x.example/\". Pass a path, or a URL under http://127.0.0.1:9."
        );
        assert!(resolve_api_url(base, "http://127.0.0.1:9/api", &[]).is_ok());
    }

    #[test]
    fn error_details_in_order() {
        assert_eq!(
            error_detail(Some(&json!({"detail": "d", "error": "e"}))).as_deref(),
            Some("d")
        );
        assert_eq!(
            error_detail(Some(&json!({"errors": [{"code": "c", "detail": "x"}]}))).as_deref(),
            Some("x")
        );
        assert_eq!(
            error_detail(Some(&json!({"error_code": "c", "message": "m"}))).as_deref(),
            Some("m")
        );
        assert_eq!(
            error_detail(Some(&json!({"error": "e", "error_description": "why"}))).as_deref(),
            Some("e: why")
        );
        assert_eq!(
            error_detail(Some(&json!({"title": ["required"]}))).as_deref(),
            Some("title: required")
        );
        assert_eq!(
            error_detail(Some(&json!({"non_field_errors": ["bad"]}))).as_deref(),
            Some("bad")
        );
        assert_eq!(error_detail(Some(&json!([1]))), None);
    }

    #[test]
    fn organization_message() {
        let extra = json!({"choices": [{"id": 1, "name": "A"}, {"id": "b"}, 3]});
        assert_eq!(
            organization_required_message(400, Some("Pick one."), Some(&extra), None),
            "HTTP 400: Pick one. Add -f organization_id=<id>, with an id from details.choices. Choices: 1 (A), b"
        );
    }

    #[test]
    fn user_agent_names_rust() {
        assert!(user_agent().starts_with(&format!("nocal-cli/{VERSION} (")));
        assert!(user_agent().ends_with("; rust)"));
    }
}
