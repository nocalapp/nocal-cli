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
    // The top-level path must be an .exe too.
    let zip_path = parse_feed("version: 5.0.0\npath: nocal.zip\nsha512: t\n").unwrap();
    assert_eq!(pick_windows_exe(&zip_path), None);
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
    // Apple Silicon with no arm64 zip falls back like Intel: x64, then
    // universal.
    let universal_only = [file("nocal-1.0.0-mac-universal.zip")];
    assert_eq!(
        pick_mac_zip(&universal_only, true).unwrap().url,
        "nocal-1.0.0-mac-universal.zip"
    );
    let arm_dmg = [
        file("nocal-1.0.0-mac-arm64.dmg"),
        file("nocal-1.0.0-mac-universal.zip"),
        file("nocal-1.0.0-mac-x64.zip"),
    ];
    assert_eq!(
        pick_mac_zip(&arm_dmg, true).unwrap().url,
        "nocal-1.0.0-mac-x64.zip"
    );
    // A DMG is never picked.
    assert!(pick_mac_zip(&[file("nocal-1.0.0-mac-arm64.dmg")], true).is_none());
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
    // Without its padding too.
    assert_eq!(decode_sha512(b64.trim_end_matches('=')).unwrap().len(), 64);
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
    let mut confirm = |_: &str| -> Result<()> { panic!("asked") };
    let mut say = |_: &str| panic!("said");
    let err = install_app(
        &Env::new(),
        "linux",
        1000,
        &mut Steps {
            confirm: &mut confirm,
            say: &mut say,
            progress: false,
            verify_mac: &|_| panic!("verified"),
            running: &|_| panic!("checked"),
        },
    )
    .unwrap_err();
    assert_eq!(err.code, "no_desktop_app");
}

fn make_app(dir: &Path, marker: &str) -> PathBuf {
    make_app_version(dir, marker, "4.6.1")
}

fn make_app_version(dir: &Path, marker: &str, version: &str) -> PathBuf {
    let app = dir.join(APP_NAME);
    std::fs::create_dir_all(app.join("Contents")).unwrap();
    std::fs::write(app.join("Contents").join("marker"), marker).unwrap();
    std::fs::write(
        app.join("Contents").join("Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>app.nocal</string><key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>\n"
        ),
    )
    .unwrap();
    app
}

