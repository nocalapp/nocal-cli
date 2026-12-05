//! The nocal desktop app: its update feeds, and installing it on macOS and
//! Windows for `nocal app install` and `nocal setup`.
//!
//! The feeds are the ones the app's own updater and the nocal.app
//! downloads page read: `mac/latest-mac.yml` and `win/latest.yml` in the
//! public download bucket. The Electron 4.x app and the Tauri 5.0 app both
//! publish them, with the same file names (`nocal-<version>-mac-<arch>.zip`).
//!
//! macOS: the zip is checked against the feed's size and SHA-512, unpacked
//! with `ditto`, and checked: nocal's Developer ID signature (a `codesign`
//! requirement on Apple's certificate chain, team `2XLLK57AFU` and id
//! `app.nocal`), Gatekeeper (`spctl`: notarized), the Info.plist bundle id
//! and the feed's version. Then it is moved into place with renames only.
//!
//! Windows: the installer is checked against the feed's SHA-512 and its
//! Authenticode signature (valid, and signed by `WINDOWS_SIGNER`), then run
//! silently (`/S`).
//!
//! Every program runs through `agent::service::exec_with`: no shell, and a
//! timeout, so a hung tool can't hang `setup`.

use crate::agent::service::{ExecResult, exec_with};
use crate::config::{Env, home_dir, normalize_base_url};
use crate::errors::{CliError, EXIT_ERROR, EXIT_USAGE, Result, strip_control};
use crate::update::{get_from_site, newer, open_from_site, plausible};
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The download bucket that holds the feeds and the builds.
pub const DEFAULT_APP_FEED: &str = "https://storage.googleapis.com/nocal-downloads";
/// Where people get the app by hand.
pub const DOWNLOADS_PAGE: &str = "https://nocal.app/downloads";
/// The app's bundle id, on macOS (and Tauri's identifier).
pub const BUNDLE_ID: &str = "app.nocal";
/// The app's folder name on macOS.
pub const APP_NAME: &str = "nocal.app";
/// The signature a macOS app must have: a Developer ID Application
/// certificate from Apple's chain, nocal's team (`2XLLK57AFU`) and the id
/// `app.nocal`. The team in a signature alone can be forged by any
/// self-signed certificate; this requirement can't.
pub const MAC_REQUIREMENT: &str = "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"2XLLK57AFU\" and identifier \"app.nocal\"";
/// Who signs the Windows installer. Compared field by field with the
/// certificate's subject.
pub const WINDOWS_SIGNER: &str = "CN=Brian Muse, O=Brian Muse, L=Belmont, S=Massachusetts, C=US";
/// What to do when the app runs: nothing is changed.
pub const QUIT_FIRST: &str = "The nocal desktop app is open. Quit the nocal desktop app, then run this again. Nothing was changed.";
/// The longest a build download may take.
pub const DOWNLOAD_TIMEOUT_MS: u64 = 60 * 60 * 1000;
/// The most a build may be when its feed gives no size.
const MAX_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// How long a quick tool (plutil, ps, PowerShell) may run.
const QUICK: Duration = Duration::from_secs(60);
/// How long a slow tool (ditto, codesign, spctl) may run.
const SLOW: Duration = Duration::from_secs(10 * 60);
/// How long the Windows installer may run.
const INSTALLER: Duration = Duration::from_secs(15 * 60);

/// A computer the desktop app runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppOs {
    Mac,
    Windows,
}

/// The desktop app's OS for a platform (as Node names it), or None.
pub fn app_os(platform: &str) -> Option<AppOs> {
    match platform {
        "darwin" => Some(AppOs::Mac),
        "win32" => Some(AppOs::Windows),
        _ => None,
    }
}

/// The error on Linux and other systems with no desktop app.
pub fn no_desktop_app(platform: &str) -> CliError {
    let os = match platform {
        "linux" => "Linux",
        other => other,
    };
    CliError::new(
        format!(
            "There is no nocal desktop app for {os} yet. Use nocal in your browser, and see {DOWNLOADS_PAGE}"
        ),
        "no_desktop_app",
        EXIT_USAGE,
    )
}

pub fn install_failed(message: impl Into<String>) -> CliError {
    CliError::new(message, "app_install_failed", EXIT_ERROR)
}

/// An error from a shared helper, as `app_install_failed`. A network
/// error (the feed or the download can't be reached, or a timeout) stays
/// `network_error` (exit 5), as in `nocal update`.
fn as_install_failed(err: CliError) -> CliError {
    if matches!(err.code, "app_install_failed" | "network_error") {
        err
    } else {
        install_failed(err.message)
    }
}

/// A setting only the tests may change: a debug build reads it from the
/// environment, a release build never does.
fn test_setting<'a>(env: &'a Env, key: &str) -> Option<&'a str> {
    #[cfg(debug_assertions)]
    {
        crate::config::env_value(env, key)
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (env, key);
        None
    }
}

/// The bucket: the public download bucket. Tests set `NOCAL_APP_FEED`
/// (debug builds only).
pub fn feed_base(env: &Env) -> Result<String> {
    match test_setting(env, "NOCAL_APP_FEED") {
        Some(value) => normalize_base_url(value, "NOCAL_APP_FEED"),
        None => Ok(DEFAULT_APP_FEED.into()),
    }
}

/// The feed folder (with a trailing `/`) and the feed's file name.
pub fn feed_location(base: &str, os: AppOs) -> (String, &'static str) {
    match os {
        AppOs::Mac => (format!("{base}/mac/"), "latest-mac.yml"),
        AppOs::Windows => (format!("{base}/win/"), "latest.yml"),
    }
}

