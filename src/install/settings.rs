//! Claude Code's `settings.json`: adds and removes our hooks and leaves the rest as it was,
//! in the same order, with the same numbers and, where it is plain, the same indentation.
//! long-file: ok, the tests of the careful writing sit beside it.

use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use crate::paths::private_file;

/// The hooks Rusty-Mem needs, with the seconds Claude Code gives each.
const HOOKS: [(&str, u64); 5] = [
    ("SessionStart", 10),
    ("Stop", 30),
    ("PreCompact", 30),
    ("SessionEnd", 10),
    (ON_READ, 5),
];

/// The hook for file history, which can be turned off. It runs for `Read` alone.
const ON_READ: &str = "PreToolUse";

/// How often a change is tried again when the file is written by someone else meanwhile.
const TRIES: usize = 5;

/// The events hooked, with or without file history.
pub fn events(file_history: bool) -> Vec<&'static str> {
    let events = HOOKS.iter().map(|(event, _)| *event);
    events
        .filter(|event| file_history || *event != ON_READ)
        .collect()
}

#[derive(Clone)]
pub struct Settings {
    /// The file as Claude Code names it, which may be a link.
    pub path: PathBuf,
    original: Option<String>,
    before: Map<String, Value>,
    value: Map<String, Value>,
}

/// What writing did.
#[derive(Default)]
pub struct Written {
    pub changed: bool,
    pub backup: Option<PathBuf>,
}

/// Reads the settings, applies `change` and writes them. If the file is written by someone
/// else meanwhile, the change is made to what they wrote instead.
pub fn edit(claude_dir: &Path, change: impl Fn(&mut Settings)) -> Result<Written, String> {
    edit_with(claude_dir, change, || {})
}

/// `edit`, calling `meanwhile` between the reading and the writing.
fn edit_with(
    claude_dir: &Path,
    change: impl Fn(&mut Settings),
    mut meanwhile: impl FnMut(),
) -> Result<Written, String> {
    for _ in 0..TRIES {
        let mut settings = Settings::read(claude_dir)?;
        change(&mut settings);
        if !settings.changed() {
            return Ok(Written::default());
        }
        if let Some(written) = settings.save(&mut meanwhile)? {
            return Ok(written);
        }
    }
    Err(format!(
        "{} keeps changing, so it was not written. Try again.",
        claude_dir.join("settings.json").display()
    ))
}

impl Settings {
    /// An error, and nothing changed, unless the file is missing, empty or a JSON object.
    pub fn read(claude_dir: &Path) -> Result<Settings, String> {
        let path = claude_dir.join("settings.json");
        let wrong = |why: &str| format!("{}: {why}; left as it is", path.display());
        let original = current(&path).map_err(|e| wrong(&e.to_string()))?;
        let text = original.as_deref().unwrap_or_default();
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let value = match text.trim() {
            "" => Map::new(),
            text => match serde_json::from_str(text) {
                Ok(Value::Object(value)) => value,
                _ => return Err(wrong("not a JSON object")),
            },
        };
        // Only one of them would be kept.
        if let Some(key) = repeated_key(text) {
            return Err(wrong(&format!("the key \"{key}\" is there twice")));
        }
        if value.get("hooks").is_some_and(|hooks| !hooks.is_object()) {
            return Err(wrong("\"hooks\" is not an object"));
        }
        for event in events(true) {
            let groups = value.get("hooks").and_then(|hooks| hooks.get(event));
            if groups.is_some_and(|groups| !groups.is_array()) {
                return Err(wrong(&format!("hooks.{event} is not a list")));
            }
        }
        Ok(Settings {
            path,
            original,
            before: value.clone(),
            value,
        })
    }

    /// Puts each of our hooks in place, once. One already there is brought up to date where
    /// it is. Without `file_history`, its hook is taken out.
    pub fn add_hooks(&mut self, program: &str, file_history: bool) {
        if !file_history {
            self.remove_under(Some(ON_READ));
        }
        // `read` has checked that these are what they are taken to be.
        let hooks = self.value.entry("hooks").or_insert_with(|| json!({}));
        for (event, timeout) in HOOKS {
            if event == ON_READ && !file_history {
                continue;
            }
            let mut wanted = json!({"type": "command", "command": program,
                "args": ["hook", event], "timeout": timeout});
            if event == "Stop" {
                wanted["async"] = json!(true);
            }
            if hooks[event].is_null() {
                hooks[event] = json!([]);
            }
            let Some(groups) = hooks[event].as_array_mut() else {
                continue;
            };
            let mut found = false;
            prune(groups, |hook| {
                if !is_ours(hook) {
                    return true;
                }
                let first = !found;
                if first {
                    *hook = wanted.clone();
                    found = true;
                }
                first
            });
            if !found {
                groups.push(match event {
                    ON_READ => json!({"matcher": "Read", "hooks": [wanted]}),
                    _ => json!({"hooks": [wanted]}),
                });
            }
        }
    }

