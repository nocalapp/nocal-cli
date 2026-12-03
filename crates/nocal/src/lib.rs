//! The `nocal` CLI: the Rust port of the TypeScript CLI in `src/`.
//!
//! These modules are the shared core: errors and exit codes, config and
//! profiles, private file writes, the token store and session, the HTTP
//! client and its guards, paging and output. Each one ports the TS module
//! with the same name, and matches its messages and rules.

pub mod auth;
pub mod body;
pub mod config;
pub mod config_file;
pub mod confirm;
pub mod download;
pub mod errors;
pub mod guard;
pub mod http;
pub mod input;
pub mod js;
pub mod output;
pub mod paging;
pub mod private_file;

#[cfg(test)]
mod tests {
    #[test]
    fn version_matches_package_json() {
        let package = include_str!("../../../package.json");
        let value: serde_json::Value = serde_json::from_str(package).unwrap();
        assert_eq!(value["version"], crate::http::VERSION);
    }
}