/// One file in a feed.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedFile {
    /// The file name, relative to the feed's folder.
    pub url: String,
    /// The SHA-512, base64 (or hex) as the feed gives it.
    pub sha512: String,
    pub size: Option<u64>,
}

/// A feed: `latest-mac.yml` or `latest.yml`, as electron-builder writes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Feed {
    pub version: String,
    pub files: Vec<FeedFile>,
    /// The top-level `path` and `sha512`: the one file older feeds name.
    pub path: Option<String>,
    pub sha512: Option<String>,
}

/// A YAML scalar without its quotes.
fn scalar(value: &str) -> String {
    let v = value.trim();
    for q in ['\'', '"'] {
        if v.len() >= 2 && v.starts_with(q) && v.ends_with(q) {
            return v[1..v.len() - 1].to_string();
        }
    }
    v.to_string()
}

/// Read a feed. Only the keys nocal needs, in the flat shape
/// electron-builder writes: top-level `version`, `path`, `sha512`, and a
/// `files` list of `url`, `sha512` and `size`. None without a version.
pub fn parse_feed(text: &str) -> Option<Feed> {
    let mut feed = Feed {
        version: String::new(),
        files: Vec::new(),
        path: None,
        sha512: None,
    };
    let mut in_files = false;
    let mut current: Option<FeedFile> = None;
    let push = |files: &mut Vec<FeedFile>, file: Option<FeedFile>| {
        if let Some(file) = file.filter(|f| !f.url.is_empty() && !f.sha512.is_empty()) {
            files.push(file);
        }
    };
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let top = !line.starts_with([' ', '\t', '-']);
        if top {
            push(&mut feed.files, current.take());
            in_files = false;
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = scalar(value);
            match key.trim() {
                "version" => feed.version = value,
                "path" => feed.path = Some(value),
                "sha512" => feed.sha512 = Some(value),
                "files" => in_files = true,
                _ => {}
            }
            continue;
        }
        if !in_files {
            continue;
        }
        let mut item = line.trim_start();
        if let Some(rest) = item.strip_prefix('-') {
            push(&mut feed.files, current.take());
            current = Some(FeedFile {
                url: String::new(),
                sha512: String::new(),
                size: None,
            });
            item = rest.trim_start();
        }
        let (Some(file), Some((key, value))) = (current.as_mut(), item.split_once(':')) else {
            continue;
        };
        let value = scalar(value);
        match key.trim() {
            "url" => file.url = value,
            "sha512" => file.sha512 = value,
            "size" => file.size = value.parse().ok(),
            _ => {}
        }
    }
    push(&mut feed.files, current.take());
    let version = feed.version.strip_prefix('v').unwrap_or(&feed.version);
    if !plausible(version) {
        return None;
    }
    feed.version = version.to_string();
    Some(feed)
}

/// The zip for this Mac, as electron-updater picks it: on Apple Silicon
/// the zip with "arm64" in its name, when there is one; otherwise the
/// first zip without it, x64 before universal.
pub fn pick_mac_zip(files: &[FeedFile], apple_silicon: bool) -> Option<&FeedFile> {
    let zips: Vec<&FeedFile> = files
        .iter()
        .filter(|f| f.url.to_ascii_lowercase().ends_with(".zip"))
        .collect();
    if apple_silicon && let Some(arm) = zips.iter().find(|f| f.url.contains("arm64")) {
        return Some(arm);
    }
    let intel: Vec<&FeedFile> = zips
        .into_iter()
        .filter(|f| !f.url.contains("arm64"))
        .collect();
    intel
        .iter()
        .find(|f| f.url.contains("x64"))
        .or(intel.first())
        .copied()
}

/// The installer in a Windows feed: the first `.exe` in `files`, else the
/// top-level `path` (the live feed has only that) when it is an `.exe`.
pub fn pick_windows_exe(feed: &Feed) -> Option<FeedFile> {
    let exe = |name: &str| name.to_ascii_lowercase().ends_with(".exe");
    if let Some(file) = feed.files.iter().find(|f| exe(&f.url)) {
        return Some(file.clone());
    }
    Some(FeedFile {
        url: feed.path.clone().filter(|p| exe(p))?,
        sha512: feed.sha512.clone()?,
        size: None,
    })
}

/// The full URL of a file the feed names. The name must be a plain file
/// name in the feed's folder: no scheme, no absolute path, no `..`, no
/// query. Anything else is refused.
pub fn file_url(folder: &str, name: &str) -> Result<String> {
    let refuse = || {
        install_failed(format!(
            "The app feed names a file outside its folder ({}). Nothing was changed.",
            strip_control(name)
        ))
    };
    let plain = !name.is_empty()
        && !name.contains([':', '\\', '?', '#', '%'])
        && !name.starts_with('/')
        && name
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..");
    if !plain {
        return Err(refuse());
    }
    let base = url::Url::parse(folder).map_err(|_| refuse())?;
    let full = base.join(name).map_err(|_| refuse())?;
    if !full.as_str().starts_with(base.as_str()) || full.origin() != base.origin() {
        return Err(refuse());
    }
    Ok(full.to_string())
}

