use super::*;
use crate::update::tests::TempDir;
use std::cell::Cell;

/// The live macOS feed's shape (4.6.1), with short hashes.
const MAC_FEED: &str = "version: 4.6.1
files:
  - url: nocal-4.6.1-mac-x64.zip
    sha512: aaa=
    size: 146466164
  - url: nocal-4.6.1-mac-arm64.zip
    sha512: bbb=
    size: 141461479
  - url: nocal-4.6.1-mac-universal.zip
    sha512: ccc=
    size: 251797819
  - url: nocal-4.6.1-mac-x64.dmg
    sha512: ddd=
    size: 136185257
  - url: nocal-4.6.1-mac-arm64.dmg
    sha512: eee=
    size: 131802956
path: nocal-4.6.1-mac-x64.zip
sha512: aaa=
releaseDate: '2026-09-07T01:18:56.320Z'
";

const WIN_FEED: &str = "version: 4.6.1
path: nocal-4.6.1-win-x64.exe
sha512: d65d2644a93e8ecc33a37f46b42a90957b41314f347a19d8128097a283f97c1a16b2c1b3d1b9e30046492cd7eaeff1197d2b5e1379c3e0253c852fe8bb4b09ad
releaseDate: '2026-09-07T12:00:04.3NZ'
";

fn file(url: &str) -> FeedFile {
    FeedFile {
        url: url.into(),
        sha512: "x".into(),
        size: None,
    }
}

#[test]
fn reads_the_mac_feed() {
    let feed = parse_feed(MAC_FEED).unwrap();
    assert_eq!(feed.version, "4.6.1");
    assert_eq!(feed.files.len(), 5);
    assert_eq!(
        feed.files[1],
        FeedFile {
            url: "nocal-4.6.1-mac-arm64.zip".into(),
            sha512: "bbb=".into(),
            size: Some(141461479),
        }
    );
    assert_eq!(feed.path.as_deref(), Some("nocal-4.6.1-mac-x64.zip"));
    assert!(parse_feed("files:\n  - url: a.zip\n").is_none());
    assert!(parse_feed("version: <html>\n").is_none());
}

#[test]
fn reads_the_windows_feed() {
    let feed = parse_feed(WIN_FEED).unwrap();
    assert_eq!(feed.version, "4.6.1");
    assert!(feed.files.is_empty());
    let exe = pick_windows_exe(&feed).unwrap();
    assert_eq!(exe.url, "nocal-4.6.1-win-x64.exe");
    assert_eq!(decode_sha512(&exe.sha512).unwrap().len(), 64);
    // A feed with a files list: its exe wins.
    let listed = parse_feed(
        "version: '5.0.0'\nfiles:\n  - url: nocal_5.0.0_x64-setup.exe\n    sha512: s\n    size: 9\npath: old.exe\nsha512: t\n",
    )
    .unwrap();
    assert_eq!(listed.version, "5.0.0");
    assert_eq!(
        pick_windows_exe(&listed).unwrap().url,
        "nocal_5.0.0_x64-setup.exe"
    );
}

#[test]
fn picks_the_zip_like_electron_updater() {
    let feed = parse_feed(MAC_FEED).unwrap();
    assert_eq!(
        pick_mac_zip(&feed.files, true).unwrap().url,
        "nocal-4.6.1-mac-arm64.zip"
    );
    assert_eq!(
        pick_mac_zip(&feed.files, false).unwrap().url,
        "nocal-4.6.1-mac-x64.zip"
    );
    // x64 before universal, whatever the order.
    let universal_first = [
        file("nocal-1.0.0-mac-universal.zip"),
        file("nocal-1.0.0-mac-arm64.zip"),
        file("nocal-1.0.0-mac-x64.zip"),
    ];
    assert_eq!(
        pick_mac_zip(&universal_first, false).unwrap().url,
        "nocal-1.0.0-mac-x64.zip"
    );
    // Only universal and arm64: Intel gets universal.
    let no_x64 = [
        file("nocal-1.0.0-mac-arm64.zip"),
        file("nocal-1.0.0-mac-universal.zip"),
    ];
    assert_eq!(
        pick_mac_zip(&no_x64, false).unwrap().url,
        "nocal-1.0.0-mac-universal.zip"
    );
    // A DMG is never picked, and Apple Silicon gets no Intel zip.
    let dmg_only = [
        file("nocal-1.0.0-mac-arm64.dmg"),
        file("nocal-1.0.0-mac-x64.zip"),
    ];
    assert!(pick_mac_zip(&dmg_only, true).is_none());
}

