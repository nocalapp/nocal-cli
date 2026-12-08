//! Reports one local run to the API for `nocal ask`: each model text, a
//! heartbeat every 15 s, and the end, to `POST /agent/runs/<id>/report/`
//! with the run token. The user's nocal login is never used here.

use crate::http::{ApiClient, ApiRequest, RequestBody};
use nocal_harness::{CODE_STOPPED, LocalAgentEvent};
use serde_json::{Map, Value, json};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How often a running local run tells the API it is alive.
pub const HEARTBEAT_MS: u64 = 15_000;
/// The most texts one report may carry (the API's limit).
pub const MAX_TEXTS_PER_REPORT: usize = 20;
/// The longest one report may take.
pub const REPORT_TIMEOUT_MS: u64 = 10_000;
/// How long `flush` waits for the last reports once the run ended.
pub const FLUSH_MS: u64 = REPORT_TIMEOUT_MS + 2_000;

/// The finish for a `Done` event. A stop reports `cancelled`.
pub fn finish_for(event: &LocalAgentEvent, model: Option<&str>) -> Value {
    let LocalAgentEvent::Done {
        ok,
        error,
        error_code,
        input_tokens,
        output_tokens,
        ..
    } = event
    else {
        return Value::Null;
    };
    let mut out = Map::new();
    let status = if *ok {
        "completed"
    } else if error_code.as_deref() == Some(CODE_STOPPED) {
        "cancelled"
    } else {
        "failed"
    };
    out.insert("status".into(), json!(status));
    if status == "failed" {
        let code = error_code
            .as_deref()
            .filter(|c| !c.is_empty())
            .unwrap_or("harness_failed");
        out.insert("error_code".into(), json!(code));
        if let Some(error) = error.as_deref().filter(|e| !e.is_empty()) {
            out.insert(
                "message".into(),
                json!(crate::js::utf16_prefix(error, 2000)),
            );
        }
    }
    if let Some(model) = model {
        out.insert("model".into(), json!(model));
    }
    out.insert("input_tokens".into(), json!(input_tokens.unwrap_or(0)));
    out.insert("output_tokens".into(), json!(output_tokens.unwrap_or(0)));
    Value::Object(out)
}

#[derive(Default)]
struct State {
    pending: Vec<String>,
    finish: Option<Value>,
    dead: bool,
    finished: bool,
    in_flight: bool,
    /// Jobs queued and not done yet.
    queued: usize,
    heartbeat_on: bool,
    /// Gives true while the run waits for the person. None: `waiting` is
    /// never sent.
    waiting: Option<Waiting>,
    /// A request was open at some time since the last report the API
    /// took: the next report says `waiting` even if none is open now.
    waited: bool,
}

type Waiting = Arc<dyn Fn() -> bool + Send + Sync>;

struct Shared {
    api: ApiClient,
    path: String,
    stop: Arc<dyn Fn() + Send + Sync>,
    state: Mutex<State>,
    idle: Condvar,
}

/// Sends reports in order, one at a time, on its own thread. Calls `stop`
/// when the API says the run ended (401, 404 or 409) or asks it to cancel.
/// A text that can't reach the API stays queued for the next report.
pub struct RunReporter {
    shared: Arc<Shared>,
    jobs: Sender<bool>,
    heartbeat_ms: u64,
    flush_ms: u64,
}

impl RunReporter {
    pub fn new(
        api: ApiClient,
        run_id: &str,
        stop: Arc<dyn Fn() + Send + Sync>,
        heartbeat_ms: u64,
        flush_ms: u64,
    ) -> RunReporter {
        let shared = Arc::new(Shared {
            api,
            path: format!(
                "/agent/runs/{}/report/",
                crate::js::encode_uri_component(run_id)
            ),
            stop,
            state: Mutex::new(State::default()),
            idle: Condvar::new(),
        });
        let (jobs, rx) = mpsc::channel::<bool>();
        let worker = shared.clone();
        std::thread::spawn(move || {
            for beat in rx {
                send(&worker, beat);
                let mut st = worker.state.lock().unwrap();
                st.queued -= 1;
                worker.idle.notify_all();
            }
        });
        RunReporter {
            shared,
            jobs,
            heartbeat_ms,
            flush_ms,
        }
    }

    fn schedule(&self, beat: bool) {
        self.shared.state.lock().unwrap().queued += 1;
        if self.jobs.send(beat).is_err() {
            self.shared.state.lock().unwrap().queued -= 1;
        }
    }

