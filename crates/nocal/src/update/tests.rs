use super::*;
use std::io::Write;
use std::net::TcpListener;

/// A folder under the system temp folder, removed on drop.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!(
            "nocal-{name}-{}-{}",
            std::process::id(),
            crate::private_file::random_hex(6)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    pub fn path(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn env(pairs: &[(&str, &str)]) -> Env {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

const HASH: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

#[test]
fn checksums() {
    let sums = format!(
        "{HASH}  nocal-macos-arm64\r\n{}  nocal-linux-x64.gz\n{} *nocal-windows-x64.exe\nnot a line\n",
        HASH.to_uppercase(),
        HASH.replace('a', "c")
    );
    assert_eq!(sum_for(&sums, "nocal-macos-arm64").as_deref(), Some(HASH));
    // Upper case comes back lower case.
    assert_eq!(sum_for(&sums, "nocal-linux-x64.gz").as_deref(), Some(HASH));
    // The binary-mode star.
    assert_eq!(
        sum_for(&sums, "nocal-windows-x64.exe"),
        Some(HASH.replace('a', "c"))
    );
    assert_eq!(sum_for(&sums, "nocal-linux-arm64"), None);
    assert_eq!(sum_for(&sums, "nocal-macos"), None);
    // A hash with no space before the name does not count.
    assert_eq!(sum_for(&format!("{HASH}nocal"), "nocal"), None);
    assert_eq!(sum_for("", "nocal"), None);
    // A 65-hex-digit run is not a hash and a name.
    assert_eq!(sum_for(&format!("{HASH}a nocal"), "nocal"), None);
}

#[test]
fn sha256() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn versions() {
    assert!(newer("0.10.0", "0.9.0"));
    assert!(!newer("0.9.0", "0.10.0"));
    assert!(newer("v1.0.0", "0.9.9"));
    assert!(!newer("1.0.0", "1.0.0"));
    assert!(newer("1.0.0", "1.0.0-beta.1"));
    assert!(!newer("1.0.0-beta.1", "1.0.0"));
    assert!(newer("1.0.0-beta.10", "1.0.0-beta.9"));
    assert!(newer("1.0.0-rc.1", "1.0.0-beta.2"));
    assert!(!newer("1.0.0+build", "1.0.0"));
    assert!(newer("1.0.1", "1.0"));
    assert!(newer(" 0.3.0 ", "0.2.5"));

    assert!(plausible("0.2.5"));
    assert!(plausible("v1.2.3-beta.1+x"));
    assert!(!plausible("1.2"));
    assert!(!plausible("<html>"));
    assert!(!plausible("1.2.3 "));
    assert!(!plausible(&format!("1.2.3-{}", "a".repeat(40))));

    assert_eq!(parse_version_output("0.2.5\n").as_deref(), Some("0.2.5"));
    assert_eq!(
        parse_version_output("nocal 0.3.0").as_deref(),
        Some("0.3.0")
    );
    assert_eq!(parse_version_output("v0.3.0").as_deref(), Some("0.3.0"));
    assert_eq!(parse_version_output("nocal0.3.0"), None);
    assert_eq!(parse_version_output("Usage: nocal"), None);
}

#[test]
fn build_names() {
    // The release asset names: the Bun and the Rust builds share them.
    assert_eq!(
        build_name("darwin", "arm64").as_deref(),
        Some("nocal-macos-arm64")
    );
    assert_eq!(
        build_name("darwin", "x64").as_deref(),
        Some("nocal-macos-x64")
    );
    assert_eq!(
        build_name("linux", "x64").as_deref(),
        Some("nocal-linux-x64")
    );
    assert_eq!(
        build_name("linux", "arm64").as_deref(),
        Some("nocal-linux-arm64")
    );
    assert_eq!(
        build_name("win32", "x64").as_deref(),
        Some("nocal-windows-x64.exe")
    );
    assert_eq!(build_name("win32", "arm64"), None);
    assert_eq!(build_name("freebsd", "x64"), None);
    assert_eq!(build_name("linux", "ia32"), None);
}

#[test]
fn programs() {
    let mut elf = vec![0x7f, 0x45, 0x4c, 0x46];
    elf.resize(2000, 0);
    assert!(is_program(&elf));
    assert!(!is_program(&elf[..900]));
    let mut html = b"<html>".to_vec();
    html.resize(2000, b' ');
    assert!(!is_program(&html));
    let mut mz = vec![0x4d, 0x5a];
    mz.resize(1001, 0);
    assert!(is_program(&mz));
}

#[test]
fn gzip() {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(b"hello build").unwrap();
    let packed = encoder.finish().unwrap();
    assert_eq!(gunzip_build(&packed).unwrap(), b"hello build");
    assert_eq!(gunzip_build(b"not gzip"), None);
}

#[test]
fn install_methods() {
    assert_eq!(
        install_method("/usr/local/bin/nocal"),
        InstallMethod::Binary
    );
    assert_eq!(
        install_method("C:\\Users\\me\\.nocal\\bin\\nocal.exe"),
        InstallMethod::Binary
    );
    assert_eq!(
        install_method("/repo/target/debug/nocal"),
        InstallMethod::Source
    );
    assert_eq!(
        install_method("/repo/target/aarch64-apple-darwin/release/nocal"),
        InstallMethod::Source
    );
    assert_eq!(install_method("/usr/bin/other"), InstallMethod::Source);
    assert_eq!(
        install_method("/usr/lib/node_modules/@nocal/cli/bin/nocal"),
        InstallMethod::Npm
    );
    assert_eq!(
        install_method("/Users/me/.npm/_npx/0a1b2c/node_modules/@nocal/cli/bin/nocal"),
        InstallMethod::Npx
    );
    assert!(npx_run(
        "C:\\Users\\me\\AppData\\Local\\npm-cache\\_NPX\\ABC123\\node_modules\\@nocal\\cli\\nocal.exe"
    ));
    assert!(npx_run(
        "/cache/pnpm/dlx/abc/1234/node_modules/@nocal/cli/x"
    ));
    assert!(npx_run("/tmp/xfs-1/dlx-4242/node_modules/@nocal/cli/x"));
    assert!(npx_run(
        "/tmp/bunx-501-@nocal/cli/node_modules/@nocal/cli/x"
    ));
    assert!(npx_run("/tmp/bunx-501-nocal/node_modules/@nocal/cli/x"));
    assert!(!npx_run("/usr/lib/node_modules/@nocal/cli/x"));
    assert!(!npx_run("/tmp/_npx/xyz/node_modules/@nocal/cli/x"));
}

/// npm installs the program in a per-platform package
/// (`@nocal/cli-<os>-<cpu>`), next to or inside `@nocal/cli`.
#[test]
fn install_methods_platform_packages() {
    // npm install -g: the package's own dependencies are inside it.
    for path in [
        "/usr/local/lib/node_modules/@nocal/cli/node_modules/@nocal/cli-darwin-arm64/bin/nocal",
        "/home/me/.nvm/versions/node/v22.1.0/lib/node_modules/@nocal/cli/node_modules/@nocal/cli-linux-x64/bin/nocal",
        "C:\\Users\\me\\AppData\\Roaming\\npm\\node_modules\\@nocal\\cli\\node_modules\\@nocal\\cli-win32-x64\\bin\\nocal.exe",
        // npm install in a project: hoisted next to @nocal/cli.
        "/work/app/node_modules/@nocal/cli-linux-arm64/bin/nocal",
    ] {
        assert_eq!(install_method(path), InstallMethod::Npm, "{path}");
    }
    for path in [
        "/Users/me/.npm/_npx/0a1b2c/node_modules/@nocal/cli-darwin-arm64/bin/nocal",
        "C:\\Users\\me\\AppData\\Local\\npm-cache\\_npx\\ab12\\node_modules\\@nocal\\cli-win32-x64\\bin\\nocal.exe",
        "/cache/pnpm/dlx/abc/1234/node_modules/.pnpm/@nocal+cli-darwin-x64@0.4.0/node_modules/@nocal/cli-darwin-x64/bin/nocal",
        "/tmp/xfs-1/dlx-4242/node_modules/@nocal/cli-linux-x64/bin/nocal",
        "/tmp/bunx-501-@nocal/cli/node_modules/@nocal/cli-linux-x64/bin/nocal",
        // yarn dlx with Plug'n'Play: the program's package is unplugged.
        "/tmp/xfs-1a2b/dlx-4242/.yarn/unplugged/@nocal-cli-linux-x64-npm-0.4.0-0123abcd/node_modules/@nocal/cli-linux-x64/bin/nocal",
    ] {
        assert_eq!(install_method(path), InstallMethod::Npx, "{path}");
    }
    // A pnpm project's dependency.
    for path in [
        "/home/me/app/node_modules/.pnpm/@nocal+cli-linux-x64@0.4.0/node_modules/@nocal/cli-linux-x64/bin/nocal",
        "C:\\work\\app\\node_modules\\.pnpm\\@nocal+cli-win32-x64@0.4.0\\node_modules\\@nocal\\cli-win32-x64\\bin\\nocal.exe",
        // A project folder named global is still a project.
        "/home/me/global/node_modules/.pnpm/@nocal+cli-linux-x64@0.4.0/node_modules/@nocal/cli-linux-x64/bin/nocal",
    ] {
        assert_eq!(install_method(path), InstallMethod::PnpmProject, "{path}");
        assert_eq!(InstallMethod::PnpmProject.as_str(), "pnpm");
    }
    // pnpm add -g: in pnpm's store, at a path with the version in it.
    for path in [
        "/home/me/.local/share/pnpm/global/5/node_modules/.pnpm/@nocal+cli-linux-x64@0.4.0/node_modules/@nocal/cli-linux-x64/bin/nocal",
        "C:\\Users\\me\\AppData\\Local\\pnpm\\global\\5\\node_modules\\.pnpm\\@nocal+cli-win32-x64@0.4.0\\node_modules\\@nocal\\cli-win32-x64\\bin\\nocal.exe",
        "/Users/me/Library/pnpm/global/5/node_modules/.pnpm/@nocal+cli-darwin-arm64@0.4.0/node_modules/@nocal/cli-darwin-arm64/bin/nocal",
        // pnpm 11 and later: the global virtual store.
        "/Users/me/Library/pnpm/store/v11/links/@nocal/cli-darwin-arm64/0.4.0/3f2a9c0d1e/node_modules/@nocal/cli-darwin-arm64/bin/nocal",
        "/home/me/.local/share/pnpm/store/v11/links/@nocal/cli-linux-x64/0.4.0/ab12/bin/nocal",
        "C:\\Users\\me\\AppData\\Local\\pnpm\\store\\v11\\links\\@nocal\\cli-win32-x64\\0.4.0\\ab12\\node_modules\\@nocal\\cli-win32-x64\\bin\\nocal.exe",
    ] {
        assert_eq!(install_method(path), InstallMethod::Pnpm, "{path}");
    }
    // A project's .pnpm folder with another package is not nocal's store.
    assert!(!pnpm_install(
        "/w/node_modules/@nocal/cli-linux-x64/bin/nocal"
    ));
    // Not a nocal package: a name that only starts like one.
    assert_eq!(
        install_method("/usr/lib/node_modules/@nocal/client/bin/nocal"),
        InstallMethod::Binary
    );
    assert_eq!(
        install_method("/usr/lib/node_modules/@nocal/cli-/x"),
        InstallMethod::Source
    );
}

#[test]
fn path_entries() {
    assert!(dir_on_path(
        "/usr/local/bin",
        Some("/bin:/usr/local/bin/"),
        "linux"
    ));
    assert!(!dir_on_path(
        "/usr/local/bin",
        Some("/bin:/usr/bin"),
        "linux"
    ));
    assert!(dir_on_path("/Opt/Bin", Some("/opt/bin"), "darwin"));
    assert!(!dir_on_path("/Opt/Bin", Some("/opt/bin"), "linux"));
    assert!(dir_on_path(
        "C:\\Users\\me\\AppData\\Roaming\\npm",
        Some("C:\\Windows;\"c:/users/me/appdata/roaming/npm\\\""),
        "win32"
    ));
    // `<prefix>/bin` is joined with the host's separator, like Node's
    // `path.join`, and "linux" is only ever the platform on a Unix host.
    #[cfg(unix)]
    assert_eq!(npm_global_bin("/usr/local", "linux"), "/usr/local/bin");
    assert_eq!(npm_global_bin("C:\\npm", "win32"), "C:\\npm");
}

#[test]
fn invoked_and_ran() {
    let dir = TempDir::new("update-ran");
    std::fs::write(dir.0.join("nocal"), b"x").unwrap();
    let path = dir.0.display().to_string();
    // PATH is split the host's way: a Windows folder has a `:` after its
    // drive letter, so there the search runs as win32 does.
    let (platform, sep) = if cfg!(windows) {
        ("win32", ';')
    } else {
        ("linux", ':')
    };
    assert_eq!(
        invoked_file("nocal", Some(&format!("/nowhere{sep}{path}")), platform),
        Some(dir.path("nocal"))
    );
    assert_eq!(invoked_file("nocal", Some("/nowhere"), platform), None);
    assert_eq!(
        invoked_file("./nocal", None, "linux").as_deref(),
        Some("./nocal")
    );
    let host = Host {
        exec_path: "/bin/self".into(),
        argv0: "bun".into(),
        platform: "linux".into(),
        arch: "x64".into(),
    };
    assert_eq!(ran_file(&host, None).as_deref(), Some("/bin/self"));
}

#[test]
fn refusals() {
    let dir = TempDir::new("update-refuse");
    let file = dir.path("nocal");
    assert!(
        refusal(&file)
            .unwrap()
            .starts_with("Can't find this nocal's own file")
    );
    std::fs::write(&file, b"x").unwrap();
    assert_eq!(refusal(&file), None);
    #[cfg(unix)]
    {
        let link = dir.path("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(is_link(&link));
        assert!(refusal(&link).unwrap().contains(" is a link to "));
    }
}

#[test]
fn replace_file_swaps_after_the_check() {
    let dir = TempDir::new("update-replace");
    let file = dir.path("nocal");
    std::fs::write(&file, b"old").unwrap();
    let seen = std::cell::RefCell::new(String::new());
    let check = |new: &str| -> Result<()> {
        *seen.borrow_mut() = std::fs::read_to_string(new).unwrap();
        Ok(())
    };
    let swapped = std::cell::Cell::new(false);
    let before = || swapped.set(true);
    replace_file(&file, b"new", "linux", &check, Some(&before)).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
    assert_eq!(*seen.borrow(), "new");
    assert!(swapped.get());
    assert!(!dir.0.join("nocal.new").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }
}

#[test]
fn replace_file_keeps_the_old_file_when_the_check_fails() {
    let dir = TempDir::new("update-keep");
    let file = dir.path("nocal");
    std::fs::write(&file, b"old").unwrap();
    // A stale file from a failed run is replaced, not written through.
    std::fs::write(dir.0.join("nocal.new"), b"stale").unwrap();
    let check = |_: &str| -> Result<()> { Err(update_failed("bad build")) };
    let err = replace_file(&file, b"new", "linux", &check, None).unwrap_err();
    assert_eq!(err.message, "bad build");
    assert_eq!(std::fs::read(&file).unwrap(), b"old");
    assert!(!dir.0.join("nocal.new").exists());
}

#[test]
fn replace_file_windows_names() {
    assert_eq!(
        beside_file("C:\\x\\nocal.exe", "win32"),
        "C:\\x\\nocal.new.exe"
    );
    assert_eq!(
        beside_file("C:\\x\\nocal.EXE", "win32"),
        "C:\\x\\nocal.new.exe"
    );
    assert_eq!(beside_file("C:\\x\\nocal", "win32"), "C:\\x\\nocal.new.exe");
    assert_eq!(beside_file("/x/nocal", "linux"), "/x/nocal.new");
    // The rename dance, run here with Windows names: the old file moves aside.
    let dir = TempDir::new("update-win");
    let file = dir.path("nocal.exe");
    std::fs::write(&file, b"old").unwrap();
    std::fs::write(dir.0.join("nocal.exe.old"), b"older").unwrap();
    replace_file(&file, b"new", "win32", &|_| Ok(()), None).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
    assert_eq!(std::fs::read(dir.0.join("nocal.exe.old")).unwrap(), b"old");
}

#[test]
fn download_hosts() {
    let site = "https://nocal.app";
    assert!(allowed_download("https://nocal.app/cli/version", site));
    assert!(allowed_download(
        "https://release-assets.githubusercontent.com/x",
        site
    ));
    assert!(allowed_download(
        "https://mirror.example/x",
        "https://mirror.example"
    ));
    assert!(!allowed_download("https://evil.example/x", site));
    assert!(!allowed_download("http://nocal.app/x", site));
    assert!(allowed_download("http://127.0.0.1:9/x", site));
    assert!(allowed_download("http://[::1]:9/x", site));
    assert!(!allowed_download("http://[::ffff:127.0.0.1]:9/x", site));
    assert!(!allowed_download("ftp://nocal.app/x", site));
    assert!(!allowed_download("not a url", site));
}

#[test]
fn update_site_env() {
    assert_eq!(update_site(&env(&[])).unwrap(), "https://nocal.app");
    assert_eq!(
        update_site(&env(&[("NOCAL_UPDATE_SITE", "http://127.0.0.1:9/")])).unwrap(),
        "http://127.0.0.1:9"
    );
    let err = update_site(&env(&[("NOCAL_UPDATE_SITE", "http://example.com")])).unwrap_err();
    assert_eq!(err.code, "usage");
}

#[test]
fn check_file() {
    let dir = TempDir::new("update-check");
    let file = dir.0.join("sub").join("update-check.json");
    assert_eq!(load_check(&file).checked, 0.0);
    save_check(
        &file,
        &Check {
            checked: 1_700_000_000.0,
            newest: "0.3.0".into(),
            tried: 0.0,
        },
    );
    // The same shape as the 0.3.x npm build writes, so both share the file.
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "{\"checked\":1700000000,\"newest\":\"0.3.0\"}\n"
    );
    assert_eq!(load_check(&file).newest, "0.3.0");
    std::fs::write(&file, "{\"checked\":\"x\",\"newest\":\"<b>\"}").unwrap();
    assert_eq!(
        load_check(&file),
        Check {
            checked: 0.0,
            newest: String::new(),
            tried: 0.0,
        }
    );
    std::fs::write(&file, "null").unwrap();
    assert_eq!(load_check(&file).checked, 0.0);
}

#[test]
fn due_every_four_hours() {
    let at = |checked: f64| Check {
        checked,
        newest: String::new(),
        tried: 0.0,
    };
    assert!(due(&at(0.0), 1000.0));
    assert!(!due(&at(1000.0), 1000.0 + CHECK_EVERY - 1.0));
    assert!(due(&at(1000.0), 1000.0 + CHECK_EVERY));
    // The clock went back.
    assert!(due(&at(5000.0), 1000.0));
}

#[test]
fn notice_rules() {
    let quiet = env(&[]);
    let run =
        |env: &'static Env, command: Option<&'static str>, json: bool, out: bool, err: bool| {
            notice_skip(&NoticeRun {
                env,
                command,
                json,
                stdout_tty: out,
                stderr_tty: err,
            })
        };
    let leak = |e: Env| -> &'static Env { Box::leak(Box::new(e)) };
    let none = leak(quiet);
    assert_eq!(run(none, Some("notes"), false, true, true), None);
    assert_eq!(
        run(
            leak(env(&[("NOCAL_NO_UPDATE_CHECK", "1")])),
            None,
            false,
            true,
            true
        ),
        Some("NOCAL_NO_UPDATE_CHECK")
    );
    assert_eq!(
        run(
            leak(env(&[("NOCAL_NO_UPDATE_CHECK", "0")])),
            None,
            false,
            true,
            true
        ),
        None
    );
    assert_eq!(
        run(leak(env(&[("CI", "true")])), None, false, true, true),
        Some("CI")
    );
    assert_eq!(
        run(leak(env(&[("CLAUDECODE", "1")])), None, false, true, true),
        Some("an AI agent's run")
    );
    assert_eq!(
        run(
            leak(env(&[("NOCAL_AGENT", "0"), ("CLAUDECODE", "1")])),
            None,
            false,
            true,
            true
        ),
        None
    );
    assert_eq!(
        run(none, Some("update"), false, true, true),
        Some("nocal update")
    );
    assert_eq!(run(none, None, true, true, true), Some("JSON output"));
    assert_eq!(run(none, None, false, false, true), Some("JSON output"));
    assert_eq!(
        run(none, None, false, true, false),
        Some("not at a terminal")
    );

    assert_eq!(
        notice_text("0.3.0", "0.2.5", InstallMethod::Binary).as_deref(),
        Some("nocal 0.3.0 is out (you have 0.2.5). Run: nocal update")
    );
    // On Windows an npm install gets `nocal update` (see notice_commands).
    #[cfg(not(windows))]
    assert_eq!(
        notice_text("v0.3.0", "0.2.5", InstallMethod::Npm).as_deref(),
        Some("nocal 0.3.0 is out (you have 0.2.5). Run: npm install -g @nocal/cli@latest")
    );
    assert_eq!(
        notice_text("0.3.0", "0.2.5", InstallMethod::Npx).as_deref(),
        Some("nocal 0.3.0 is out (you have 0.2.5). Run: npx @nocal/cli@latest")
    );
    assert_eq!(notice_text("0.2.5", "0.2.5", InstallMethod::Binary), None);
    assert_eq!(notice_text("", "0.2.5", InstallMethod::Binary), None);

    assert_eq!(
        notice_line(
            "nocal 0.3.0 is out (you have 0.2.5). Run: nocal update",
            &Pen::PLAIN
        ),
        "\nnocal 0.3.0 is out (you have 0.2.5). Run: nocal update\n"
    );
    assert_eq!(
        notice_line("said. Run: nocal update", &Pen::RICH),
        "\n\x1b[33m!\x1b[0m \x1b[2msaid. \x1b[0m\x1b[2mRun:\x1b[0m \x1b[1mnocal update\x1b[0m\n"
    );
}

#[test]
fn command_words() {
    let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        command_word(&argv(&["--json", "notes", "list"])),
        Some("notes")
    );
    assert_eq!(
        command_word(&argv(&["--profile", "work", "--api-url", "x", "update"])),
        Some("update")
    );
    assert_eq!(command_word(&argv(&["--version"])), None);
}

/// A tiny HTTP server on 127.0.0.1 that answers each request from `answer`.
/// A fake reply: status, headers and body.
pub type Reply = (u16, Vec<(String, String)>, Vec<u8>);

pub fn fake_site(answer: fn(&str) -> Reply) -> String {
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
            let (status, headers, body) = answer(&path);
            let mut reply = format!(
                "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n",
                body.len()
            );
            for (k, v) in headers {
                reply.push_str(&format!("{k}: {v}\r\n"));
            }
            reply.push_str("\r\n");
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    format!("http://127.0.0.1:{port}")
}

#[test]
fn site_requests() {
    let site = fake_site(|path| match path {
        "/cli/version" => (200, vec![], b"v9.8.7\n".to_vec()),
        "/moved" => (
            302,
            vec![("location".into(), "/cli/version".into())],
            vec![],
        ),
        "/away" => (302, vec![], vec![]),
        _ => (404, vec![], b"no".to_vec()),
    });
    assert_eq!(
        fetch_newest(&site, 5_000).unwrap().as_deref(),
        Some("9.8.7")
    );
    let moved = get_from_site(&format!("{site}/moved"), 5_000).unwrap();
    assert_eq!(moved.text(), "v9.8.7\n");
    let missing = get_from_site(&format!("{site}/nothing"), 5_000).unwrap();
    assert_eq!(missing.status, 404);
    assert!(!missing.ok());
    // A reply from a host that is not a download host is refused. The
    // IPv4-mapped form reaches the same loopback server under another name.
    let mapped = site.replace("127.0.0.1", "[::ffff:127.0.0.1]");
    let err = get_from_site(&format!("{mapped}/cli/version"), 2_000);
    let err = err
        .err()
        .expect("a reply from another host must be refused");
    // Windows IPv6 sockets do not reach IPv4 listeners (IPV6_V6ONLY is on by
    // default), so there the request fails before any reply comes back.
    // `allowed_download` refuses the mapped host on every platform.
    if cfg!(windows) {
        assert_eq!(err.code, "network_error", "{}", err.message);
    } else {
        assert_eq!(err.code, "update_failed", "{}", err.message);
        assert!(err.message.contains("which is not a nocal download host"));
    }
    let err = fetch_newest("http://127.0.0.1:1", 2_000).unwrap_err();
    assert_eq!(err.code, "network_error");
}

#[test]
fn background_check_saves_the_answer() {
    // The notice asks /cli/version?for=notice; any other path is a 404.
    let site = fake_site(|path| match path {
        "/cli/version?for=notice" => (200, vec![], b"1.2.3".to_vec()),
        _ => (404, vec![], vec![]),
    });
    let dir = TempDir::new("update-bg");
    let file = dir.0.join("update-check.json");
    let rx = ask_in_background(site, file.clone(), 42.0);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap().as_deref(),
        Some("1.2.3")
    );
    assert_eq!(
        load_check(&file),
        Check {
            checked: 42.0,
            newest: "1.2.3".into(),
            tried: 0.0,
        }
    );
}

