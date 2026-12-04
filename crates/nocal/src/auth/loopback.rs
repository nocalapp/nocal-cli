//! The one-shot HTTP server on 127.0.0.1 that receives the OAuth redirect
//! (port of `src/auth/loopback.ts`, RFC 8252 section 7.3). The OS picks a
//! free port; the auth server accepts any port on
//! `http://127.0.0.1/callback`.
//!
//! The server is small and strict: each connection gets one request, with
//! a bounded head and a read timeout, and is closed after the answer.

use super::callback_page::{CallbackPageView, Tone, callback_page_csp, render_callback_page};
use crate::errors::{CliError, EXIT_AUTH, Result, auth_error, plain_error, strip_control};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const LOOPBACK_HOST: &str = "127.0.0.1";
pub const CALLBACK_PATH: &str = "/callback";
/// How long `nocal login` waits for the browser.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// The largest request head the server reads.
const MAX_HEAD_BYTES: usize = 16 * 1024;
/// How long one connection may take to send its whole request head. One
/// deadline for the whole head, so a client that sends a byte now and then
/// can't hold a thread.
const REQUEST_DEADLINE: Duration = Duration::from_secs(10);
/// Connections handled at once; more are closed at once.
const MAX_CONNECTIONS: usize = 64;
const BACK_TO_TERMINAL: &str = "Go back to your terminal. You can close this tab.";

/// The auth server sent `error=...` back to the callback.
pub fn oauth_callback_error(oauth_error: &str, description: Option<&str>) -> CliError {
    let message = if oauth_error == "access_denied" {
        "Login was canceled in the browser.".to_string()
    } else {
        let description = description
            .map(strip_control)
            .filter(|d| !d.is_empty())
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        format!("Login failed: {}{description}", strip_control(oauth_error))
    };
    CliError::new(message, "auth_failed", EXIT_AUTH)
}

type Outcome = std::result::Result<String, CliError>;

struct Shared {
    expected_state: String,
    done: AtomicBool,
    sender: Mutex<Option<Sender<Outcome>>>,
    connections: AtomicUsize,
    request_deadline: Duration,
    max_connections: usize,
}

impl Shared {
    fn finish(&self, outcome: Outcome) {
        if self.done.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(sender) = self.sender.lock().unwrap().take() {
            let _ = sender.send(outcome);
        }
    }
}

pub struct LoopbackServer {
    /// The exact `redirect_uri` for the authorize and token requests.
    pub redirect_uri: String,
    pub port: u16,
    receiver: Receiver<Outcome>,
    stop: Arc<AtomicBool>,
    timeout: Duration,
}

impl LoopbackServer {
    /// Start listening on 127.0.0.1, on a port the OS picks.
    pub fn start(expected_state: &str, timeout: Duration) -> Result<LoopbackServer> {
        Self::start_with(expected_state, timeout, REQUEST_DEADLINE, MAX_CONNECTIONS)
    }

    fn start_with(
        expected_state: &str,
        timeout: Duration,
        request_deadline: Duration,
        max_connections: usize,
    ) -> Result<LoopbackServer> {
        let listener = TcpListener::bind((LOOPBACK_HOST, 0)).map_err(|e| {
            plain_error(format!(
                "Could not start the login callback server on {LOOPBACK_HOST} (ports 0): {e}"
            ))
        })?;
        let port = listener
            .local_addr()
            .map_err(|e| plain_error(e.to_string()))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| plain_error(e.to_string()))?;
        let (sender, receiver) = mpsc::channel();
        let shared = Arc::new(Shared {
            expected_state: expected_state.to_string(),
            done: AtomicBool::new(false),
            sender: Mutex::new(Some(sender)),
            connections: AtomicUsize::new(0),
            request_deadline,
            max_connections,
        });
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        std::thread::spawn(move || accept_loop(listener, shared, stop_flag));
        Ok(LoopbackServer {
            redirect_uri: format!("http://{LOOPBACK_HOST}:{port}{CALLBACK_PATH}"),
            port,
            receiver,
            stop,
            timeout,
        })
    }

    /// The authorization code, or the OAuth error, a missing code or the
    /// timeout. A callback with the wrong state is ignored.
    pub fn wait_for_code(&self) -> Result<String> {
        match self.receiver.recv_timeout(self.timeout) {
            Ok(outcome) => outcome,
            Err(RecvTimeoutError::Timeout) => Err(auth_error(
                "Login timed out. Run `nocal login` again.",
                "login_timeout",
            )),
            Err(RecvTimeoutError::Disconnected) => {
                Err(auth_error("Login was stopped.", "auth_failed"))
            }
        }
    }

    /// Stop listening.
    pub fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.close();
    }
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if shared.connections.load(Ordering::SeqCst) >= shared.max_connections {
                    drop(stream);
                    continue;
                }
                shared.connections.fetch_add(1, Ordering::SeqCst);
                let shared = shared.clone();
                std::thread::spawn(move || {
                    handle_connection(stream, &shared);
                    shared.connections.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

/// Read the request head: up to the blank line, bounded in size and by
/// `deadline` for the whole head.
fn read_head(stream: &mut TcpStream, deadline: Instant) -> Option<String> {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        if left.is_zero() {
            return None;
        }
        stream.set_read_timeout(Some(left)).ok()?;
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        head.extend_from_slice(&buf[..n]);
        if let Some(end) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            head.truncate(end);
            return Some(String::from_utf8_lossy(&head).into_owned());
        }
        if head.len() > MAX_HEAD_BYTES {
            return None;
        }
    }
}