    /// From now on each report and heartbeat (never the finish) sends
    /// `"waiting": true` when a request was open at any time since the
    /// previous report: `waiting` gives true now, or gave true at the
    /// previous report, or `note_waiting` was called since. The API counts
    /// the whole gap since the previous report as waiting, so a short ask
    /// between two heartbeats still extends the run token. Use it only
    /// when the API's start answer has `waiting_extends_run`.
    pub fn report_waiting(&self, waiting: Waiting) {
        self.shared.state.lock().unwrap().waiting = Some(waiting);
    }

    /// A request opened: the next report says `waiting`, even if the
    /// request is answered before it goes. Does nothing until
    /// `report_waiting`.
    pub fn note_waiting(&self) {
        self.shared.state.lock().unwrap().waited = true;
    }

    /// Texts the API has not taken yet.
    pub fn unsent(&self) -> usize {
        self.shared.state.lock().unwrap().pending.len()
    }

    /// True once the API took the finish.
    pub fn finished(&self) -> bool {
        self.shared.state.lock().unwrap().finished
    }

    pub fn start_heartbeat(&self) {
        {
            let mut st = self.shared.state.lock().unwrap();
            if st.heartbeat_on || st.dead {
                return;
            }
            st.heartbeat_on = true;
        }
        let shared = self.shared.clone();
        let jobs = self.jobs.clone();
        let every = Duration::from_millis(self.heartbeat_ms);
        std::thread::spawn(move || {
            loop {
                let deadline = Instant::now() + every;
                while Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50).min(every));
                    if !shared.state.lock().unwrap().heartbeat_on {
                        return;
                    }
                }
                let mut st = shared.state.lock().unwrap();
                if !st.heartbeat_on {
                    return;
                }
                // Skipped while a report is on its way, so a hung API does
                // not pile them up.
                if !st.in_flight {
                    st.queued += 1;
                    drop(st);
                    if jobs.send(true).is_err() {
                        return;
                    }
                }
            }
        });
    }

    fn stop_heartbeat(&self) {
        self.shared.state.lock().unwrap().heartbeat_on = false;
    }

    pub fn text(&self, text: &str) {
        self.shared
            .state
            .lock()
            .unwrap()
            .pending
            .push(text.to_string());
        self.schedule(false);
    }

    pub fn finish(&self, finish: Value) {
        self.stop_heartbeat();
        self.shared.state.lock().unwrap().finish = Some(finish);
        self.schedule(false);
    }

    /// Returns when every report is done, or after `flush_ms`, or when
    /// `abandon` turns true (a second Ctrl-C). Sends once more what an
    /// earlier report could not.
    pub fn flush(&self, abandon: &dyn Fn() -> bool) {
        self.stop_heartbeat();
        let again = {
            let st = self.shared.state.lock().unwrap();
            !st.pending.is_empty() || (st.finish.is_some() && !st.finished)
        };
        if again {
            self.schedule(false);
        }
        let deadline = Instant::now() + Duration::from_millis(self.flush_ms);
        let mut st = self.shared.state.lock().unwrap();
        while st.queued > 0 && Instant::now() < deadline && !abandon() {
            st = self
                .shared
                .idle
                .wait_timeout(st, Duration::from_millis(50))
                .unwrap()
                .0;
        }
    }
}

impl Drop for RunReporter {
    fn drop(&mut self) {
        self.stop_heartbeat();
    }
}

fn send(shared: &Shared, mut beat: bool) {
    shared.state.lock().unwrap().in_flight = true;
    loop {
        let (texts, finish, source) = {
            let st = shared.state.lock().unwrap();
            if st.dead {
                break;
            }
            let texts: Vec<String> = st
                .pending
                .iter()
                .take(MAX_TEXTS_PER_REPORT)
                .cloned()
                .collect();
            let finish = if st.pending.len() <= MAX_TEXTS_PER_REPORT {
                st.finish.clone()
            } else {
                None
            };
            (texts, finish, st.waiting.clone())
        };
        if texts.is_empty() && finish.is_none() && !beat {
            break;
        }
        beat = false;
        let mut body = Map::new();
        if !texts.is_empty() {
            body.insert("texts".into(), json!(texts));
        }
        if let Some(finish) = &finish {
            body.insert("finish".into(), finish.clone());
        }
        // Sticky: a request open now, at the previous report, or opened
        // since. Taken here; put back if the API did not get it.
        let waiting = finish.is_none()
            && source.is_some_and(|w| {
                let now = w();
                let mut st = shared.state.lock().unwrap();
                let waited = std::mem::replace(&mut st.waited, now);
                waited || now
            });
        if waiting {
            body.insert("waiting".into(), json!(true));
        }
        let mut req = ApiRequest::new("POST", shared.path.clone());
        req.body = RequestBody::Json(Value::Object(body));
        match shared.api.request_json(&req, true) {
            Err(err) => {
                if waiting {
                    shared.state.lock().unwrap().waited = true;
                }
                if matches!(err.status, Some(401 | 404 | 409)) {
                    // The run token is dead or the run is over.
                    let mut st = shared.state.lock().unwrap();
                    st.dead = true;
                    st.heartbeat_on = false;
                    drop(st);
                    (shared.stop)();
                }
                // Otherwise offline for a moment: the texts stay queued.
                break;
            }
            Ok(result) => {
                let mut st = shared.state.lock().unwrap();
                st.pending.drain(..texts.len());
                if finish.is_some() {
                    st.finished = true;
                    st.dead = true;
                }
                drop(st);
                if result
                    .as_ref()
                    .and_then(|r| r.get("cancel_requested"))
                    .is_some_and(|v| crate::js::truthy(Some(v)))
                {
                    (shared.stop)();
                }
            }
        }
    }
    shared.state.lock().unwrap().in_flight = false;
}

