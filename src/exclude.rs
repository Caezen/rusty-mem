//! What is not to be recorded: chats in certain folders, uses of certain tools and certain
//! commands, as `config.json` says, and always the chats other memory tools run for
//! themselves. Where the file does not say clearly what to leave out, nothing is recorded.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use regex::Regex;
use serde_json::Value;

use crate::project::norm;

const FOLDERS: &str = "exclude_projects";
const TOOLS: &str = "exclude_tools";
const COMMANDS: &str = "exclude_commands";

/// claude-mem has `claude` watch each chat from a folder of this name in its data folder.
const OBSERVER: &str = "observer-sessions";

/// The most characters in one entry.
const LONGEST: usize = 1000;

#[derive(Debug)]
pub struct Exclusions {
    folders: Vec<Regex>,
    tools: Vec<Regex>,
    commands: Vec<Regex>,
    /// The entries of `config.json` as they are written, to be shown.
    pub listed_folders: Vec<String>,
    pub listed_tools: Vec<String>,
    pub listed_commands: Vec<String>,
    /// Each listed folder that names one, as written and as far as it names it.
    named: Vec<(String, String)>,
    /// What the user meant to exclude is not known, so nothing is to be recorded.
    pub unknown: bool,
    /// `command_output` is `false`: what commands and web calls print is not kept.
    pub output_off: bool,
    /// The last folder asked about: a transcript names the same one line after line, and
    /// following its links each time would keep the database locked for too long.
    last: Mutex<Option<(PathBuf, bool)>>,
}

/// What is left out whatever `config.json` says.
impl Default for Exclusions {
    fn default() -> Exclusions {
        let anywhere = folder_pattern(&fold(Path::new(&format!("**/.claude-mem/{OBSERVER}"))));
        let mut folders: Vec<Regex> = anywhere.into_iter().collect();
        // Where claude-mem's data has been moved to.
        let moved = env::var_os("CLAUDE_MEM_DATA_DIR").map(PathBuf::from);
        if let Some(moved) = moved.filter(|dir| dir.is_absolute()) {
            let at = fold(&moved.join(OBSERVER));
            let through = through_links(&at);
            folders.extend([Some(at), through].into_iter().flatten().filter_map(|at| {
                // Taken as it is: a `*` in it is part of a name.
                Regex::new(&format!("^{}(?:/.*)?$", regex::escape(&at))).ok()
            }));
        }
        Exclusions {
            folders,
            tools: Vec::new(),
            commands: Vec::new(),
            listed_folders: Vec::new(),
            listed_tools: Vec::new(),
            listed_commands: Vec::new(),
            named: Vec::new(),
            unknown: false,
            output_off: false,
            last: Mutex::default(),
        }
    }
}

impl Exclusions {
    /// Adds what a `config.json` says to leave out, and returns what is wrong with it.
    pub fn read(&mut self, settings: &Value, home: Option<&Path>) -> Vec<String> {
        let mut problems = Vec::new();
        for (name, value) in settings.as_object().into_iter().flatten() {
            let known = name.to_ascii_lowercase();
            // A misspelt name would otherwise be passed over without a word.
            if !known.starts_with("exclude") {
                continue;
            }
            if ![FOLDERS, TOOLS, COMMANDS].contains(&known.as_str()) {
                problems.push(format!("{name} is not a setting"));
                continue;
            }
            for written in list(value, name, &mut problems) {
                if let Err(why) = self.add(&known, written, home) {
                    problems.push(format!("{name}: {why}"));
                }
            }
        }
        self.unknown |= !problems.is_empty();
        problems
    }