fn handle_connection(mut stream: TcpStream, shared: &Shared) {
    let _ = stream.set_nonblocking(false);
    let deadline = Instant::now() + shared.request_deadline;
    let _ = stream.set_write_timeout(Some(REQUEST_DEADLINE));
    let Some(head) = read_head(&mut stream, deadline) else {
        return;
    };
    let mut words = head.lines().next().unwrap_or("").split(' ');
    let method = words.next().unwrap_or("");
    let target = words.next().unwrap_or("/");
    let (status, view, outcome) = handle_callback(method, target, shared);
    respond(&mut stream, status, &view);
    if let Some(outcome) = outcome {
        shared.finish(outcome);
    }
}

struct View {
    tone: Tone,
    headline: &'static str,
    detail: &'static str,
    code: Option<String>,
}

fn view(tone: Tone, headline: &'static str, detail: &'static str) -> View {
    View {
        tone,
        headline,
        detail,
        code: None,
    }
}

fn handle_callback(method: &str, target: &str, shared: &Shared) -> (u16, View, Option<Outcome>) {
    let base = url::Url::parse(&format!("http://{LOOPBACK_HOST}")).expect("base URL");
    let url = base.join(target).unwrap_or(base);
    if method != "GET" || url.path() != CALLBACK_PATH {
        return (
            404,
            view(
                Tone::Error,
                "Not found",
                "This address only takes the nocal CLI sign-in.",
            ),
            None,
        );
    }
    if shared.done.load(Ordering::SeqCst) {
        return (
            400,
            view(
                Tone::Ok,
                "This sign-in is already finished",
                BACK_TO_TERMINAL,
            ),
            None,
        );
    }
    // URLSearchParams.get: the first value.
    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    if param("state").as_deref() != Some(shared.expected_state.as_str()) {
        // Not from this login: maybe a stale tab, maybe another page poking
        // the port. Turn it away and keep waiting.
        return (
            400,
            view(
                Tone::Error,
                "This sign-in does not match",
                "It is not the sign-in in progress. Finish signing in from the tab the nocal CLI opened.",
            ),
            None,
        );
    }
    if let Some(error) = param("error").filter(|e| !e.is_empty()) {
        let description = param("error_description");
        let mut page = view(Tone::Error, "Sign-in failed", BACK_TO_TERMINAL);
        page.code = Some(error.chars().take_utf16(200));
        return (
            400,
            page,
            Some(Err(oauth_callback_error(&error, description.as_deref()))),
        );
    }
    match param("code").filter(|c| !c.is_empty()) {
        None => (
            400,
            view(
                Tone::Error,
                "Sign-in failed",
                "No authorization code came back. Run nocal login again.",
            ),
            Some(Err(auth_error(
                "Login failed: the callback had no authorization code.",
                "auth_failed",
            ))),
        ),
        Some(code) => (
            200,
            view(Tone::Ok, "You're signed in", BACK_TO_TERMINAL),
            Some(Ok(code)),
        ),
    }
}

/// `String.slice(0, n)`: the first n UTF-16 units.
trait TakeUtf16 {
    fn take_utf16(self, n: usize) -> String;
}