#[test]
fn notice_commands() {
    assert_eq!(notice_command(InstallMethod::Npm, "darwin"), NPM_UPDATE);
    assert_eq!(notice_command(InstallMethod::Npm, "linux"), NPM_UPDATE);
    assert_eq!(notice_command(InstallMethod::Npm, "win32"), "nocal update");
    assert_eq!(notice_command(InstallMethod::Npx, "win32"), NPX_LATEST);
    assert_eq!(notice_command(InstallMethod::Pnpm, "linux"), PNPM_UPDATE);
    assert_eq!(notice_command(InstallMethod::Pnpm, "win32"), PNPM_UPDATE);
    assert_eq!(
        notice_command(InstallMethod::PnpmProject, "linux"),
        PNPM_PROJECT_UPDATE
    );
    assert_eq!(
        notice_command(InstallMethod::Binary, "win32"),
        "nocal update"
    );
}

#[test]
fn npm_forwarder_files() {
    use std::path::{Path, PathBuf};
    let global =
        Path::new("/p/lib/node_modules/@nocal/cli/node_modules/@nocal/cli-linux-x64/bin/nocal");
    assert_eq!(
        npm_forwarders(global),
        vec![
            PathBuf::from("/p/lib/node_modules/@nocal/cli/dist/index.js"),
            PathBuf::from("/p/lib/node_modules/@nocal/cli/node_modules/@nocal/cli/dist/index.js"),
        ]
    );
    let hoisted = Path::new("/w/node_modules/@nocal/cli-darwin-arm64/bin/nocal");
    assert_eq!(
        npm_forwarders(hoisted),
        vec![PathBuf::from("/w/node_modules/@nocal/cli/dist/index.js")]
    );
    assert!(npm_forwarders(Path::new("/usr/local/bin/nocal")).is_empty());
    assert!(npm_forwarders(Path::new("/x/@nocal/cli/dist/index.js")).is_empty());
}

