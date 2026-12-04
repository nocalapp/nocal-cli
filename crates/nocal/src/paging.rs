//! `--limit`, `--cursor`, the versioned cursor token and `{items, next}`
//! (port of `src/paging.ts`).
//!
//! A page cursor is base64url JSON `{"v":1,"page":N,"per_page":M|null}`. A
//! before cursor is `{"v":1,"before":"<id>","limit":N|null}`. Scripts must
//! treat both as opaque.

use crate::errors::{CliError, Result, api_error, usage_error};
use crate::js::{base64url_decode, base64url_encode, stringify};
use serde_json::{Map, Value, json};

/// The largest page the API's default pagination returns.
pub const MAX_LIMIT: u64 = 100;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct PageQuery {
    pub per_page: Option<u64>,
    pub page: Option<u64>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct BeforeQuery {
    pub limit: Option<u64>,
    pub before: Option<String>,
}

fn bad_cursor() -> CliError {
    usage_error("--cursor must be the `next` value from an earlier page of the same list.")
}

fn mismatch() -> CliError {
    usage_error(
        "--limit must match the page size of the list the cursor came from. Leave out --limit to keep it.",
    )
}

/// A whole number from 1 to `max`.
pub fn parse_limit(value: &str, max: u64) -> Result<u64> {
    let bad = || usage_error(format!("--limit must be a whole number from 1 to {max}."));
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let digits = value.trim_start_matches('0');
    match digits.parse::<u64>() {
        Ok(n) if (1..=max).contains(&n) => Ok(n),
        _ => Err(bad()),
    }
}

pub fn encode_cursor(page: u64, per_page: Option<u64>) -> String {
    let value = json!({"v": 1, "page": page, "per_page": per_page});
    base64url_encode(stringify(&value).as_bytes())
}

pub fn encode_before_cursor(before: &str, limit: Option<u64>) -> String {
    let value = json!({"v": 1, "before": before, "limit": limit});
    base64url_encode(stringify(&value).as_bytes())
}

/// Decode a cursor's JSON object, or a usage error.
fn decode_object(token: &str) -> Result<Map<String, Value>> {
    if token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(bad_cursor());
    }
    let bytes = base64url_decode(token);
    let text = String::from_utf8_lossy(&bytes);
    match crate::js::parse(text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')) {
        Some(Value::Object(map)) => Ok(map),
        _ => Err(bad_cursor()),
    }
}

/// An integer >= 1 (`Number.isInteger(n) && n >= 1`).
fn page_number(value: Option<&Value>) -> Option<u64> {
    let n = value?.as_f64()?;
    (n.fract() == 0.0 && (1.0..=9_007_199_254_740_991.0).contains(&n)).then_some(n as u64)
}

fn is_v1(map: &Map<String, Value>) -> bool {
    map.get("v").and_then(Value::as_f64) == Some(1.0)
}

/// Map `--limit` and `--cursor` to `per_page` and `page`.
pub fn page_query(limit: Option<&str>, cursor: Option<&str>, max: u64) -> Result<PageQuery> {
    let mut query = PageQuery::default();
    if let Some(limit) = limit {
        query.per_page = Some(parse_limit(limit, max)?);
    }
    if let Some(cursor) = cursor {
        let c = decode_object(cursor)?;
        let page = page_number(c.get("page"));
        let per_page = match c.get("per_page") {
            Some(Value::Null) => Some(None),
            other => page_number(other).filter(|n| *n <= max).map(Some),
        };
        let (Some(page), Some(per_page), true) = (page, per_page, is_v1(&c)) else {
            return Err(bad_cursor());
        };
        if query.per_page.is_some() && query.per_page != per_page {
            return Err(mismatch());
        }
        if per_page.is_some() {
            query.per_page = per_page;
        }
        query.page = Some(page);
    }
    Ok(query)
}

/// Map `--limit` and `--cursor` to `limit` and `before`.
pub fn before_query(limit: Option<&str>, cursor: Option<&str>, max: u64) -> Result<BeforeQuery> {
    let mut query = BeforeQuery::default();
    if let Some(limit) = limit {
        query.limit = Some(parse_limit(limit, max)?);
    }
    if let Some(cursor) = cursor {
        let c = decode_object(cursor)?;
        let limit = match c.get("limit") {
            Some(Value::Null) => Some(None),
            other => page_number(other).filter(|n| *n <= max).map(Some),
        };
        let before = c
            .get("before")
            .and_then(Value::as_str)
            .filter(|b| !b.is_empty());
        let (Some(limit), Some(before), true) = (limit, before, is_v1(&c)) else {
            return Err(bad_cursor());
        };
        if query.limit.is_some() && query.limit != limit {
            return Err(mismatch());
        }
        if limit.is_some() {
            query.limit = limit;
        }
        query.before = Some(before.to_string());
    }
    Ok(query)
}

