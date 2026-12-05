//! `nocal update` helpers and the update notice.
//!
//! The nocal site serves the builds at `/cli/nocal-<os>-<arch>`
//! (`nocal-windows-x64.exe` for Windows), the newest version at
//! `/cli/version` (plain text), and the checksums at `/cli/SHA256SUMS`. The
//! site redirects each file to the newest GitHub release. From 0.2.3 each
//! build also comes gzip-compressed, at the same name plus `.gz`, and
//! SHA256SUMS lists both. Earlier builds used the same names,
//! so each can update to the other.

use crate::commands::agent::agent_run;
use crate::config::{Env, config_dir, env_value, normalize_base_url};
use crate::errors::{CliError, EXIT_ERROR, EXIT_USAGE, Result};
use crate::http::{SendError, VERSION, network_error, send_raw};
use crate::style::Pen;
use serde_json::{Value, json};
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const DEFAULT_UPDATE_SITE: &str = "https://nocal.app";

/// The command that updates an npm install.
pub const NPM_UPDATE: &str = "npm install -g @nocal/cli@latest";

/// The command that updates a pnpm install.
pub const PNPM_UPDATE: &str = "pnpm add -g @nocal/cli@latest";
/// The command that updates nocal in a pnpm project (run in that project).
pub const PNPM_PROJECT_UPDATE: &str = "pnpm add @nocal/cli@latest";

/// The command that runs the newest nocal from npx's cache.
pub const NPX_LATEST: &str = "npx @nocal/cli@latest";

/// The command that installs this nocal version for good, from npm.
pub fn npm_install() -> String {
    format!("npm install -g @nocal/cli@{VERSION}")
}

/// How often the notice asks the site: every 4 hours, in seconds.
pub const CHECK_EVERY: f64 = 4.0 * 60.0 * 60.0;
/// When a check got no answer in time: ask again after 10 minutes, in seconds.
pub const RETRY_AFTER: f64 = 10.0 * 60.0;
/// The longest the notice's request may take.
pub const CHECK_TIMEOUT_MS: u64 = 2_000;
/// The longest a command waits for that request after it is done.
pub const NOTICE_WAIT_MS: u64 = 300;

/// How this nocal was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMethod {
    Binary,
    Npm,
    Npx,
    /// A pnpm install (`pnpm add -g`): the program is in pnpm's store,
    /// at a path that changes with each version.
    Pnpm,
    /// A dependency of a pnpm project (`<project>/node_modules/.pnpm/...`).
    PnpmProject,
    Source,
}

impl InstallMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            InstallMethod::Binary => "binary",
            InstallMethod::Npm => "npm",
            InstallMethod::Npx => "npx",
            InstallMethod::Pnpm | InstallMethod::PnpmProject => "pnpm",
            InstallMethod::Source => "source",
        }
    }

    /// True for a pnpm install, global or in a project.
    pub fn pnpm(self) -> bool {
        matches!(self, InstallMethod::Pnpm | InstallMethod::PnpmProject)
    }
}

/// The site that serves the builds: `NOCAL_UPDATE_SITE`, else https://nocal.app.
pub fn update_site(env: &Env) -> Result<String> {
    match env_value(env, "NOCAL_UPDATE_SITE") {
        Some(value) => normalize_base_url(value, "NOCAL_UPDATE_SITE"),
        None => Ok(DEFAULT_UPDATE_SITE.into()),
    }
}

/// The headers on every request to the site: only the nocal version.
pub fn site_headers() -> Vec<(String, String)> {
    vec![
        ("x-nocal-cli".into(), VERSION.into()),
        ("user-agent".into(), format!("nocal-cli/{VERSION}")),
    ]
}

/// This machine as Node names it: `darwin`, `linux` or `win32`.
pub fn this_platform() -> &'static str {
    crate::agent::service::platform()
}

/// This CPU as Node names it: `arm64` or `x64`.
pub fn this_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    }
}

/// The build for a machine, like `nocal-macos-arm64`, or None when there is none.
pub fn build_name(platform: &str, arch: &str) -> Option<String> {
    let os = match platform {
        "darwin" => "macos",
        "linux" => "linux",
        "win32" => "windows",
        _ => return None,
    };
    let cpu = match arch {
        "arm64" | "x64" => arch,
        _ => return None,
    };
    if os == "windows" {
        return (cpu == "x64").then(|| "nocal-windows-x64.exe".to_string());
    }
    Some(format!("nocal-{os}-{cpu}"))
}

/// True when the bytes start like a program for macOS, Linux or Windows, not like a web page.
pub fn is_program(bytes: &[u8]) -> bool {
    const STARTS: [&[u8]; 4] = [
        &[0x7f, 0x45, 0x4c, 0x46], // ELF
        &[0xcf, 0xfa, 0xed, 0xfe], // Mach-O 64-bit
        &[0xca, 0xfe, 0xba, 0xbe], // Mach-O universal
        &[0x4d, 0x5a],             // MZ (Windows)
    ];
    bytes.len() > 1000 && STARTS.iter().any(|s| bytes.starts_with(s))
}