/// A SHA-512 as bytes, from base64 (the feeds' usual form) or hex (the
/// live Windows feed).
pub fn decode_sha512(text: &str) -> Option<Vec<u8>> {
    let t = text.trim();
    if t.len() == 128 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return (0..128)
            .step_by(2)
            .map(|i| u8::from_str_radix(&t[i..i + 2], 16).ok())
            .collect();
    }
    if !t
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
    {
        return None;
    }
    // base64url_decode reads `+` and `/` as `-` and `_`, and skips `=`.
    let bytes = crate::js::base64url_decode(t);
    (bytes.len() == 64).then_some(bytes)
}

/// Fetch and read the feed.
pub fn fetch_feed(base: &str, os: AppOs, timeout_ms: u64) -> Result<Feed> {
    let (folder, name) = feed_location(base, os);
    let url = format!("{folder}{name}");
    let reply = get_from_site(&url, timeout_ms).map_err(as_install_failed)?;
    if !reply.ok() {
        return Err(install_failed(format!(
            "Can't get the nocal desktop app feed from {url} (HTTP {}). Try again later.",
            reply.status
        )));
    }
    parse_feed(&reply.text()).ok_or_else(|| {
        install_failed(format!(
            "The nocal desktop app feed at {url} has no version. Try again later."
        ))
    })
}

/// The quarter (25, 50 or 75) a download passed in its last chunk, if any.
pub fn passed_quarter(before: u64, after: u64, size: u64) -> Option<u64> {
    if size == 0 {
        return None;
    }
    let quarter = |n: u64| (n.min(size) * 4 / size).min(3);
    let now = quarter(after);
    (now > quarter(before)).then_some(now * 25)
}

