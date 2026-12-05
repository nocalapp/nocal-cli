//! The nocal desktop app: its update feeds, and installing it on macOS and
//! Windows for `nocal app install` and `nocal setup`.
//!
//! The feeds are the ones the app's own updater and the nocal.app
//! downloads page read: `mac/latest-mac.yml` and `win/latest.yml` in the
//! public download bucket. The Electron 4.x app and the Tauri 5.0 app both
//! publish them, with the same file names (`nocal-<version>-mac-<arch>.zip`).
//!
//! macOS: the zip is checked against the feed's size and SHA-512, unpacked
//! with `ditto`, its signature checked (`codesign`, team `2XLLK57AFU`,
//! bundle id `app.nocal`), then moved into place with renames only.
//!
//! Windows: the installer is checked against the feed's SHA-512 and its
//! Authenticode signature, then run silently (`/S`).

use crate::config::{Env, env_value, home_dir, normalize_base_url};
use crate::errors::{CliError, EXIT_ERROR, EXIT_USAGE, Result};
use crate::http::{VERSION, network_error, send_raw};
use crate::update::{get_from_site, newer, plausible};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The download bucket that holds the feeds and the builds.
pub const DEFAULT_APP_FEED: &str = "https://storage.googleapis.com/nocal-downloads";
/// Where people get the app by hand.
pub const DOWNLOADS_PAGE: &str = "https://nocal.app/downloads";
/// The Apple Developer team that signs nocal.
pub const MAC_TEAM: &str = "2XLLK57AFU";
/// The app's bundle id, on macOS (and Tauri's identifier).
pub const BUNDLE_ID: &str = "app.nocal";
/// The app's folder name on macOS.
pub const APP_NAME: &str = "nocal.app";
/// The longest a build download may take.
pub const DOWNLOAD_TIMEOUT_MS: u64 = 60 * 60 * 1000;
/// The most a build may be when its feed gives no size.
const MAX_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// A computer the desktop app runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppOs {
    Mac,
    Windows,
}

impl AppOs {
    /// The `method` in the JSON output: how the app was put in place.
    pub fn method(self) -> &'static str {
        match self {
            AppOs::Mac => "zip",
            AppOs::Windows => "nsis",
        }
    }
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

/// The bucket: `NOCAL_APP_FEED`, else the public download bucket.
pub fn feed_base(env: &Env) -> Result<String> {
    match env_value(env, "NOCAL_APP_FEED") {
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
/// the zip with "arm64" in its name; otherwise the first zip without it,
/// x64 before universal.
pub fn pick_mac_zip(files: &[FeedFile], apple_silicon: bool) -> Option<&FeedFile> {
    let zips: Vec<&FeedFile> = files
        .iter()
        .filter(|f| f.url.to_ascii_lowercase().ends_with(".zip"))
        .collect();
    if apple_silicon {
        return zips.into_iter().find(|f| f.url.contains("arm64"));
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
/// top-level `path` (the live feed has only that).
pub fn pick_windows_exe(feed: &Feed) -> Option<FeedFile> {
    if let Some(file) = feed
        .files
        .iter()
        .find(|f| f.url.to_ascii_lowercase().ends_with(".exe"))
    {
        return Some(file.clone());
    }
    Some(FeedFile {
        url: feed.path.clone()?,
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
            crate::errors::strip_control(name)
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
    base64(t).filter(|b| b.len() == 64)
}

/// Standard base64, with or without padding.
fn base64(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let body = text.trim_end_matches('=');
    if text.len() - body.len() > 2 || body.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(body.len() * 3 / 4);
    for chunk in body.as_bytes().chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= value(*c)? << (18 - 6 * i);
        }
        let bytes = n.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len()]);
    }
    Some(out)
}

/// Fetch and read the feed.
pub fn fetch_feed(base: &str, os: AppOs, timeout_ms: u64) -> Result<Feed> {
    let (folder, name) = feed_location(base, os);
    let url = format!("{folder}{name}");
    let reply = get_from_site(&url, timeout_ms)?;
    if !reply.ok() {
        return Err(install_failed(format!(
            "Can't get the nocal app feed from {url} (HTTP {}). Try again later.",
            reply.status
        )));
    }
    parse_feed(&reply.text()).ok_or_else(|| {
        install_failed(format!(
            "The nocal app feed at {url} has no version. Try again later."
        ))
    })
}

/// Download `url` into a new file `dest`, and check its size and SHA-512
/// against the feed. Streams to disk. `progress` gets the bytes so far.
/// On any failure the file is removed.
pub fn download(
    url: &str,
    dest: &Path,
    want: &FeedFile,
    timeout_ms: u64,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    let result = download_inner(url, dest, want, timeout_ms, progress);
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
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    let Some(digest) = decode_sha512(&want.sha512) else {
        return Err(install_failed(
            "The app feed has no valid SHA-512 for the download. Nothing was changed.",
        ));
    };
    let headers = vec![("user-agent".to_string(), format!("nocal-cli/{VERSION}"))];
    let raw =
        send_raw("GET", url, &headers, None, timeout_ms).map_err(|e| network_error(url, e))?;
    if raw.status != 200 {
        return Err(install_failed(format!(
            "Can't download {url} (HTTP {}). Try again later.",
            raw.status
        )));
    }
    let limit = want.size.unwrap_or(MAX_DOWNLOAD_BYTES);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map_err(|e| install_failed(format!("Can't write {}: {e}", dest.display())))?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA512);
    let mut body = raw.body;
    let mut buf = vec![0u8; 256 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = match body.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(crate::http::read_error(url, &e)),
        };
        total += n as u64;
        if total > limit {
            return Err(install_failed(format!(
                "The download from {url} is larger than the app feed says. Nothing was changed."
            )));
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n])
            .map_err(|e| install_failed(format!("Can't write {}: {e}", dest.display())))?;
        progress(total);
    }
    file.flush()
        .map_err(|e| install_failed(format!("Can't write {}: {e}", dest.display())))?;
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