/// The SHA-256 (lowercase hex) that a SHA256SUMS file gives for `name`.
pub fn sum_for(sums: &str, name: &str) -> Option<String> {
    for line in sums.split('\n') {
        let line = crate::js::trim(line.strip_suffix('\r').unwrap_or(line));
        if line.len() < 65 || !line.is_char_boundary(64) {
            continue;
        }
        let (hash, rest) = line.split_at(64);
        if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        // `\s+\*?(.+)`
        if !rest.starts_with(crate::js::is_space) {
            continue;
        }
        let rest = rest.trim_start_matches(crate::js::is_space);
        let rest = rest.strip_prefix('*').unwrap_or(rest);
        if rest.is_empty() {
            continue;
        }
        if crate::js::trim(rest) == name {
            return Some(hash.to_lowercase());
        }
    }
    None
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// The most a gzip-compressed build may unpack to: well above a real build.
pub const MAX_BUILD_BYTES: u64 = 512 * 1024 * 1024;

/// The bytes inside a gzip file, or None when they are not gzip or unpack too large.
pub fn gunzip_build(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::MultiGzDecoder::new(bytes)
        .take(MAX_BUILD_BYTES + 1)
        .read_to_end(&mut out)
        .ok()?;
    (out.len() as u64 <= MAX_BUILD_BYTES).then_some(out)
}

/// `^v?\d+\.\d+\.\d+[0-9A-Za-z.+-]*$`, without the `v`, as (match, rest).
fn version_word(text: &str) -> bool {
    let mut rest = text.as_bytes();
    for i in 0..3 {
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return false;
        }
        rest = &rest[digits..];
        if i < 2 {
            if rest.first() != Some(&b'.') {
                return false;
            }
            rest = &rest[1..];
        }
    }
    rest.iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
}

/// A version as the site sends it: short, one word, no markup.
pub fn plausible(version: &str) -> bool {
    version_word(version.strip_prefix('v').unwrap_or(version)) && version.len() <= 40
}

