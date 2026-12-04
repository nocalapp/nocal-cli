//! Which web pages may talk to the companion, and which MCP servers a run
//! may use (port of `src/agent/origins.ts`). The origins match the nocal web
//! app's allow-list.

use crate::config::{DEFAULT_API_URL, is_loopback_host};
use crate::errors::{Result, usage_error};

/// The nocal web app.
pub const PRODUCTION_APP_ORIGIN: &str = "https://go.nocal.app";

/// The origins allowed by default: the web app only. A local web app must be
/// added with `--app-url` or `--allow-origin`, so no local page can use the
/// companion by default.
pub const DEFAULT_ALLOWED_ORIGINS: &[&str] = &[PRODUCTION_APP_ORIGIN];

/// The companion's default port. Not a port any nocal dev server uses.
pub const DEFAULT_COMPANION_PORT: u16 = 47821;

/// `url.hostname` as WHATWG writes it (IPv6 in brackets).
fn hostname(url: &url::Url) -> String {
    url.host_str().unwrap_or("").to_string()
}

/// `url.origin` for http and https.
fn origin_of(url: &url::Url) -> String {
    url.origin().ascii_serialization()
}

/// Parse an exact web origin (`https://host[:port]`, no path). Plain http
/// only for loopback.
pub fn parse_origin(value: &str, source: &str) -> Result<String> {
    let url = url::Url::parse(value)
        .map_err(|_| usage_error(format!("{source} is not a valid URL: {value}")))?;
    let scheme = url.scheme();
    if scheme != "https" && scheme != "http" {
        return Err(usage_error(format!(
            "{source} must be an http or https URL: {value}"
        )));
    }
    if scheme == "http" && !is_loopback_host(&hostname(&url)) {
        return Err(usage_error(format!(
            "{source} must use https. Plain http is allowed only for localhost and 127.0.0.1: {value}"
        )));
    }
    if !url.username().is_empty() || url.password().is_some_and(|p| !p.is_empty()) {
        return Err(usage_error(format!(
            "{source} must not hold a user name or password: {value}"
        )));
    }
    Ok(origin_of(&url))
}

/// True when `origin` is on the list. Compared exactly: no wildcards.
pub fn origin_allowed(origin: Option<&str>, allowed: &[String]) -> bool {
    origin.is_some_and(|o| allowed.iter().any(|a| a == o))
}

/// The Host header must name this server on a loopback name. That blocks
/// DNS rebinding, where a page's own host name later points at 127.0.0.1.
pub fn host_allowed(host: Option<&str>, port: u16) -> bool {
    let Some(host) = host.filter(|h| !h.is_empty()) else {
        return false;
    };
    let h = host.to_lowercase();
    h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}")
}

