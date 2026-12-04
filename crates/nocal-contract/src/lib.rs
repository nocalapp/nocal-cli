//! Black-box contract tests for the `nocal` CLI.
//!
//! The runner starts any `nocal` binary (env `NOCAL_BIN`) against a fake API
//! server on 127.0.0.1, then compares its exit code, stdout, stderr and the
//! requests the fake server got with the values in a case file. See
//! `README.md` in this crate for the case format.

pub mod case;
pub mod fake;
pub mod normalize;
pub mod run;

use std::path::PathBuf;

/// The repository root (two levels above this crate).
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

/// The folder that holds the case files.
pub fn cases_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("cases")
}

/// The binary to test, split into program and leading arguments. `None`
/// when `NOCAL_BIN` is not set. A part that names a file under the repo
/// root (such as `target/debug/nocal`) becomes an absolute path, because
/// each case runs in its own folder.
pub fn nocal_bin() -> Option<Vec<String>> {
    let raw = std::env::var("NOCAL_BIN").ok()?;
    let root = repo_root();
    let parts: Vec<String> = raw
        .split_whitespace()
        .map(|part| {
            let candidate = root.join(part);
            if part.contains('/') && !part.starts_with('/') && candidate.exists() {
                candidate.to_string_lossy().into_owned()
            } else {
                part.to_string()
            }
        })
        .collect();
    if parts.is_empty() { None } else { Some(parts) }
}

/// True when `RECORD=1`: write the binary's output as the expected values.
pub fn recording() -> bool {
    std::env::var("RECORD").is_ok_and(|v| v == "1")
}
