//! Optional settings, read from `<data folder>/config.json`.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Default)]
pub struct Config {
    /// Folders of Markdown notes to search as well as Claude Code's memory folders.
    pub extra_note_folders: Vec<PathBuf>,
}

/// The settings, or the defaults if the file is missing or cannot be understood.
pub fn load(data_dir: &Path) -> Config {
    let bytes = fs::read(data_dir.join("config.json")).unwrap_or_default();
    // Some Windows editors add a byte order mark.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let value: Value = serde_json::from_slice(bytes).unwrap_or_default();
    let folders = value["extra_note_folders"].as_array().into_iter().flatten();
    Config {
        extra_note_folders: folders
            .filter_map(Value::as_str)
            .map(PathBuf::from)
            // A relative folder would depend on where the program happens to run.
            .filter(|folder| folder.is_absolute())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_config_uses_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).extra_note_folders.is_empty());
        let file = dir.path().join("config.json");
        for bad in [
            &b""[..],
            b"{",
            b"[1]",
            b"\xff",
            b"{\"extra_note_folders\": 3}",
            b"{\"extra_note_folders\": [1, \"relative/notes\"]}",
        ] {
            std::fs::write(&file, bad).unwrap();
            assert!(load(dir.path()).extra_note_folders.is_empty(), "{bad:?}");
        }
    }

    #[test]
    fn folders_are_read_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("notes");
        let text = serde_json::json!({"extra_note_folders": [folder]}).to_string();
        // Some Windows editors add a byte order mark.
        std::fs::write(dir.path().join("config.json"), format!("\u{feff}{text}")).unwrap();
        assert_eq!(load(dir.path()).extra_note_folders, [folder]);
    }
}
