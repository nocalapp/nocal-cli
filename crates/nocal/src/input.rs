//! Read a file or stdin (`-`) for `--file` and `--input` (port of `src/input.ts`).

use crate::errors::{Result, usage_error};
use std::io::Read;

/// A whole file as UTF-8, or stdin when `source` is "-".
pub fn read_text_input(source: &str, flag: &str) -> Result<String> {
    let bytes = read_bytes_input(source, flag)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn read_bytes_input(source: &str, flag: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if source == "-" {
        std::io::stdin().lock().read_to_end(&mut bytes).ok();
        return Ok(bytes);
    }
    std::fs::read(source).map_err(|e| {
        usage_error(format!(
            "Could not read {flag} file {source}: {}",
            node_message(&e, "open", source)
        ))
    })
}

/// An OS error as Node words it: `ENOENT: no such file or directory, open 'x'`.
pub fn node_message(e: &std::io::Error, syscall: &str, path: &str) -> String {
    use std::io::ErrorKind::*;
    let (code, text) = match e.kind() {
        NotFound => ("ENOENT", "no such file or directory"),
        PermissionDenied => ("EACCES", "permission denied"),
        AlreadyExists => ("EEXIST", "file already exists"),
        IsADirectory => ("EISDIR", "illegal operation on a directory"),
        NotADirectory => ("ENOTDIR", "not a directory"),
        _ => return e.to_string(),
    };
    if code == "EISDIR" && syscall == "open" {
        // Node's readFile of a folder fails on read, with no path.
        return format!("{code}: {text}, read");
    }
    format!("{code}: {text}, {syscall} '{path}'")
}