/// Download `url` into a new file `dest`, and check its size and SHA-512
/// against the feed. Streams to disk through the update client's site
/// fetch (redirects, and the landing host check). With `progress`, says
/// when it passes 25%, 50% and 75%. On any failure the file is removed.
pub fn download(
    url: &str,
    dest: &Path,
    want: &FeedFile,
    timeout_ms: u64,
    progress: Option<&mut dyn FnMut(&str)>,
) -> Result<()> {
    let result = download_inner(url, dest, want, timeout_ms, progress).map_err(as_install_failed);
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

fn download_inner(
    url: &str,
    dest: &Path,
    want: &FeedFile,
    timeout_ms: u64,
    mut progress: Option<&mut dyn FnMut(&str)>,
) -> Result<()> {
    let Some(digest) = decode_sha512(&want.sha512) else {
        return Err(install_failed(
            "The app feed has no valid SHA-512 for the download. Nothing was changed.",
        ));
    };
    let (status, mut body) = open_from_site(url, timeout_ms)?;
    if status != 200 {
        return Err(install_failed(format!(
            "Can't download {url} (HTTP {status}). Try again later."
        )));
    }
    let limit = want.size.unwrap_or(MAX_DOWNLOAD_BYTES);
    let write_failed =
        |e: std::io::Error| install_failed(format!("Can't write {}: {e}", dest.display()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map_err(write_failed)?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA512);
    let mut total: u64 = 0;
    let origin = url::Url::parse(url)
        .map(|u| crate::http::origin_of(&u))
        .unwrap_or_default();
    crate::download::each_chunk(&mut body, &origin, |chunk| {
        let before = total;
        total += chunk.len() as u64;
        if total > limit {
            return Err(install_failed(format!(
                "The download from {url} is larger than the app feed says. Nothing was changed."
            )));
        }
        hash.update(chunk);
        file.write_all(chunk).map_err(write_failed)?;
        if let (Some(say), Some(size)) = (progress.as_mut(), want.size)
            && let Some(pct) = passed_quarter(before, total, size)
        {
            say(&format!("Downloaded {pct}%."));
        }
        Ok(())
    })?;
    file.flush().map_err(write_failed)?;
    if want.size.is_some_and(|size| size != total) {
        return Err(install_failed(format!(
            "The download from {url} is not the size the app feed says. Nothing was changed."
        )));
    }
    if hash.finish().as_ref() != digest.as_slice() {
        return Err(install_failed(format!(
            "The download from {url} does not match its SHA-512. Nothing was changed."
        )));
    }
    Ok(())
}

/// Run a program (never a shell) with an argument list and a timeout.
fn tool(program: &str, args: &[&OsStr], timeout: Duration) -> ExecResult {
    tool_env(program, args, &[], timeout)
}

fn tool_env(
    program: &str,
    args: &[&OsStr],
    env: &[(&str, &OsStr)],
    timeout: Duration,
) -> ExecResult {
    let args: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    exec_with(program, &args, env, timeout)
}

// ------------------------------------------------------------ macOS

/// True on an Apple Silicon Mac, also when this program runs under Rosetta.
pub fn apple_silicon() -> bool {
    #[cfg(target_os = "macos")]
    {
        if cfg!(target_arch = "aarch64") {
            return true;
        }
        let mut value: libc::c_int = 0;
        let mut size = std::mem::size_of::<libc::c_int>();
        // SAFETY: the name is NUL-terminated and value/size describe a c_int.
        let ok = unsafe {
            libc::sysctlbyname(
                c"hw.optional.arm64".as_ptr(),
                (&mut value as *mut libc::c_int).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        ok == 0 && value == 1
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// The folders the app may be in, in order: /Applications and
/// ~/Applications. Tests set `NOCAL_APP_DIR` (debug builds only), and then
/// only that folder is used.
pub fn mac_app_dirs(env: &Env) -> Vec<PathBuf> {
    if let Some(dir) = test_setting(env, "NOCAL_APP_DIR") {
        return vec![PathBuf::from(dir)];
    }
    vec![
        PathBuf::from("/Applications"),
        home_dir(env).join("Applications"),
    ]
}

/// One key of a bundle's Info.plist, read with plutil.
pub fn plist_value(app: &Path, key: &str) -> Option<String> {
    let plist = app.join("Contents").join("Info.plist");
    let r = tool(
        "/usr/bin/plutil",
        &[
            "-extract".as_ref(),
            key.as_ref(),
            "raw".as_ref(),
            "-o".as_ref(),
            "-".as_ref(),
            plist.as_os_str(),
        ],
        QUICK,
    );
    let value = r.stdout.trim().to_string();
    (r.code == 0 && !value.is_empty()).then_some(value)
}

/// An installed app: where it is, and its version when it can be read.
#[derive(Debug, Clone, PartialEq)]
pub struct InstalledApp {
    pub path: Option<PathBuf>,
    pub version: Option<String>,
}

/// The installed nocal.app in the first folder that has one.
pub fn mac_installed(dirs: &[PathBuf]) -> Option<InstalledApp> {
    dirs.iter().map(|d| d.join(APP_NAME)).find_map(|app| {
        std::fs::symlink_metadata(&app).ok()?;
        let version = plist_value(&app, "CFBundleShortVersionString").filter(|v| plausible(v));
        Some(InstalledApp {
            path: Some(app),
            version,
        })
    })
}

/// Checks a downloaded nocal.app.
pub type Verify<'a> = &'a dyn Fn(&Path) -> Result<()>;
/// True when the app (macOS: the bundle; Windows: its program) runs.
pub type Running<'a> = &'a dyn Fn(&Path) -> bool;
/// Renames a file or folder (the tests make it fail).
pub type Rename<'a> = &'a dyn Fn(&Path, &Path) -> std::io::Result<()>;

/// The two programs that check a downloaded app, with their arguments:
/// `codesign` against `MAC_REQUIREMENT`, then Gatekeeper (`spctl`), which
/// needs the app to be notarized.
pub fn mac_checks(app: &Path) -> [(&'static str, Vec<String>); 2] {
    let app = app.to_string_lossy().into_owned();
    [
        (
            "/usr/bin/codesign",
            vec![
                "--verify".into(),
                "--deep".into(),
                "--strict".into(),
                format!("-R={MAC_REQUIREMENT}"),
                app.clone(),
            ],
        ),
        (
            "/usr/sbin/spctl",
            vec!["--assess".into(), "--type".into(), "execute".into(), app],
        ),
    ]
}

/// The real check: nocal's Developer ID signature (see `MAC_REQUIREMENT`),
/// accepted by Gatekeeper, and the bundle id `app.nocal` in Info.plist.
pub fn verify_mac_app(app: &Path) -> Result<()> {
    let [signature, gatekeeper] = mac_checks(app);
    let bad = |why: &str| {
        install_failed(format!(
            "The downloaded app is not a signed nocal build ({why}). Nothing was changed."
        ))
    };
    if exec_with(signature.0, &signature.1, &[], SLOW).code != 0 {
        return Err(bad("it is not signed with nocal's Developer ID"));
    }
    if exec_with(gatekeeper.0, &gatekeeper.1, &[], SLOW).code != 0 {
        return Err(bad("Gatekeeper does not accept it"));
    }
    check_bundle_id(app)
}

/// Info.plist must say `app.nocal`.
pub fn check_bundle_id(app: &Path) -> Result<()> {
    if plist_value(app, "CFBundleIdentifier").as_deref() != Some(BUNDLE_ID) {
        return Err(install_failed(format!(
            "The downloaded app is not nocal (its bundle id is not {BUNDLE_ID}). Nothing was changed."
        )));
    }
    Ok(())
}

/// True when one line of `list` (one program path per line) is a program
/// inside `dir`.
pub fn lists_program_in(list: &str, dir: &Path) -> bool {
    list.lines()
        .map(str::trim)
        .any(|line| !line.is_empty() && Path::new(line).starts_with(dir))
}

/// macOS: true when a program inside the app runs.
pub fn mac_running(app: &Path) -> bool {
    program_runs_in(&app.join("Contents"))
}

/// macOS: true when a program inside `dir` runs, from `ps`.
pub fn program_runs_in(dir: &Path) -> bool {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let r = tool(
        "/bin/ps",
        &["-axww".as_ref(), "-o".as_ref(), "comm=".as_ref()],
        QUICK,
    );
    lists_program_in(&r.stdout, &dir)
}

/// A folder next to the target that the download unpacks in. Removed when
/// dropped, with whatever is left in it.
pub struct Staging(pub PathBuf);

const STAGING_PREFIX: &str = ".nocal-app-install-";
const ASIDE_PREFIX: &str = ".nocal.app.old-";

impl Staging {
    /// Make it in `dir`, or None when `dir` can't be written.
    pub fn new_in(dir: &Path) -> Option<Staging> {
        let path = dir.join(format!(
            "{STAGING_PREFIX}{}",
            crate::private_file::random_hex(6)
        ));
        std::fs::create_dir(&path).ok()?;
        Some(Staging(path))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Remove a file, a link or a whole folder.
fn remove_any(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) => Err(e),
    }
}

/// Clean up after an install that was stopped (Ctrl-C) in `dir`: remove
/// old staging folders and old copies moved aside. When nocal.app is
/// missing and exactly one old copy is there, that copy is put back first,
/// but only when it passes `verify` (the same check as a download) and its
/// version can be read. Otherwise it is kept, and `say` names it.
pub fn clean_leftovers(dir: &Path, verify: Verify, say: &mut dyn FnMut(&str)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let (mut stale, mut asides) = (Vec::new(), Vec::new());
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(STAGING_PREFIX) {
            stale.push(entry.path());
        } else if name.starts_with(ASIDE_PREFIX) {
            asides.push(entry.path());
        }
    }
    let target = dir.join(APP_NAME);
    if std::fs::symlink_metadata(&target).is_err() && !asides.is_empty() {
        let restorable = |old: &Path| {
            verify(old).is_ok()
                && plist_value(old, "CFBundleShortVersionString").is_some_and(|v| plausible(&v))
        };
        if asides.len() == 1
            && restorable(&asides[0])
            && std::fs::rename(&asides[0], &target).is_ok()
        {
            say(&format!(
                "Put the nocal desktop app back at {}: an install before this one stopped.",
                target.display()
            ));
            asides.clear();
        } else {
            // More than one old copy, or one that fails the check: keep
            // them; the person picks.
            for aside in &asides {
                say(&format!(
                    "An old copy of the nocal desktop app is at {}. Rename it to {} to use it, or delete it.",
                    aside.display(),
                    target.display()
                ));
            }
            asides.clear();
        }
    }
    for path in stale.iter().chain(asides.iter()) {
        if remove_any(path).is_err() {
            say(&format!(
                "Can't remove {}. Delete it yourself.",
                path.display()
            ));
        }
    }
}

/// Pick the folder to install into and make the staging folder there:
/// the folder of the installed app, else the first of `dirs` that can be
/// written. ~/Applications (the last default) is made when missing.
pub fn mac_target(
    dirs: &[PathBuf],
    installed: Option<&InstalledApp>,
) -> Result<(PathBuf, Staging)> {
    if let Some(dir) = installed
        .and_then(|i| i.path.as_ref())
        .and_then(|p| p.parent())
    {
        let staging = Staging::new_in(dir).ok_or_else(|| {
            install_failed(format!(
                "Can't write {}, where the nocal desktop app is installed. Check who owns it, or get the app from {DOWNLOADS_PAGE}",
                dir.display()
            ))
        })?;
        return Ok((dir.to_path_buf(), staging));
    }
    for (i, dir) in dirs.iter().enumerate() {
        if i + 1 == dirs.len() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Some(staging) = Staging::new_in(dir) {
            return Ok((dir.clone(), staging));
        }
    }
    Err(install_failed(format!(
        "Can't write {}. Get the nocal desktop app from {DOWNLOADS_PAGE}",
        dirs.iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(" or ")
    )))
}

/// The checks `install_mac_zip` runs, so tests can swap them.
pub struct MacChecks<'a> {
    pub verify: Verify<'a>,
    pub running: Running<'a>,
    pub rename: Rename<'a>,
}

/// The one app the zip unpacked: a real folder (not a link) inside
/// `unpacked`.
fn unpacked_app(unpacked: &Path) -> Result<PathBuf> {
    let apps: Vec<PathBuf> = std::fs::read_dir(unpacked)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "app"))
                .collect()
        })
        .unwrap_or_default();
    let [app] = apps.as_slice() else {
        return Err(install_failed(
            "The download does not hold exactly one app. Nothing was changed.",
        ));
    };
    let real_folder =
        std::fs::symlink_metadata(app).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
    let inside = match (std::fs::canonicalize(app), std::fs::canonicalize(unpacked)) {
        (Ok(app), Ok(unpacked)) => app.starts_with(&unpacked),
        _ => false,
    };
    if !real_folder || !inside {
        return Err(install_failed(
            "The download's app is a link, not a folder. Nothing was changed.",
        ));
    }
    Ok(app.clone())
}

/// Unpack the zip in the staging folder with `ditto`, find the one app in
/// it, check it and its version, and move it to `<dir>/nocal.app`.
pub fn install_mac_zip(
    zip: &Path,
    staging: &Path,
    dir: &Path,
    version: &str,
    checks: &MacChecks,
    say: &mut dyn FnMut(&str),
) -> Result<PathBuf> {
    let unpacked = staging.join("unpacked");
    std::fs::create_dir(&unpacked)
        .map_err(|e| install_failed(format!("Can't write {}: {e}", unpacked.display())))?;
    let r = tool(
        "/usr/bin/ditto",
        &[
            "-x".as_ref(),
            "-k".as_ref(),
            zip.as_os_str(),
            unpacked.as_os_str(),
        ],
        SLOW,
    );
    if r.code != 0 {
        return Err(install_failed(format!(
            "Can't unpack the app ({}). Nothing was changed.",
            strip_control(crate::agent::service::why(&r).as_str())
        )));
    }
    let app = unpacked_app(&unpacked)?;
    (checks.verify)(&app)?;
    let found = plist_value(&app, "CFBundleShortVersionString");
    if found.as_deref() != Some(version) {
        return Err(install_failed(format!(
            "The downloaded app is version {}, not {version} as the app feed says. Nothing was changed.",
            strip_control(found.as_deref().unwrap_or("unknown"))
        )));
    }
    let target = dir.join(APP_NAME);
    if (checks.running)(&target) {
        return Err(install_failed(QUIT_FIRST));
    }
    swap_in(&app, &target, checks.rename, say)?;
    Ok(target)
}

/// Move `new` to `target` with renames only. An app already at `target`
/// moves aside first (beside it, so it is never in the staging folder),
/// and is deleted once the new one is in place; when that delete fails,
/// `say` names the copy. When the new one can't move in, the old one moves
/// back.
pub fn swap_in(new: &Path, target: &Path, rename: Rename, say: &mut dyn FnMut(&str)) -> Result<()> {
    if std::fs::symlink_metadata(target).is_err() {
        return rename(new, target).map_err(|e| {
            install_failed(format!(
                "Can't move the app to {}: {e}. Nothing was changed.",
                target.display()
            ))
        });
    }
    let aside = target.with_file_name(format!(
        "{ASIDE_PREFIX}{}",
        crate::private_file::random_hex(6)
    ));
    rename(target, &aside).map_err(|e| {
        install_failed(format!(
            "Can't move the old app aside ({e}). Nothing was changed. Quit the nocal desktop app and try again."
        ))
    })?;
    if let Err(e) = rename(new, target) {
        if rename(&aside, target).is_err() {
            return Err(install_failed(format!(
                "Can't move the new app in ({e}), and can't put the old one back. It is now {}. Rename it to {} to use it again.",
                aside.display(),
                target.display()
            )));
        }
        return Err(install_failed(format!(
            "Can't move the new app to {} ({e}). The old app is back as it was.",
            target.display()
        )));
    }
    if remove_any(&aside).is_err() {
        say(&format!(
            "Can't remove the old copy at {}. Delete it yourself.",
            aside.display()
        ));
    }
    Ok(())
}

// ------------------------------------------------------------ Windows

fn powershell(script: &str, env: &[(&str, &OsStr)], timeout: Duration) -> ExecResult {
    tool_env(
        "powershell.exe",
        &[
            "-NoProfile".as_ref(),
            "-NonInteractive".as_ref(),
            "-Command".as_ref(),
            script.as_ref(),
        ],
        env,
        timeout,
    )
}

/// A `key=value` line from a script's output.
fn output_line(output: &str, key: &str) -> Option<String> {
    output
        .lines()
        .find_map(|l| l.trim().strip_prefix(key))
        .map(|v| v.trim().to_string())
}

/// The registry key where electron-builder (nocal 4.x) keeps the install
/// folder, under `HKCU\Software`.
const ELECTRON_APP_KEY: &str = "382f0468-f55c-5b23-b86e-9d168d75755f";

/// The program a `DisplayIcon` value names: `"C:\x\nocal.exe",0` gives
/// `C:\x\nocal.exe`. None when it is not an `.exe`.
pub fn icon_program(icon: &str) -> Option<String> {
    let mut text = icon.trim();
    if let Some((path, index)) = text.rsplit_once(',') {
        let index = index.trim();
        if !index.is_empty()
            && index
                .trim_start_matches('-')
                .bytes()
                .all(|b| b.is_ascii_digit())
        {
            text = path.trim();
        }
    }
    let text = text.trim_matches('"').trim();
    (!text.is_empty() && text.to_ascii_lowercase().ends_with(".exe")).then(|| text.to_string())
}

/// The installed program: `InstallLocation\nocal.exe`, else the program in
/// `DisplayIcon` (nocal 4.x writes no `InstallLocation` in its uninstall
/// entry), else electron-builder's own key's `InstallLocation\nocal.exe`.
pub fn windows_program(
    location: Option<&str>,
    icon: Option<&str>,
    electron_location: Option<&str>,
) -> Option<PathBuf> {
    let in_folder = |dir: Option<&str>| {
        dir.map(|d| d.trim().trim_matches('"'))
            .filter(|d| !d.is_empty())
            .map(|d| PathBuf::from(d).join("nocal.exe"))
    };
    in_folder(location)
        .or_else(|| icon.and_then(icon_program).map(PathBuf::from))
        .or_else(|| in_folder(electron_location))
}

/// The installed app on Windows, from the uninstall entries the
/// installers write (Electron: "nocal <version>"; Tauri: "nocal").
pub fn windows_installed() -> Option<InstalledApp> {
    let script = format!(
        "$k = Get-ItemProperty -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKLM:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*' -ErrorAction SilentlyContinue | Where-Object {{ $_.DisplayName -eq 'nocal' -or $_.DisplayName -like 'nocal [0-9]*' }} | Select-Object -First 1; if ($k) {{ Write-Output ('v=' + $k.DisplayVersion); Write-Output ('l=' + $k.InstallLocation); Write-Output ('i=' + $k.DisplayIcon); $e = Get-ItemProperty -Path 'HKCU:\\Software\\{ELECTRON_APP_KEY}' -ErrorAction SilentlyContinue; if ($e) {{ Write-Output ('g=' + $e.InstallLocation) }} }}"
    );
    let r = powershell(&script, &[], QUICK);
    if r.code != 0 {
        return None;
    }
    let version = output_line(&r.stdout, "v=")?;
    let exe = windows_program(
        output_line(&r.stdout, "l=").as_deref(),
        output_line(&r.stdout, "i=").as_deref(),
        output_line(&r.stdout, "g=").as_deref(),
    )
    .filter(|p| p.is_file());
    Some(InstalledApp {
        path: exe,
        version: Some(version).filter(|v| plausible(v)),
    })
}

/// True when one line of `list` (one program path per line) is `exe`,
/// in any case (Windows paths).
pub fn lists_program(list: &str, exe: &Path) -> bool {
    let exe = exe.to_string_lossy();
    list.lines()
        .map(str::trim)
        .any(|line| line.eq_ignore_ascii_case(&exe))
}

/// Windows: true when the installed app's program runs.
pub fn windows_running(exe: &Path) -> bool {
    const SCRIPT: &str = "Get-Process -ErrorAction SilentlyContinue | ForEach-Object { $_.Path }";
    let me = std::env::current_exe().ok();
    app_program_runs(&powershell(SCRIPT, &[], QUICK).stdout, exe, me.as_deref())
}

/// True when the app's program `exe` is in `list`. When `exe` is this
/// CLI (`me`, also nocal.exe), it never counts: the CLI must not see
/// itself as the app.
pub fn app_program_runs(list: &str, exe: &Path, me: Option<&Path>) -> bool {
    if me.is_some_and(|me| {
        me.to_string_lossy()
            .eq_ignore_ascii_case(&exe.to_string_lossy())
    }) {
        return false;
    }
    lists_program(list, exe)
}

/// The real running check for this computer.
pub fn app_running(path: &Path) -> bool {
    if cfg!(windows) {
        windows_running(path)
    } else {
        mac_running(path)
    }
}

/// An X.500 name as .NET prints it (`CN=a, O=b`), as (key, value) pairs
/// with upper-case keys. A value may be quoted (`O="a, b"`). None when it
/// can't be read.
pub fn parse_dn(text: &str) -> Option<Vec<(String, String)>> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            '\\' => {
                current.push(c);
                current.push(chars.next()?);
            }
            ',' if !quoted => parts.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    if quoted {
        return None;
    }
    parts.push(current);
    parts
        .into_iter()
        .map(|part| {
            let (key, value) = part.split_once('=')?;
            let (key, value) = (key.trim(), value.trim());
            if key.is_empty() {
                return None;
            }
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            Some((key.to_ascii_uppercase(), value.to_string()))
        })
        .collect()
}

