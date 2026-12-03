//! JSON or text output, and errors on stderr (port of `src/output.ts`).

use crate::errors::{CliError, strip_control};
use serde_json::Value;
use std::io::{IsTerminal, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Json,
    Human,
}

/// `--json` wins, then the profile's `output`, then: a terminal gets text,
/// anything else gets JSON.
pub fn resolve_mode(json: bool, is_tty: bool, preference: Option<&str>) -> Mode {
    match (json, preference) {
        (true, _) | (_, Some("json")) => Mode::Json,
        (_, Some("text")) => Mode::Human,
        _ if is_tty => Mode::Human,
        _ => Mode::Json,
    }
}

pub fn stdout_is_tty() -> bool {
    std::io::stdout().is_terminal()
}

/// Write to stdout. When the reader went away (`nocal ... | head -1`),
/// exit quietly, as the TS CLI does.
pub fn write_stdout(bytes: &[u8]) {
    let mut out = std::io::stdout().lock();
    if let Err(e) = out.write_all(bytes).and_then(|_| out.flush())
        && e.kind() == std::io::ErrorKind::BrokenPipe
    {
        std::process::exit(0);
    }
}

pub fn write_stderr(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(text.as_bytes());
    let _ = err.flush();
}

fn ensure_newline(text: &str) -> String {
    if text.ends_with('\n') {
        text.to_string()
    } else {
        format!("{text}\n")
    }
}

/// Results go to stdout; errors and notes go to stderr.
#[derive(Debug, Clone, Copy)]
pub struct Output {
    pub mode: Mode,
    pub stdout_tty: bool,
}

impl Output {
    pub fn new(mode: Mode) -> Self {
        Output {
            mode,
            stdout_tty: stdout_is_tty(),
        }
    }

    /// JSON in JSON mode, `human()` otherwise.
    pub fn result(&self, data: &Value, human: impl FnOnce(&Value) -> String) {
        match self.mode {
            Mode::Json => self.json(data),
            Mode::Human => write_stdout(ensure_newline(&human(data)).as_bytes()),
        }
    }

    /// Pretty on a terminal, one compact line otherwise.
    pub fn json(&self, data: &Value) {
        let text = if self.stdout_tty {
            crate::js::stringify_pretty(data)
        } else {
            crate::js::stringify(data)
        };
        write_stdout(format!("{text}\n").as_bytes());
    }

    pub fn raw(&self, text: &str) {
        write_stdout(ensure_newline(text).as_bytes());
    }

    pub fn note(&self, message: &str) {
        write_stderr(&ensure_newline(message));
    }

    pub fn error(&self, err: &CliError) {
        write_stderr(&self.error_text(err));
    }

    pub fn error_text(&self, err: &CliError) -> String {
        match self.mode {
            Mode::Json => format!("{}\n", crate::js::stringify(&err.to_json())),
            Mode::Human => format!("error: {}\n", strip_control(&err.message)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::usage_error;

    #[test]
    fn modes() {
        assert_eq!(resolve_mode(true, true, Some("text")), Mode::Json);
        assert_eq!(resolve_mode(false, true, Some("json")), Mode::Json);
        assert_eq!(resolve_mode(false, false, Some("text")), Mode::Human);
        assert_eq!(resolve_mode(false, true, Some("auto")), Mode::Human);
        assert_eq!(resolve_mode(false, false, None), Mode::Json);
    }

    #[test]
    fn error_text() {
        let err = usage_error("bad\u{1b}[0m thing");
        let json = Output {
            mode: Mode::Json,
            stdout_tty: false,
        };
        assert_eq!(
            json.error_text(&err),
            "{\"error\":{\"code\":\"usage\",\"message\":\"bad\\u001b[0m thing\"}}\n"
        );
        let human = Output {
            mode: Mode::Human,
            stdout_tty: false,
        };
        assert_eq!(human.error_text(&err), "error: bad[0m thing\n");
    }
}