/// Run a program with an argument list (never a shell): `(exit code,
/// stdout, stderr)`, or None when it did not start.
pub fn run_capture(program: &str, args: &[&std::ffi::OsStr]) -> Option<(i32, String, String)> {
    run_capture_env(program, args, &[])
}

fn run_capture_env(
    program: &str,
    args: &[&std::ffi::OsStr],
    env: &[(&str, &std::ffi::OsStr)],
) -> Option<(i32, String, String)> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    for (k, v) in env {
        command.env(k, v);
    }
    let out = command.output().ok()?;
    Some((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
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

/// The folders the app may be in, in order: `NOCAL_APP_DIR` alone when it
/// is set, else /Applications and ~/Applications.
pub fn mac_app_dirs(env: &Env) -> Vec<PathBuf> {
    if let Some(dir) = env_value(env, "NOCAL_APP_DIR") {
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
    let (code, stdout, _) = run_capture(
        "/usr/bin/plutil",
        &[
            "-extract".as_ref(),
            key.as_ref(),
            "raw".as_ref(),
            "-o".as_ref(),
            "-".as_ref(),
            plist.as_os_str(),
        ],
    )?;
    let value = stdout.trim().to_string();
    (code == 0 && !value.is_empty()).then_some(value)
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

/// Checks a downloaded nocal.app, and says who signed it.
pub type Verify<'a> = &'a dyn Fn(&Path) -> Result<String>;

/// The real check: a valid, strict, deep signature from nocal's team, and
/// the bundle id `app.nocal` in both the signature and Info.plist.
pub fn verify_mac_app(app: &Path) -> Result<String> {
    let bad = |why: &str| {
        install_failed(format!(
            "The downloaded app is not a signed nocal build ({why}). Nothing was changed."
        ))
    };
    let (code, _, _) = run_capture(
        "/usr/bin/codesign",
        &[
            "--verify".as_ref(),
            "--deep".as_ref(),
            "--strict".as_ref(),
            app.as_os_str(),
        ],
    )
    .ok_or_else(|| bad("codesign did not run"))?;
    if code != 0 {
        return Err(bad("its signature is not valid"));
    }
    let (code, _, said) = run_capture("/usr/bin/codesign", &["-dvv".as_ref(), app.as_os_str()])
        .ok_or_else(|| bad("codesign did not run"))?;
    if code != 0 {
        return Err(bad("codesign could not read its signature"));
    }
    let field = |name: &str| {
        said.lines()
            .find_map(|l| l.strip_prefix(&format!("{name}=")))
            .map(str::trim)
            .map(str::to_string)
    };
    if field("TeamIdentifier").as_deref() != Some(MAC_TEAM) {
        return Err(bad(&format!("it is not signed by team {MAC_TEAM}")));
    }
    if field("Identifier").as_deref() != Some(BUNDLE_ID) {
        return Err(bad(&format!("its signed id is not {BUNDLE_ID}")));
    }
    check_bundle_id(app)?;
    Ok(field("Authority").unwrap_or_else(|| format!("team {MAC_TEAM}")))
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

/// A folder next to the target that the download unpacks in. Removed when
/// dropped, with whatever is left in it.
pub struct Staging(pub PathBuf);

impl Staging {
    /// Make it in `dir`, or None when `dir` can't be written.
    pub fn new_in(dir: &Path) -> Option<Staging> {
        let path = dir.join(format!(
            ".nocal-app-install-{}",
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
                "Can't write {}, where nocal is installed. Check who owns it, or install nocal from {DOWNLOADS_PAGE}",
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
        "Can't write {}. Install nocal from {DOWNLOADS_PAGE}",
        dirs.iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(" or ")
    )))
}

/// Unpack the zip in the staging folder with `ditto`, find the one app in
/// it, check it, and move it to `<dir>/nocal.app`. The signer, as
/// `verify` says it.
pub fn install_mac_zip(
    zip: &Path,
    staging: &Path,
    dir: &Path,
    verify: Verify,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(PathBuf, String)> {
    let unpacked = staging.join("unpacked");
    std::fs::create_dir(&unpacked)
        .map_err(|e| install_failed(format!("Can't write {}: {e}", unpacked.display())))?;
    let (code, _, said) = run_capture(
        "/usr/bin/ditto",
        &[
            "-x".as_ref(),
            "-k".as_ref(),
            zip.as_os_str(),
            unpacked.as_os_str(),
        ],
    )
    .ok_or_else(|| install_failed("ditto did not run. Nothing was changed."))?;
    if code != 0 {
        return Err(install_failed(format!(
            "Can't unpack the app ({}). Nothing was changed.",
            crate::errors::strip_control(said.trim())
        )));
    }
    let apps: Vec<PathBuf> = std::fs::read_dir(&unpacked)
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
    let signer = verify(app)?;
    let target = dir.join(APP_NAME);
    swap_in(app, &target, rename)?;
    Ok((target, signer))
}

/// Move `new` to `target` with renames only. An app already at `target`
/// moves aside first (beside it, so it is never in the staging folder),
/// and is deleted once the new one is in place. When the new one can't
/// move in, the old one moves back.
pub fn swap_in(
    new: &Path,
    target: &Path,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<()> {
    if std::fs::symlink_metadata(target).is_err() {
        return rename(new, target).map_err(|e| {
            install_failed(format!(
                "Can't move the app to {}: {e}. Nothing was changed.",
                target.display()
            ))
        });
    }
    let aside = target.with_file_name(format!(
        ".{APP_NAME}.old-{}",
        crate::private_file::random_hex(6)
    ));
    rename(target, &aside).map_err(|e| {
        install_failed(format!(
            "Can't move the old app aside ({e}). Nothing was changed. Quit nocal and try again."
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
    if std::fs::remove_dir_all(&aside).is_err() {
        let _ = std::fs::remove_file(&aside);
    }
    Ok(())
}

// ------------------------------------------------------------ Windows

fn powershell(script: &str, env: &[(&str, &std::ffi::OsStr)]) -> Option<(i32, String, String)> {
    run_capture_env(
        "powershell.exe",
        &[
            "-NoProfile".as_ref(),
            "-NonInteractive".as_ref(),
            "-Command".as_ref(),
            script.as_ref(),
        ],
        env,
    )
}

/// The installed app on Windows, from the uninstall entries the
/// installers write (Electron: "nocal <version>"; Tauri: "nocal").
pub fn windows_installed() -> Option<InstalledApp> {
    const SCRIPT: &str = "$k = Get-ItemProperty -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKLM:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*' -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -eq 'nocal' -or $_.DisplayName -like 'nocal [0-9]*' } | Select-Object -First 1; if ($k) { Write-Output ('v=' + $k.DisplayVersion); Write-Output ('l=' + $k.InstallLocation) }";
    let (code, stdout, _) = powershell(SCRIPT, &[])?;
    if code != 0 {
        return None;
    }
    let line = |key: &str| {
        stdout
            .lines()
            .find_map(|l| l.trim().strip_prefix(key))
            .map(|v| v.trim().trim_matches('"').to_string())
    };
    let version = line("v=")?;
    let exe = line("l=")
        .filter(|l| !l.is_empty())
        .map(|l| PathBuf::from(l).join("nocal.exe"))
        .filter(|p| p.is_file());
    Some(InstalledApp {
        path: exe,
        version: Some(version).filter(|v| plausible(v)),
    })
}

/// The installer's Authenticode signature must be valid. Returns its
/// signer's subject.
pub fn verify_windows_exe(exe: &Path) -> Result<String> {
    const SCRIPT: &str = "$s = Get-AuthenticodeSignature -LiteralPath $env:NOCAL_APP_FILE; Write-Output ('status=' + $s.Status); Write-Output ('subject=' + $s.SignerCertificate.Subject)";
    let (_, stdout, _) = powershell(SCRIPT, &[("NOCAL_APP_FILE", exe.as_os_str())]).ok_or_else(
        || install_failed("PowerShell did not run, so the installer's signature can't be checked. Nothing was changed."),
    )?;
    let line = |key: &str| {
        stdout
            .lines()
            .find_map(|l| l.trim().strip_prefix(key))
            .map(|v| v.trim().to_string())
    };
    if line("status=").as_deref() != Some("Valid") {
        return Err(install_failed(
            "The downloaded installer has no valid signature. Nothing was changed.",
        ));
    }
    Ok(line("subject=").unwrap_or_default())
}

/// Run the NSIS installer silently and wait for it.
pub fn run_windows_installer(exe: &Path) -> Result<()> {
    let status = Command::new(exe)
        .arg("/S")
        .stdin(Stdio::null())
        .status()
        .map_err(|e| install_failed(format!("The installer did not start: {e}")))?;
    if !status.success() {
        return Err(install_failed(format!(
            "The installer stopped with exit {}.",
            status.code().unwrap_or(-1)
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
    pub os: AppOs,
    /// Who signed the build that was installed.
    pub signer: Option<String>,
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
    /// Asked once the version and the target are known, before the download.
    pub confirm: &'a mut dyn FnMut(&str, &str) -> Result<()>,
    /// Progress for people.
    pub say: &'a mut dyn FnMut(&str),
    pub verify_mac: Verify<'a>,
}

/// Install (or update) the desktop app from its feed. A same or newer
/// installed version does nothing and downloads nothing.
pub fn install_app(
    env: &Env,
    platform: &str,
    timeout_ms: u64,
    steps: &mut Steps,
) -> Result<AppResult> {
    let os = app_os(platform).ok_or_else(|| no_desktop_app(platform))?;
    let base = feed_base(env)?;
    let dirs = mac_app_dirs(env);
    let installed = match os {
        AppOs::Mac => mac_installed(&dirs),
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
            os,
            signer: None,
        });
    }
    let (folder, _) = feed_location(&base, os);
    let file = match os {
        AppOs::Mac => pick_mac_zip(&feed.files, apple_silicon()).cloned(),
        AppOs::Windows => pick_windows_exe(&feed),
    }
    .ok_or_else(|| {
        install_failed(format!(
            "The nocal app feed has no build for this computer. See {DOWNLOADS_PAGE}"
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
    let long = timeout_ms.max(DOWNLOAD_TIMEOUT_MS);
    match os {
        AppOs::Mac => {
            let (dir, staging) = mac_target(&dirs, installed.as_ref())?;
            (steps.confirm)(&feed.version, &dir.join(APP_NAME).display().to_string())?;
            let zip = staging.0.join(&name);
            (steps.say)(&format!("Downloading nocal {}{size}...", feed.version));
            download(&url, &zip, &file, long, &mut |_| {})?;
            (steps.say)("Checking its signature and moving it into place...");
            let (path, signer) =
                install_mac_zip(&zip, &staging.0, &dir, steps.verify_mac, &|a, b| {
                    std::fs::rename(a, b)
                })?;
            Ok(AppResult {
                version: feed.version,
                was,
                installed: true,
                path: Some(path),
                os,
                signer: Some(signer),
            })
        }
        AppOs::Windows => {
            (steps.confirm)(&feed.version, "this Windows account")?;
            let temp = std::env::temp_dir();
            let staging = Staging::new_in(&temp).ok_or_else(|| {
                install_failed(format!("Can't write the temp folder {}.", temp.display()))
            })?;
            let exe = staging.0.join(&name);
            (steps.say)(&format!("Downloading nocal {}{size}...", feed.version));
            download(&url, &exe, &file, long, &mut |_| {})?;
            (steps.say)("Checking its signature...");
            let signer = verify_windows_exe(&exe)?;
            (steps.say)("Running the installer...");
            run_windows_installer(&exe)?;
            let path = windows_installed().and_then(|i| i.path);
            Ok(AppResult {
                version: feed.version,
                was,
                installed: true,
                path,
                os,
                signer: Some(signer),
            })
        }
    }
}

/// Start the installed app. macOS: `open -a <app>`. Windows: its program,
/// when the uninstall entry says where it is.
pub fn open_app(result: &AppResult) -> Result<()> {
    let Some(path) = &result.path else {
        return Err(install_failed(
            "Installed, but can't find the app to open it. Open nocal from the Start menu.",
        ));
    };
    let started = match result.os {
        AppOs::Mac => Command::new("/usr/bin/open")
            .arg("-a")
            .arg(path)
            .stdin(Stdio::null())
            .status()
            .is_ok_and(|s| s.success()),
        AppOs::Windows => Command::new(path).stdin(Stdio::null()).spawn().is_ok(),
    };
    if !started {
        return Err(install_failed(format!(
            "Installed, but can't open {}.",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
