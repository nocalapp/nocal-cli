//! Private files (port of `src/private-file.ts`): mode 0600 in a 0700
//! folder, written to a temp file and renamed, and a cross-process lock
//! file with the same protocol as the TS CLI, so both can run side by side.

use crate::errors::{CliError, Result, plain_error};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Random-looking hex for temp file names. The temp file is opened with
/// O_EXCL, so the name needs to be unique, not secret.
pub fn random_hex(bytes: usize) -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    while out.len() < bytes * 2 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        hasher.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out.truncate(bytes * 2);
    out
}

fn io_error(err: io::Error) -> CliError {
    plain_error(err.to_string())
}

/// Write JSON as `JSON.stringify(data, null, 2)` plus a newline.
pub fn write_private_json(path: &Path, data: &serde_json::Value) -> Result<()> {
    let mut text = crate::js::stringify_pretty(data);
    text.push('\n');
    write_private_text(path, text.as_bytes())
}

/// Write bytes to a file only this user can read: a new temp file next to
/// it (O_EXCL, 0600), then a rename, so a crash never leaves half a file.
pub fn write_private_text(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    make_dir(dir).map_err(io_error)?;
    secure_directory(dir)?;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", random_hex(8)));
    let tmp = dir.join(name);
    let result = (|| -> io::Result<()> {
        let mut file = create_new(&tmp)?;
        file.write_all(data)?;
        file.sync_all().ok();
        drop(file);
        set_mode(&tmp, 0o600)?;
        replace(&tmp, path)
    })();
    if let Err(err) = result {
        let _ = fs::remove_file(&tmp);
        return Err(io_error(err));
    }
    Ok(())
}

/// `ensurePrivateDir`: make the folder with mode 0700, refuse a link or a
/// folder another user owns, and tighten a looser mode to 0700.
pub fn ensure_private_dir(dir: &Path) -> Result<()> {
    make_dir(dir).map_err(io_error)?;
    let info = fs::symlink_metadata(dir).map_err(io_error)?;
    if !info.is_dir() {
        return Err(plain_error(format!("{} is not a folder.", dir.display())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // SAFETY: getuid has no preconditions.
        if info.uid() != unsafe { libc::getuid() } {
            return Err(plain_error(format!(
                "{} belongs to another user.",
                dir.display()
            )));
        }
        if info.mode() & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(io_error)?;
        }
    }
    Ok(())
}

fn create_new(path: &Path) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn make_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// If our folder is open to group or other writes, close it. If someone
/// else owns it and others can write to it, refuse.
#[cfg(unix)]
fn secure_directory(dir: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let info = fs::metadata(dir).map_err(io_error)?;
    if info.mode() & 0o022 == 0 {
        return Ok(());
    }
    // SAFETY: getuid has no preconditions and cannot fail.
    if info.uid() == unsafe { libc::getuid() } {
        return set_mode(dir, 0o700).map_err(io_error);
    }
    Err(plain_error(format!(
        "The credentials directory {} is owned by another user and others can write to it. Set NOCAL_CONFIG_DIR to a private directory.",
        dir.display()
    )))
}

#[cfg(not(unix))]
fn secure_directory(_dir: &Path) -> Result<()> {
    Ok(())
}

/// Rename, with retries on Windows, where a scanner can hold the file.
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err)
                if cfg!(windows)
                    && attempt < 5
                    && err.kind() == io::ErrorKind::PermissionDenied =>
            {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(50 * attempt));
            }
            Err(err) => return Err(err),
        }
    }
}

const LOCK_STALE: Duration = Duration::from_secs(10);
const LOCK_WAIT: Duration = Duration::from_secs(15);

fn age_of(path: &Path) -> Option<Duration> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    Some(
        SystemTime::now()
            .duration_since(modified)
            .unwrap_or_default(),
    )
}

/// Remove a stale lock. A waiter first takes `<lock>.takeover` with O_EXCL;
/// only its holder checks the age again and deletes.
fn take_over_stale_lock(lock: &Path) -> io::Result<()> {
    let mut name = lock.as_os_str().to_os_string();
    name.push(".takeover");
    let takeover = PathBuf::from(name);
    match create_new(&takeover) {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            if age_of(&takeover).is_some_and(|a| a > LOCK_STALE) {
                let _ = fs::remove_file(&takeover);
            }
            return Ok(());
        }
        Err(err) => return Err(err),
    }
    if age_of(lock).is_some_and(|a| a > LOCK_STALE) {
        let _ = fs::remove_file(lock);
    }
    let _ = fs::remove_file(&takeover);
    Ok(())
}

/// Run `f` while holding `<path>.lock`.
pub fn with_file_lock<T>(path: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    let lock = PathBuf::from(name);
    make_dir(path.parent().unwrap_or(Path::new("."))).map_err(io_error)?;
    let start = std::time::Instant::now();
    let mut attempt: u32 = 0;
    loop {
        match create_new(&lock) {
            Ok(mut file) => {
                let _ = file.write_all(std::process::id().to_string().as_bytes());
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(io_error(err)),
        }
        if age_of(&lock).is_some_and(|a| a > LOCK_STALE) {
            take_over_stale_lock(&lock).map_err(io_error)?;
            continue;
        }
        if start.elapsed() > LOCK_WAIT {
            return Err(plain_error(format!(
                "Another nocal process holds {}. Try again. If no nocal process is running, delete that file.",
                lock.display()
            )));
        }
        std::thread::sleep(Duration::from_millis((10u64 << attempt.min(5)).min(200)));
        attempt += 1;
    }
    let result = f();
    let _ = fs::remove_file(&lock);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nocal-test-{name}-{}", random_hex(6)));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn writes_private_file_and_replaces() {
        let dir = temp_dir("private");
        let path = dir.join("sub").join("f.json");
        write_private_json(&path, &serde_json::json!({"a": [1], "b": {}})).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\n  \"a\": [\n    1\n  ],\n  \"b\": {}\n}\n"
        );
        write_private_text(&path, b"x").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "x");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        // No temp files left.
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lock_is_released_and_stale_lock_taken_over() {
        let dir = temp_dir("lock");
        let path = dir.join("credentials.json");
        let value = with_file_lock(&path, || Ok(7)).unwrap();
        assert_eq!(value, 7);
        assert!(!dir.join("credentials.json.lock").exists());
        // A stale lock (older than 10 s) is taken over.
        let lock = dir.join("credentials.json.lock");
        fs::write(&lock, "1").unwrap();
        let old = SystemTime::now() - Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(with_file_lock(&path, || Ok(1)).unwrap(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn random_hex_has_length() {
        assert_eq!(random_hex(8).len(), 16);
        assert_eq!(random_hex(4).len(), 8);
    }
}
