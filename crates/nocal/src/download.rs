//! `--output` for `nocal api` and generated downloads: stream to a temp file
//! next to the target, then rename.

use crate::errors::{CliError, Result, strip_control, usage_error};
use crate::http::{ApiResponse, read_error};
use crate::output::{Output, write_stdout};
use serde_json::json;
use std::io::{Read, Write};
use std::path::Path;

/// Write a successful response body for `--output`.
///
/// - `-`: the bytes go to stdout. Nothing else is printed.
/// - A path: a temp file in the same folder, renamed once the whole body
///   has arrived. Prints `{"path","bytes"}`.
pub fn write_download(out: &Output, path: &str, response: ApiResponse) -> Result<()> {
    let origin = url::Url::parse(&response.url)
        .map(|u| crate::http::origin_of(&u))
        .unwrap_or_default();
    let mut source: Box<dyn Read> = match response.stream {
        Some(stream) => stream,
        None => Box::new(std::io::Cursor::new(
            response.bytes.unwrap_or_else(|| response.text.into_bytes()),
        )),
    };
    if path == "-" {
        each_chunk(&mut source, &origin, |chunk| {
            write_stdout(chunk);
            Ok(())
        })?;
        return Ok(());
    }
    let target = Path::new(path);
    let dir = target.parent().map(normalize).unwrap_or_default();
    let base = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = dir.join(format!(
        ".{base}.{}.{}.part",
        std::process::id(),
        crate::private_file::random_hex(4)
    ));
    let write_failed = |e: &std::io::Error, syscall: &str, p: &str| {
        usage_error(format!(
            "Could not write --output file {path}: {}",
            crate::input::node_message(e, syscall, p)
        ))
    };
    let temp_text = temp.to_string_lossy().into_owned();
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|e| write_failed(&e, "open", &temp_text))?;
    let mut bytes: u64 = 0;
    let result: Result<()> = (|| {
        each_chunk(&mut source, &origin, |chunk| {
            bytes += chunk.len() as u64;
            file.write_all(chunk)
                .map_err(|e| write_failed(&e, "write", &temp_text))
        })?;
        file.flush()
            .map_err(|e| write_failed(&e, "write", &temp_text))?;
        std::fs::rename(&temp, target).map_err(|e| {
            usage_error(format!(
                "Could not write --output file {path}: {}",
                rename_message(&e, &temp_text, path)
            ))
        })
    })();
    if let Err(err) = result {
        drop(file);
        let _ = std::fs::remove_file(&temp);
        return Err(err);
    }
    let data = json!({"path": path, "bytes": bytes});
    out.result(&data, |_| {
        format!("Wrote {bytes} bytes to {}.", strip_control(path))
    });
    Ok(())
}

fn rename_message(e: &std::io::Error, from: &str, to: &str) -> String {
    let simple = crate::input::node_message(e, "rename", from);
    if simple.contains(", rename '") {
        format!("{simple} -> '{to}'")
    } else {
        simple
    }
}

/// Read `source` in 64 KiB chunks and hand each one to `handle`. A read
/// error is a network error for `origin`.
pub fn each_chunk(
    source: &mut dyn Read,
    origin: &str,
    mut handle: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match source.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err::<(), CliError>(read_error(origin, &e)),
        };
        handle(&buf[..n])?;
    }
}

/// Node's `path.join` of a folder: `.` parts dropped and `..` resolved
/// where it can be, so `./x` writes its temp file as `.x...part`.
fn normalize(path: &Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Node's `path.join` uses the host's separator: `a\b\.f.part` on Windows.
    #[test]
    fn temp_folder_matches_node_join() {
        let native = |p: &str| p.replace('/', std::path::MAIN_SEPARATOR_STR);
        let dir = |p: &str| {
            Path::new(p)
                .parent()
                .map(normalize)
                .unwrap_or_default()
                .join(".f.part")
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(dir("f"), native(".f.part"));
        assert_eq!(dir("./f"), native(".f.part"));
        assert_eq!(dir("a/./b/f"), native("a/b/.f.part"));
        assert_eq!(dir("a/../b/f"), native("b/.f.part"));
        assert_eq!(dir("../f"), native("../.f.part"));
        assert_eq!(dir("/tmp/f"), native("/tmp/.f.part"));
    }
}
