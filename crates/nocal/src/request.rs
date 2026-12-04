//! The request helper curated commands use (port of `src/request.ts`).
//!
//! `request(api, "GET", "/notes/{id}/", &[("id", id)], query, body)` fills
//! the path (each value URL-encoded, "." and ".." refused), sends the
//! query and the JSON body, and returns the JSON answer. A DELETE may
//! answer with an empty body; then the result is `null`.

use crate::errors::Result;
use crate::http::{ApiClient, ApiRequest, RequestBody};
use serde_json::Value;

/// Query pairs, in order. `None` values are left out (`undefined`).
pub type Query = Vec<(String, String)>;

/// Add `key=value` to a query when there is a value.
pub fn push(query: &mut Query, key: &str, value: Option<impl ToString>) {
    if let Some(v) = value {
        query.push((key.to_string(), v.to_string()));
    }
}

/// Fill a path template such as `/notes/{id}/`.
pub fn fill_path(template: &str, params: &[(&str, &str)]) -> Result<String> {
    let owned: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    crate::spec::fill_path(template, &owned)
}

/// Send one API request and return its JSON body (`null` when empty).
pub fn request(
    api: &ApiClient,
    method: &str,
    template: &str,
    params: &[(&str, &str)],
    query: Query,
    body: Option<Value>,
) -> Result<Value> {
    let mut req = ApiRequest::new(method, fill_path(template, params)?);
    req.query = query;
    if let Some(body) = body {
        req.body = RequestBody::Json(body);
    }
    // Any 204 may be empty. A DELETE may also answer 200 with no body.
    Ok(api
        .request_json(&req, method == "DELETE")?
        .unwrap_or(Value::Null))
}