/// `a.localeCompare(b, "en", { numeric: true })` for pre-release tags:
/// runs of digits compare as numbers, the rest without case first.
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn chunks(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for c in s.chars() {
            let digit = c.is_ascii_digit();
            match out.last_mut() {
                Some((d, text)) if *d == digit => text.push(c),
                _ => out.push((digit, c.to_string())),
            }
        }
        out
    }
    let (x, y) = (chunks(a), chunks(b));
    for (p, q) in x.iter().zip(y.iter()) {
        let order = match (p.0, q.0) {
            (true, true) => {
                let (m, n) = (p.1.trim_start_matches('0'), q.1.trim_start_matches('0'));
                m.len().cmp(&n.len()).then_with(|| m.cmp(n))
            }
            // A digit sorts before a letter.
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => {
                p.1.to_lowercase()
                    .cmp(&q.1.to_lowercase())
                    .then_with(|| q.1.cmp(&p.1))
            }
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    x.len().cmp(&y.len())
}

/// Is version `a` newer than `b`? Parts compare as numbers (0.10.0 > 0.9.0).
/// A pre-release (`1.0.0-beta.1`) is older than its release (`1.0.0`).
pub fn newer(a: &str, b: &str) -> bool {
    fn split(v: &str) -> (Vec<f64>, Option<String>) {
        let t = crate::js::trim(v);
        let t = t.strip_prefix('v').unwrap_or(t);
        let (main, pre) = match t.split_once('-') {
            Some((m, p)) => (m, Some(p.to_string())),
            None => (t, None),
        };
        let main = main.split('+').next().unwrap_or("");
        let nums = main
            .split('.')
            .map(|p| crate::js::number(p).filter(|n| !n.is_nan()).unwrap_or(0.0))
            .collect();
        (nums, pre)
    }
    let (x, xp) = split(a);
    let (y, yp) = split(b);
    for i in 0..x.len().max(y.len()) {
        let d = x.get(i).copied().unwrap_or(0.0) - y.get(i).copied().unwrap_or(0.0);
        if d != 0.0 {
            return d > 0.0;
        }
    }
    match (xp, yp) {
        (x, y) if x == y => false,
        (None, _) => true,
        (_, None) => false,
        (Some(x), Some(y)) => natural_cmp(&x, &y) == std::cmp::Ordering::Greater,
    }
}

/// The version in `nocal --version` output. nocal prints the bare version
/// (`0.1.0`), and that output is part of the contract. `nocal 0.1.0` counts
/// too, so a build that adds the name still passes the update check.
pub fn parse_version_output(text: &str) -> Option<String> {
    let t = crate::js::trim(text);
    let t = match t.strip_prefix("nocal") {
        Some(rest) if rest.starts_with(crate::js::is_space) => {
            rest.trim_start_matches(crate::js::is_space)
        }
        _ => t,
    };
    let t = t.strip_prefix('v').unwrap_or(t);
    version_word(t).then(|| t.to_string())
}

/// The path as `/`-separated parts.
fn parts(path: &str) -> Vec<&str> {
    path.split(['/', '\\']).collect()
}

/// The indexes of the `node_modules` folders that hold a nocal npm package
/// (with something after it): `@nocal/cli`, or one of the per-platform
/// packages with the program in it, like `@nocal/cli-darwin-arm64`.
///
/// pnpm keeps each package in its store, under
/// `node_modules/.pnpm/<name>@<version>/node_modules/`, and Yarn (Plug'n'Play)
/// keeps a program's package under `.yarn/unplugged/<name>/node_modules/`.
/// For such a path the index is that of the outer folder (`node_modules`
/// or `.yarn`), so the folder before it is the install's.
fn cli_package_at(p: &[&str], any_case: bool) -> Vec<usize> {
    let eq = |a: &str, b: &str| {
        if any_case {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    let cli = |name: &str| {
        eq(name, "cli") || (name.len() > 4 && name.get(..4).is_some_and(|h| eq(h, "cli-")))
    };
    (0..p.len().saturating_sub(3))
        .filter(|&i| eq(p[i], "node_modules") && eq(p[i + 1], "@nocal") && cli(p[i + 2]))
        .map(|i| {
            if i < 3 {
                return i;
            }
            let pnpm = p[i - 2] == ".pnpm" && eq(p[i - 3], "node_modules");
            let yarn = p[i - 2] == "unplugged" && p[i - 3] == ".yarn";
            if pnpm || yarn { i - 3 } else { i }
        })
        .collect()
}

/// True when this nocal runs from npx (or pnpm dlx, yarn dlx or bunx), not
/// an install. The one-off run folders:
///
/// - npx: `<npm cache>/_npx/<hex hash>/node_modules/`.
/// - pnpm dlx: `<pnpm cache>/dlx/<hash>/<folder>/node_modules/`.
/// - yarn dlx: `<temp>/xfs-<id>/dlx-<pid>/node_modules/`, or with
///   Plug'n'Play `<temp>/xfs-<id>/dlx-<pid>/.yarn/unplugged/<name>/node_modules/`.
/// - bunx: `<temp>/bunx-<uid>-<package>/node_modules/` (a scoped package
///   name adds one folder).
///
/// The program itself is in the per-platform package, which npx puts next
/// to `@nocal/cli`: `node_modules/@nocal/cli-<os>-<cpu>/bin/nocal`.
pub fn npx_run(path: &str) -> bool {
    let p = parts(path);
    let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    let npx = cli_package_at(&p, true)
        .into_iter()
        .any(|i| i >= 2 && hex(p[i - 1]) && p[i - 2].eq_ignore_ascii_case("_npx"));
    let others = cli_package_at(&p, false).into_iter().any(|i| {
        let pnpm = i >= 3 && p[i - 3] == "dlx" && !p[i - 2].is_empty() && !p[i - 1].is_empty();
        let yarn = i >= 1
            && p[i - 1]
                .strip_prefix("dlx-")
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
        let bunx = |j: usize| p[j].strip_prefix("bunx-").is_some_and(|r| !r.is_empty());
        let bun = (i >= 1 && bunx(i - 1)) || (i >= 2 && bunx(i - 2) && !p[i - 1].is_empty());
        pnpm || yarn || bun
    });
    npx || others
}

/// True when the program is in pnpm's store: under a `.pnpm` folder
/// (`node_modules/.pnpm/@nocal+cli-<os>-<cpu>@<version>/node_modules/...`),
/// or in the global virtual store of pnpm 11 and later
/// (`<store>/links/@nocal/cli-<os>-<cpu>/<version>/<hash>/...`).
pub fn pnpm_install(path: &str) -> bool {
    let p = parts(path);
    let cli = |name: &str| name == "cli" || name.starts_with("cli-");
    let store = (0..p.len().saturating_sub(3))
        .any(|j| p[j] == "links" && p[j + 1] == "@nocal" && cli(p[j + 2]));
    let dot_pnpm = cli_package_at(&p, false).iter().any(|&i| {
        p[i + 1..]
            .windows(2)
            .any(|w| w[0] == ".pnpm" && w[1].starts_with("@nocal+cli"))
    });
    store || dot_pnpm
}

/// True when a pnpm path is a project's dependency, not a global install.
/// pnpm's global folder is `<pnpm home>/global/<n>/node_modules`, so a
/// `.pnpm` folder without `global/<n>/` before it is a project's. The
/// global virtual store (`<store>/links/...`) counts as global: pnpm uses
/// it for global installs, and for a project only when it is turned on.
fn pnpm_project(path: &str) -> bool {
    let p = parts(path);
    let Some(at) = p.iter().position(|s| *s == ".pnpm") else {
        return false;
    };
    !(2..at).any(|k| p[k] == "node_modules" && p[k - 2] == "global" && k + 1 == at)
}

/// True for a build cargo made in a checkout: `target/<profile>/nocal` or
/// `target/<triple>/<profile>/nocal`, `<profile>` being debug or release.
fn cargo_build(path: &str) -> bool {
    let p = parts(path);
    let n = p.len();
    n >= 3
        && matches!(p[n - 2], "debug" | "release")
        && (p[n - 3] == "target" || (n >= 4 && p[n - 4] == "target"))
}

/// How this nocal was installed: from npm, run by npx, as one binary, or
/// from a source checkout. The Rust nocal is always one file, so the path
/// of that file decides. From npm, the file is in a per-platform package,
/// like `<prefix>/lib/node_modules/@nocal/cli/node_modules/@nocal/cli-linux-x64/bin/nocal`
/// for `npm install -g`.
pub fn install_method(exec_path: &str) -> InstallMethod {
    if npx_run(exec_path) {
        return InstallMethod::Npx;
    }
    if pnpm_install(exec_path) {
        if pnpm_project(exec_path) {
            return InstallMethod::PnpmProject;
        }
        return InstallMethod::Pnpm;
    }
    if !cli_package_at(&parts(exec_path), false).is_empty() {
        return InstallMethod::Npm;
    }
    if cargo_build(exec_path) {
        return InstallMethod::Source;
    }
    let name = parts(exec_path).last().copied().unwrap_or("");
    if name.len() >= 5 && name[..5].eq_ignore_ascii_case("nocal") {
        InstallMethod::Binary
    } else {
        InstallMethod::Source
    }
}

/// For a program in an npm platform package
/// (`.../@nocal/cli-<os>-<cpu>/bin/nocal`), the `dist/index.js` files of
/// `@nocal/cli` that may start it: inside the package's own
/// `node_modules` (`npm install -g`), or next to it (a project or npx).
/// The 0.3.x npm build's agent companion ran `node <that file>`; the file
/// now starts this program. Empty for any other path.
pub fn npm_forwarders(exe: &Path) -> Vec<PathBuf> {
    let name = |p: Option<&Path>, want: &str| {
        p.and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == want)
    };
    let bin = exe.parent();
    let package = bin.and_then(Path::parent);
    let scope = package.and_then(Path::parent);
    let is_platform = name(bin, "bin")
        && package
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("cli-"))
        && name(scope, "@nocal");
    let Some(scope) = scope.filter(|_| is_platform) else {
        return Vec::new();
    };
    let mut files = vec![scope.join("cli").join("dist").join("index.js")];
    let modules = scope.parent();
    let cli = modules.and_then(Path::parent);
    if name(modules, "node_modules")
        && name(cli, "cli")
        && name(cli.and_then(Path::parent), "@nocal")
        && let Some(cli) = cli
    {
        files.insert(0, cli.join("dist").join("index.js"));
    }
    files
}

/// The command the update notice names for an install method. On Windows,
/// an npm install gets `nocal update`, which prints the npm command with
/// what to stop first (npm can't replace a running `nocal.exe`).
pub fn notice_command(method: InstallMethod, platform: &str) -> &'static str {
    match method {
        InstallMethod::Npm if platform == "win32" => "nocal update",
        InstallMethod::Npm => NPM_UPDATE,
        InstallMethod::Npx => NPX_LATEST,
        InstallMethod::Pnpm => PNPM_UPDATE,
        InstallMethod::PnpmProject => PNPM_PROJECT_UPDATE,
        _ => "nocal update",
    }
}