    /// Takes out our hooks, wherever they are, and any group or event that leaves empty.
    pub fn remove_hooks(&mut self) {
        self.remove_under(None);
    }

    /// Takes out our hooks under one event, or under all.
    fn remove_under(&mut self, only: Option<&str>) {
        let Some(hooks) = self.value.get_mut("hooks").and_then(Value::as_object_mut) else {
            return;
        };
        let mut removed = false;
        hooks.retain(|event, groups| {
            if only.is_some_and(|only| only != event) {
                return true;
            }
            let Some(groups) = groups.as_array_mut() else {
                return true;
            };
            let emptied = prune(groups, |hook| {
                let ours = is_ours(hook);
                removed |= ours;
                !ours
            });
            !(emptied && groups.is_empty())
        });
        if removed && hooks.is_empty() {
            self.value.retain(|key, _| key != "hooks");
        }
    }

    /// Every hook of ours, under whichever event.
    pub fn ours(&self) -> Vec<&Value> {
        let hooks = self.value.get("hooks").and_then(Value::as_object);
        hooks
            .into_iter()
            .flat_map(|events| events.values())
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|group| group["hooks"].as_array())
            .flatten()
            .filter(|hook| is_ours(hook))
            .collect()
    }

    /// Whether Claude Code has been told to run no hooks at all.
    pub fn hooks_disabled(&self) -> bool {
        self.value.get("disableAllHooks") == Some(&Value::Bool(true))
    }

    pub fn changed(&self) -> bool {
        self.value != self.before
    }

    /// Writes the file, first keeping a copy of what was there; `None`, and nothing written,
    /// if the file is no longer what was read.
    fn save(&self, meanwhile: &mut dyn FnMut()) -> Result<Option<Written>, String> {
        let failed = |e: std::io::Error| format!("{}: {e}", self.path.display());
        let target = follow(&self.path).map_err(failed)?;
        let read_only = fs::metadata(&target).is_ok_and(|m| m.permissions().readonly());
        if read_only {
            return Err(format!("{} is read-only; not changed", self.path.display()));
        }
        let temporary = write_beside(&target, self.text().as_bytes())?;
        let mut backup = None;
        let mut put = || -> std::io::Result<bool> {
            meanwhile();
            if current(&self.path)? != self.original {
                return Ok(false);
            }
            if let Some(original) = &self.original {
                backup = Some(self.back_up(original)?);
            }
            fs::rename(&temporary, &target)?;
            Ok(true)
        };
        let done = put();
        // Still there unless it was renamed.
        let _ = fs::remove_file(&temporary);
        Ok(done.map_err(failed)?.then_some(Written {
            changed: true,
            backup,
        }))
    }

    /// The file as it is to be written.
    fn text(&self) -> String {
        let original = self.original.as_deref().unwrap_or_default();
        let value = Value::Object(self.value.clone());
        let mut text = match indent(original) {
            None => value.to_string(),
            Some(indent) => indented(&format!("{value:#}"), indent),
        };
        if self.original.is_none() || original.ends_with('\n') {
            text.push('\n');
        }
        // JSON holds no line breaks of its own, so every one here is between parts.
        if original.contains("\r\n") {
            text = text.replace('\n', "\r\n");
        }
        if original.starts_with('\u{feff}') {
            text.insert(0, '\u{feff}');
        }
        text
    }

    fn back_up(&self, original: &str) -> std::io::Result<PathBuf> {
        let now: String = Connection::open_in_memory()
            .and_then(|db| {
                db.query_row(
                    "SELECT strftime('%Y%m%d-%H%M%S', 'now', 'localtime')",
                    [],
                    |r| r.get(0),
                )
            })
            .map_err(std::io::Error::other)?;
        let name = format!("settings.json.rusty-mem-backup-{now}");
        let mut backup = self.path.with_file_name(&name);
        let mut n = 1;
        while backup.exists() {
            n += 1;
            backup = self.path.with_file_name(format!("{name}-{n}"));
        }
        let mut out = private_file().create_new(true).write(true).open(&backup)?;
        out.write_all(original.as_bytes())?;
        // As the file's own: it can hold keys.
        fs::set_permissions(&backup, fs::metadata(&self.path)?.permissions())?;
        Ok(backup)
    }
}

/// The file's text, or `None` if there is no file.
fn current(path: &Path) -> std::io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// What the file is indented with; `None` if it is all on one line. Two spaces unless it
/// plainly uses a tab or four.
fn indent(original: &str) -> Option<&'static str> {
    let text = original.trim_start_matches('\u{feff}').trim();
    if !text.contains('\n') && text.len() > 2 {
        return None;
    }
    let second = text.lines().skip(1).find(|line| !line.trim().is_empty());
    let line = second.unwrap_or_default();
    let found = &line[..line.len() - line.trim_start().len()];
    Some(match found {
        "\t" => "\t",
        "    " => "    ",
        _ => "  ",
    })
}

