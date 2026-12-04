//! Curated commands ported so far. See `src/commands/` in the TS CLI.

pub mod api;
pub mod config;
pub mod conversations;
pub mod folders;
pub mod notes;
pub mod proposals;
pub mod team;
pub mod whoami;
pub mod working_on;

use crate::args::Cmd;

/// Every curated command, in help order. A new command adds its module
/// above and one line here.
pub fn all() -> Vec<Cmd> {
    vec![
        whoami::command(),
        notes::command(),
        folders::command(),
        working_on::command(),
        team::command(),
        proposals::command(),
        conversations::command(),
        api::command(),
        config::command(),
    ]
}