#[test]
fn request_urls() {
    let site = "https://nocal.app";
    assert_eq!(version_url(site, false), "https://nocal.app/cli/version");
    assert_eq!(
        version_url(site, true),
        "https://nocal.app/cli/version?for=notice"
    );
    assert_eq!(
        release_file_url(site, "SHA256SUMS", "0.4.0"),
        "https://nocal.app/cli/SHA256SUMS?version=0.4.0"
    );
    assert_eq!(
        release_file_url(site, "nocal-linux-x64.gz", "0.4.0"),
        "https://nocal.app/cli/nocal-linux-x64.gz?version=0.4.0"
    );
    assert_eq!(
        release_file_url(site, "nocal-windows-x64.exe", "0.4.0"),
        "https://nocal.app/cli/nocal-windows-x64.exe?version=0.4.0"
    );
    // The query does not change which hosts are allowed.
    for url in [
        version_url(site, true),
        release_file_url(site, "SHA256SUMS", "0.4.0"),
        release_file_url("http://127.0.0.1:9", "nocal-linux-x64", "0.4.0"),
    ] {
        let from = if url.starts_with("http:") {
            "http://127.0.0.1:9"
        } else {
            site
        };
        assert!(allowed_download(&url, from), "{url}");
    }
    assert!(!allowed_download(
        &release_file_url("https://evil.example", "SHA256SUMS", "0.4.0"),
        site
    ));
}