/// A fake API on 127.0.0.1 for tests: records "METHOD path body" and
/// answers with `answer(n, method, path)` -> (status, JSON body).
#[cfg(test)]
pub(crate) mod fake {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    pub type Seen = Arc<Mutex<Vec<String>>>;

    pub fn serve(
        answer: impl Fn(usize, &str, &str) -> (u16, String) + Send + 'static,
    ) -> (String, Seen) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Seen = Arc::default();
        let log = seen.clone();
        std::thread::spawn(move || {
            for (n, stream) in listener.incoming().enumerate() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let lower = line.to_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let mut parts = first.split_whitespace();
                let (method, path) = (parts.next().unwrap(), parts.next().unwrap());
                log.lock().unwrap().push(format!(
                    "{method} {path} {}",
                    String::from_utf8_lossy(&body)
                ));
                let (status, text) = answer(n, method, path);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        (base, seen)
    }

    pub fn client(base: &str) -> crate::http::ApiClient {
        crate::http::ApiClient {
            base_url: base.to_string(),
            session: crate::auth::session::Session::Env("run-token".into()),
            user_agent: "nocal-test".into(),
            timeout_ms: 5_000,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn reporter(base: &str, stops: Arc<AtomicUsize>) -> RunReporter {
        let stop: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            stops.fetch_add(1, Ordering::SeqCst);
        });
        RunReporter::new(fake::client(base), "run_1", stop, 60_000, 5_000)
    }

    #[test]
    fn reports_texts_in_order_then_the_finish() {
        let (base, seen) = fake::serve(|_, _, _| (200, "{}".into()));
        let stops = Arc::new(AtomicUsize::new(0));
        let r = reporter(&base, stops.clone());
        for i in 0..25 {
            r.text(&format!("t{i}"));
        }
        r.finish(json!({"status": "completed"}));
        r.flush(&|| false);
        assert!(r.finished());
        assert_eq!(r.unsent(), 0);
        assert_eq!(stops.load(Ordering::SeqCst), 0);
        let seen = seen.lock().unwrap();
        let mut texts = Vec::new();
        for line in seen.iter() {
            assert!(
                line.starts_with("POST /agent/runs/run_1/report/ "),
                "{line}"
            );
            let body: Value = serde_json::from_str(line.splitn(3, ' ').nth(2).unwrap()).unwrap();
            let batch = body["texts"].as_array().map_or(0, Vec::len);
            assert!(batch <= MAX_TEXTS_PER_REPORT);
            texts.extend(body["texts"].as_array().cloned().unwrap_or_default());
        }
        let want: Vec<Value> = (0..25).map(|i| json!(format!("t{i}"))).collect();
        assert_eq!(texts, want);
        let last: Value =
            serde_json::from_str(seen.last().unwrap().splitn(3, ' ').nth(2).unwrap()).unwrap();
        assert_eq!(last["finish"]["status"], "completed");
    }

    #[test]
    fn a_dead_run_stops_and_sends_no_more() {
        for status in [401, 404, 409] {
            let (base, seen) = fake::serve(move |_, _, _| (status, "{}".into()));
            let stops = Arc::new(AtomicUsize::new(0));
            let r = reporter(&base, stops.clone());
            r.text("a");
            r.flush(&|| false);
            r.text("b");
            r.finish(json!({"status": "completed"}));
            r.flush(&|| false);
            assert_eq!(stops.load(Ordering::SeqCst), 1, "{status}");
            assert_eq!(seen.lock().unwrap().len(), 1, "{status}");
            assert!(!r.finished());
        }
    }

    #[test]
    fn reports_carry_waiting_from_any_ask_since_the_last_report() {
        let (base, seen) = fake::serve(|_, _, _| (200, "{}".into()));
        let r = RunReporter::new(fake::client(&base), "run_1", Arc::new(|| {}), 50, 5_000);
        // Not turned on: never sent.
        r.text("a");
        r.flush(&|| false);
        let waiting = Arc::new(std::sync::atomic::AtomicBool::new(true));
        r.report_waiting({
            let waiting = waiting.clone();
            Arc::new(move || waiting.load(Ordering::SeqCst))
        });
        r.text("b");
        r.flush(&|| false);
        // Heartbeats carry it too.
        r.start_heartbeat();
        let deadline = Instant::now() + Duration::from_secs(5);
        while seen.lock().unwrap().len() < 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        r.stop_heartbeat();
        while r.shared.state.lock().unwrap().queued > 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        let beats = seen.lock().unwrap().len();
        waiting.store(false, Ordering::SeqCst);
        // Open at the previous report: the next one still says waiting.
        r.text("c");
        r.flush(&|| false);
        // Now it is over.
        r.text("d");
        r.flush(&|| false);
        // A short ask that opened and closed between two reports.
        r.note_waiting();
        r.text("e");
        r.flush(&|| false);
        r.text("f");
        r.flush(&|| false);
        // Never on the finish, even right after an ask.
        r.note_waiting();
        r.finish(json!({"status": "completed"}));
        r.flush(&|| false);
        let bodies: Vec<Value> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|l| serde_json::from_str(l.splitn(3, ' ').nth(2).unwrap()).unwrap())
            .collect();
        assert_eq!(bodies[0], json!({"texts": ["a"]}));
        assert_eq!(bodies[1], json!({"texts": ["b"], "waiting": true}));
        assert_eq!(bodies[2], json!({"waiting": true}), "{bodies:?}");
        assert_eq!(
            &bodies[beats..beats + 4],
            &[
                json!({"texts": ["c"], "waiting": true}),
                json!({"texts": ["d"]}),
                json!({"texts": ["e"], "waiting": true}),
                json!({"texts": ["f"]}),
            ],
            "{bodies:?}"
        );
        let last = bodies.last().unwrap();
        assert!(last.get("waiting").is_none(), "{bodies:?}");
        assert_eq!(last["finish"]["status"], "completed");
    }