impl<I: Iterator<Item = char>> TakeUtf16 for I {
    fn take_utf16(self, n: usize) -> String {
        let text: String = self.collect();
        crate::js::utf16_prefix(&text, n)
    }
}

fn respond(stream: &mut TcpStream, status: u16, view: &View) {
    let body = render_callback_page(&CallbackPageView {
        tone: view.tone,
        headline: view.headline,
        detail: view.detail,
        code: view.code.as_deref(),
    });
    let reason = crate::http::reason_phrase(status);
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: {}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        callback_page_csp(),
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(port: u16, target: &str) -> (u16, String) {
        let mut stream = TcpStream::connect((LOOPBACK_HOST, port)).unwrap();
        write!(
            stream,
            "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
        )
        .unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        let status = text[9..12].parse().unwrap();
        (status, text)
    }

    #[test]
    fn wrong_state_is_ignored_then_the_code_wins() {
        let server = LoopbackServer::start("good", Duration::from_secs(5)).unwrap();
        assert_eq!(
            server.redirect_uri,
            format!("http://127.0.0.1:{}/callback", server.port)
        );
        let (status, page) = get(server.port, "/nope");
        assert_eq!(status, 404);
        assert!(page.contains("Content-Security-Policy: default-src 'none'"));
        assert_eq!(get(server.port, "/callback?state=bad&code=x").0, 400);
        let (status, page) = get(server.port, "/callback?state=good&code=abc");
        assert_eq!(status, 200);
        assert!(page.contains("You&#39;re signed in"));
        assert_eq!(server.wait_for_code().unwrap(), "abc");
        let (status, page) = get(server.port, "/callback?state=good&code=again");
        assert_eq!(status, 400);
        assert!(page.contains("already finished"));
        server.close();
    }

    #[test]
    fn oauth_error_and_missing_code() {
        let server = LoopbackServer::start("s", Duration::from_secs(5)).unwrap();
        get(server.port, "/callback?state=s&error=access_denied");
        let err = server.wait_for_code().unwrap_err();
        assert_eq!(err.message, "Login was canceled in the browser.");
        assert_eq!((err.code, err.exit_code), ("auth_failed", 3));

        let server = LoopbackServer::start("s", Duration::from_secs(5)).unwrap();
        let (_, page) = get(
            server.port,
            "/callback?state=s&error=server_error&error_description=down%0Anow",
        );
        assert!(page.contains("<code>server_error</code>"));
        assert_eq!(
            server.wait_for_code().unwrap_err().message,
            "Login failed: server_error (down now)"
        );

        let server = LoopbackServer::start("s", Duration::from_secs(5)).unwrap();
        get(server.port, "/callback?state=s");
        assert_eq!(
            server.wait_for_code().unwrap_err().message,
            "Login failed: the callback had no authorization code."
        );
    }

    #[test]
    fn a_slow_client_is_dropped_and_a_real_request_is_served() {
        // One connection at a time, so the slow client blocks everyone
        // until its deadline drops it.
        let server =
            LoopbackServer::start_with("s", Duration::from_secs(5), Duration::from_millis(300), 1)
                .unwrap();
        let mut slow = TcpStream::connect((LOOPBACK_HOST, server.port)).unwrap();
        let started = Instant::now();
        let mut dropped = false;
        while started.elapsed() < Duration::from_secs(3) {
            // A byte every 50 ms: each read is quick, the whole head is not.
            if slow.write_all(b"G").is_err() {
                dropped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(dropped, "the slow client was never dropped");
        assert!(started.elapsed() < Duration::from_secs(2));
        // The slot is free again: a real callback gets through.
        let (status, _) = get(server.port, "/callback?state=s&code=abc");
        assert_eq!(status, 200);
        assert_eq!(server.wait_for_code().unwrap(), "abc");
    }

    #[test]
    fn times_out_and_drops_a_huge_head() {
        let server = LoopbackServer::start("s", Duration::from_millis(200)).unwrap();
        let mut stream = TcpStream::connect((LOOPBACK_HOST, server.port)).unwrap();
        let _ = stream.write_all(&vec![b'a'; MAX_HEAD_BYTES + 2048]);
        let err = server.wait_for_code().unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            ("login_timeout", "Login timed out. Run `nocal login` again.")
        );
    }
}
