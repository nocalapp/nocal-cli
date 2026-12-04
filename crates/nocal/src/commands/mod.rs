//! Curated commands ported so far. See `src/commands/` in the TS CLI.

pub mod agent;
pub mod api;
pub mod ask;
pub mod config;
pub mod login;
pub mod logout;
pub mod whoami;

use crate::args::Cmd;

/// Every curated command, in help order. A new command adds its module
/// above and one line here.
pub fn all() -> Vec<Cmd> {
    vec![
        login::command(),
        logout::command(),
        whoami::command(),
        ask::command(),
        agent::command(),
        api::command(),
        config::command(),
    ]
}
