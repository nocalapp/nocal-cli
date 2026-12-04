//! Curated commands ported so far. See `src/commands/` in the TS CLI.

pub mod api;
pub mod brief;
pub mod calendars;
pub mod config;
pub mod events;
pub mod folders;
pub mod notes;
pub mod tasks;
pub mod week;
pub mod whoami;

use crate::args::Cmd;

/// Every curated command, in help order. A new command adds its module
/// above and one line here.
pub fn all() -> Vec<Cmd> {
    vec![
        whoami::command(),
        notes::command(),
        folders::command(),
        tasks::command(),
        week::command(),
        events::command(),
        calendars::command(),
        brief::command(),
        api::command(),
        config::command(),
    ]
}