#[test]
fn file_urls_stay_in_the_feed_folder() {
    let folder = "https://storage.googleapis.com/nocal-downloads/mac/";
    assert_eq!(
        file_url(folder, "nocal-4.6.1-mac-arm64.zip").unwrap(),
        "https://storage.googleapis.com/nocal-downloads/mac/nocal-4.6.1-mac-arm64.zip"
    );
    for bad in [
        "https://evil.example/nocal.zip",
        "//evil.example/nocal.zip",
        "/nocal-downloads/mac/nocal.zip",
        "../win/nocal.exe",
        "a/../../x.zip",
        "./x.zip",
        "%2e%2e/x.zip",
        "x.zip?y=1",
        "..\\x.zip",
        "file:x.zip",
        "",
    ] {
        let err = file_url(folder, bad).unwrap_err();
        assert_eq!(err.code, "app_install_failed", "{bad}");
    }
}

#[test]
fn sha512_in_base64_or_hex() {
    let digest = ring::digest::digest(&ring::digest::SHA512, b"nocal");
    let bytes = digest.as_ref().to_vec();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(decode_sha512(&hex).unwrap(), bytes);
    assert_eq!(decode_sha512(&hex.to_uppercase()).unwrap(), bytes);
    // The base64 of the live 4.6.1 x64 zip decodes to 64 bytes.
    let b64 =
        "znccUhjSEZTzjCf13pWhCcheCEh76ntRAx7LCF3ouBaEAJez3iJ3pZrgxwqSjidoLSOqlsNuwIPlB6ezYfgFBw==";
    assert_eq!(decode_sha512(b64).unwrap().len(), 64);
    assert_eq!(base64("bm9jYWw=").unwrap(), b"nocal");
    assert_eq!(base64("bm9jYWw").unwrap(), b"nocal");
    assert!(
        decode_sha512("bm9jYWw=").is_none(),
        "5 bytes is not a SHA-512"
    );
    assert!(decode_sha512("not base64!").is_none());
}

#[test]
fn linux_has_no_desktop_app() {
    assert_eq!(app_os("darwin"), Some(AppOs::Mac));
    assert_eq!(app_os("win32"), Some(AppOs::Windows));
    assert_eq!(app_os("linux"), None);
    let err = no_desktop_app("linux");
    assert_eq!(err.code, "no_desktop_app");
    assert_eq!(err.exit_code, EXIT_USAGE);
    assert!(err.message.contains("Linux"));
    assert!(err.message.contains(DOWNLOADS_PAGE));
    // install_app refuses before it reads anything.
    let mut confirm = |_: &str, _: &str| -> Result<()> { panic!("asked") };
    let mut say = |_: &str| panic!("said");
    let err = install_app(
        &Env::new(),
        "linux",
        1000,
        &mut Steps {
            confirm: &mut confirm,
            say: &mut say,
            verify_mac: &|_| panic!("verified"),
        },
    )
    .unwrap_err();
    assert_eq!(err.code, "no_desktop_app");
}

fn make_app(dir: &Path, marker: &str) -> PathBuf {
    let app = dir.join(APP_NAME);
    std::fs::create_dir_all(app.join("Contents")).unwrap();
    std::fs::write(app.join("Contents").join("marker"), marker).unwrap();
    app
}