#[test]
fn check_file_old_formats() {
    let dir = TempDir::new("update-check-old");
    let file = dir.0.join("update-check.json");
    // As 0.2.5 wrote it.
    std::fs::write(&file, "{\"checked\":1700000000,\"newest\":\"0.2.5\"}\n").unwrap();
    assert_eq!(
        load_check(&file),
        Check {
            checked: 1_700_000_000.0,
            newest: "0.2.5".into(),
            tried: 0.0,
        }
    );
    // No version named yet.
    std::fs::write(&file, "{\"checked\":1700000000,\"newest\":\"\"}\n").unwrap();
    assert_eq!(load_check(&file).newest, "");
    assert_eq!(load_check(&file).checked, 1_700_000_000.0);
    // A try with no answer yet, and no `checked`.
    std::fs::write(&file, "{\"newest\":\"\",\"tried\":1700000000}\n").unwrap();
    assert_eq!(
        load_check(&file),
        Check {
            checked: 0.0,
            newest: String::new(),
            tried: 1_700_000_000.0,
        }
    );
    // A try is written with the fields older builds read, plus `tried`.
    save_check(
        &file,
        &Check {
            checked: 1_700_000_000.0,
            newest: "0.3.0".into(),
            tried: 1_700_000_100.0,
        },
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "{\"checked\":1700000000,\"newest\":\"0.3.0\",\"tried\":1700000100}\n"
    );
}

