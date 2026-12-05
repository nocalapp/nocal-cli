//! `nocal app install` end to end, against a fake feed on 127.0.0.1.
//!
//! The app goes to a temp folder (`NOCAL_APP_DIR`), never /Applications.
//! The test app is not signed, so the tests that install it set
//! `NOCAL_TEST_SKIP_APP_SIGNATURE=1`, which only a debug build reads; the
//! signature test leaves it out, so the real `codesign` check runs.
//! The install tests need macOS (`ditto`, `plutil`, `codesign`).
#![cfg_attr(not(target_os = "macos"), allow(dead_code, unused_imports))]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

type Answer = Arc<dyn Fn(&str) -> (u16, Vec<u8>) + Send + Sync>;

/// A fake feed server. Returns its URL and the paths it was asked for.
fn fake_feed(answer: Answer) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if stream.read(&mut byte).unwrap_or(0) == 0 {
                    break;
                }
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).into_owned();
            let path = head.split(' ').nth(1).unwrap_or("").to_string();
            seen.lock().unwrap().push(path.clone());
            let (status, body) = answer(&path);
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                )
                .as_bytes(),
            );
            let _ = stream.write_all(&body);
        }
    });
    (format!("http://127.0.0.1:{port}"), log)
}

struct World {
    dir: PathBuf,
}