/// True when `subject` names exactly the fields of `WINDOWS_SIGNER`: the
/// same keys and values, nothing more or less, in any order.
pub fn windows_signer_ok(subject: &str) -> bool {
    let (Some(mut found), Some(mut want)) = (parse_dn(subject), parse_dn(WINDOWS_SIGNER)) else {
        return false;
    };
    found.sort();
    want.sort();
    found == want
}

/// Read the signature check's output (`status=` and `subject=` lines):
/// the status must be `Valid` and the signer `WINDOWS_SIGNER`.
pub fn check_windows_signature(output: &str) -> Result<()> {
    if output_line(output, "status=").as_deref() != Some("Valid") {
        return Err(install_failed(
            "The downloaded installer has no valid signature. Nothing was changed.",
        ));
    }
    let subject = output_line(output, "subject=").unwrap_or_default();
    if !windows_signer_ok(&subject) {
        return Err(install_failed(format!(
            "The downloaded installer is signed by {}, not by nocal. Nothing was changed.",
            strip_control(if subject.is_empty() {
                "no one"
            } else {
                &subject
            })
        )));
    }
    Ok(())
}

/// The installer's Authenticode signature: valid, and nocal's.
pub fn verify_windows_exe(exe: &Path) -> Result<()> {
    const SCRIPT: &str = "$s = Get-AuthenticodeSignature -LiteralPath $env:NOCAL_APP_FILE; Write-Output ('status=' + $s.Status); Write-Output ('subject=' + $s.SignerCertificate.Subject)";
    let r = powershell(SCRIPT, &[("NOCAL_APP_FILE", exe.as_os_str())], SLOW);
    check_windows_signature(&r.stdout)
}