#[test]
fn due_after_a_try() {
    let at = |checked: f64, tried: f64| Check {
        checked,
        newest: String::new(),
        tried,
    };
    // A try with no answer: ask again after 10 minutes, not on every run.
    assert!(!due(&at(0.0, 1000.0), 1000.0));
    assert!(!due(&at(0.0, 1000.0), 1000.0 + RETRY_AFTER - 1.0));
    assert!(due(&at(0.0, 1000.0), 1000.0 + RETRY_AFTER));
    // An old answer with a recent try.
    assert!(!due(&at(1.0, 1000.0), 1000.0 + 60.0));
    // A recent answer wins over an old try.
    assert!(!due(&at(5000.0, 1000.0), 5000.0 + RETRY_AFTER));
    // The clock went back, before the answer or before the try.
    assert!(due(&at(5000.0, 0.0), 1000.0));
    assert!(due(&at(0.0, 5000.0), 1000.0));
    assert!(due(&at(5000.0, 6000.0), 1000.0));
}

/// Start a check as a run would, and wait for its answer up to `wait_ms`.
fn run_check(site: &str, file: &Path, now: f64, wait_ms: u64) -> Option<String> {
    let site = site.to_string();
    let (_, asking) = begin_check(file.to_path_buf(), now, || Some(site));
    asking.and_then(|rx| answer_within(&rx, Duration::from_millis(wait_ms)))
}