/// A folder for comparing PATH entries: absolute, no trailing separator, any case on Windows and macOS.
fn same_dir(dir: &str, platform: &str) -> String {
    let windows = platform == "win32";
    let mut clean = crate::js::trim(dir).to_string();
    if clean.len() >= 2 && clean.starts_with('"') && clean.ends_with('"') {
        clean = clean[1..clean.len() - 1].to_string();
    }
    if windows {
        clean = clean.replace('/', "\\");
    } else {
        clean = resolve(&clean);
    }
    let stripped = clean.trim_end_matches(['/', '\\']);
    let clean = if stripped.is_empty() {
        clean.clone()
    } else {
        stripped.to_string()
    };
    if windows || platform == "darwin" {
        clean.to_lowercase()
    } else {
        clean
    }
}

/// `path.resolve(dir)` for a POSIX path.
fn resolve(dir: &str) -> String {
    let base = if dir.starts_with('/') {
        String::new()
    } else {
        std::env::current_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_default()
    };
    let mut stack: Vec<&str> = Vec::new();
    let joined = format!("{base}/{dir}");
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    format!("/{}", stack.join("/"))
}

/// True when `dir` is one of the PATH entries.
pub fn dir_on_path(dir: &str, path_env: Option<&str>, platform: &str) -> bool {
    let want = same_dir(dir, platform);
    let sep = if platform == "win32" { ';' } else { ':' };
    path_env
        .unwrap_or("")
        .split(sep)
        .any(|entry| !crate::js::trim(entry).is_empty() && same_dir(entry, platform) == want)
}

/// The folder npm puts global commands in: the prefix itself on Windows, `<prefix>/bin` elsewhere.
pub fn npm_global_bin(prefix: &str, platform: &str) -> String {
    if platform == "win32" {
        prefix.to_string()
    } else {
        Path::new(prefix).join("bin").display().to_string()
    }
}

