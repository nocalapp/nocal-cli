//! `Pen` (port of `src/style.ts`): how words look on one stream, with the
//! marks and colours that `nocal setup`, `nocal update` and the update
//! notice use.
//!
//! At a terminal a pen is rich: a mark opens a result (`✓`, `!`, `✗`), a
//! question starts with `›`, and a command to run shows as `  $ command`.
//! Through a pipe it is plain: the same words, no marks, no colours.
//! `NO_COLOR` and `TERM=dumb` turn the colours off and keep the marks.

use crate::config::{Env, env_value};
use std::io::IsTerminal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pen {
    /// Marks and the terminal layout: on when the stream is a terminal.
    pub rich: bool,
    /// Colours, bold and dim: on at a terminal, off with NO_COLOR or TERM=dumb.
    pub color: bool,
}

/// The mark kinds `say` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Ok,
    Caution,
    Note,
    Fail,
}

impl Pen {
    pub const PLAIN: Pen = Pen {
        rich: false,
        color: false,
    };
    pub const RICH: Pen = Pen {
        rich: true,
        color: true,
    };

    /// The pen for a stream that is (or is not) a terminal.
    pub fn new(is_tty: bool, env: &Env) -> Pen {
        let no_color = env_value(env, "NO_COLOR").is_some()
            || env.get("TERM").map(String::as_str) == Some("dumb");
        Pen {
            rich: is_tty,
            color: is_tty && !no_color,
        }
    }

    pub fn stdout(env: &Env) -> Pen {
        Pen::new(std::io::stdout().is_terminal(), env)
    }

    pub fn stderr(env: &Env) -> Pen {
        Pen::new(std::io::stderr().is_terminal(), env)
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.color && !text.is_empty() {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn bold(&self, text: &str) -> String {
        self.paint("1", text)
    }

    pub fn dim(&self, text: &str) -> String {
        self.paint("2", text)
    }

    pub fn cyan(&self, text: &str) -> String {
        self.paint("36", text)
    }

    fn marked(&self, code: &str, mark: &str, text: &str) -> String {
        if self.rich {
            format!("{} {text}", self.paint(code, mark))
        } else {
            text.to_string()
        }
    }

    /// A step that worked: `✓ text`.
    pub fn ok(&self, text: &str) -> String {
        self.marked("32", "✓", text)
    }

    /// Something to take care with: `! text`.
    pub fn caution(&self, text: &str) -> String {
        self.marked("33", "!", text)
    }

    /// A failure: `✗ text`.
    pub fn fail(&self, text: &str) -> String {
        self.marked("31", "✗", text)
    }

    /// The mark that opens a question: `›`.
    pub fn prompt(&self) -> String {
        self.paint("36", "›")
    }

    /// A command to run: `  $ command`.
    pub fn cmd(&self, command: &str) -> String {
        if self.rich {
            format!("  {} {command}", self.dim("$"))
        } else {
            format!("  {command}")
        }
    }

    /// A fact that comes second: dim, under the line it belongs to.
    pub fn note(&self, text: &str) -> String {
        if self.rich {
            format!("  {}", self.dim(text))
        } else {
            text.to_string()
        }
    }

    /// The heading that opens a flow, and the dim line under it.
    pub fn title(&self, text: &str, under: &str) -> String {
        if self.rich {
            format!(
                "{} {}\n{}",
                self.bold("■"),
                self.bold(text),
                self.dim(under)
            )
        } else {
            format!("{text}\n{under}")
        }
    }

    /// One of the marks by kind.
    pub fn mark(&self, kind: Mark, text: &str) -> String {
        match kind {
            Mark::Ok => self.ok(text),
            Mark::Caution => self.caution(text),
            Mark::Note => self.note(text),
            Mark::Fail => self.fail(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Env {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn plain_and_rich() {
        assert_eq!(Pen::PLAIN.ok("Done."), "Done.");
        assert_eq!(Pen::PLAIN.cmd("nocal login"), "  nocal login");
        assert_eq!(Pen::PLAIN.title("A", "b"), "A\nb");
        assert_eq!(Pen::RICH.ok("Done."), "\x1b[32m✓\x1b[0m Done.");
        assert_eq!(Pen::RICH.cmd("x"), "  \x1b[2m$\x1b[0m x");
        assert_eq!(Pen::RICH.dim(""), "");
    }

    #[test]
    fn no_color_keeps_marks() {
        let pen = Pen::new(true, &env(&[("NO_COLOR", "1")]));
        assert_eq!(pen.caution("Careful."), "! Careful.");
        let pen = Pen::new(true, &env(&[("TERM", "dumb")]));
        assert_eq!(pen.fail("No."), "✗ No.");
        assert!(!Pen::new(false, &env(&[])).rich);
        // An empty NO_COLOR does not count, as Boolean("") is false.
        assert!(Pen::new(true, &env(&[("NO_COLOR", "")])).color);
    }
}
