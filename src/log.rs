//! A size-capped local log. Hooks print nothing, so this is where errors go.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::paths::{create_private_dir, private_file};

const FILE: &str = "rusty-mem.log";
const CAP: u64 = 256 * 1024;

/// Appends one line to the log. Never fails and never panics.
pub fn write(dir: &Path, msg: &str) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let line = format!("{secs} {msg}\n");
    let path = dir.join(FILE);
    let len = fs::metadata(&path).map_or(0, |m| m.len());
    let restart = len + line.len() as u64 > CAP;
    let _ = create_private_dir(dir);
    let file = private_file()
        .create(true)
        .write(true)
        .append(!restart)
        .truncate(restart)
        .open(&path);
    if let Ok(mut file) = file {
        let bytes = line.as_bytes();
        let _ = file.write_all(&bytes[..bytes.len().min(CAP as usize)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_restarts_when_over_cap() {
        let dir = tempfile::tempdir().unwrap();
        let filler = "x".repeat(1000);
        for _ in 0..300 {
            write(dir.path(), &filler);
        }
        write(dir.path(), "the last line");
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(text.len() as u64 <= CAP);
        assert!(text.ends_with("the last line\n"));
    }

    #[test]
    fn log_ignores_unwritable_dir() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-folder");
        std::fs::write(&file, "data").unwrap();
        write(&file, "dropped");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "data");
    }
}
