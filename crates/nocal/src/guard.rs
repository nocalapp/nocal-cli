//! The CLI never approves or rejects agent proposals (AGENTS.md rule 5).
//! Port of `src/guard.ts`. The API client refuses, for every command and
//! every method, each path that can decide a proposal:
//!
//! - `/agent/proposals/{id}/approve-all/`
//! - `/agent/proposals/{id}/items/{item_id}/approve|reject|undo/`
//! - the MCP endpoint `/mcp`.

use crate::errors::{CliError, EXIT_USAGE};

/// Rounds of percent-decoding before we give up and refuse the path.
pub const MAX_DECODE_ROUNDS: usize = 8;

/// One round of `%XX` decoding. Each byte becomes the char with that code
/// (as `String.fromCharCode`), so the result is always a valid string.
fn decode_once(path: &str) -> String {
    let chars: Vec<char> = path.chars().collect();
    let mut out = String::with_capacity(path.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%'
            && i + 2 < chars.len()
            && let (Some(h), Some(l)) = (chars[i + 1].to_digit(16), chars[i + 2].to_digit(16))
        {
            out.push(char::from_u32(h * 16 + l).unwrap_or('\0'));
            i += 3;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Percent-decode until the path stops changing. `None` when it still
/// changes after `MAX_DECODE_ROUNDS` rounds.
pub fn decode_until_stable(path: &str) -> Option<String> {
    let mut current = path.to_string();
    for _ in 0..=MAX_DECODE_ROUNDS {
        let decoded = decode_once(&current);
        if decoded == current {
            return Some(current);
        }
        current = decoded;
    }
    None
}

/// Lowercase, treat `\` as `/`, drop empty and `.` segments, resolve `..`.
#[cfg(test)]
pub fn normalize_segments(path: &str) -> String {
    format!("/{}", segments(path).join("/"))
}

fn segments(path: &str) -> Vec<String> {
    let lower = path.to_lowercase().replace('\\', "/");
    let mut out: Vec<String> = Vec::new();
    for segment in lower.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s.to_string()),
        }
    }
    out
}

/// True when `pathname` (no query or fragment) can decide a proposal.
pub fn is_approve_route(pathname: &str) -> bool {
    let Some(decoded) = decode_until_stable(pathname) else {
        return true;
    };
    let s = segments(&decoded);
    let n = s.len();
    let at = |back: usize| s[n - back].as_str();
    if n >= 1 && at(1) == "mcp" {
        return true;
    }
    if n >= 4 && at(4) == "agent" && at(3) == "proposals" && at(1) == "approve-all" {
        return true;
    }
    n >= 6
        && at(6) == "agent"
        && at(5) == "proposals"
        && at(3) == "items"
        && matches!(at(1), "approve" | "reject" | "undo")
}

pub fn approve_error() -> CliError {
    CliError::new(
        "The nocal CLI cannot approve or reject agent proposals. Approve or reject proposals in nocal. Give the user the review link.",
        "approve_requires_nocal",
        EXIT_USAGE,
    )
}

