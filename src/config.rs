//! Optional settings: `<data folder>/config.json`, and Claude Code's own settings for where
//! memory notes are and whether it keeps any.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::exclude::Exclusions;
use crate::paths;

#[derive(Debug, Default)]
pub struct Config {
    /// Folders of Markdown notes to search as well as Claude Code's memory folders.
    pub extra_note_folders: Vec<PathBuf>,
    /// Claude Code's `autoMemoryDirectory`.
    pub auto_memory: Option<PathBuf>,
    /// Claude Code's `autoMemoryEnabled` is `false`.
    pub auto_memory_off: bool,
    /// The model that writes summaries, if not the default; see `model`.
    pub model: Option<String>,
    /// Where `claude` is, if it is not to be looked for on the `PATH`.
    pub claude_path: Option<PathBuf>,
    /// What this PC is called in the names of its chat files.
    pub machine_name: Option<String>,
    /// How many backups to keep, if not the default; see `backups`.
    pub backups: Option<usize>,
    /// `backups` was not a number, so none is to be pruned.
    pub backups_unread: bool,
    /// `file_history` is `false`: nothing is told as a file is read.
    pub file_history_off: bool,
    /// `as_it_goes` is `false`: a chat is summarised only when it ends or compacts.
    pub as_it_goes_off: bool,
    /// What is not to be recorded.
    pub exclude: Exclusions,
    /// What was wrong, to be shown and logged.
    pub problems: Vec<String>,
    /// A settings file could not be understood, so the folders it names are not known.
    pub unread: bool,
    /// That file was Claude Code's `settings.json`.
    pub settings_unread: bool,
}

/// Turns summaries off when given as the model.
pub const NO_MODEL: &str = "none";

/// The settings, or the defaults where a file is missing or cannot be understood.
pub fn load(data_dir: &Path) -> Config {
    load_for(data_dir, paths::projects_dir().as_deref())
}

/// `load` for a projects folder already known. `settings.json` is beside it, wherever it
/// has been put.
pub fn load_for(data_dir: &Path, projects_dir: Option<&Path>) -> Config {
    let claude = projects_dir.and_then(Path::parent);
    let home = paths::home_dir();
    load_from(data_dir, claude, home.as_deref())
}

fn load_from(data_dir: &Path, claude_dir: Option<&Path>, home: Option<&Path>) -> Config {
    let mut config = Config::default();
    let file = data_dir.join("config.json");
    let value = config.read(&file);
    // What a `config.json` that cannot be read asks to exclude is not known either.
    config.exclude.unknown = config.unread;
    if let Some(value) = value {
        for problem in config.exclude.read(&value, home) {
            config
                .problems
                .push(format!("{}: {problem}", file.display()));
        }
        match &value["extra_note_folders"] {
            Value::Null => {}
            Value::Array(folders) if folders.iter().all(Value::is_string) => {
                for folder in folders.iter().filter_map(Value::as_str) {
                    if let Some(folder) = config.folder(&file, folder, home) {
                        config.extra_note_folders.push(folder);
                    }
                }
            }
            _ => config.broken(&file, "extra_note_folders is not a list of folders"),
        }
        match &value["backups"] {
            Value::Null => {}
            number => match number.as_u64() {
                Some(number) => config.backups = Some(number as usize),
                None => {
                    let file = file.display();
                    let why = format!("{file}: backups is not a number; none will be removed");
                    config.problems.push(why);
                    config.backups_unread = true;
                }
            },
        }
        config.file_history_off = match &value["file_history"] {
            Value::Null => false,
            Value::Bool(on) => !on,
            // Perhaps meant as off; less is told that way.
            _ => {
                let file = file.display();
                let why = format!("{file}: file_history is not true or false; taken as false");
                config.problems.push(why);
                true
            }
        };
        config.exclude.output_off = match &value["command_output"] {
            Value::Null => false,
            Value::Bool(on) => !on,
            // Perhaps meant as off; less is stored that way.
            _ => {
                let file = file.display();
                let why = format!("{file}: command_output is not true or false; taken as false");
                config.problems.push(why);
                true
            }
        };
        let text = |name: &str| value[name].as_str().filter(|text| !text.is_empty());
        config.model = text("model").map(str::to_string);
        config.machine_name = text("machine_name").map(str::to_string);
        config.as_it_goes_off = match &value["as_it_goes"] {
            Value::Null => false,
            Value::Bool(on) => !on,
            // Perhaps meant as off, such as `"false"`; less is sent that way.
            _ => {
                let file = file.display();
                let why = format!("{file}: as_it_goes is not true or false; taken as false");
                config.problems.push(why);
                true
            }
        };
        if let Some(path) = text("claude_path") {
            config.claude_path = config.folder(&file, path, home);
        }
    }
    if let Some(claude_dir) = claude_dir {
        config.claude_settings(claude_dir, home);
    }
    config
}

/// Only what Claude Code's `settings.json` says.
pub fn claude_only(claude_dir: &Path) -> Config {
    let mut config = Config::default();
    config.claude_settings(claude_dir, paths::home_dir().as_deref());
    config
}

impl Config {
    /// The number of backups kept; 0 turns the daily one off.
    pub fn backups(&self) -> usize {
        self.backups.unwrap_or(7)
    }

    pub fn model(&self) -> &str {
        self.model.as_deref().unwrap_or("sonnet")
    }