#[test]
fn late_answer_leaves_the_check_due_soon() {
    let site = fake_site(|_| {
        std::thread::sleep(Duration::from_millis(1_500));
        (200, vec![], b"9.0.0".to_vec())
    });
    let dir = TempDir::new("update-late");
    let file = dir.0.join("update-check.json");
    std::fs::write(&file, "{\"checked\":1000,\"newest\":\"0.2.5\"}\n").unwrap();
    let now = 1000.0 + CHECK_EVERY;
    assert_eq!(run_check(&site, &file, now, NOTICE_WAIT_MS), None);
    // The run ends here. The 4 hours did not start again; only the try is saved.
    let saved = load_check(&file);
    assert_eq!(
        saved,
        Check {
            checked: 1000.0,
            newest: "0.2.5".into(),
            tried: now,
        }
    );
    assert!(!due(&saved, now + 60.0));
    assert!(due(&saved, now + RETRY_AFTER));
}

#[test]
fn answer_in_time_starts_the_four_hours() {
    let site = fake_site(|_| (200, vec![], b"v9.0.0\n".to_vec()));
    let dir = TempDir::new("update-in-time");
    let file = dir.0.join("update-check.json");
    std::fs::write(&file, "{\"newest\":\"\",\"tried\":100}\n").unwrap();
    assert_eq!(
        run_check(&site, &file, 1000.0, 5_000).as_deref(),
        Some("9.0.0")
    );
    let saved = load_check(&file);
    assert_eq!(
        saved,
        Check {
            checked: 1000.0,
            newest: "9.0.0".into(),
            tried: 0.0,
        }
    );
    // The file has the shape older builds write.
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "{\"checked\":1000,\"newest\":\"9.0.0\"}\n"
    );
    assert!(!due(&saved, 1000.0 + RETRY_AFTER));
    assert!(!due(&saved, 1000.0 + CHECK_EVERY - 1.0));
    assert!(due(&saved, 1000.0 + CHECK_EVERY));
}