impl World {
    fn new(name: &str) -> World {
        let dir = std::env::temp_dir().join(format!("nocal-app-it-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["apps", "home", "config", "src"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        World { dir }
    }

    fn apps(&self) -> PathBuf {
        self.dir.join("apps")
    }

    fn run(&self, feed: &str, args: &[&str], env: &[(&str, &str)]) -> (i32, String, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nocal"));
        command
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.dir.join("home"))
            .env("NOCAL_CONFIG_DIR", self.dir.join("config"))
            .env("NOCAL_NO_UPDATE_CHECK", "1")
            .env("NOCAL_APP_FEED", feed)
            .env("NOCAL_APP_DIR", self.apps());
        for (k, v) in env {
            command.env(k, v);
        }
        let out = command.output().unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// The names in the apps folder.
    fn apps_list(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.apps())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The JSON on the last line (stderr has progress notes before an error).
fn json(text: &str) -> serde_json::Value {
    let last = text.trim().lines().last().unwrap_or("");
    serde_json::from_str(last).unwrap_or_else(|_| panic!("not JSON: {text}"))
}

/// A bare nocal.app with an Info.plist, and a marker file.
fn make_app(parent: &Path, version: &str, id: &str, marker: &str) -> PathBuf {
    let app = parent.join("nocal.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(
        app.join("Contents/Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
</dict></plist>
"#
        ),
    )
    .unwrap();
    std::fs::write(app.join("Contents/MacOS/marker"), marker).unwrap();
    app
}

fn marker(app: &Path) -> String {
    std::fs::read_to_string(app.join("Contents/MacOS/marker")).unwrap()
}

/// The app zipped the way the release does it (`ditto -c -k --keepParent`).
fn zip_app(world: &World, version: &str, id: &str) -> Vec<u8> {
    let src = world.dir.join("src").join(version);
    let app = make_app(&src, version, id, "new");
    let zip = world.dir.join("src").join(format!("{version}.zip"));
    let ok = Command::new("/usr/bin/ditto")
        .args(["-c", "-k", "--keepParent"])
        .arg(&app)
        .arg(&zip)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    std::fs::read(zip).unwrap()
}

fn sha512_b64(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA512, bytes);
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in digest.as_ref().chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A feed that lists the zip for both arches (so any Mac picks it), with
/// the given hash and size.
fn mac_feed(version: &str, name: &str, sha: &str, size: usize) -> String {
    format!(
        "version: {version}\nfiles:\n  - url: {name}\n    sha512: {sha}\n    size: {size}\n  - url: {}\n    sha512: {sha}\n    size: {size}\npath: {name}\nsha512: {sha}\n",
        name.replace("x64", "arm64")
    )
}

/// A fake feed that serves `zip` for both arches.
fn serve(feed: String, zip: Vec<u8>) -> (String, Arc<Mutex<Vec<String>>>) {
    fake_feed(Arc::new(move |path| match path {
        "/mac/latest-mac.yml" => (200, feed.clone().into_bytes()),
        p if p.starts_with("/mac/nocal-") && p.ends_with(".zip") => (200, zip.clone()),
        _ => (404, vec![]),
    }))
}

fn zip_requests(log: &Arc<Mutex<Vec<String>>>) -> usize {
    log.lock()
        .unwrap()
        .iter()
        .filter(|p| p.ends_with(".zip"))
        .count()
}

const SKIP: (&str, &str) = ("NOCAL_TEST_SKIP_APP_SIGNATURE", "1");

#[cfg(target_os = "macos")]
#[test]
fn installs_the_app() {
    let world = World::new("install");
    let zip = zip_app(&world, "4.6.1", "app.nocal");
    let feed = mac_feed(
        "4.6.1",
        "nocal-4.6.1-mac-x64.zip",
        &sha512_b64(&zip),
        zip.len(),
    );
    let (site, log) = serve(feed, zip);
    let (code, stdout, stderr) = world.run(&site, &["app", "install", "--yes", "--json"], &[SKIP]);
    assert_eq!(code, 0, "{stderr}");
    let app = world.apps().join("nocal.app");
    assert_eq!(
        json(&stdout),
        serde_json::json!({
            "version": "4.6.1",
            "was": null,
            "installed": true,
            "path": app.display().to_string(),
        })
    );
    assert!(
        stderr.contains("Downloading the nocal desktop app 4.6.1 ("),
        "{stderr}"
    );
    assert!(
        !stderr.contains("Downloaded "),
        "no progress without a terminal: {stderr}"
    );
    assert_eq!(marker(&app), "new");
    assert_eq!(world.apps_list(), vec!["nocal.app"], "no staging left");
    assert_eq!(zip_requests(&log), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn updates_an_older_app_with_text_output() {
    let world = World::new("update");
    let old = make_app(&world.apps(), "4.5.0", "app.nocal", "old");
    let zip = zip_app(&world, "4.6.1", "app.nocal");
    let feed = mac_feed(
        "4.6.1",
        "nocal-4.6.1-mac-x64.zip",
        &sha512_b64(&zip),
        zip.len(),
    );
    let (site, _) = serve(feed, zip);
    std::fs::write(
        world.dir.join("config/config.json"),
        r#"{"profiles":{"default":{"output":"text"}}}"#,
    )
    .unwrap();
    let (code, stdout, stderr) = world.run(&site, &["app", "install", "--yes"], &[SKIP]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        format!(
            "Updated the nocal desktop app from 4.5.0 to 4.6.1 ({}).\n",
            old.display()
        )
    );
    assert_eq!(marker(&old), "new");
    assert_eq!(world.apps_list(), vec!["nocal.app"]);
}

#[cfg(target_os = "macos")]
#[test]
fn refuses_a_download_that_does_not_match() {
    let world = World::new("mismatch");
    let zip = zip_app(&world, "4.6.1", "app.nocal");
    let other = sha512_b64(b"something else");
    for (name, feed) in [
        (
            "sha512",
            mac_feed("4.6.1", "nocal-4.6.1-mac-x64.zip", &other, zip.len()),
        ),
        (
            "size",
            mac_feed(
                "4.6.1",
                "nocal-4.6.1-mac-x64.zip",
                &sha512_b64(&zip),
                zip.len() + 1,
            ),
        ),
    ] {
        let (site, log) = serve(feed, zip.clone());
        let (code, _, stderr) = world.run(&site, &["app", "install", "--yes", "--json"], &[SKIP]);
        assert_eq!(code, 1, "{name}: {stderr}");
        let err = json(&stderr);
        assert_eq!(err["error"]["code"], "app_install_failed", "{name}");
        assert!(
            err["error"]["message"]
                .as_str()
                .unwrap()
                .contains(if name == "size" { "size" } else { "SHA-512" }),
            "{stderr}"
        );
        assert_eq!(zip_requests(&log), 1, "{name}");
        assert!(world.apps_list().is_empty(), "{name}: nothing installed");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn refuses_an_unsigned_app_and_keeps_the_installed_one() {
    let world = World::new("unsigned");
    let old = make_app(&world.apps(), "4.5.0", "app.nocal", "old");
    let zip = zip_app(&world, "4.6.1", "app.nocal");
    let feed = mac_feed(
        "4.6.1",
        "nocal-4.6.1-mac-x64.zip",
        &sha512_b64(&zip),
        zip.len(),
    );
    let (site, _) = serve(feed, zip);
    // No SKIP: the real codesign check runs.
    let (code, _, stderr) = world.run(&site, &["app", "install", "--yes", "--json"], &[]);
    assert_eq!(code, 1, "{stderr}");
    let err = json(&stderr);
    assert_eq!(err["error"]["code"], "app_install_failed");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not a signed nocal build"),
        "{stderr}"
    );
    assert_eq!(marker(&old), "old");
    assert_eq!(world.apps_list(), vec!["nocal.app"]);
}

#[cfg(target_os = "macos")]
#[test]
fn refuses_an_app_that_is_not_nocal() {
    let world = World::new("not-nocal");
    let zip = zip_app(&world, "4.6.1", "com.example.other");
    let feed = mac_feed(
        "4.6.1",
        "nocal-4.6.1-mac-x64.zip",
        &sha512_b64(&zip),
        zip.len(),
    );
    let (site, _) = serve(feed, zip);
    let (code, _, stderr) = world.run(&site, &["app", "install", "--yes", "--json"], &[SKIP]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("bundle id"), "{stderr}");
    assert!(world.apps_list().is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn refuses_an_app_that_is_not_the_feed_version() {
    let world = World::new("version");
    let zip = zip_app(&world, "4.6.0", "app.nocal");
    let feed = mac_feed(
        "4.6.1",
        "nocal-4.6.1-mac-x64.zip",
        &sha512_b64(&zip),
        zip.len(),
    );
    let (site, _) = serve(feed, zip);
    let (code, _, stderr) = world.run(&site, &["app", "install", "--yes", "--json"], &[SKIP]);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        json(&stderr)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("version 4.6.0, not 4.6.1"),
        "{stderr}"
    );
    assert!(world.apps_list().is_empty());
}

/// A zip whose nocal.app is a link to another app: refused, even though
/// the app it points to would pass the (skipped) check.
#[cfg(target_os = "macos")]
#[test]
fn refuses_an_app_that_is_a_link() {
    let world = World::new("link");
    let elsewhere = make_app(
        &world.dir.join("src/elsewhere"),
        "4.6.1",
        "app.nocal",
        "elsewhere",
    );
    let pkg = world.dir.join("src/pkg");
    std::fs::create_dir_all(&pkg).unwrap();
    std::os::unix::fs::symlink(&elsewhere, pkg.join("nocal.app")).unwrap();
    let zip_path = world.dir.join("src/link.zip");
    let ok = Command::new("/usr/bin/ditto")
        .args(["-c", "-k"])
        .arg(&pkg)
        .arg(&zip_path)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let zip = std::fs::read(&zip_path).unwrap();
    let feed = mac_feed(
        "4.6.1",
        "nocal-4.6.1-mac-x64.zip",
        &sha512_b64(&zip),
        zip.len(),
    );
    let (site, _) = serve(feed, zip);
    let (code, _, stderr) = world.run(&site, &["app", "install", "--yes", "--json"], &[SKIP]);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        json(&stderr)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("is a link"),
        "{stderr}"
    );
    assert!(world.apps_list().is_empty());
    assert_eq!(marker(&elsewhere), "elsewhere");
}

#[cfg(target_os = "macos")]
#[test]
fn same_or_newer_version_downloads_nothing() {
    for (installed, text) in [
        ("4.6.1", "The nocal desktop app 4.6.1 is installed"),
        ("5.0.0", "The nocal desktop app 5.0.0 is installed"),
    ] {
        let world = World::new(&format!("same-{installed}"));
        make_app(&world.apps(), installed, "app.nocal", "old");
        let (site, log) = serve(
            mac_feed("4.6.1", "nocal-4.6.1-mac-x64.zip", &sha512_b64(b"x"), 1),
            b"x".to_vec(),
        );
        // No --yes: nothing to install, so nothing to confirm.
        let (code, stdout, stderr) = world.run(&site, &["app", "install", "--json"], &[]);
        assert_eq!(code, 0, "{stderr}");
        let out = json(&stdout);
        assert_eq!(out["installed"], false);
        assert_eq!(out["was"], installed);
        assert_eq!(out["version"], "4.6.1");
        assert_eq!(out.as_object().unwrap().len(), 4);
        assert_eq!(zip_requests(&log), 0, "no download");
        assert_eq!(*log.lock().unwrap(), vec!["/mac/latest-mac.yml"]);
        std::fs::write(
            world.dir.join("config/config.json"),
            r#"{"profiles":{"default":{"output":"text"}}}"#,
        )
        .unwrap();
        let (_, stdout, _) = world.run(&site, &["app", "install"], &[]);
        assert!(stdout.starts_with(text), "{stdout}");
        assert!(stdout.ends_with("It updates itself.\n"), "{stdout}");
        assert_eq!(marker(&world.apps().join("nocal.app")), "old");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn needs_yes_without_a_terminal() {
    let world = World::new("yes");
    let zip = zip_app(&world, "4.6.1", "app.nocal");
    let feed = mac_feed(
        "4.6.1",
        "nocal-4.6.1-mac-x64.zip",
        &sha512_b64(&zip),
        zip.len(),
    );
    let (site, log) = serve(feed, zip);
    let (code, stdout, stderr) = world.run(&site, &["app", "install", "--json"], &[SKIP]);
    assert_eq!(code, 2, "{stderr}");
    assert_eq!(stdout, "");
    let err = json(&stderr);
    assert_eq!(err["error"]["code"], "confirmation_required");
    let message = err["error"]["message"].as_str().unwrap();
    assert!(
        message.starts_with(&format!(
            "Install the nocal desktop app 4.6.1 (0 MB) in {}?",
            world.apps().display()
        )),
        "{message}"
    );
    assert!(
        message.ends_with("Pass --yes to confirm: nocal app install --yes"),
        "{message}"
    );
    assert_eq!(zip_requests(&log), 0);
    assert!(world.apps_list().is_empty(), "no staging left");
}

#[cfg(target_os = "macos")]
#[test]
fn refuses_a_feed_file_outside_its_folder() {
    for name in [
        "https://evil.example/nocal-1-mac-x64.zip",
        "../nocal-1-mac-x64.zip",
    ] {
        let world = World::new("outside");
        let (site, log) = serve(mac_feed("4.6.1", name, &sha512_b64(b"x"), 1), b"x".to_vec());
        let (code, _, stderr) = world.run(&site, &["app", "install", "--yes", "--json"], &[SKIP]);
        assert_eq!(code, 1, "{stderr}");
        let err = json(&stderr);
        assert_eq!(err["error"]["code"], "app_install_failed");
        assert!(
            err["error"]["message"]
                .as_str()
                .unwrap()
                .contains("outside its folder"),
            "{stderr}"
        );
        assert_eq!(*log.lock().unwrap(), vec!["/mac/latest-mac.yml"], "{name}");
        assert!(world.apps_list().is_empty());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_has_no_desktop_app() {
    let world = World::new("linux");
    let (site, log) = fake_feed(Arc::new(|_| (404, vec![])));
    let (code, stdout, stderr) = world.run(&site, &["app", "install", "--yes", "--json"], &[]);
    assert_eq!(code, 2);
    assert_eq!(stdout, "");
    let err = json(&stderr);
    assert_eq!(err["error"]["code"], "no_desktop_app");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("https://nocal.app/downloads")
    );
    assert!(log.lock().unwrap().is_empty(), "no request");
}
