//! What `install` notes for `uninstall`, in `<data folder>/install.json`: the Claude Code
//! profiles that use the one program, and whether its folder was made for it.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::settings::{self, Settings};
use crate::project::folder_key;

pub(super) const FILE: &str = "install.json";

#[derive(Default)]
pub(super) struct Record {
    /// Claude Code's folder of each profile.
    pub profiles: Vec<PathBuf>,
    pub made_folder: Option<PathBuf>,
}

impl Record {
    pub fn read(data: &Path) -> Result<Record, String> {
        let file = data.join(FILE);
        let wrong = |why: String| format!("{}: {why}; nothing was changed", file.display());
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Record::default()),
            Err(e) => return Err(wrong(e.to_string())),
        };
        let value: Value = serde_json::from_slice(&bytes).map_err(|e| wrong(e.to_string()))?;
        let path = |value: &Value| value.as_str().map(PathBuf::from);
        let profiles = value["profiles"].as_array().into_iter().flatten();
        Ok(Record {
            profiles: profiles.filter_map(path).collect(),
            made_folder: path(&value["made_folder"]),
        })
    }

    pub fn save(&self, data: &Path) -> Result<(), String> {
        let value = json!({"profiles": self.profiles, "made_folder": self.made_folder});
        settings::replace(&data.join(FILE), format!("{value:#}\n").as_bytes())
    }

    pub fn add(&mut self, profile: &Path) {
        self.remove(profile);
        self.profiles.push(profile.to_path_buf());
    }

    pub fn remove(&mut self, profile: &Path) {
        let gone = folder_key(profile);
        self.profiles.retain(|known| folder_key(known) != gone);
    }

    /// The other profiles that still run the program from their hooks, or might.
    pub fn others(&self, profile: &Path) -> Vec<PathBuf> {
        let own = folder_key(profile);
        self.profiles
            .iter()
            .filter(|known| folder_key(known) != own)
            // Settings that cannot be read may still have them.
            .filter(|known| Settings::read(known).map_or(true, |found| !found.ours().is_empty()))
            .cloned()
            .collect()
    }
}