#[test]
fn failed_check_retries_after_ten_minutes() {
    // Nothing listens on this port: the connection is refused.
    let refused = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())
    };
    let dir = TempDir::new("update-refused");
    let file = dir.0.join("update-check.json");
    assert_eq!(run_check(&refused, &file, 1000.0, 5_000), None);
    let saved = load_check(&file);
    assert_eq!(saved.checked, 0.0);
    assert_eq!(saved.tried, 1000.0);
    // The next runs in the 10 minutes do not ask.
    let site = refused.clone();
    let (_, asking) = begin_check(file.clone(), 1000.0 + 60.0, || Some(site));
    assert!(asking.is_none());
    // After 10 minutes, a run asks again.
    let site = refused.clone();
    let (_, asking) = begin_check(file.clone(), 1000.0 + RETRY_AFTER, || Some(site));
    assert!(asking.is_some());
    assert_eq!(load_check(&file).tried, 1000.0 + RETRY_AFTER);
}

#[test]
fn clock_back_asks_again() {
    let site = fake_site(|_| (200, vec![], b"9.0.0".to_vec()));
    let dir = TempDir::new("update-clock");
    let file = dir.0.join("update-check.json");
    std::fs::write(
        &file,
        "{\"checked\":5000,\"newest\":\"0.2.5\",\"tried\":6000}\n",
    )
    .unwrap();
    assert_eq!(
        run_check(&site, &file, 1000.0, 5_000).as_deref(),
        Some("9.0.0")
    );
    assert_eq!(load_check(&file).checked, 1000.0);
}

#[test]
fn bad_site_keeps_the_saved_notice() {
    let dir = TempDir::new("update-bad-site");
    let file = dir.0.join("update-check.json");
    let old = "{\"checked\":1000,\"newest\":\"9.0.0\"}\n";
    std::fs::write(&file, old).unwrap();
    let (last, asking) = begin_check(file.clone(), 1000.0 + CHECK_EVERY, || None);
    // The saved newest version still shows, nothing is asked or written.
    assert_eq!(last.newest, "9.0.0");
    assert!(asking.is_none());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), old);
}

#[test]
fn answer_with_no_version_retries_after_ten_minutes() {
    let site = fake_site(|_| (404, vec![], b"not here".to_vec()));
    let dir = TempDir::new("update-no-version");
    let file = dir.0.join("update-check.json");
    assert_eq!(run_check(&site, &file, 1000.0, 5_000), None);
    let saved = load_check(&file);
    assert_eq!(saved.checked, 0.0);
    assert_eq!(saved.tried, 1000.0);
    assert!(!due(&saved, 1000.0 + 60.0));
    assert!(due(&saved, 1000.0 + RETRY_AFTER));
}
