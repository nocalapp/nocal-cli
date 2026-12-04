//! Ask before a destructive action (port of `src/confirm.ts`).

use crate::errors::{CliError, EXIT_ERROR, EXIT_USAGE, Result, strip_control};
use std::io::{BufRead, IsTerminal};

/// - `yes`: go ahead.
/// - stdin and stderr are terminals: ask "<question> [y/N]" on stderr.
///   Only "y" or "yes" goes ahead; anything else is `cancelled` (exit 1).
/// - Otherwise: `confirmation_required` (exit 2). Nothing is sent.
pub fn confirm_action(yes: bool, question: &str, command: &str) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Err(CliError::new(
            format!(
                "{} Pass --yes to confirm: {} --yes",
                strip_control(question),
                strip_control(command)
            ),
            "confirmation_required",
            EXIT_USAGE,
        ));
    }
    crate::output::write_stderr(&format!("{} [y/N] ", strip_control(question)));
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    // `/^(y|yes)$/i.test(answer.trim())`, as in TS.
    let answer = crate::js::trim(&line);
    if answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes") {
        return Ok(());
    }
    Err(CliError::new(
        "Cancelled. Nothing was changed.",
        "cancelled",
        EXIT_ERROR,
    ))
}
