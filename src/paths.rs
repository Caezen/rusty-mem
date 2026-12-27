//! Where Rusty-Mem keeps its local data.

use std::env;
use std::path::PathBuf;

/// `RUSTY_MEM_DATA_DIR` if set, else the platform's local data folder.
pub fn data_dir() -> Option<PathBuf> {
    let var = |name| {
        env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = var("RUSTY_MEM_DATA_DIR") {
        return Some(dir);
    }
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")?
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support")
    } else {
        match var("XDG_DATA_HOME") {
            Some(dir) => dir,
            None => var("HOME")?.join(".local/share"),
        }
    };
    Some(base.join("rusty-mem"))
}
