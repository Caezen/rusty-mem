//! What is not to be recorded: chats in certain folders, uses of certain tools and certain
//! commands, as `config.json` says, and always the chats other memory tools run for
//! themselves. Where the file does not say clearly what to leave out, nothing is recorded.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::Value;

use crate::project::norm;

const FOLDERS: &str = "exclude_projects";
const TOOLS: &str = "exclude_tools";
const COMMANDS: &str = "exclude_commands";

/// claude-mem has `claude` watch each chat from a folder of this name in its data folder.
const OBSERVER: &str = "observer-sessions";

#[derive(Debug)]
pub struct Exclusions {
    folders: Vec<Regex>,
    tools: Vec<Regex>,
    commands: Vec<Regex>,
    /// What the user meant to exclude is not known, so nothing is to be recorded.
    pub unknown: bool,
}

/// What is left out whatever `config.json` says.
impl Default for Exclusions {
    fn default() -> Exclusions {
        let mut folders = vec![folder_pattern(&format!("**/.claude-mem/{OBSERVER}"))];
        // Where claude-mem's data has been moved to.
        let moved = env::var_os("CLAUDE_MEM_DATA_DIR").map(PathBuf::from);
        if let Some(moved) = moved.filter(|dir| dir.is_absolute()) {
            let at = regex::escape(&norm(&moved.join(OBSERVER)));
            folders.push(pattern(&format!("^{at}(?:/.*)?$")));
        }
        Exclusions {
            folders,
            tools: Vec::new(),
            commands: Vec::new(),
            unknown: false,
        }
    }
}

impl Exclusions {
    /// Adds what a `config.json` says to leave out, and returns what is wrong with it.
    pub fn read(&mut self, settings: &Value, home: Option<&Path>) -> Vec<String> {
        let mut problems = Vec::new();
        // A misspelt name would otherwise be passed over without a word.
        for name in settings.as_object().into_iter().flat_map(|all| all.keys()) {
            if name.starts_with("exclude") && ![FOLDERS, TOOLS, COMMANDS].contains(&name.as_str()) {
                problems.push(format!("{name} is not a setting"));
            }
        }
        for written in list(settings, FOLDERS, &mut problems) {
            match folder(written, home) {
                Some(found) => self.folders.push(found),
                None => problems.push(format!(
                    "{FOLDERS}: {written:?} is not an absolute path or one under ~"
                )),
            }
        }
        for written in list(settings, TOOLS, &mut problems) {
            self.tools.push(whole(written));
        }
        for written in list(settings, COMMANDS, &mut problems) {
            self.commands.push(whole(written.trim()));
        }
        self.unknown |= !problems.is_empty();
        problems
    }

    /// Whether a chat in this folder is left out: it, or a folder above it, is excluded.
    pub fn folder(&self, folder: &Path) -> bool {
        let matches = |path: &Path| {
            let path = norm(path);
            self.folders.iter().any(|f| f.is_match(&path))
        };
        // As it was written, and where any links in it lead.
        matches(folder) || fs::canonicalize(folder).is_ok_and(|real| matches(&real))
    }

    pub fn tool(&self, name: &str) -> bool {
        self.tools.iter().any(|tool| tool.is_match(name))
    }

    /// Whether the whole of a command is one to leave out.
    pub fn command(&self, command: &str) -> bool {
        let command = command.trim();
        self.commands.iter().any(|c| c.is_match(command))
    }
}

/// The entries of a list of texts that are not empty; anything else is a problem.
fn list<'a>(settings: &'a Value, name: &str, problems: &mut Vec<String>) -> Vec<&'a str> {
    let entries = match &settings[name] {
        Value::Null => return Vec::new(),
        Value::Array(entries) => entries
            .iter()
            .map(|entry| entry.as_str().filter(|text| !text.trim().is_empty()))
            .collect::<Option<Vec<_>>>(),
        _ => None,
    };
    entries.unwrap_or_else(|| {
        problems.push(format!("{name} is not a list of texts"));
        Vec::new()
    })
}

fn pattern(regex: &str) -> Regex {
    Regex::new(regex).expect("escaped pattern")
}

/// A tool or command, with `*` for anything, in any case.
fn whole(written: &str) -> Regex {
    let any = regex::escape(written).replace(r"\*", ".*");
    pattern(&format!("(?is)^{any}$"))
}

/// A folder as written in `config.json`; `None` if it could name none.
fn folder(written: &str, home: Option<&Path>) -> Option<Regex> {
    let path = match written.strip_prefix('~') {
        Some("") => home?.to_path_buf(),
        Some(rest) => home?.join(rest.strip_prefix(['/', '\\'])?),
        None => PathBuf::from(written),
    };
    let normed = norm(&path);
    let anywhere = normed == "**" || normed.starts_with("**/");
    let dotted = normed.split('/').any(|part| part == "." || part == "..");
    ((anywhere || path.is_absolute()) && !dotted).then(|| folder_pattern(&normed))
}

/// Matches the folder and everything below it. `*` stands for part of one name and `**`
/// for any number of folders.
fn folder_pattern(folder: &str) -> Regex {
    let mut out = String::from("^");
    for (at, part) in folder.trim_end_matches('/').split('/').enumerate() {
        match (at, part) {
            (0, "**") => out += "[^/]*(?:/[^/]*)*",
            (_, "**") => out += "(?:/[^/]*)*",
            _ => {
                if at > 0 {
                    out.push('/');
                }
                out += &regex::escape(part).replace(r"\*", "[^/]*");
            }
        }
    }
    out += "(?:/.*)?$";
    pattern(&out)
}