/// Run the NSIS installer silently (`/S`) and wait for it.
pub fn run_windows_installer(exe: &Path) -> Result<()> {
    let r = tool_env(&exe.to_string_lossy(), &["/S".as_ref()], &[], INSTALLER);
    if r.code != 0 {
        return Err(install_failed(format!(
            "The installer stopped with exit {}.",
            r.code
        )));
    }
    Ok(())
}

// ------------------------------------------------------------ the flow

/// What an install did. See `to_app_install_output` in `commands/app.rs`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppResult {
    /// The feed's version.
    pub version: String,
    /// The version installed before, when one was.
    pub was: Option<String>,
    /// True when this run put the app in place.
    pub installed: bool,
    /// The app (macOS) or its program (Windows), when known.
    pub path: Option<PathBuf>,
}

/// The installed app, without asking the network. None when there is
/// none, or on a computer with no desktop app.
pub fn installed_app(env: &Env, platform: &str) -> Option<InstalledApp> {
    match app_os(platform)? {
        AppOs::Mac => mac_installed(&mac_app_dirs(env)),
        AppOs::Windows => windows_installed(),
    }
}

/// How an install runs: the checks it may swap in tests, and what it says.
pub struct Steps<'a> {
    /// Asked with the whole question once the version, size and target are
    /// known, before the download.
    pub confirm: &'a mut dyn FnMut(&str) -> Result<()>,
    /// Notes for people.
    pub say: &'a mut dyn FnMut(&str),
    /// Say when the download passes 25%, 50% and 75% (at a terminal).
    pub progress: bool,
    pub verify_mac: Verify<'a>,
    pub running: Running<'a>,
}