/// The MCP URL a run may connect to: the `/mcp` path of nocal's API (the
/// default, plus `--api-url` or NOCAL_API_URL). A loopback MCP URL is
/// allowed only when a configured API URL is itself loopback on the same
/// port, so a paired page cannot point the CLI at some other local server.
pub fn mcp_url_allowed(value: &str, api_urls: &[String]) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    // WHATWG `search` and `hash` are empty for a bare `?` or `#`.
    if !url.username().is_empty()
        || url.password().is_some_and(|p| !p.is_empty())
        || url.query().is_some_and(|q| !q.is_empty())
        || url.fragment().is_some_and(|f| !f.is_empty())
    {
        return false;
    }
    if url.path() != "/mcp" && url.path() != "/mcp/" {
        return false;
    }
    if url.scheme() != "https" && url.scheme() != "http" {
        return false;
    }
    let configured: Vec<url::Url> = std::iter::once(DEFAULT_API_URL)
        .chain(api_urls.iter().map(String::as_str))
        .filter_map(|api| url::Url::parse(api).ok())
        .collect();
    if is_loopback_host(&hostname(&url)) {
        // localhost and 127.0.0.1 name the same server.
        return configured.iter().any(|api| {
            is_loopback_host(&hostname(api))
                && api.scheme() == url.scheme()
                && api.port() == url.port()
        });
    }
    url.scheme() == "https"
        && configured
            .iter()
            .any(|api| origin_of(api) == origin_of(&url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_origins() {
        assert_eq!(
            parse_origin("https://go.nocal.app/some/path?x", "--app-url").unwrap(),
            "https://go.nocal.app"
        );
        assert_eq!(
            parse_origin("http://localhost:5175/", "--app-url").unwrap(),
            "http://localhost:5175"
        );
        assert_eq!(
            parse_origin("HTTPS://Go.Nocal.App:443", "x").unwrap(),
            "https://go.nocal.app"
        );
        let msg = |v: &str| parse_origin(v, "--allow-origin").unwrap_err().message;
        assert_eq!(msg("nope"), "--allow-origin is not a valid URL: nope");
        assert_eq!(
            msg("ftp://x.com"),
            "--allow-origin must be an http or https URL: ftp://x.com"
        );
        assert_eq!(
            msg("http://example.com"),
            "--allow-origin must use https. Plain http is allowed only for localhost and 127.0.0.1: http://example.com"
        );
        assert_eq!(
            msg("https://a:b@example.com"),
            "--allow-origin must not hold a user name or password: https://a:b@example.com"
        );
        assert_eq!(parse_origin("x", "y").unwrap_err().code, "usage");
    }

    #[test]
    fn hosts_and_origins() {
        assert!(host_allowed(Some("127.0.0.1:47821"), 47821));
        assert!(host_allowed(Some("LOCALHOST:47821"), 47821));
        assert!(!host_allowed(Some("127.0.0.1:1"), 47821));
        assert!(!host_allowed(Some("evil.com:47821"), 47821));
        assert!(!host_allowed(Some("127.0.0.1"), 47821));
        assert!(!host_allowed(None, 47821));
        let allowed = vec![PRODUCTION_APP_ORIGIN.to_string()];
        assert!(origin_allowed(Some("https://go.nocal.app"), &allowed));
        assert!(!origin_allowed(Some("https://go.nocal.app/"), &allowed));
        assert!(!origin_allowed(Some("https://evil.go.nocal.app"), &allowed));
        assert!(!origin_allowed(None, &allowed));
    }

    #[test]
    fn mcp_urls() {
        let none: Vec<String> = vec![];
        assert!(mcp_url_allowed("https://api.nocal.app/mcp", &none));
        assert!(mcp_url_allowed("https://api.nocal.app/mcp/", &none));
        assert!(mcp_url_allowed("https://API.nocal.app:443/mcp", &none));
        assert!(mcp_url_allowed("https://api.nocal.app/mcp?", &none));
        assert!(!mcp_url_allowed("https://api.nocal.app/mcp?x=1", &none));
        assert!(!mcp_url_allowed("https://api.nocal.app/mcp#x", &none));
        assert!(!mcp_url_allowed("https://u:p@api.nocal.app/mcp", &none));
        assert!(!mcp_url_allowed("https://api.nocal.app/other", &none));
        assert!(!mcp_url_allowed("http://api.nocal.app/mcp", &none));
        assert!(!mcp_url_allowed("https://evil.com/mcp", &none));
        assert!(!mcp_url_allowed("not a url", &none));
        // A configured API.
        let staging = vec!["https://api.staging.nocal.app".to_string()];
        assert!(mcp_url_allowed(
            "https://api.staging.nocal.app/mcp",
            &staging
        ));
        assert!(!mcp_url_allowed("https://api.staging.nocal.app/mcp", &none));
        // Loopback needs a loopback API on the same protocol and port.
        assert!(!mcp_url_allowed("http://127.0.0.1:8001/mcp", &none));
        let local = vec!["http://localhost:8001".to_string(), "bad url".to_string()];
        assert!(mcp_url_allowed("http://127.0.0.1:8001/mcp", &local));
        assert!(mcp_url_allowed("http://localhost:8001/mcp/", &local));
        assert!(!mcp_url_allowed("http://127.0.0.1:8002/mcp", &local));
        assert!(!mcp_url_allowed("https://127.0.0.1:8001/mcp", &local));
        assert!(!mcp_url_allowed("ftp://127.0.0.1:8001/mcp", &local));
    }
}