fn quiet() -> impl FnMut(&str) {
    |_: &str| {}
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
    swap_in(&new, &target, &|a, b| std::fs::rename(a, b), &mut quiet()).unwrap();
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
    let err = swap_in(&new, &target, &rename, &mut quiet()).unwrap_err();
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
    let err = swap_in(&new, &target, &rename, &mut quiet()).unwrap_err();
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

#[cfg(target_os = "macos")]
fn zip_of(src_app: &Path, zip: &Path) {
    let r = tool(
        "/usr/bin/ditto",
        &[
            "-c".as_ref(),
            "-k".as_ref(),
            "--keepParent".as_ref(),
            src_app.as_os_str(),
            zip.as_os_str(),
        ],
        QUICK,
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
}

#[cfg(target_os = "macos")]
fn checks<'a>(verify: Verify<'a>, running: Running<'a>) -> MacChecks<'a> {
    MacChecks {
        verify,
        running,
        rename: &|a, b| std::fs::rename(a, b),
    }
}

/// A zip with an app that fails a check: the installed app stays.
#[cfg(target_os = "macos")]
#[test]
fn a_zip_that_fails_the_check_leaves_the_install_alone() {
    let tmp = TempDir::new("app-verify");
    let apps = tmp.0.join("apps");
    let target = make_app(&apps, "old");
    let src = tmp.0.join("src");
    make_app(&src, "new");
    let zip = tmp.0.join("x.zip");
    zip_of(&src.join(APP_NAME), &zip);
    let pass = |_: &Path| -> Result<()> { Ok(()) };
    let not_running = |_: &Path| false;
    let try_install = |verify: Verify, running: Running, version: &str| {
        let staging = Staging::new_in(&apps).unwrap();
        install_mac_zip(
            &zip,
            &staging.0,
            &apps,
            version,
            &checks(verify, running),
            &mut quiet(),
        )
    };
    // The signature check fails.
    let refuse = |_: &Path| -> Result<()> { Err(install_failed("not signed")) };
    let err = try_install(&refuse, &not_running, "4.6.1").unwrap_err();
    assert_eq!(err.message, "not signed");
    // The app is not the feed's version.
    let err = try_install(&pass, &not_running, "4.6.2").unwrap_err();
    assert!(
        err.message.contains("version 4.6.1, not 4.6.2"),
        "{}",
        err.message
    );
    // The installed app is open.
    let err = try_install(&pass, &|p: &Path| p == target, "4.6.1").unwrap_err();
    assert_eq!(err.message, QUIT_FIRST);
    assert_eq!(marker(&target), "old");
    assert_eq!(names(&apps), vec![APP_NAME]);
    // The real check refuses this unsigned app too.
    let err = verify_mac_app(&src.join(APP_NAME)).unwrap_err();
    assert_eq!(err.code, "app_install_failed");
    // With every check passing, it is installed.
    let path = try_install(&pass, &not_running, "4.6.1").unwrap();
    assert_eq!(path, target);
    assert_eq!(marker(&target), "new");
    assert_eq!(names(&apps), vec![APP_NAME]);
}

#[test]
fn an_app_that_is_a_link_is_refused() {
    let tmp = TempDir::new("app-link");
    #[cfg(unix)]
    let other = make_app(&tmp.0.join("other"), "other");
    let unpacked = tmp.0.join("unpacked");
    std::fs::create_dir_all(&unpacked).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&other, unpacked.join(APP_NAME)).unwrap();
    #[cfg(unix)]
    {
        let err = unpacked_app(&unpacked).unwrap_err();
        assert!(err.message.contains("is a link"), "{}", err.message);
    }
    let real = tmp.0.join("real");
    let app = make_app(&real, "real");
    assert_eq!(
        std::fs::canonicalize(unpacked_app(&real).unwrap()).unwrap(),
        std::fs::canonicalize(app).unwrap()
    );
}

#[test]
fn mac_checks_need_nocal_developer_id_and_notarization() {
    let [signature, gatekeeper] = mac_checks(Path::new("/x/nocal.app"));
    assert_eq!(signature.0, "/usr/bin/codesign");
    assert_eq!(
        signature.1,
        [
            "--verify",
            "--deep",
            "--strict",
            "-R=anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"2XLLK57AFU\" and identifier \"app.nocal\"",
            "/x/nocal.app",
        ]
    );
    assert_eq!(gatekeeper.0, "/usr/sbin/spctl");
    assert_eq!(
        gatekeeper.1,
        ["--assess", "--type", "execute", "/x/nocal.app"]
    );
}

#[test]
fn windows_signer_must_be_nocal_exactly() {
    assert!(windows_signer_ok(WINDOWS_SIGNER));
    // Another order of the same fields is the same name.
    assert!(windows_signer_ok(
        "C=US, S=Massachusetts, L=Belmont, O=Brian Muse, CN=Brian Muse"
    ));
    for other in [
        "CN=Brian Muse",
        "CN=Brian Muse Evil, O=Brian Muse, L=Belmont, S=Massachusetts, C=US",
        "CN=Evil Brian Muse, O=Brian Muse, L=Belmont, S=Massachusetts, C=US",
        "CN=Brian Muse, O=Brian Muse, L=Belmont, S=Massachusetts, C=US, OU=Evil",
        "CN=\"Brian Muse, O=Brian Muse\", L=Belmont, S=Massachusetts, C=US",
        "CN=brian muse, O=Brian Muse, L=Belmont, S=Massachusetts, C=US",
        "CN=Brian Muse, O=Brian Muse, L=Belmont, S=Massachusetts, C=\"US",
        "",
    ] {
        assert!(!windows_signer_ok(other), "{other}");
    }
    assert_eq!(
        parse_dn("CN=a, O=\"b, c\""),
        Some(vec![("CN".into(), "a".into()), ("O".into(), "b, c".into())])
    );
    // The check's output: Valid and nocal's signer, else the signer found.
    assert!(check_windows_signature(&format!("status=Valid\nsubject={WINDOWS_SIGNER}\n")).is_ok());
    let err = check_windows_signature("status=Valid\nsubject=CN=Evil Corp, C=US\n").unwrap_err();
    assert!(
        err.message.contains("signed by CN=Evil Corp, C=US"),
        "{}",
        err.message
    );
    let err = check_windows_signature(&format!("status=NotSigned\nsubject={WINDOWS_SIGNER}\n"))
        .unwrap_err();
    assert!(
        err.message.contains("no valid signature"),
        "{}",
        err.message
    );
}

#[test]
fn finds_a_running_program_by_its_path() {
    let list = "/System/Library/loginwindow\n/Applications/nocal.app/Contents/MacOS/nocal\n";
    assert!(lists_program_in(
        list,
        Path::new("/Applications/nocal.app/Contents")
    ));
    assert!(!lists_program_in(
        list,
        Path::new("/Users/me/Applications/nocal.app/Contents")
    ));
    assert!(!lists_program_in(
        "/Applications/nocal.app.old/x\n",
        Path::new("/Applications/nocal.app/Contents")
    ));
    let windows = "C:\\Windows\\explorer.exe\r\nC:\\Users\\me\\AppData\\Local\\Programs\\nocal\\nocal.exe\r\n";
    assert!(lists_program(
        windows,
        Path::new("c:\\users\\me\\appdata\\local\\programs\\nocal\\nocal.exe")
    ));
    assert!(!lists_program(
        windows,
        Path::new("C:\\Program Files\\nocal\\nocal.exe")
    ));
}

/// The real `ps` check sees this test program, and nothing in an empty
/// folder.
#[cfg(target_os = "macos")]
#[test]
fn sees_a_running_program() {
    let me = std::env::current_exe().unwrap();
    assert!(program_runs_in(me.parent().unwrap()));
    let tmp = TempDir::new("app-running");
    let app = make_app(&tmp.0, "x");
    assert!(!mac_running(&app));
}

#[test]
fn progress_says_each_quarter_once() {
    assert_eq!(passed_quarter(0, 10, 100), None);
    assert_eq!(passed_quarter(20, 25, 100), Some(25));
    assert_eq!(passed_quarter(25, 49, 100), None);
    assert_eq!(passed_quarter(49, 80, 100), Some(75));
    assert_eq!(passed_quarter(80, 100, 100), None, "100% is not said");
    assert_eq!(passed_quarter(0, 5, 0), None);
}

fn said() -> (
    std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    impl FnMut(&str),
) {
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let copy = log.clone();
    (log, move |t: &str| copy.borrow_mut().push(t.to_string()))
}

#[test]
fn leftovers_of_a_stopped_install_are_cleaned_up() {
    let tmp = TempDir::new("app-leftovers");
    let apps = tmp.0.join("apps");
    make_app(&apps, "current");
    std::fs::create_dir_all(apps.join(".nocal-app-install-aaaaaa").join("unpacked")).unwrap();
    make_app(&apps.join("x"), "old");
    std::fs::rename(
        apps.join("x").join(APP_NAME),
        apps.join(".nocal.app.old-bbbbbb"),
    )
    .unwrap();
    std::fs::remove_dir(apps.join("x")).unwrap();
    std::fs::create_dir_all(apps.join("Other.app")).unwrap();
    let (log, mut say) = said();
    clean_leftovers(&apps, &|_: &Path| Ok(()), &mut say);
    assert_eq!(names(&apps), vec!["Other.app", APP_NAME]);
    assert_eq!(marker(&apps.join(APP_NAME)), "current");
    assert!(log.borrow().is_empty(), "{:?}", log.borrow());
}

// Cleanup runs only for macOS installs, and reads the version with plutil.
#[cfg(target_os = "macos")]
#[test]
fn a_stopped_swap_puts_the_old_app_back() {
    let pass = |_: &Path| Ok(());
    let tmp = TempDir::new("app-putback");
    let apps = tmp.0.join("apps");
    make_app(&apps, "old");
    std::fs::rename(apps.join(APP_NAME), apps.join(".nocal.app.old-cccccc")).unwrap();
    std::fs::create_dir_all(apps.join(".nocal-app-install-dddddd")).unwrap();
    let (log, mut say) = said();
    clean_leftovers(&apps, &pass, &mut say);
    assert_eq!(names(&apps), vec![APP_NAME]);
    assert_eq!(marker(&apps.join(APP_NAME)), "old");
    assert!(log.borrow()[0].contains("Put the nocal desktop app back"));
    // Two old copies and no app: both are kept, and named.
    let two = tmp.0.join("two");
    for (n, name) in ["e", "f"].iter().enumerate() {
        make_app(&two.join(name), &n.to_string());
        std::fs::rename(
            two.join(name).join(APP_NAME),
            two.join(format!(".nocal.app.old-{name}")),
        )
        .unwrap();
        std::fs::remove_dir(two.join(name)).unwrap();
    }
    let (log, mut say) = said();
    clean_leftovers(&two, &pass, &mut say);
    assert_eq!(names(&two), vec![".nocal.app.old-e", ".nocal.app.old-f"]);
    assert_eq!(log.borrow().len(), 2);
}

/// When the old copy can't be deleted after the swap, a note names it.
#[cfg(unix)]
#[test]
fn swap_names_an_old_copy_it_cannot_remove() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("app-stuck-old");
    let apps = tmp.0.join("apps");
    let target = make_app(&apps, "old");
    let locked = target.join("Contents").join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("f"), "x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    let new = make_app(&tmp.0.join("staging"), "new");
    let (log, mut say) = said();
    let result = swap_in(&new, &target, &|a, b| std::fs::rename(a, b), &mut say);
    let left = names(&apps);
    if let Some(old) = left.iter().find(|n| n.starts_with(".nocal.app.old-")) {
        let locked = apps.join(old).join("Contents").join("locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    result.unwrap();
    assert_eq!(marker(&target), "new");
    let notes = log.borrow();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains(".nocal.app.old-"), "{}", notes[0]);
    assert!(notes[0].contains("Delete it yourself"), "{}", notes[0]);
}

/// A lone old copy goes back only when it passes the check and its
/// version can be read. Otherwise it is kept, and named.
// Cleanup runs only for macOS installs, and reads the version with plutil.
#[cfg(target_os = "macos")]
#[test]
fn a_put_back_needs_a_checked_app_with_a_version() {
    let tmp = TempDir::new("app-putback-check");
    let lone = |name: &str, version: Option<&str>| {
        let apps = tmp.0.join(name);
        let app = make_app(&apps, "old");
        if let Some(v) = version {
            make_app_version(&apps, "old", v);
        } else {
            std::fs::remove_file(app.join("Contents").join("Info.plist")).unwrap();
        }
        std::fs::rename(&app, apps.join(".nocal.app.old-aaaaaa")).unwrap();
        apps
    };
    // The check refuses: not put back.
    let apps = lone("refused", Some("4.6.1"));
    let (log, mut say) = said();
    clean_leftovers(&apps, &|_: &Path| Err(install_failed("forged")), &mut say);
    assert_eq!(names(&apps), vec![".nocal.app.old-aaaaaa"]);
    assert_eq!(log.borrow().len(), 1);
    assert!(log.borrow()[0].contains(".nocal.app.old-aaaaaa"));
    // No readable version: not put back.
    let apps = lone("noversion", None);
    let (log, mut say) = said();
    clean_leftovers(&apps, &|_: &Path| Ok(()), &mut say);
    assert_eq!(names(&apps), vec![".nocal.app.old-aaaaaa"]);
    assert!(log.borrow()[0].contains(".nocal.app.old-aaaaaa"));
    // Checked, with a version: put back.
    let apps = lone("good", Some("4.6.1"));
    let (_, mut say) = said();
    clean_leftovers(&apps, &|_: &Path| Ok(()), &mut say);
    assert_eq!(names(&apps), vec![APP_NAME]);
}

#[test]
fn reads_the_program_from_display_icon() {
    let exe = "C:\\Users\\me\\AppData\\Local\\Programs\\nocal\\nocal.exe";
    assert_eq!(icon_program(&format!("{exe},0")).as_deref(), Some(exe));
    assert_eq!(icon_program(&format!("\"{exe}\",0")).as_deref(), Some(exe));
    assert_eq!(icon_program(&format!("\"{exe}\"")).as_deref(), Some(exe));
    assert_eq!(icon_program(&format!(" {exe} , -1 ")).as_deref(), Some(exe));
    assert_eq!(icon_program(exe).as_deref(), Some(exe));
    assert_eq!(icon_program("C:\\x\\nocal.ico,0"), None);
    assert_eq!(icon_program(""), None);
    assert_eq!(icon_program(",0"), None);
}

#[test]
fn finds_the_windows_program_in_order() {
    let icon = "\"C:\\b\\nocal.exe\",0";
    assert_eq!(
        windows_program(Some("C:\\a"), Some(icon), Some("C:\\c")),
        Some(PathBuf::from("C:\\a").join("nocal.exe"))
    );
    assert_eq!(
        windows_program(Some(""), Some(icon), Some("C:\\c")),
        Some(PathBuf::from("C:\\b\\nocal.exe"))
    );
    assert_eq!(
        windows_program(None, Some("C:\\b\\nocal.ico"), Some("\"C:\\c\"")),
        Some(PathBuf::from("C:\\c").join("nocal.exe"))
    );
    assert_eq!(windows_program(None, None, None), None);
}

#[test]
fn the_cli_never_counts_as_the_app() {
    let exe = Path::new("C:\\Users\\me\\AppData\\Local\\Programs\\nocal\\nocal.exe");
    let list = "C:\\Users\\me\\AppData\\Local\\Programs\\nocal\\nocal.exe\r\n";
    assert!(app_program_runs(list, exe, None));
    assert!(app_program_runs(
        list,
        exe,
        Some(Path::new("C:\\Users\\me\\.nocal\\bin\\nocal.exe"))
    ));
    assert!(!app_program_runs(
        list,
        exe,
        Some(Path::new(
            "c:\\users\\me\\appdata\\local\\programs\\nocal\\NOCAL.EXE"
        ))
    ));
}

/// The whole install holds the lock, cleanup included; it is gone after.
/// An unreachable feed is `network_error` (exit 5).
#[cfg(target_os = "macos")]
#[test]
fn install_holds_the_lock_and_keeps_network_errors() {
    let tmp = TempDir::new("app-lock");
    let apps = tmp.0.join("apps");
    let app = make_app(&apps, "old");
    std::fs::rename(&app, apps.join(".nocal.app.old-bbbbbb")).unwrap();
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let config = tmp.0.join("config");
    let env: Env = [
        ("NOCAL_CONFIG_DIR", config.to_str().unwrap().to_string()),
        ("NOCAL_APP_DIR", apps.to_str().unwrap().to_string()),
        ("NOCAL_APP_FEED", format!("http://127.0.0.1:{port}")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let lock = config.join("desktop-app.lock");
    let held = std::cell::Cell::new(None);
    let mut say = |_: &str| held.set(Some(lock.exists()));
    let mut confirm = |_: &str| Ok(());
    let mut steps = Steps {
        confirm: &mut confirm,
        say: &mut say,
        progress: false,
        verify_mac: &|_: &Path| Ok(()),
        running: &|_: &Path| false,
    };
    let err = install_app(&env, "darwin", 5_000, &mut steps).unwrap_err();
    assert_eq!(held.get(), Some(true), "the put-back ran under the lock");
    assert!(!lock.exists());
    assert_eq!(
        (err.code, err.exit_code),
        ("network_error", 5),
        "{}",
        err.message
    );
}

#[test]
fn keep_fresh_touches_the_lock() {
    let tmp = TempDir::new("app-fresh");
    let file = tmp.0.join("x.lock");
    std::fs::write(&file, "1").unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(60);
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let fresh = KeepFresh::start(file.clone(), Duration::from_millis(50));
    std::thread::sleep(Duration::from_millis(200));
    drop(fresh);
    let age = std::fs::metadata(&file)
        .unwrap()
        .modified()
        .unwrap()
        .elapsed()
        .unwrap_or_default();
    assert!(age < Duration::from_secs(5), "{age:?}");
}