/// The file the person ran: `argv0` as a path, or found on PATH when it is a bare name.
pub fn invoked_file(argv0: &str, path_env: Option<&str>, platform: &str) -> Option<String> {
    if argv0.is_empty() {
        return None;
    }
    if argv0.contains(['/', '\\']) {
        return Some(argv0.to_string());
    }
    let windows = platform == "win32";
    let names: Vec<String> = if windows && !argv0.to_lowercase().ends_with(".exe") {
        vec![format!("{argv0}.exe"), argv0.to_string()]
    } else {
        vec![argv0.to_string()]
    };
    let sep = if windows { ';' } else { ':' };
    for dir in path_env.unwrap_or("").split(sep) {
        if dir.is_empty() {
            continue;
        }
        for name in &names {
            let file = Path::new(dir).join(name);
            if std::fs::metadata(&file).is_ok_and(|m| m.is_file()) {
                return Some(file.display().to_string());
            }
        }
    }
    None
}

/// This program, as the update sees it.
#[derive(Debug, Clone)]
pub struct Host {
    /// The running program's own file.
    pub exec_path: String,
    /// The first word of the command line, as typed (`nocal` or a path).
    pub argv0: String,
    pub platform: String,
    pub arch: String,
}

impl Host {
    pub fn current() -> Host {
        Host {
            exec_path: std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            argv0: std::env::args_os()
                .next()
                .map(|a| a.to_string_lossy().into_owned())
                .unwrap_or_default(),
            platform: this_platform().into(),
            arch: this_arch().into(),
        }
    }
}

/// The file the person ran, to check for a link. Trust argv0 only when
/// its name starts with "nocal"; otherwise use the running program's own path.
pub fn ran_file(host: &Host, path_env: Option<&str>) -> Option<String> {
    let name = parts(&host.argv0).last().copied().unwrap_or("");
    if !(name.len() >= 5 && name[..5].eq_ignore_ascii_case("nocal")) {
        return Some(host.exec_path.clone());
    }
    invoked_file(&host.argv0, path_env, &host.platform)
}

#[cfg(unix)]
fn writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: c is a valid NUL-terminated string.
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(not(unix))]
fn writable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| !m.permissions().readonly() || m.is_dir())
}

fn parent_of(file: &str) -> PathBuf {
    match Path::new(file).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// Why this file can't be replaced, or None when it can.
pub fn refusal(file: &str) -> Option<String> {
    let Ok(meta) = std::fs::symlink_metadata(file) else {
        return Some(format!("Can't find this nocal's own file ({file})."));
    };
    if meta.file_type().is_symlink() {
        let target = std::fs::canonicalize(file)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| file.to_string());
        return Some(format!(
            "This nocal ({file}) is a link to {target}. Update it there instead."
        ));
    }
    if !writable(Path::new(file)) || !writable(&parent_of(file)) {
        return Some(format!(
            "Can't update: {file} can't be written. Check who owns it, or install nocal again."
        ));
    }
    None
}

pub fn is_link(file: &str) -> bool {
    refusal(file).is_some_and(|why| why.contains(" is a link to "))
}

pub fn update_failed(message: impl Into<String>) -> CliError {
    CliError::new(message, "update_failed", EXIT_ERROR)
}

pub fn agent_not_allowed(command: &str, marker: &str) -> CliError {
    CliError::new(
        format!(
            "An AI agent may not run `{command}` ({marker} is set). The user runs it in a terminal."
        ),
        "agent_not_allowed",
        EXIT_USAGE,
    )
}