/// The lock every install holds (`desktop-app.lock` in the config
/// folder), so two runs (`setup` and `app install`) can't undo each other.
pub fn lock_path(env: &Env) -> PathBuf {
    crate::config::config_dir(env).join("desktop-app")
}

/// Keeps a lock file's time fresh while an install runs. `with_file_lock`
/// takes over a lock older than 10 seconds as stale, and an install takes
/// minutes. Stops when dropped.
pub struct KeepFresh {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl KeepFresh {
    pub fn start(file: PathBuf, every: Duration) -> KeepFresh {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut last: Option<std::time::Instant> = None;
            while !flag.load(Ordering::Relaxed) {
                if last.is_none_or(|t| t.elapsed() >= every) {
                    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&file) {
                        let _ = f.set_modified(std::time::SystemTime::now());
                    }
                    last = Some(std::time::Instant::now());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        KeepFresh {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for KeepFresh {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Install (or update) the desktop app from its feed. A same or newer
/// installed version does nothing and downloads nothing. An app that runs
/// is never replaced. The whole install, cleanup included, holds the
/// desktop app lock (`lock_path`).
pub fn install_app(
    env: &Env,
    platform: &str,
    timeout_ms: u64,
    steps: &mut Steps,
) -> Result<AppResult> {
    let os = app_os(platform).ok_or_else(|| no_desktop_app(platform))?;
    let lock = lock_path(env);
    let mut lock_file = lock.as_os_str().to_os_string();
    lock_file.push(".lock");
    crate::private_file::with_file_lock(&lock, || {
        let _fresh = KeepFresh::start(PathBuf::from(&lock_file), Duration::from_secs(2));
        install_locked(env, os, timeout_ms, steps)
    })
    // The lock's own error (another install holds it) is a plain `error`.
    // Its text tells people to delete the lock, which is unsafe while the
    // other install still runs, so say that one in our own words.
    .map_err(|err| match err.code {
        "error" if err.message.starts_with("Another nocal process holds") => install_failed(
            "Another nocal desktop app install is running. Try again when it ends. Nothing was changed."
                .to_string(),
        ),
        "error" => install_failed(err.message),
        _ => err,
    })
}

fn install_locked(env: &Env, os: AppOs, timeout_ms: u64, steps: &mut Steps) -> Result<AppResult> {
    let base = feed_base(env)?;
    let dirs = mac_app_dirs(env);
    let installed = match os {
        AppOs::Mac => {
            for dir in &dirs {
                clean_leftovers(dir, steps.verify_mac, steps.say);
            }
            mac_installed(&dirs)
        }
        AppOs::Windows => windows_installed(),
    };
    let feed = fetch_feed(&base, os, timeout_ms)?;
    let was = installed.as_ref().and_then(|i| i.version.clone());
    if let Some(have) = &was
        && !newer(&feed.version, have)
    {
        return Ok(AppResult {
            version: feed.version,
            was,
            installed: false,
            path: installed.and_then(|i| i.path),
        });
    }
    if let Some(path) = installed.as_ref().and_then(|i| i.path.as_ref())
        && (steps.running)(path)
    {
        return Err(install_failed(QUIT_FIRST));
    }
    let (folder, _) = feed_location(&base, os);
    let file = match os {
        AppOs::Mac => pick_mac_zip(&feed.files, apple_silicon()).cloned(),
        AppOs::Windows => pick_windows_exe(&feed),
    }
    .ok_or_else(|| {
        install_failed(format!(
            "The nocal desktop app feed has no build for this computer. See {DOWNLOADS_PAGE}"
        ))
    })?;
    let url = file_url(&folder, &file.url)?;
    let name = file
        .url
        .rsplit('/')
        .next()
        .unwrap_or("download")
        .to_string();
    let size = file
        .size
        .map(|s| format!(" ({} MB)", (s + 500_000) / 1_000_000))
        .unwrap_or_default();
    let version = feed.version.clone();
    let app = format!("the nocal desktop app {version}{size}");
    let long = timeout_ms.max(DOWNLOAD_TIMEOUT_MS);
    let say = &mut *steps.say;
    let progress = steps.progress;
    let fetch = |dest: &Path, say: &mut dyn FnMut(&str)| {
        say(&format!("Downloading {app}..."));
        download(&url, dest, &file, long, progress.then_some(say))
    };
    match os {
        AppOs::Mac => {
            let (dir, staging) = mac_target(&dirs, installed.as_ref())?;
            (steps.confirm)(&format!("Install {app} in {}?", dir.display()))?;
            let zip = staging.0.join(&name);
            fetch(&zip, say)?;
            say("Checking its signature and moving it into place...");
            let checks = MacChecks {
                verify: steps.verify_mac,
                running: steps.running,
                rename: &|a, b| std::fs::rename(a, b),
            };
            let path = install_mac_zip(&zip, &staging.0, &dir, &version, &checks, say)?;
            Ok(AppResult {
                version,
                was,
                installed: true,
                path: Some(path),
            })
        }
        AppOs::Windows => {
            (steps.confirm)(&format!("Install {app} for this Windows account?"))?;
            let temp = std::env::temp_dir();
            let staging = Staging::new_in(&temp).ok_or_else(|| {
                install_failed(format!("Can't write the temp folder {}.", temp.display()))
            })?;
            let exe = staging.0.join(&name);
            fetch(&exe, say)?;
            say("Checking its signature...");
            verify_windows_exe(&exe)?;
            if let Some(path) = installed.as_ref().and_then(|i| i.path.as_ref())
                && (steps.running)(path)
            {
                return Err(install_failed(QUIT_FIRST));
            }
            say("Running the installer...");
            run_windows_installer(&exe)?;
            let path = windows_installed().and_then(|i| i.path);
            Ok(AppResult {
                version,
                was,
                installed: true,
                path,
            })
        }
    }
}

#[cfg(test)]
mod tests;