/// The API's `next` link as a cursor, or `null` when there is none.
pub fn next_cursor(next: Option<&Value>, query: &PageQuery) -> Result<Value> {
    let text = match next {
        None | Some(Value::Null) => return Ok(Value::Null),
        Some(Value::String(s)) if s.is_empty() => return Ok(Value::Null),
        Some(Value::String(s)) => s.clone(),
        Some(other) => crate::js::to_js_string(other),
    };
    let page = url::Url::parse(&text).ok().and_then(|u| {
        u.query_pairs()
            .find(|(k, _)| k == "page")
            .map(|(_, v)| v.into_owned())
    });
    let parsed = page
        .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|p| p.trim_start_matches('0').parse::<u64>().ok())
        .filter(|n| *n >= 1);
    match parsed {
        Some(n) => Ok(Value::String(encode_cursor(n, query.per_page))),
        None => Err(api_error(
            format!(
                "The API sent a next-page link the CLI cannot read: {}.",
                stringify(&Value::String(text))
            ),
            None,
        )),
    }
}

/// `{items, next, count}` from a DRF page, items as the API sent them.
pub fn to_page_list_output(body: &Map<String, Value>, query: &PageQuery) -> Result<Value> {
    let items = body
        .get("results")
        .cloned()
        .unwrap_or(Value::Array(Vec::new()));
    let count = body
        .get("count")
        .filter(|c| c.is_number())
        .cloned()
        .unwrap_or(Value::Null);
    Ok(json!({"items": items, "next": next_cursor(body.get("next"), query)?, "count": count}))
}

/// `{items, next}` from a before-style page.
pub fn to_before_list_output(
    items: Vec<Value>,
    has_more: bool,
    query: &BeforeQuery,
) -> Result<Value> {
    if !has_more || items.is_empty() {
        return Ok(json!({"items": items, "next": null}));
    }
    let id = match items.last().and_then(|l| l.get("id")) {
        Some(Value::String(s)) => s.clone(),
        Some(n @ Value::Number(_)) => crate::js::to_js_string(n),
        _ => {
            return Err(api_error(
                "The API said there are more items, but the last item has no id to page from.",
                None,
            ));
        }
    };
    let next = encode_before_cursor(&id, query.limit);
    Ok(json!({"items": items, "next": next}))
}

/// Add `--limit` and `--cursor` to a list command. `noun` is plural, such
/// as "Notes". `max` is the API's page size cap when it is below `MAX_LIMIT`.
pub fn add_page_options(cmd: crate::args::Cmd, noun: &str, max: u64) -> crate::args::Cmd {
    use crate::args::Opt;
    let fallback = if max == MAX_LIMIT {
        format!("the API's page size, {MAX_LIMIT}")
    } else {
        "the API's page size".to_string()
    };
    cmd.option(Opt::new(
        "--limit <n>",
        &format!("{noun} per page, 1 to {max} (default: {fallback})"),
    ))
    .option(Opt::new(
        "--cursor <cursor>",
        "Get the page after this one: the `next` value from the last page",
    ))
}

/// `{items, next}` from a DRF page, each item mapped.
pub fn to_list_output(
    body: &Value,
    map: impl Fn(&Value) -> Value,
    query: &PageQuery,
) -> Result<Value> {
    let items: Vec<Value> = body
        .get("results")
        .and_then(Value::as_array)
        .map(|r| r.iter().map(map).collect())
        .unwrap_or_default();
    Ok(json!({"items": items, "next": next_cursor(body.get("next"), query)?}))
}

/// The query pairs for a `PageQuery`: `per_page` then `page`, as set (the
/// key order of the TS `pageQuery` object).
pub fn page_pairs(query: &PageQuery) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    if let Some(p) = query.per_page {
        pairs.push(("per_page".to_string(), p.to_string()));
    }
    if let Some(p) = query.page {
        pairs.push(("page".to_string(), p.to_string()));
    }
    pairs
}

pub fn more_line(next: &str) -> String {
    format!("More: --cursor {next}")
}