    fn add(&mut self, list: &str, written: &str, home: Option<&Path>) -> Result<(), String> {
        if written.chars().count() > LONGEST {
            return Err(format!("an entry is over {LONGEST} characters"));
        }
        let unusable = || format!("{written:?} cannot be used as a pattern");
        if list == FOLDERS {
            let path = folder(written, home)
                .ok_or_else(|| format!("{written:?} is not an absolute path or one under ~"))?;
            let through = through_links(&path);
            for path in [Some(&path), through.as_ref()].into_iter().flatten() {
                self.folders
                    .push(folder_pattern(path).ok_or_else(unusable)?);
            }
            // As far as it names one folder.
            let named: Vec<&str> = path.split('/').take_while(|p| !p.contains('*')).collect();
            if !named.is_empty() {
                self.named.push((written.to_string(), directory(&named)));
            }
            self.listed_folders.push(written.to_string());
        } else {
            let found = whole(written).ok_or_else(unusable)?;
            if list == TOOLS {
                self.tools.push(found);
                self.listed_tools.push(written.to_string());
            } else {
                self.commands.push(found);
                self.listed_commands.push(written.to_string());
            }
        }
        Ok(())
    }

    /// Listed folders that are not there. Those on a network are not looked for.
    pub fn missing(&self) -> Vec<&str> {
        self.named
            .iter()
            .filter(|(_, folder)| local(folder) && !Path::new(folder).is_dir())
            .map(|(written, _)| written.as_str())
            .collect()
    }

    /// Whether a chat in this folder is left out: it, or a folder above it, is excluded.
    pub fn folder(&self, folder: &Path) -> bool {
        // Nothing done while it is held can panic.
        let mut last = self.last.lock().unwrap_or_else(|held| held.into_inner());
        if let Some((asked, found)) = &*last
            && asked == folder
        {
            return *found;
        }
        let matches = |path: &Path| {
            let path = fold(path);
            self.folders.iter().any(|f| f.is_match(&path))
        };
        // As it was written and, if that does not match, where any links in it lead.
        let found = matches(folder)
            || local(&fold(folder)) && fs::canonicalize(folder).is_ok_and(|real| matches(&real));
        *last = Some((folder.to_path_buf(), found));
        found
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

/// The entries of a list of texts that are not empty, without the spaces around them;
/// anything else is a problem.
fn list<'a>(value: &'a Value, name: &str, problems: &mut Vec<String>) -> Vec<&'a str> {
    let entries = match value {
        Value::Null => return Vec::new(),
        Value::Array(entries) => entries
            .iter()
            .map(|entry| {
                entry
                    .as_str()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
            })
            .collect::<Option<Vec<_>>>(),
        _ => None,
    };
    entries.unwrap_or_else(|| {
        problems.push(format!("{name} is not a list of texts"));
        Vec::new()
    })
}

/// A tool or command, with `*` for anything, in any case.
fn whole(written: &str) -> Option<Regex> {
    let any = regex::escape(written).replace(r"\*", ".*");
    Regex::new(&format!("(?is)^{any}$")).ok()
}

/// A path as folders are compared: as `norm`, and in one case on macOS too.
fn fold(path: &Path) -> String {
    let path = norm(path);
    match cfg!(target_os = "macos") {
        true => path.to_lowercase(),
        false => path,
    }
}

/// A folder as written in `config.json`, ready to compare; `None` if it could name none.
fn folder(written: &str, home: Option<&Path>) -> Option<String> {
    let path = match written.strip_prefix('~') {
        Some("") => home?.to_path_buf(),
        Some(rest) => home?.join(rest.strip_prefix(['/', '\\'])?),
        None => PathBuf::from(written),
    };
    let normed = fold(&path);
    let anywhere = normed == "**" || normed.starts_with("**/");
    let dotted = normed.split('/').any(|part| part == "." || part == "..");
    ((anywhere || path.is_absolute()) && !dotted).then_some(normed)
}

/// The folder these names make. A drive or the root needs its `/`.
fn directory(names: &[&str]) -> String {
    match names {
        [root] if root.is_empty() || root.ends_with(':') => format!("{root}/"),
        _ => names.join("/"),
    }
}