#[cfg(unix)]
fn write_new_program(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(path)?;
    f.write_all(bytes)?;
    drop(f);
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn write_new_program(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    f.write_all(bytes)
}

fn remove_quietly(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// The file beside `file` that the new build goes to first.
pub fn beside_file(file: &str, platform: &str) -> String {
    if platform == "win32" {
        match file.len().checked_sub(4) {
            Some(i) if file.is_char_boundary(i) && file[i..].eq_ignore_ascii_case(".exe") => {
                format!("{}.new.exe", &file[..i])
            }
            _ => format!("{file}.new.exe"),
        }
    } else {
        format!("{file}.new")
    }
}

/// Put new bytes in place of a file: write them beside it as `nocal.new`
/// (`nocal.new.exe` on Windows), make it runnable, let `check` try it, then
/// rename it over the old file. When the check fails, the old file stays and
/// the new one is removed. Windows can't replace a running program but can
/// rename it, so the old one moves to `nocal.exe.old` first; the next update
/// removes that. `before_swap` runs just before.
pub fn replace_file(
    file: &str,
    bytes: &[u8],
    platform: &str,
    check: &dyn Fn(&str) -> Result<()>,
    before_swap: Option<&dyn Fn()>,
) -> Result<()> {
    let windows = platform == "win32";
    let beside = beside_file(file, platform);
    let beside_path = Path::new(&beside);
    let old = format!("{file}.old");
    let cant = || {
        update_failed(format!(
            "Can't update: the folder {} can't be written. Check who owns it, or install nocal again.",
            parent_of(file).display()
        ))
    };
    // A stale file from a failed run may be there; then create it new, so a
    // link planted at that name can't redirect the write.
    remove_quietly(beside_path);
    if write_new_program(beside_path, bytes).is_err() {
        remove_quietly(beside_path);
        return Err(cant());
    }
    if let Err(err) = check(&beside) {
        remove_quietly(beside_path);
        return Err(err);
    }
    if let Some(before) = before_swap {
        before();
    }
    let swapped: Result<()> = if windows {
        remove_quietly(Path::new(&old));
        if std::fs::rename(file, &old).is_err() {
            Err(cant())
        } else if std::fs::rename(&beside, file).is_err() {
            if std::fs::rename(&old, file).is_err() {
                remove_quietly(beside_path);
                return Err(update_failed(format!(
                    "Can't update, and can't put the old nocal back. It is now {old}. Rename it to {file} to use it again."
                )));
            }
            Err(cant())
        } else {
            Ok(())
        }
    } else {
        std::fs::rename(&beside, file).map_err(|_| cant())
    };
    if swapped.is_err() {
        remove_quietly(beside_path);
    }
    swapped
}

/// The hosts an update may come from, after redirects: the site, and GitHub's release downloads.
pub const DOWNLOAD_HOSTS: [&str; 4] = [
    "nocal.app",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// True when a reply from this URL may be used: https on a known host, or http on loopback (tests).
pub fn allowed_download(url: &str, site: &str) -> bool {
    let Ok(at) = url::Url::parse(url) else {
        return false;
    };
    let host = at.host_str().unwrap_or("");
    match at.scheme() {
        "http" => matches!(host, "127.0.0.1" | "localhost" | "[::1]"),
        "https" => {
            let site_host = url::Url::parse(site)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string));
            site_host.as_deref() == Some(host) || DOWNLOAD_HOSTS.contains(&host)
        }
        _ => false,
    }
}

/// A reply from the site, with its body read.
pub struct SiteReply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl SiteReply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

const MAX_REDIRECTS: usize = 20;

/// GET a file from the site and read it, following redirects. Fails with
/// `network_error` when the site can't be reached, and `update_failed`
/// when a redirect ends on a host that is not allowed (see `allowed_download`).
pub fn get_from_site(url: &str, timeout_ms: u64) -> Result<SiteReply> {
    let (status, mut reader) = open_from_site(url, timeout_ms)?;
    let mut body = Vec::new();
    reader
        .read_to_end(&mut body)
        .map_err(|e| crate::http::read_error(url, &e))?;
    Ok(SiteReply { status, body })
}

/// Like `get_from_site`, but gives the status and the body unread, to
/// stream a large file.
pub fn open_from_site(url: &str, timeout_ms: u64) -> Result<(u16, Box<dyn Read>)> {
    let start = Instant::now();
    let fail =
        |reason: &str| network_error(url, SendError::Other(format!("fetch failed ({reason})")));
    let mut current = url::Url::parse(url).map_err(|_| fail("Invalid URL"))?;
    let site = current.origin().ascii_serialization();
    for hop in 0..=MAX_REDIRECTS {
        let left = timeout_ms.saturating_sub(start.elapsed().as_millis() as u64);
        if left == 0 {
            return Err(network_error(url, SendError::Timeout));
        }
        let raw = send_raw("GET", current.as_str(), &site_headers(), None, left)
            .map_err(|e| network_error(url, e))?;
        let location = raw
            .headers
            .iter()
            .find(|(n, _)| n == "location")
            .map(|(_, v)| v.clone());
        if let (true, Some(location)) =
            (matches!(raw.status, 301 | 302 | 303 | 307 | 308), location)
        {
            if hop == MAX_REDIRECTS {
                return Err(fail("redirect count exceeded"));
            }
            let next = current.join(&location).map_err(|_| fail("Invalid URL"))?;
            if !matches!(next.scheme(), "http" | "https") {
                return Err(fail("URL scheme must be a HTTP(S) scheme"));
            }
            current = next;
            continue;
        }
        let landed = current.as_str();
        if !allowed_download(landed, &site) {
            return Err(update_failed(format!(
                "{url} sent nocal to {landed}, which is not a nocal download host. Nothing was changed."
            )));
        }
        return Ok((raw.status, raw.body));
    }
    Err(fail("redirect count exceeded"))
}

/// The URL that names the newest version. The update notice adds
/// `?for=notice`, so the site can count notice checks apart from
/// `nocal update`.
pub fn version_url(site: &str, notice: bool) -> String {
    if notice {
        format!("{site}/cli/version?for=notice")
    } else {
        format!("{site}/cli/version")
    }
}

/// The URL of a release file (a build or SHA256SUMS) for `nocal update`.
/// `?version=` names the version it read from the site, so the site can
/// count updates per version. The site serves the same file either way.
pub fn release_file_url(site: &str, file: &str, version: &str) -> String {
    format!("{site}/cli/{file}?version={version}")
}

/// The newest version the site names (for `nocal update`), or None when
/// its answer is not a version.
pub fn fetch_newest(site: &str, timeout_ms: u64) -> Result<Option<String>> {
    newest_from(&version_url(site, false), timeout_ms)
}

/// The newest version `url` names, or None when its answer is not a version.
fn newest_from(url: &str, timeout_ms: u64) -> Result<Option<String>> {
    let reply = get_from_site(url, timeout_ms)?;
    if !reply.ok() {
        return Ok(None);
    }
    let text = reply.text();
    let text = crate::js::trim(&text);
    Ok(plausible(text).then(|| text.strip_prefix('v').unwrap_or(text).to_string()))
}

// The cache of the last check: update-check.json in the config directory.

/// What the last check found.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    /// When the site last answered in time, in seconds since 1970.
    pub checked: f64,
    /// The newest version the site named in an answer, or "" when none is
    /// known yet.
    pub newest: String,
    /// When the site was last asked and gave no answer in time, or 0. The
    /// file has it only then. Older builds do not read it.
    pub tried: f64,
}