/// One line per item, then "More: ..." when there is a next page, or
/// `empty` when there are no items.
pub fn list_text(list: &Value, empty: &str, line: impl Fn(&Value) -> String) -> String {
    let items = list
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        return empty.to_string();
    }
    let mut lines: Vec<String> = items.iter().map(line).collect();
    if let Some(Value::String(next)) = list.get("next")
        && !next.is_empty()
    {
        lines.push(more_line(next));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits() {
        assert_eq!(parse_limit("5", 50).unwrap(), 5);
        assert_eq!(parse_limit("050", 50).unwrap(), 50);
        for bad in [
            "0",
            "51",
            "-5",
            "1.5",
            "",
            " 5",
            "abc",
            "99999999999999999999999",
        ] {
            assert_eq!(
                parse_limit(bad, 50).unwrap_err().message,
                "--limit must be a whole number from 1 to 50.",
                "{bad}"
            );
        }
    }

    #[test]
    fn cursor_round_trip() {
        let c = encode_cursor(3, Some(20));
        assert_eq!(
            page_query(None, Some(&c), 100).unwrap(),
            PageQuery {
                per_page: Some(20),
                page: Some(3)
            }
        );
        assert_eq!(page_query(Some("20"), Some(&c), 100).unwrap().page, Some(3));
        assert_eq!(
            page_query(Some("10"), Some(&c), 100).unwrap_err().message,
            mismatch().message
        );
        let d = encode_cursor(2, None);
        assert_eq!(
            page_query(Some("7"), Some(&d), 100).unwrap_err().message,
            mismatch().message
        );
        assert_eq!(
            page_query(None, Some(&d), 100).unwrap(),
            PageQuery {
                per_page: None,
                page: Some(2)
            }
        );
        // A cursor whose page size is above this list's cap.
        assert_eq!(
            page_query(None, Some(&c), 10).unwrap_err().message,
            bad_cursor().message
        );
    }

    #[test]
    fn bad_cursors() {
        let enc = |s: &str| base64url_encode(s.as_bytes());
        for token in [
            "not a cursor".to_string(),
            "".to_string(),
            "abc=".to_string(),
            enc("[]"),
            enc(r#"{"v":2,"page":1,"per_page":null}"#),
            enc(r#"{"v":1,"page":0,"per_page":null}"#),
            enc(r#"{"v":1,"page":1.5,"per_page":null}"#),
            enc(r#"{"v":1,"page":"1","per_page":null}"#),
            enc(r#"{"v":1,"page":1}"#),
            enc(r#"{"v":1,"before":"x","limit":null}"#),
        ] {
            assert_eq!(
                page_query(None, Some(&token), 100).unwrap_err().message,
                bad_cursor().message,
                "{token}"
            );
        }
        assert_eq!(
            page_query(
                None,
                Some(&enc(r#"{"v":1,"page":1.0,"per_page":null}"#)),
                100
            )
            .unwrap()
            .page,
            Some(1)
        );
    }

    #[test]
    fn before_cursors() {
        let c = encode_before_cursor("r9", Some(5));
        assert_eq!(
            before_query(None, Some(&c), 50).unwrap(),
            BeforeQuery {
                limit: Some(5),
                before: Some("r9".into())
            }
        );
        assert!(before_query(None, Some(&encode_cursor(1, None)), 50).is_err());
        let out = to_before_list_output(
            vec![json!({"id": 4})],
            true,
            &BeforeQuery {
                limit: None,
                before: None,
            },
        )
        .unwrap();
        assert_eq!(out["next"], json!(encode_before_cursor("4", None)));
        assert!(to_before_list_output(vec![json!({})], true, &BeforeQuery::default()).is_err());
    }

    #[test]
    fn next_links() {
        let q = PageQuery {
            per_page: Some(10),
            page: None,
        };
        assert_eq!(next_cursor(None, &q).unwrap(), Value::Null);
        assert_eq!(next_cursor(Some(&json!("")), &q).unwrap(), Value::Null);
        assert_eq!(
            next_cursor(
                Some(&json!("https://api.nocal.app/notes/?page=2&per_page=10")),
                &q
            )
            .unwrap(),
            json!(encode_cursor(2, Some(10)))
        );
        assert_eq!(
            next_cursor(Some(&json!("/notes/?page=2")), &q)
                .unwrap_err()
                .message,
            "The API sent a next-page link the CLI cannot read: \"/notes/?page=2\"."
        );
        assert!(next_cursor(Some(&json!("https://x/?page=0")), &q).is_err());
    }

    #[test]
    fn text() {
        let list = json!({"items": [1, 2], "next": "abc"});
        assert_eq!(
            list_text(&list, "none", |v| v.to_string()),
            "1\n2\nMore: --cursor abc"
        );
        assert_eq!(
            list_text(&json!({"items": [], "next": null}), "none", |v| v
                .to_string()),
            "none"
        );
    }
}
