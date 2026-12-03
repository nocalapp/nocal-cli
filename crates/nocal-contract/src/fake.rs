//! The fake nocal API: answers from a case's `routes` and logs each request.

use serde_json::{Map, Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// A running fake API server on 127.0.0.1.
pub struct FakeApi {
    pub url: String,
    routes: Arc<Mutex<Vec<Value>>>,
    log: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeApi {
    /// Start a server with no routes. Give it routes with `set_routes`.
    pub fn start() -> FakeApi {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind fake API");
        let port = server.server_addr().to_ip().expect("ip address").port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let routes = Arc::new(Mutex::new(Vec::new()));
        let thread = {
            let log = Arc::clone(&log);
            let stop = Arc::clone(&stop);
            let routes = Arc::clone(&routes);
            std::thread::spawn(move || serve(server, routes, log, stop))
        };
        FakeApi {
            url: format!("http://127.0.0.1:{port}"),
            routes,
            log,
            stop,
            thread: Some(thread),
        }
    }

    /// The answers (see the crate README). Call it before the binary runs.
    pub fn set_routes(&self, routes: Vec<Value>) {
        *self.routes.lock().expect("routes") = routes;
    }

    /// The requests the server got, in order.
    pub fn requests(&self) -> Vec<Value> {
        self.log.lock().expect("log").clone()
    }
}

impl Drop for FakeApi {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(
    server: tiny_http::Server,
    routes: Arc<Mutex<Vec<Value>>>,
    log: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
) {
    let mut used: Vec<bool> = Vec::new();
    while !stop.load(Ordering::SeqCst) {
        let mut request = match server.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(r)) => r,
            Ok(None) => continue,
            Err(_) => break,
        };
        let method = request.method().as_str().to_string();
        let url = request.url().to_string();
        let (path, raw_query) = match url.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (url.clone(), String::new()),
        };
        let query = parse_query(&raw_query);
        let content_type = request
            .headers()
            .iter()
            .find(|h| h.field.equiv("Content-Type"))
            .map(|h| h.value.as_str().to_string())
            .unwrap_or_default();
        // Custom headers (`X-...`), such as those `nocal api -H` adds.
        let mut custom = Map::new();
        for h in request.headers() {
            let name = h.field.as_str().as_str().to_ascii_lowercase();
            if name.starts_with("x-") {
                custom.insert(name, json!(h.value.as_str()));
            }
        }
        let mut bytes = Vec::new();
        let _ = request.as_reader().read_to_end(&mut bytes);

        let mut entry = Map::new();
        entry.insert("method".into(), json!(method));
        entry.insert("path".into(), json!(path));
        if !query.is_empty() {
            entry.insert("query".into(), Value::Object(query.clone()));
        }
        if !custom.is_empty() {
            entry.insert("headers".into(), Value::Object(custom));
        }
        if !bytes.is_empty() {
            entry.insert("body".into(), body_value(&bytes, &content_type));
        }
        log.lock().expect("log").push(Value::Object(entry));

        let routes = routes.lock().expect("routes").clone();
        used.resize(routes.len(), false);
        let found = routes.iter().enumerate().find(|(i, route)| {
            !(used[*i] && route["once"].as_bool() == Some(true))
                && matches(route, &method, &path, &query)
        });
        let response = match found {
            Some((i, route)) => {
                used[i] = true;
                build_response(route)
            }
            None => build_response(&json!({
                "status": 404,
                "json": {"detail": format!("fake API: no route for {method} {url}")}
            })),
        };
        let _ = request.respond(response);
    }
}

fn matches(route: &Value, method: &str, path: &str, query: &Map<String, Value>) -> bool {
    let method_ok = route["method"]
        .as_str()
        .is_none_or(|m| m.eq_ignore_ascii_case(method));
    let path_ok = route["path"].as_str().is_none_or(|p| p == path);
    let query_ok = route["query"].as_object().is_none_or(|q| q == query);
    method_ok && path_ok && query_ok
}

fn build_response(route: &Value) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    let status = route["status"].as_u64().unwrap_or(200) as u16;
    let (body, mut content_type) = if let Some(j) = route.get("json") {
        (
            serde_json::to_vec(j).expect("json"),
            Some("application/json".to_string()),
        )
    } else if let Some(t) = route["text"].as_str() {
        (t.as_bytes().to_vec(), Some("text/plain".to_string()))
    } else {
        (Vec::new(), None)
    };
    if let Some(ct) = route["content_type"].as_str() {
        content_type = Some(ct.to_string());
    }
    let mut response = tiny_http::Response::from_data(body).with_status_code(status);
    if let Some(ct) = content_type {
        response.add_header(tiny_http::Header::from_bytes("Content-Type", ct).expect("header"));
    }
    if let Some(headers) = route["headers"].as_object() {
        for (name, value) in headers {
            let value = value.as_str().unwrap_or_default();
            response.add_header(
                tiny_http::Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("header"),
            );
        }
    }
    response
}

/// The query as an object. A key given more than once becomes an array.
pub fn parse_query(raw: &str) -> Map<String, Value> {
    let mut out = Map::new();
    for pair in raw.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let (k, v) = (percent_decode(k), percent_decode(v));
        match out.get_mut(&k) {
            Some(Value::Array(items)) => items.push(json!(v)),
            Some(existing) => *existing = json!([existing.clone(), v]),
            None => {
                out.insert(k, json!(v));
            }
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(b) => {
                        out.push(b);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The logged body: parsed JSON, the parts of a multipart form, or text.
fn body_value(bytes: &[u8], content_type: &str) -> Value {
    if content_type.contains("multipart/form-data")
        && let Some(boundary) = content_type.split("boundary=").nth(1)
    {
        return json!({ "multipart": multipart_parts(bytes, boundary.trim_matches('"')) });
    }
    let text = String::from_utf8_lossy(bytes).into_owned();
    if content_type.contains("json")
        && let Ok(v) = serde_json::from_str::<Value>(&text)
    {
        return v;
    }
    json!(text)
}

fn multipart_parts(bytes: &[u8], boundary: &str) -> Vec<Value> {
    let text = String::from_utf8_lossy(bytes);
    let marker = format!("--{boundary}");
    let mut parts = Vec::new();
    for chunk in text.split(&marker) {
        let chunk = chunk.strip_prefix("\r\n").unwrap_or(chunk);
        if chunk.is_empty() || chunk.starts_with("--") {
            continue;
        }
        let Some((head, content)) = chunk.split_once("\r\n\r\n") else {
            continue;
        };
        let content = content.strip_suffix("\r\n").unwrap_or(content);
        let mut part = Map::new();
        for line in head.lines() {
            if line.to_ascii_lowercase().starts_with("content-disposition") {
                for attr in ["name", "filename"] {
                    let key = format!("{attr}=\"");
                    if let Some(start) = line.find(&format!("; {key}")).map(|s| s + 2 + key.len()) {
                        let value: String =
                            line[start..].chars().take_while(|c| *c != '"').collect();
                        part.insert(attr.into(), json!(value));
                    }
                }
            }
        }
        part.insert("content".into(), json!(content));
        parts.push(Value::Object(part));
    }
    parts
}