    fn claude_settings(&mut self, claude_dir: &Path, home: Option<&Path>) {
        let file = claude_dir.join("settings.json");
        let unread = std::mem::replace(&mut self.unread, false);
        let value = self.read(&file);
        self.settings_unread = self.unread;
        self.unread |= unread;
        if let Some(value) = value {
            if let Some(folder) = value["autoMemoryDirectory"].as_str() {
                self.auto_memory = self.folder(&file, folder, home);
            }
            self.auto_memory_off = value["autoMemoryEnabled"].as_bool() == Some(false);
        }
    }

    /// The JSON object in a file; `None` if there is no file or it is not one.
    fn read(&mut self, file: &Path) -> Option<Value> {
        let bytes = match fs::read(file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return None,
            Err(e) => {
                self.broken(file, &e.to_string());
                return None;
            }
        };
        // Some Windows editors add a byte order mark.
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        match serde_json::from_slice::<Value>(bytes) {
            Ok(value) if value.is_object() => Some(value),
            _ => {
                self.broken(file, "not a JSON object");
                None
            }
        }
    }

    fn broken(&mut self, file: &Path, why: &str) {
        self.unread = true;
        self.problems
            .push(format!("{}: {why}; ignored", file.display()));
    }

    /// A folder as written in a file: absolute, or under the home folder as `~`.
    fn folder(&mut self, file: &Path, written: &str, home: Option<&Path>) -> Option<PathBuf> {
        let under_home = match written.strip_prefix('~') {
            Some("") => Some(""),
            Some(rest) => rest.strip_prefix(['/', '\\']),
            None => None,
        };
        let folder = match (under_home, home) {
            (Some(""), Some(home)) => home.to_path_buf(),
            (Some(rest), Some(home)) => home.join(rest),
            _ => PathBuf::from(written),
        };
        // A relative folder would depend on where the program happens to run.
        if folder.is_absolute() {
            return Some(folder);
        }
        self.problems.push(format!(
            "{}: {written} is not an absolute path; ignored",
            file.display()
        ));
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(data: &Path, claude: Option<&Path>, home: Option<&Path>) -> Config {
        load_from(data, claude, home)
    }

    #[test]
    fn bad_config_uses_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let missing = read(dir.path(), None, None);
        assert!(missing.extra_note_folders.is_empty() && missing.problems.is_empty());
        assert!(!missing.unread);
        let file = dir.path().join("config.json");
        for bad in [
            &b""[..],
            b"{",
            b"[1]",
            b"\xff",
            b"{\"extra_note_folders\": 3}",
            b"{\"extra_note_folders\": [1]}",
        ] {
            std::fs::write(&file, bad).unwrap();
            let config = read(dir.path(), None, None);
            assert!(config.extra_note_folders.is_empty(), "{bad:?}");
            assert!(config.unread, "{bad:?}");
            // A setting of the wrong kind is not a file that cannot be read.
            let listed = bad.starts_with(b"{\"extra");
            assert_eq!(config.exclude.unknown, !listed, "{bad:?}");
            assert!(!config.settings_unread, "{bad:?}");
            assert_eq!(config.problems.len(), 1, "{bad:?}");
            assert!(config.problems[0].contains("config.json"), "{bad:?}");
        }
    }

    #[test]
    fn folders_are_read_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("notes");
        let home = dir.path().join("home");
        let listed = serde_json::json!([folder, "~", "~/diary", "relative/notes"]);
        let text = serde_json::json!({ "extra_note_folders": listed }).to_string();
        // Some Windows editors add a byte order mark.
        std::fs::write(dir.path().join("config.json"), format!("\u{feff}{text}")).unwrap();
        let config = read(dir.path(), None, Some(&home));
        assert_eq!(
            config.extra_note_folders,
            [folder, home.clone(), home.join("diary")]
        );
        assert!(!config.unread);
        assert_eq!(config.problems.len(), 1);
        assert!(config.problems[0].contains("relative/notes"));
    }

    #[test]
    fn summary_settings_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        let plain = read(dir.path(), None, None);
        assert_eq!(plain.model(), "sonnet");
        assert!(plain.claude_path.is_none() && plain.machine_name.is_none());
        assert!(!plain.as_it_goes_off);
        let claude = dir.path().join("claude");
        let text = serde_json::json!({ "model": "haiku", "machine_name": "desk",
            "claude_path": claude, "as_it_goes": false });
        std::fs::write(&file, text.to_string()).unwrap();
        let set = read(dir.path(), None, None);
        assert_eq!(set.model(), "haiku");
        assert_eq!(set.machine_name.as_deref(), Some("desk"));
        assert_eq!(set.claude_path, Some(claude));
        assert!(set.as_it_goes_off);
    }

    #[test]
    fn auto_memory_folder_comes_from_claude_settings() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("claude");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&claude).unwrap();
        let file = claude.join("settings.json");
        let auto = |text: String| {
            std::fs::write(&file, text).unwrap();
            read(dir.path(), Some(&claude), Some(&home))
        };
        let set = |value: &str| serde_json::json!({ "autoMemoryDirectory": value }).to_string();
        assert_eq!(auto("{}".into()).auto_memory, None);
        assert_eq!(auto(set("~/memory")).auto_memory, Some(home.join("memory")));
        let absolute = dir.path().join("shared");
        let found = auto(set(&absolute.to_string_lossy()));
        assert_eq!(found.auto_memory, Some(absolute));
        let relative = auto(set("memory"));
        assert!(relative.auto_memory.is_none() && relative.problems.len() == 1);
        let broken = auto("{".into());
        assert!(broken.unread && broken.problems[0].contains("settings.json"));
        assert!(broken.settings_unread && !broken.exclude.unknown);
    }
}