    #[test]
    fn cancel_requested_stops_the_run() {
        let (base, _seen) = fake::serve(|_, _, _| (200, r#"{"cancel_requested":true}"#.into()));
        let stops = Arc::new(AtomicUsize::new(0));
        let r = reporter(&base, stops.clone());
        r.text("a");
        r.flush(&|| false);
        assert_eq!(stops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_offline_report_keeps_the_text_for_the_next_one() {
        let (base, seen) = fake::serve(|n, _, _| {
            if n < 2 {
                (500, "{}".into())
            } else {
                (200, "{}".into())
            }
        });
        let stops = Arc::new(AtomicUsize::new(0));
        let r = reporter(&base, stops);
        r.text("a");
        r.flush(&|| false);
        assert_eq!(r.unsent(), 1);
        r.finish(json!({"status": "completed"}));
        r.flush(&|| false);
        assert!(r.finished());
        let seen = seen.lock().unwrap();
        assert!(
            seen.last().unwrap().contains(r#""texts":["a"]"#),
            "{seen:?}"
        );
    }

    #[test]
    fn finish_shapes() {
        let done = |ok: bool, code: Option<&str>, error: Option<&str>| LocalAgentEvent::Done {
            ok,
            error: error.map(String::from),
            error_code: code.map(String::from),
            result_text: None,
            input_tokens: Some(3),
            output_tokens: None,
            allow_rules: vec![],
        };
        assert_eq!(
            crate::js::stringify(&finish_for(&done(true, None, None), Some("m"))),
            r#"{"status":"completed","model":"m","input_tokens":3,"output_tokens":0}"#
        );
        assert_eq!(
            crate::js::stringify(&finish_for(
                &done(false, Some(CODE_STOPPED), Some("x")),
                None
            )),
            r#"{"status":"cancelled","input_tokens":3,"output_tokens":0}"#
        );
        assert_eq!(
            crate::js::stringify(&finish_for(&done(false, Some(""), Some("boom")), None)),
            r#"{"status":"failed","error_code":"harness_failed","message":"boom","input_tokens":3,"output_tokens":0}"#
        );
    }
}
