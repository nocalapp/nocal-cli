//! Recent project folders, for the host's folder picker: the folders the
//! user worked in with Claude Code and Codex. Read only; never fails.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;
use serde_json::Value;

/// The most folders listed.
pub const MAX_WORK_DIRS: usize = 20;
/// The most session files read per CLI, newest first.
const MAX_FILES: usize = 400;
/// How much of a session file is read for its `cwd`.
const READ_BYTES: u64 = 64 * 1024;

/// One recent folder.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkDir {
    pub path: String,
    /// When a session there last changed, as ISO 8601 UTC.
    pub last_used: String,
}

/// The recent folders in the user's home: newest first, at most
/// `MAX_WORK_DIRS`, only folders that still exist.
pub fn recent_work_dirs() -> Vec<WorkDir> {
    match super::home_dir() {
        Some(home) => recent_work_dirs_in(&home, &|key| std::env::var(key).ok()),
        None => vec![],
    }
}

/// `recent_work_dirs` with the home folder and env given (tests).
///
/// - Claude Code: each folder in `$CLAUDE_CONFIG_DIR/projects` or
///   `~/.claude/projects`; the `cwd` of the newest line that has one, in its
///   newest `.jsonl` file. The folder name is not decoded: it loses `-`.
/// - Codex: `$CODEX_HOME/sessions` or `~/.codex/sessions`, each `.jsonl`
///   file's first line `cwd` (or `payload.cwd`).
pub fn recent_work_dirs_in(home: &Path, var: &dyn Fn(&str) -> Option<String>) -> Vec<WorkDir> {
    let claude = match super::set_var(var, "CLAUDE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => home.join(".claude"),
    };
    let codex = match super::set_var(var, "CODEX_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => home.join(".codex"),
    };
    let mut found: Vec<(PathBuf, SystemTime)> = vec![];
    found.extend(claude_dirs(&claude.join("projects")));
    found.extend(codex_dirs(&codex.join("sessions")));
    found.sort_by_key(|f| std::cmp::Reverse(f.1));
    let mut out: Vec<WorkDir> = vec![];
    for (path, at) in found {
        if out.len() >= MAX_WORK_DIRS {
            break;
        }
        let text = path.display().to_string();
        if out.iter().any(|w| w.path == text) || !path.is_absolute() || !path.is_dir() {
            continue;
        }
        out.push(WorkDir {
            path: text,
            last_used: iso_utc(at),
        });
    }
    out
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn jsonl_files(dir: &Path) -> Vec<(PathBuf, SystemTime)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return vec![];
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl") && p.is_file())
        .filter_map(|p| Some((p.clone(), modified(&p)?)))
        .collect()
}

/// A line's `cwd`, at the top or under `payload`.
fn cwd_of(line: &str) -> Option<PathBuf> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let cwd = v["cwd"].as_str().or_else(|| v["payload"]["cwd"].as_str())?;
    (!cwd.is_empty()).then(|| PathBuf::from(cwd))
}

fn claude_dirs(projects: &Path) -> Vec<(PathBuf, SystemTime)> {
    let Ok(entries) = std::fs::read_dir(projects) else {
        return vec![];
    };
    // The most recently changed project folders first: a new session file
    // changes its folder's time.
    let mut folders: Vec<(PathBuf, SystemTime)> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            meta.is_dir()
                .then(|| (e.path(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
        })
        .collect();
    folders.sort_by_key(|f| std::cmp::Reverse(f.1));
    let mut out = vec![];
    for (folder, _) in folders.into_iter().take(MAX_FILES) {
        let mut files = jsonl_files(&folder);
        files.sort_by_key(|f| std::cmp::Reverse(f.1));
        let Some((newest, at)) = files.into_iter().next() else {
            continue;
        };
        if let Some(cwd) = last_cwd(&newest) {
            out.push((cwd, at));
        }
    }
    out
}

/// The `cwd` of the last line that has one, in the file's last
/// `READ_BYTES`.
fn last_cwd(path: &Path) -> Option<PathBuf> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let from = len.saturating_sub(READ_BYTES);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = vec![];
    file.take(READ_BYTES).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    text.lines().rev().find_map(cwd_of)
}

fn codex_dirs(sessions: &Path) -> Vec<(PathBuf, SystemTime)> {
    // sessions/YYYY/MM/DD/rollout-*.jsonl, and any other depth up to that.
    let mut files = vec![];
    let mut dirs = vec![(sessions.to_path_buf(), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        files.extend(jsonl_files(&dir));
        if depth >= 3 {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    dirs.push((entry.path(), depth + 1));
                }
            }
        }
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.1));
    files.truncate(MAX_FILES);
    files
        .into_iter()
        .filter_map(|(path, at)| Some((first_cwd(&path)?, at)))
        .collect()
}

/// The `cwd` of the first line that has one, in the file's first
/// `READ_BYTES`.
fn first_cwd(path: &Path) -> Option<PathBuf> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = vec![];
    file.take(READ_BYTES).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    text.lines().find_map(cwd_of)
}

/// `2026-12-08T10:00:00Z`.
pub(crate) fn iso_utc(at: SystemTime) -> String {
    let secs = at
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rest) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}
