//! Curated commands ported so far. See `src/commands/` in the TS CLI.

pub mod agent;
pub mod api;
pub mod ask;
pub mod brief;
pub mod calendars;
pub mod completion;
pub mod config;
pub mod conversations;
pub mod events;
pub mod folders;
pub mod login;
pub mod logout;
pub mod needs_you;
pub mod notes;
pub mod proposals;
pub mod setup;
pub mod tasks;
pub mod team;
pub mod update;
pub mod week;
pub mod whoami;
pub mod working_on;

use crate::args::Cmd;

/// Every curated command, in help order. A new command adds its module
/// above and one line here.
pub fn all() -> Vec<Cmd> {
    vec![
        setup::command(),
        login::command(),
        logout::command(),
        whoami::command(),
        notes::command(),
        folders::command(),
        tasks::command(),
        week::command(),
        events::command(),
        calendars::command(),
        working_on::command(),
        team::command(),
        needs_you::command(),
        proposals::command(),
        brief::command(),
        ask::command(),
        conversations::command(),
        agent::command(),
        api::command(),
        config::command(),
        completion::command(),
        update::command(),
    ]
}