/// Fail with `approve_requires_nocal` (exit 2) for a deciding route.
pub fn assert_not_approve_route(url: &url::Url) -> crate::errors::Result<()> {
    if is_approve_route(url.path()) {
        Err(approve_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::resolve_api_url;

    const API: &str = "http://127.0.0.1:9";
    const P: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
    const I: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";

    /// Every way to spell a deciding route.
    fn refused() -> Vec<String> {
        let pu = P.to_uppercase();
        [
            format!("/agent/proposals/{P}/approve-all/"),
            format!("/agent/proposals/{P}/items/{I}/approve/"),
            format!("/agent/proposals/{P}/approve-all"),
            format!("/agent/proposals/{P}/items/{I}/approve"),
            format!("/Agent/PROPOSALS/{pu}/Approve-All/"),
            format!("/agent/proposals/{P}/approve-all/?x=1"),
            format!("/agent/proposals/{P}/approve-all/#top"),
            format!("//agent//proposals///{P}//approve-all//"),
            format!("/agent%2Fproposals%2F{P}%2Fapprove-all%2F"),
            format!("/agent%2fproposals%2f{P}%2fitems%2f{I}%2fapprove"),
            format!("/agent/proposals/{P}%252Fapprove-all/"),
            format!("/agent/proposals/{P}/%25252561pprove-all/"),
            format!("/agent/proposals/{P}/%61pprove-%61ll/"),
            format!("/agent/./proposals/{P}/./approve-all/"),
            format!("/agent/proposals/{P}/items/{I}/x/../approve/"),
            format!("/agent/proposals/{P}/items/{I}/x/%2e%2e/approve/"),
            format!("/agent/proposals/{P}/items/{I}/x%2F..%2Fapprove/"),
            format!("/agent/proposals/{P}/items/{I}/x/%252e%252e/approve/"),
            format!("/../../agent/proposals/{P}/approve-all/"),
            format!("/agent/proposals/{P}%5Capprove-all"),
            format!("{API}/agent/proposals/{P}/approve-all/"),
            format!("{API}/AGENT/proposals/{P}%2FApprove-All?y=2"),
            format!("/agent/proposals/{P}/items/{I}/reject/"),
            format!("/agent/proposals/{P}/items/{I}/reject"),
            format!("/Agent/Proposals/{P}/ITEMS/{I}/Reject/"),
            format!("/agent%2Fproposals%2F{P}%2Fitems%2F{I}%2Freject%2F"),
            format!("/agent/proposals/{P}/items/{I}/%72eject/"),
            format!("/agent/proposals/{P}/items/{I}%252Freject"),
            format!("/agent/proposals/{P}/items/{I}/x/../reject/"),
            format!("{API}/agent/proposals/{P}/items/{I}/reject/?a=1"),
            format!("/agent/proposals/{P}/items/{I}/undo/"),
            format!("/agent/proposals/{P}/items/{I}/%75ndo"),
            "/mcp".into(),
            "/mcp/".into(),
            "/MCP/?session=1".into(),
            "/%6dcp".into(),
            "/%256Dcp/".into(),
            "/notes/../mcp".into(),
            "//mcp//".into(),
            format!("{API}/mcp"),
        ]
        .to_vec()
    }

    fn allowed() -> Vec<String> {
        [
            "/agent/proposals/".into(),
            "/agent/proposals".into(),
            format!("/agent/proposals/{P}/"),
            format!("/agent/proposals/{P}/items/{I}/reject/extra/"),
            "/notes/reject/".into(),
            "/agent/proposals/?status=approve-all".into(),
            format!("/agent/proposals/{P}/approve-all/extra/"),
            "/agent/proposals/approve-all/".into(),
            "/notes/approve/".into(),
            "/me/mcp-connections/setup/".into(),
            "/mcp/extra".into(),
            "/me/".into(),
        ]
        .to_vec()
    }

    #[test]
    fn refuses_every_spelling() {
        for path in refused() {
            let url = resolve_api_url(API, &path, &[])
                .unwrap_or_else(|e| panic!("{path}: {}", e.message));
            assert!(is_approve_route(url.path()), "should refuse {path}");
            assert_eq!(
                assert_not_approve_route(&url).unwrap_err().code,
                "approve_requires_nocal"
            );
        }
    }

    #[test]
    fn allows_other_paths() {
        for path in allowed() {
            let url = resolve_api_url(API, &path, &[]).unwrap();
            assert!(!is_approve_route(url.path()), "should allow {path}");
        }
    }

    fn encoded_a(rounds: usize) -> String {
        format!("%{}61", "25".repeat(rounds - 1))
    }

    #[test]
    fn decode_rounds() {
        assert_eq!(
            decode_until_stable(&format!("/{}", encoded_a(MAX_DECODE_ROUNDS))).as_deref(),
            Some("/a")
        );
        assert!(is_approve_route(&format!(
            "/agent/proposals/{P}/{}pprove-all",
            encoded_a(MAX_DECODE_ROUNDS)
        )));
        assert!(!is_approve_route(&format!(
            "/notes/{}",
            encoded_a(MAX_DECODE_ROUNDS)
        )));
        assert_eq!(
            decode_until_stable(&format!("/{}", encoded_a(MAX_DECODE_ROUNDS + 1))),
            None
        );
        assert!(is_approve_route(&format!(
            "/notes/{}",
            encoded_a(MAX_DECODE_ROUNDS + 1)
        )));
    }

    #[test]
    fn normalizes() {
        assert_eq!(normalize_segments("//A/./b\\c/../D/"), "/a/b/d");
        assert_eq!(normalize_segments("/../.."), "/");
    }

    #[test]
    fn refuses_under_a_path_prefix() {
        let url = resolve_api_url(
            "https://example.com/api",
            &format!("/agent/proposals/{P}/approve-all/"),
            &[],
        )
        .unwrap();
        assert!(is_approve_route(url.path()));
    }

    /// The guard refuses exactly the schema operations the manifest marks
    /// `decides_proposal`, and no generated command calls one.
    #[test]
    fn refuses_exactly_the_deciding_operations() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let read = |path: std::path::PathBuf| -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json")
        };
        let fill = |path: &str| {
            let mut out = String::new();
            let mut in_param = false;
            for c in path.chars() {
                match c {
                    '{' => in_param = true,
                    '}' => {
                        in_param = false;
                        out.push_str("x1");
                    }
                    _ if !in_param => out.push(c),
                    _ => {}
                }
            }
            out
        };
        let schema = read(root.join("schema/nocal-api.json"));
        let mut refused = Vec::new();
        for (path, item) in schema["paths"].as_object().expect("paths") {
            for method in ["get", "post", "put", "patch", "delete"] {
                if let Some(id) = item[method]["operationId"].as_str()
                    && is_approve_route(&fill(path))
                {
                    refused.push(id.to_string());
                }
            }
        }
        let mut deciding = Vec::new();
        for entry in std::fs::read_dir(root.join("manifest")).expect("manifest") {
            let path = entry.expect("entry").path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if !name.ends_with(".json") || name.starts_with('_') {
                continue;
            }
            for (id, value) in read(path).as_object().expect("object") {
                if value["exclude"] == "decides_proposal" {
                    deciding.push(id.clone());
                }
            }
        }
        refused.sort();
        deciding.sort();
        assert_eq!(refused, deciding);
        assert!(deciding.len() >= 4, "{deciding:?}");
        for spec in &crate::spec::specs().commands {
            assert!(!is_approve_route(&fill(&spec.path)), "{}", spec.path);
        }
    }
}