/// Whether looking at a folder stays on this PC. Looking at one on a network that cannot be
/// reached takes half a minute or more, and hooks must not.
#[cfg(windows)]
pub(crate) fn local(folder: &str) -> bool {
    /// `DRIVE_REMOTE`: a mapped network drive.
    const REMOTE: u32 = 4;
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    // Anything but a drive letter is a share or a device.
    match folder.as_bytes() {
        [letter, b':'] | [letter, b':', b'/', ..] if letter.is_ascii_alphabetic() => {
            let root = [u16::from(*letter), u16::from(b':'), u16::from(b'\\'), 0];
            // SAFETY: `root` ends in a nul and outlives the call, which only reads it.
            unsafe { GetDriveTypeW(root.as_ptr()) != REMOTE }
        }
        _ => false,
    }
}

#[cfg(not(windows))]
pub(crate) fn local(_: &str) -> bool {
    true
}

/// The same folder with the links followed in as much of it as is named and there, so that
/// a path through a link excludes what it leads to. `None` if that changes nothing, or the
/// folder is on a network.
fn through_links(folder: &str) -> Option<String> {
    if !local(folder) {
        return None;
    }
    let parts: Vec<&str> = folder.trim_end_matches('/').split('/').collect();
    let named = parts.iter().take_while(|p| !p.contains('*')).count();
    // The deepest part that is there settles it: what is above it is not asked about.
    let (n, real) = (1..=named)
        .rev()
        .find_map(|n| Some((n, fs::canonicalize(directory(&parts[..n])).ok()?)))?;
    let real = fold(&real);
    let mut through = vec![real.trim_end_matches('/')];
    through.extend(&parts[n..]);
    let through = through.join("/");
    (through != parts.join("/")).then_some(through)
}

/// Matches the folder and everything below it. `*` stands for part of one name and `**`
/// for any number of folders.
fn folder_pattern(folder: &str) -> Option<Regex> {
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
    Regex::new(&out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(settings: Value) -> (Exclusions, Vec<String>) {
        let mut exclude = Exclusions::default();
        let problems = exclude.read(&settings, None);
        (exclude, problems)
    }

    #[test]
    fn tools_and_commands_are_matched_whole() {
        let (exclude, problems) = read(json!({"exclude_tools": ["mcp__mail__*", "Read"],
            "exclude_commands": ["git push*", " a.b "]}));
        assert!(problems.is_empty() && !exclude.unknown, "{problems:?}");
        for (tool, out) in [
            ("mcp__mail__send", true),
            ("read", true),
            ("ReadMore", false),
        ] {
            assert_eq!(exclude.tool(tool), out, "{tool}");
        }
        for (command, out) in [
            ("git push\n--force", true),
            (" GIT PUSH ", true),
            ("cd x && git push", false),
            ("a.b", true),
            ("axb", false),
        ] {
            assert_eq!(exclude.command(command), out, "{command}");
        }
    }

    #[test]
    fn missing_folders_are_looked_for_only_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        let gone = gone.to_string_lossy().into_owned();
        let (exclude, _) = read(json!({"exclude_projects": [dir.path(), &gone, "**/x"]}));
        assert_eq!(exclude.missing(), [gone.as_str()]);
    }

    #[cfg(windows)]
    #[test]
    fn a_network_folder_is_left_alone() {
        let share = r"\\rusty-mem-test.invalid\share\**\*";
        let plain = r"\\rusty-mem-test.invalid\share";
        let (exclude, problems) = read(json!({"exclude_projects": [plain, share]}));
        assert!(problems.is_empty(), "{problems:?}");
        assert!(exclude.folder(Path::new(r"\\rusty-mem-test.invalid\share\app")));
        // Nothing on this PC is excluded by it.
        for local in [r"C:\rusty-mem-test.invalid\share\app", r"C:\share\app"] {
            assert!(!exclude.folder(Path::new(local)), "{local}");
        }
        assert_eq!(through_links("//rusty-mem-test.invalid/share"), None);
        assert!(exclude.missing().is_empty());
        assert!(!local("//server/share") && local("c:/work"));
    }

    #[test]
    fn a_folder_under_no_home_is_a_problem() {
        let (exclude, problems) = read(json!({"exclude_projects": ["~/x", "~other"]}));
        assert!(exclude.unknown);
        assert_eq!(problems.len(), 2, "{problems:?}");
    }
}
