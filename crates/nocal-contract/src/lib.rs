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
/// root (such as `dist/index.js`) becomes an absolute path, because each
/// case runs in its own folder.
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

/// Cases and help-walk commands the binary under test does not have yet,
/// from `pending.json`. Empty for the TypeScript build, which is the
/// reference and must pass everything.
#[derive(Debug, Default)]
pub struct Pending {
    /// Case ids, or a file prefix such as `notes/`.
    pub cases: Vec<String>,
    /// Command paths without `nocal`, such as `notes list`.
    pub help: Vec<String>,
}

impl Pending {
    /// The entry that covers this case id, if any.
    pub fn case_entry(&self, id: &str) -> Option<&str> {
        self.cases
            .iter()
            .find(|e| {
                if e.ends_with('/') {
                    id.starts_with(e.as_str())
                } else {
                    id == e.as_str()
                }
            })
            .map(String::as_str)
    }
}

impl Pending {
    /// The pending command a case runs: the first words of its argv (flags
    /// left out) that name a command in `help`. `None` when the case runs
    /// a command that is already ported, so a prefix entry such as
    /// `notes/` cannot hide a new failing case for a ported command.
    pub fn case_command(&self, argv: &[String]) -> Option<&str> {
        let words: Vec<&str> = argv
            .iter()
            .map(String::as_str)
            .filter(|w| !w.starts_with('-'))
            .collect();
        self.help
            .iter()
            .filter(|p| {
                let parts: Vec<&str> = p.split(' ').collect();
                words.starts_with(&parts)
            })
            .max_by_key(|p| p.len())
            .map(String::as_str)
    }
}

/// True for the TypeScript build: `node <script>`.
pub fn is_typescript_build(bin: &[String]) -> bool {
    bin.first()
        .and_then(|p| std::path::Path::new(p).file_name())
        .is_some_and(|n| n == "node" || n == "node.exe")
}

/// The pending list for `bin`.
pub fn pending(bin: &[String]) -> Pending {
    if is_typescript_build(bin) {
        return Pending::default();
    }
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("pending.json");
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("pending.json"))
            .expect("pending.json is JSON");
    let list = |key: &str| -> Vec<String> {
        doc[key]
            .as_array()
            .expect("pending.json list")
            .iter()
            .map(|v| v.as_str().expect("pending.json string").to_string())
            .collect()
    };
    Pending {
        cases: list("cases"),
        help: list("help"),
    }
}