fn marker(app: &Path) -> String {
    std::fs::read_to_string(app.join("Contents").join("marker")).unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn swap_replaces_the_old_app() {
    let tmp = TempDir::new("app-swap");
    let apps = tmp.0.join("apps");
    let staging = tmp.0.join("staging");
    let target = make_app(&apps, "old");
    let new = make_app(&staging, "new");
    swap_in(&new, &target, &|a, b| std::fs::rename(a, b)).unwrap();
    assert_eq!(marker(&target), "new");
    assert_eq!(names(&apps), vec![APP_NAME], "the old app is deleted");
}

#[test]
fn swap_restores_the_old_app_when_the_final_move_fails() {
    let tmp = TempDir::new("app-restore");
    let apps = tmp.0.join("apps");
    let staging = tmp.0.join("staging");
    let target = make_app(&apps, "old");
    let new = make_app(&staging, "new");
    let calls = Cell::new(0);
    // The second rename (new app in) fails; the others work.
    let rename = |a: &Path, b: &Path| {
        calls.set(calls.get() + 1);
        if calls.get() == 2 {
            return Err(std::io::Error::other("disk full"));
        }
        std::fs::rename(a, b)
    };
    let err = swap_in(&new, &target, &rename).unwrap_err();
    assert_eq!(err.code, "app_install_failed");
    assert!(
        err.message.contains("The old app is back"),
        "{}",
        err.message
    );
    assert_eq!(calls.get(), 3, "moved aside, failed, moved back");
    assert_eq!(marker(&target), "old");
    assert_eq!(names(&apps), vec![APP_NAME], "nothing left beside it");
}

#[test]
fn swap_says_where_the_old_app_is_when_it_cannot_move_back() {
    let tmp = TempDir::new("app-stuck");
    let apps = tmp.0.join("apps");
    let target = make_app(&apps, "old");
    let new = make_app(&tmp.0.join("staging"), "new");
    let calls = Cell::new(0);
    let rename = |a: &Path, b: &Path| {
        calls.set(calls.get() + 1);
        if calls.get() >= 2 {
            return Err(std::io::Error::other("no"));
        }
        std::fs::rename(a, b)
    };
    let err = swap_in(&new, &target, &rename).unwrap_err();
    assert!(
        err.message.contains("can't put the old one back"),
        "{}",
        err.message
    );
    let left = names(&apps);
    assert_eq!(left.len(), 1);
    assert!(left[0].starts_with(".nocal.app.old-"), "{left:?}");
}

#[test]
fn staging_is_removed_when_dropped() {
    let tmp = TempDir::new("app-staging");
    let path = {
        let staging = Staging::new_in(&tmp.0).unwrap();
        std::fs::write(staging.0.join("x.zip"), "x").unwrap();
        staging.0.clone()
    };
    assert!(!path.exists());
    assert!(Staging::new_in(&tmp.0.join("missing")).is_none());
}

#[test]
fn target_is_the_installed_folder_else_the_first_writable() {
    let tmp = TempDir::new("app-target");
    let a = tmp.0.join("a");
    let b = tmp.0.join("b");
    std::fs::create_dir_all(&b).unwrap();
    // `a` is missing and not last, so it is skipped; `b` is used.
    let (dir, _staging) = mac_target(&[a.clone(), b.clone()], None).unwrap();
    assert_eq!(dir, b);
    // The last folder is made when missing (~/Applications).
    let c = tmp.0.join("c");
    let (dir, _staging) = mac_target(&[a.clone(), c.clone()], None).unwrap();
    assert_eq!(dir, c);
    // An installed app keeps its folder.
    let installed = InstalledApp {
        path: Some(c.join(APP_NAME)),
        version: Some("1.0.0".into()),
    };
    let (dir, _staging) = mac_target(std::slice::from_ref(&b), Some(&installed)).unwrap();
    assert_eq!(dir, c);
}

/// A zip with an app that fails the check: the installed app stays.
#[cfg(target_os = "macos")]
#[test]
fn a_zip_that_fails_the_check_leaves_the_install_alone() {
    let tmp = TempDir::new("app-verify");
    let apps = tmp.0.join("apps");
    let target = make_app(&apps, "old");
    let src = tmp.0.join("src");
    make_app(&src, "new");
    let zip = tmp.0.join("x.zip");
    let (code, _, _) = run_capture(
        "/usr/bin/ditto",
        &[
            "-c".as_ref(),
            "-k".as_ref(),
            "--keepParent".as_ref(),
            src.join(APP_NAME).as_os_str(),
            zip.as_os_str(),
        ],
    )
    .unwrap();
    assert_eq!(code, 0);
    let staging = Staging::new_in(&apps).unwrap();
    let refuse = |_: &Path| -> Result<String> { Err(install_failed("not signed")) };
    let err = install_mac_zip(&zip, &staging.0, &apps, &refuse, &|a, b| {
        std::fs::rename(a, b)
    })
    .unwrap_err();
    assert_eq!(err.message, "not signed");
    drop(staging);
    assert_eq!(marker(&target), "old");
    assert_eq!(names(&apps), vec![APP_NAME]);
    // The real check refuses this unsigned app too.
    let unsigned = src.join(APP_NAME);
    let err = verify_mac_app(&unsigned).unwrap_err();
    assert_eq!(err.code, "app_install_failed");
    // And with the check passing, it is installed.
    let staging = Staging::new_in(&apps).unwrap();
    let pass = |_: &Path| -> Result<String> { Ok("ok".into()) };
    let (path, signer) = install_mac_zip(&zip, &staging.0, &apps, &pass, &|a, b| {
        std::fs::rename(a, b)
    })
    .unwrap();
    assert_eq!(path, target);
    assert_eq!(signer, "ok");
    assert_eq!(marker(&target), "new");
}