pub fn check_path(env: &Env) -> PathBuf {
    config_dir(env).join("update-check.json")
}

pub fn load_check(file: &Path) -> Check {
    let data = std::fs::read_to_string(file)
        .ok()
        .and_then(|t| crate::js::parse(&t));
    let empty = Check {
        checked: 0.0,
        newest: String::new(),
        tried: 0.0,
    };
    let Some(data) = data else { return empty };
    // JSON.parse of `null` reads null.checked and throws: the empty check.
    if data.is_null() {
        return empty;
    }
    Check {
        checked: data.get("checked").and_then(Value::as_f64).unwrap_or(0.0),
        newest: data
            .get("newest")
            .and_then(Value::as_str)
            .filter(|n| plausible(n))
            .unwrap_or("")
            .to_string(),
        tried: data.get("tried").and_then(Value::as_f64).unwrap_or(0.0),
    }
}

pub fn save_check(file: &Path, check: &Check) {
    // The notice must never fail a command.
    if let Some(parent) = file.parent() {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        let _ = builder.create(parent);
    }
    let mut data = json!({
        "checked": crate::js::json_number(check.checked),
        "newest": check.newest,
    });
    if check.tried != 0.0 {
        data["tried"] = crate::js::json_number(check.tried);
    }
    let _ = std::fs::write(file, format!("{}\n", crate::js::stringify(&data)));
}

/// Seconds since 1970, whole.
pub fn now_seconds() -> f64 {
    (crate::auth::session::now_ms() / 1000.0).floor()
}

/// Is it time to ask the site again? 4 hours after an answer, 10 minutes
/// after a check with no answer in time, or when the clock went back.
pub fn due(last: &Check, now: f64) -> bool {
    let recent = |at: f64, span: f64| at != 0.0 && at <= now && now - at < span;
    !recent(last.checked, CHECK_EVERY) && !recent(last.tried, RETRY_AFTER)
}

/// What the notice needs to know about this run.
pub struct NoticeRun<'a> {
    pub env: &'a Env,
    /// The command's first word, such as `update` or `notes`.
    pub command: Option<&'a str>,
    pub json: bool,
    pub stdout_tty: bool,
    pub stderr_tty: bool,
}

/// Why the notice is off for this run, or None when it is on.
pub fn notice_skip(run: &NoticeRun) -> Option<&'static str> {
    if let Some(value) = env_value(run.env, "NOCAL_NO_UPDATE_CHECK")
        && value != "0"
    {
        return Some("NOCAL_NO_UPDATE_CHECK");
    }
    if env_value(run.env, "CI").is_some() {
        return Some("CI");
    }
    if agent_run(run.env).is_some() {
        return Some("an AI agent's run");
    }
    if run.command == Some("update") {
        return Some("nocal update");
    }
    if run.json || !run.stdout_tty {
        return Some("JSON output");
    }
    if !run.stderr_tty {
        return Some("not at a terminal");
    }
    None
}

/// The notice line, or None when no newer nocal is out.
pub fn notice_text(newest: &str, current: &str, method: InstallMethod) -> Option<String> {
    if !plausible(newest) || !newer(newest, current) {
        return None;
    }
    let run = notice_command(method, this_platform());
    Some(format!(
        "nocal {} is out (you have {current}). Run: {run}",
        newest.strip_prefix('v').unwrap_or(newest)
    ))
}

/// The first word of the command line that is not a flag or a global flag's value.
pub fn command_word(argv: &[String]) -> Option<&str> {
    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].as_str();
        if arg == "--api-url" || arg == "--profile" {
            i += 2;
            continue;
        }
        if !arg.starts_with('-') {
            return Some(arg);
        }
        i += 1;
    }
    None
}

/// The notice line as it goes to stderr, styled.
pub fn notice_line(line: &str, pen: &Pen) -> String {
    let text = match (pen.color, line.split_once("Run: ")) {
        (true, Some((said, cmd))) => {
            format!("{}{} {}", pen.dim(said), pen.dim("Run:"), pen.bold(cmd))
        }
        _ => line.to_string(),
    };
    format!("\n{}\n", pen.caution(&text))
}

