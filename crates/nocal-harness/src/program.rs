//! How to start a coding-agent CLI without a shell. Keep in step with
//! nocal-cli src/agent/program.ts.
//!
//! On macOS and Linux the CLI is one executable file on PATH. On Windows it
//! is either a real `.exe` (the native Claude Code installer, say) or an npm
//! shim: `claude.cmd` and `claude.ps1`, small scripts that run
//! `node <package>\cli.js`. Running a `.cmd` needs cmd.exe, which reads its
//! arguments as shell text, so the run's prompts could break out. nocal never
//! runs a shim: it reads the shim to find the JavaScript file it launches,
//! then starts node with that file directly.

use std::path::{Component, Path, PathBuf};

/// A program and the arguments that go before the CLI's own.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Located {
    /// Ready to start. `path` is the file found on PATH (the `.exe` or the shim).
    Ok { path: PathBuf, launch: Launch },
    /// Installed, but nocal can't start it without a shell.
    Unrunnable { path: PathBuf, why: String },
}

impl Located {
    pub fn path(&self) -> &Path {
        match self {
            Located::Ok { path, .. } | Located::Unrunnable { path, .. } => path,
        }
    }
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// The quoted file paths a shim names relative to its own folder:
/// `"%dp0%\node_modules\x\cli.js"` in a `.cmd`, `"$basedir/node_modules/x/cli.js"`
/// in a `.ps1`.
fn shim_paths(ps1: bool, text: &str) -> Vec<String> {
    let mut found = vec![];
    for quoted in text.split('"').skip(1).step_by(2) {
        let rest = if ps1 {
            quoted.strip_prefix("$basedir/")
        } else {
            ["%~dp0\\", "%dp0%\\", "%~dp0%\\", "%dp0\\"]
                .iter()
                .find_map(|p| quoted.strip_prefix(p))
        };
        let Some(rest) = rest else { continue };
        let bad: &[char] = if ps1 {
            &['$', '`', '*', '?', '<', '>', '|']
        } else {
            &['%', '*', '?', '<', '>', '|']
        };
        if !rest.is_empty() && !rest.contains(bad) {
            found.push(rest.to_string());
        }
    }
    found
}

/// The file an npm shim launches, as a full path inside the shim's folder.
/// None when the shim names none, or names a file outside its folder or one
/// that is not there.
pub fn shim_target(shim: &Path, text: &str) -> Option<PathBuf> {
    let ps1 = shim
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ps1"));
    let dir = shim.parent()?;
    for rel in shim_paths(ps1, text) {
        let parts: Vec<&str> = rel.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
        // The node.exe the shim prefers is not the target.
        if parts.len() == 1 && is_node_name(parts[0]) {
            continue;
        }
        if parts.iter().any(|p| *p == ".." || *p == ".") {
            return None;
        }
        let full = parts.iter().fold(dir.to_path_buf(), |p, part| p.join(part));
        let inside = full
            .strip_prefix(dir)
            .ok()
            .is_some_and(|r| r.components().all(|c| matches!(c, Component::Normal(_))));
        if !inside {
            return None;
        }
        return full.is_file().then_some(full);
    }
    None
}

fn is_node_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("node") || name.eq_ignore_ascii_case("node.exe")
}

fn has_ext(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// How to start a shim's target without a shell, or why it can't be started.
pub fn from_shim(shim: &Path, node: Option<&Path>) -> Located {
    let unrunnable = |why: String| Located::Unrunnable {
        path: shim.to_path_buf(),
        why,
    };
    let Ok(text) = std::fs::read_to_string(shim) else {
        return unrunnable(format!("nocal could not read {}.", shim.display()));
    };
    let Some(target) = shim_target(shim, &text) else {
        return unrunnable(format!(
            "{} is not an npm shim nocal can read, and nocal never starts a CLI through a shell.",
            shim.display()
        ));
    };
    if has_ext(&target, &["exe"]) {
        return Located::Ok {
            path: shim.to_path_buf(),
            launch: Launch {
                program: target,
                args: vec![],
            },
        };
    }
    if target.extension().is_some() && !has_ext(&target, &["js", "cjs", "mjs"]) {
        return unrunnable(format!(
            "{} starts {}, which nocal can't run without a shell.",
            shim.display(),
            target.display()
        ));
    }
    let beside = shim.with_file_name("node.exe");
    let node = if beside.is_file() {
        Some(beside)
    } else {
        node.map(Path::to_path_buf)
    };
    let Some(node) = node else {
        return unrunnable(format!(
            "{} needs Node.js, and nocal found no node.exe to run it.",
            shim.display()
        ));
    };
    Located::Ok {
        path: shim.to_path_buf(),
        launch: Launch {
            program: node,
            args: vec![target.display().to_string()],
        },
    }
}

/// PATHEXT's program kinds, in its order: `.exe` and `.com`. Never `.cmd`,
/// `.bat` or a script.
fn program_exts(pathext: Option<&str>) -> Vec<String> {
    let exts: Vec<String> = pathext
        .filter(|p| !p.trim().is_empty())
        .unwrap_or(".COM;.EXE;.BAT;.CMD")
        .split(';')
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| e == ".exe" || e == ".com")
        .collect();
    if exts.is_empty() {
        vec![".exe".into()]
    } else {
        exts
    }
}

/// Finds `program` in `dirs` and says how to start it with no shell. On
/// Windows a real `.exe` anywhere on PATH wins over an npm shim, then a
/// `.cmd` shim, then a `.ps1` one. None when nothing is found.
pub fn locate(
    program: &str,
    dirs: &[PathBuf],
    windows: bool,
    pathext: Option<&str>,
) -> Option<Located> {
    if !windows {
        return dirs.iter().map(|d| d.join(program)).find_map(|path| {
            is_executable(&path).then(|| Located::Ok {
                launch: Launch {
                    program: path.clone(),
                    args: vec![],
                },
                path,
            })
        });
    }
    for ext in program_exts(pathext) {
        for dir in dirs {
            let path = dir.join(format!("{program}{ext}"));
            if path.is_file() {
                return Some(Located::Ok {
                    launch: Launch {
                        program: path.clone(),
                        args: vec![],
                    },
                    path,
                });
            }
        }
    }
    let node = dirs
        .iter()
        .map(|d| d.join("node.exe"))
        .find(|p| p.is_file());
    let mut unrunnable = None;
    for ext in [".cmd", ".ps1"] {
        for dir in dirs {
            let path = dir.join(format!("{program}{ext}"));
            if !path.is_file() {
                continue;
            }
            match from_shim(&path, node.as_deref()) {
                found @ Located::Ok { .. } => return Some(found),
                found => {
                    unrunnable.get_or_insert(found);
                }
            }
        }
    }
    unrunnable
}