/// Text indented by two spaces, indented by `unit` instead. A string holds no line break,
/// so what starts a line is never part of one.
fn indented(text: &str, unit: &str) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(|line| {
            let rest = line.trim_start_matches(' ');
            unit.repeat((line.len() - rest.len()) / 2) + rest
        })
        .collect();
    lines.join("\n")
}

/// The first key that one object has twice. `text` is JSON already known to be sound.
fn repeated_key(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    // The keys of each object we are inside, and `None` for each list.
    let mut inside: Vec<Option<HashSet<String>>> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'{' => inside.push(Some(HashSet::new())),
            b'[' => inside.push(None),
            b'}' | b']' => {
                inside.pop();
            }
            b'"' => {
                let start = at;
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                let rest = bytes.get(at + 1..).unwrap_or_default();
                // Only a key is followed by a colon.
                if rest.trim_ascii_start().first() == Some(&b':')
                    && let Some(Some(keys)) = inside.last_mut()
                    && let Ok(key) = serde_json::from_str::<String>(&text[start..=at])
                    && !keys.insert(key.clone())
                {
                    return Some(key);
                }
            }
            _ => {}
        }
        at += 1;
    }
    None
}

/// Keeps the hooks that `keep` accepts and drops the groups that empties; true if it
/// dropped one.
fn prune(groups: &mut Vec<Value>, mut keep: impl FnMut(&mut Value) -> bool) -> bool {
    let count = groups.len();
    groups.retain_mut(|group| {
        let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = hooks.len();
        hooks.retain_mut(&mut keep);
        !(hooks.is_empty() && before > 0)
    });
    groups.len() < count
}

/// Whether a command is this program, wherever it is.
pub fn is_program(command: &str) -> bool {
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command);
    if cfg!(windows) {
        name.eq_ignore_ascii_case("rusty-mem") || name.eq_ignore_ascii_case("rusty-mem.exe")
    } else {
        name == "rusty-mem" || name == "rusty-mem.exe"
    }
}

/// Whether a hook runs Rusty-Mem.
pub fn is_ours(hook: &Value) -> bool {
    hook["command"].as_str().is_some_and(is_program) && hook["args"][0] == "hook"
}

/// The file a chain of links ends at, which need not exist yet.
fn follow(path: &Path) -> std::io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..32 {
        if !path.is_symlink() {
            return Ok(path);
        }
        let to = fs::read_link(&path)?;
        path = path.parent().unwrap_or(Path::new("")).join(to);
    }
    Err(std::io::Error::other("too many links"))
}

/// Writes a temporary file beside `file`, with its permissions, to be renamed over it.
fn write_beside(file: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let folder = file.parent().unwrap_or(Path::new(""));
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let temporary = folder.join(format!(".{name}.rusty-mem-{}.tmp", std::process::id()));
    let write = || -> std::io::Result<()> {
        fs::create_dir_all(folder)?;
        let mut out = private_file()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&temporary)?;
        out.write_all(bytes)?;
        out.sync_all()?;
        drop(out);
        if let Ok(meta) = fs::metadata(file) {
            fs::set_permissions(&temporary, meta.permissions())?;
        }
        Ok(())
    };
    match write() {
        Ok(()) => Ok(temporary),
        Err(e) => {
            let _ = fs::remove_file(&temporary);
            Err(format!("{}: {e}", file.display()))
        }
    }
}

/// Writes a file whole, through a temporary one beside it, keeping its permissions.
pub(super) fn replace(file: &Path, bytes: &[u8]) -> Result<(), String> {
    let temporary = write_beside(file, bytes)?;
    fs::rename(&temporary, file).map_err(|e| {
        let _ = fs::remove_file(&temporary);
        format!("{}: {e}", file.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn add(settings: &mut Settings) {
        settings.add_hooks("/opt/rusty-mem", true);
    }

    #[test]
    fn a_change_made_meanwhile_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        fs::write(&file, "{\"a\": 1}").unwrap();
        let mut times = 0;
        let written = edit_with(dir.path(), add, || {
            times += 1;
            if times == 1 {
                fs::write(&file, "{\"a\": 1, \"b\": 2}").unwrap();
            }
        })
        .unwrap();
        let now: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!((&now["b"], times), (&json!(2), 2), "{now}");
        assert!(now["hooks"]["Stop"].is_array(), "{now}");
        // One backup, of what was replaced.
        let backup = fs::read_to_string(written.backup.unwrap()).unwrap();
        assert_eq!(backup, "{\"a\": 1, \"b\": 2}");
        assert_eq!(folder(dir.path()).len(), 2);
    }

    #[test]
    fn a_file_that_keeps_changing_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let mut times = 0;
        let outcome = edit_with(dir.path(), add, || {
            times += 1;
            fs::write(&file, format!("{{\"a\": {times}}}")).unwrap();
        });
        assert!(outcome.is_err_and(|why| why.contains("keeps changing")));
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            format!("{{\"a\": {times}}}")
        );
        assert_eq!(folder(dir.path()), ["settings.json"]);
    }
}
