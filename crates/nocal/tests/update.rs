//! `nocal update` end to end, against a fake release site on 127.0.0.1.
//!
//! Each test copies the built `nocal` into a temp folder and updates that
//! copy, so the real binary, home and config are never touched. The
//! contract suite can't run these: its binary runs from cargo's target
//! folder, a source checkout, so it never reaches the site.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

type Answer = Arc<dyn Fn(&str) -> (u16, Vec<u8>) + Send + Sync>;

fn fake_site(answer: Answer) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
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
    format!("http://127.0.0.1:{port}")
}

struct World {
    dir: PathBuf,
    bin: PathBuf,
}

impl World {
    fn new(name: &str) -> World {
        let dir =
            std::env::temp_dir().join(format!("nocal-update-it-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("home")).unwrap();
        let file = if cfg!(windows) { "nocal.exe" } else { "nocal" };
        let bin = dir.join("bin").join(file);
        std::fs::copy(env!("CARGO_BIN_EXE_nocal"), &bin).unwrap();
        World { dir, bin }
    }

    fn run(&self, site: &str, args: &[&str]) -> (i32, String, String) {
        let out = Command::new(&self.bin)
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.dir.join("home"))
            .env("NOCAL_CONFIG_DIR", self.dir.join("config"))
            .env("NOCAL_NO_UPDATE_CHECK", "1")
            .env("NOCAL_UPDATE_SITE", site)
            .output()
            .unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn untouched(&self) {
        let original = std::fs::read(env!("CARGO_BIN_EXE_nocal")).unwrap();
        assert!(
            std::fs::read(&self.bin).unwrap() == original,
            "the binary changed"
        );
        let leftovers: Vec<_> = std::fs::read_dir(self.bin.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 1, "files left beside nocal: {leftovers:?}");
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn sha256(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn this_build() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "nocal-macos-arm64",
        ("macos", "x86_64") => "nocal-macos-x64",
        ("linux", "aarch64") => "nocal-linux-arm64",
        ("linux", "x86_64") => "nocal-linux-x64",
        ("windows", "x86_64") => "nocal-windows-x64.exe",
        _ => "none",
    }
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text.trim()).unwrap_or_else(|_| panic!("not JSON: {text}"))
}

#[test]
fn already_newest() {
    let world = World::new("newest");
    let site = fake_site(Arc::new(|path| match path {
        "/cli/version" => (200, format!("v{VERSION}\n").into_bytes()),
        _ => (404, vec![]),
    }));
    let (code, stdout, stderr) = world.run(&site, &["update", "--json"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        json(&stdout),
        serde_json::json!({"version": VERSION, "was": VERSION, "updated": false, "method": "binary"})
    );
    // The check is saved in update-check.json.
    let saved = json(&std::fs::read_to_string(world.dir.join("config/update-check.json")).unwrap());
    assert_eq!(saved["newest"], VERSION);
    assert!(saved["checked"].as_u64().unwrap() > 1_700_000_000);
    world.untouched();
}

#[test]
fn bad_checksum() {
    let world = World::new("badsum");
    let program = std::fs::read(&world.bin).unwrap();
    let name = this_build();
    let site = fake_site(Arc::new(move |path| {
        if path == "/cli/version" {
            (200, b"99.0.0".to_vec())
        } else if path == "/cli/SHA256SUMS?version=99.0.0" {
            let wrong = "0".repeat(64);
            (200, format!("{wrong}  {name}\n").into_bytes())
        } else if path == format!("/cli/{name}?version=99.0.0") {
            (200, program.clone())
        } else {
            (404, vec![])
        }
    }));
    let (code, stdout, stderr) = world.run(&site, &["update", "--json"]);
    assert_eq!(code, 1);
    assert_eq!(stdout, "");
    assert_eq!(
        json(&stderr),
        serde_json::json!({"error": {"code": "update_failed", "message": format!("The nocal build from {site} does not match its SHA256SUMS. Nothing was changed. Try again later.")}})
    );
    world.untouched();
}

#[test]
fn gzip_build_is_run_before_the_swap() {
    // The .gz matches SHA256SUMS and unpacks to a real program, but that
    // program says the old version: the update stops before the rename.
    let world = World::new("gzip");
    let packed = gzip(&std::fs::read(&world.bin).unwrap());
    let name = this_build();
    let sum = sha256(&packed);
    let site = fake_site(Arc::new(move |path| {
        if path == "/cli/version" {
            (200, b"99.0.0".to_vec())
        } else if path == "/cli/SHA256SUMS?version=99.0.0" {
            (200, format!("{sum}  {name}.gz\n").into_bytes())
        } else if path == format!("/cli/{name}.gz?version=99.0.0") {
            (200, packed.clone())
        } else {
            (404, vec![])
        }
    }));
    let (code, _, stderr) = world.run(&site, &["update", "--json"]);
    assert_eq!(code, 1);
    assert_eq!(
        json(&stderr)["error"]["message"],
        format!(
            "The new nocal did not run as it should (it said \"{VERSION}\"). Nothing was changed."
        )
    );
    world.untouched();
}

#[test]
fn raw_build_when_the_gz_is_missing() {
    let world = World::new("raw");
    let program = std::fs::read(&world.bin).unwrap();
    let name = this_build();
    let sums = format!(
        "{}  {name}.gz\n{}  {name}\n",
        "1".repeat(64),
        sha256(&program)
    );
    let site = fake_site(Arc::new(move |path| {
        if path == "/cli/version" {
            (200, b"99.0.0".to_vec())
        } else if path == "/cli/SHA256SUMS?version=99.0.0" {
            (200, sums.clone().into_bytes())
        } else if path == format!("/cli/{name}?version=99.0.0") {
            (200, program.clone())
        } else {
            (404, vec![])
        }
    }));
    let (code, _, stderr) = world.run(&site, &["update"]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("The new nocal did not run as it should"),
        "{stderr}"
    );
    world.untouched();
}

#[test]
fn no_version_from_the_site() {
    let world = World::new("noversion");
    let site = fake_site(Arc::new(|_| (200, b"<html>".to_vec())));
    let (code, _, stderr) = world.run(&site, &["update", "--json"]);
    assert_eq!(code, 1);
    assert_eq!(
        json(&stderr)["error"]["message"],
        format!("{site} did not send a nocal version. Try again later.")
    );
}

#[test]
fn source_build_is_not_replaced() {
    // The binary in cargo's target folder is a source build.
    let out = Command::new(env!("CARGO_BIN_EXE_nocal"))
        .args(["update", "--json"])
        .env_clear()
        .env("NOCAL_NO_UPDATE_CHECK", "1")
        .env("NOCAL_UPDATE_SITE", "http://127.0.0.1:1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = json(&String::from_utf8_lossy(&out.stderr));
    assert_eq!(err["error"]["code"], "update_failed");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("This nocal runs from a source checkout (")
    );
}

/// A site that offers 99.0.0, with the build (and no `.gz`) and the given
/// SHA256SUMS answer.
fn site_with(build: Vec<u8>, sums: (u16, String)) -> String {
    let name = this_build();
    fake_site(Arc::new(move |path| {
        if path == "/cli/version" {
            (200, b"99.0.0".to_vec())
        } else if path == "/cli/SHA256SUMS?version=99.0.0" {
            (sums.0, sums.1.clone().into_bytes())
        } else if path == format!("/cli/{name}?version=99.0.0") {
            (200, build.clone())
        } else {
            (404, vec![])
        }
    }))
}

#[test]
fn build_without_a_checksum_is_refused() {
    let name = this_build();
    let other = "nocal-other-os";
    for (label, sums) in [
        // SHA256SUMS lists other builds only.
        ("unlisted", (200, format!("{}  {other}\n", "2".repeat(64)))),
        // No SHA256SUMS at all.
        ("nosums", (404, String::new())),
    ] {
        let world = World::new(label);
        let program = std::fs::read(&world.bin).unwrap();
        let site = site_with(program, sums);
        let (code, stdout, stderr) = world.run(&site, &["update", "--json"]);
        assert_eq!(code, 1, "{label}: {stderr}");
        assert_eq!(stdout, "", "{label}");
        assert_eq!(
            json(&stderr),
            serde_json::json!({"error": {"code": "update_failed", "message": format!("{site} has no checksum for {name}. Nothing was changed. Try again later.")}}),
            "{label}"
        );
        world.untouched();
    }
}

#[test]
fn html_instead_of_a_build_is_refused() {
    // A login page or an error page, even one SHA256SUMS lists.
    let world = World::new("html");
    let name = this_build();
    let page = b"<!DOCTYPE html><html><body>Sign in</body></html>".to_vec();
    let sums = format!("{}  {name}\n", sha256(&page));
    let site = site_with(page, (200, sums));
    let (code, stdout, stderr) = world.run(&site, &["update", "--json"]);
    assert_eq!(code, 1, "{stderr}");
    assert_eq!(stdout, "");
    assert_eq!(
        json(&stderr),
        serde_json::json!({"error": {"code": "update_failed", "message": format!("{site} did not send a nocal program. Nothing was changed.")}})
    );
    world.untouched();
}