/// Run a program and wait for it: `(exit code, stdout)`. With `inherit`, it
/// prints to this terminal and stdout is empty. It never reads stdin. The
/// code is -1 when it could not start or ran past `timeout`.
pub fn run_program(
    file: &str,
    args: &[&str],
    inherit: bool,
    timeout: Option<Duration>,
) -> (i32, String) {
    use std::process::{Command, Stdio};
    // npm is npm.cmd on Windows, which needs a shell.
    let mut command = if cfg!(windows) && !file.to_lowercase().ends_with(".exe") {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(file);
        c
    } else {
        Command::new(file)
    };
    command.args(args).stdin(Stdio::null());
    if inherit {
        command.stdout(Stdio::inherit()).stderr(Stdio::inherit());
    } else {
        command.stdout(Stdio::piped()).stderr(Stdio::null());
    }
    let Ok(mut child) = command.spawn() else {
        return (-1, String::new());
    };
    let reader = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = (&mut out).take(10_000).read_to_end(&mut text);
            // Drain the rest, so the child never blocks on a full pipe.
            let _ = std::io::copy(&mut out, &mut std::io::sink());
            String::from_utf8_lossy(&text).into_owned()
        })
    });
    let start = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => {}
            Err(_) => break -1,
        }
        if timeout.is_some_and(|t| start.elapsed() >= t) {
            let _ = child.kill();
            let _ = child.wait();
            break -1;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = reader.and_then(|r| r.join().ok()).unwrap_or_default();
    (code, stdout)
}

/// The update notice for one run, started before the command.
pub struct Notice {
    last: Check,
    method: InstallMethod,
    asking: Option<mpsc::Receiver<Option<String>>>,
    env: Env,
}

/// The notice's background check: ask the site, save what it says.
pub fn ask_in_background(site: String, file: PathBuf, now: f64) -> mpsc::Receiver<Option<String>> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("nocal-update-check".into())
        .spawn(move || {
            let newest = newest_from(&version_url(&site, true), CHECK_TIMEOUT_MS)
                .ok()
                .flatten();
            if let Some(newest) = &newest {
                save_check(
                    &file,
                    &Check {
                        checked: now,
                        newest: newest.clone(),
                        tried: 0.0,
                    },
                );
            }
            let _ = tx.send(newest);
        });
    // No thread, no answer: the receiver sees a closed channel.
    drop(spawned);
    rx
}

/// Start the update notice for one run, before the command. None when it
/// is off. Every 4 hours it asks the site in a background thread (2
/// seconds at most), and 10 minutes after a check with no version in time.
/// It never fails, and it never slows a command by more than 300 ms.
pub fn start_notice(argv: &[String], env: &Env) -> Option<Notice> {
    let run = NoticeRun {
        env,
        command: command_word(argv),
        json: argv.iter().any(|a| a == "--json"),
        stdout_tty: std::io::stdout().is_terminal(),
        stderr_tty: std::io::stderr().is_terminal(),
    };
    if notice_skip(&run).is_some() {
        return None;
    }
    let host = Host::current();
    let method = install_method(&host.exec_path);
    // A source checkout updates with git.
    if method == InstallMethod::Source {
        return None;
    }
    let (last, asking) = begin_check(check_path(env), now_seconds(), || update_site(env).ok());
    Some(Notice {
        last,
        method,
        asking,
        env: env.clone(),
    })
}

/// Load the last check and, when one is due, ask the site in the
/// background. With a bad site address it does not ask and writes
/// nothing, so the saved newest version still shows.
pub fn begin_check(
    file: PathBuf,
    now: f64,
    site: impl FnOnce() -> Option<String>,
) -> (Check, Option<mpsc::Receiver<Option<String>>>) {
    let last = load_check(&file);
    if !due(&last, now) {
        return (last, None);
    }
    let Some(site) = site() else {
        return (last, None);
    };
    // Saved first as a try. Only an answer in time that names a version
    // saves `checked` and starts the 4 hours. A late answer, a failure, or
    // an answer with no version (not 2xx, or not a version) lets the next
    // run after 10 minutes ask again. So a site that is down or broken
    // slows at most one run in 10 minutes, by 300 ms at most.
    save_check(
        &file,
        &Check {
            tried: now,
            ..last.clone()
        },
    );
    let asking = ask_in_background(site, file, now);
    (last, Some(asking))
}

/// The background check's answer, if it comes within `wait`.
pub fn answer_within(rx: &mpsc::Receiver<Option<String>>, wait: Duration) -> Option<String> {
    rx.recv_timeout(wait).ok().flatten()
}

impl Notice {
    /// The line to print after the command, if a newer nocal is out.
    /// Waits 300 ms at most for the background check.
    pub fn line(&self) -> Option<String> {
        let mut newest = self.last.newest.clone();
        if let Some(rx) = &self.asking
            && let Some(answer) = answer_within(rx, Duration::from_millis(NOTICE_WAIT_MS))
        {
            newest = answer;
        }
        notice_text(&newest, VERSION, self.method)
    }

    /// After the command: print the line when a newer nocal is out.
    pub fn finish(self) {
        if let Some(line) = self.line() {
            crate::output::write_stderr(&notice_line(&line, &Pen::stderr(&self.env)));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
