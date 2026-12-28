//! Claude Code's `settings.json`: adds and removes our hooks and leaves the rest as it was,
//! in the same order.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use crate::paths::private_file;

/// The hooks Rusty-Mem needs, with the seconds Claude Code gives each.
const HOOKS: [(&str, u64); 4] = [
    ("SessionStart", 10),
    ("Stop", 30),
    ("PreCompact", 30),
    ("SessionEnd", 10),
];

pub fn events() -> [&'static str; 4] {
    HOOKS.map(|(event, _)| event)
}

pub struct Settings {
    /// The file as Claude Code names it, which may be a link.
    pub path: PathBuf,
    original: Option<String>,
    before: Map<String, Value>,
    value: Map<String, Value>,
}

impl Settings {
    /// An error, and nothing changed, unless the file is missing, empty or a JSON object.
    pub fn read(claude_dir: &Path) -> Result<Settings, String> {
        let path = claude_dir.join("settings.json");
        let wrong = |why: &str| format!("{}: {why}; left as it is", path.display());
        let original = match fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(wrong(&e.to_string())),
        };
        let text = original.as_deref().unwrap_or_default();
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let value = match text.trim() {
            "" => Map::new(),
            text => match serde_json::from_str(text) {
                Ok(Value::Object(value)) => value,
                _ => return Err(wrong("not a JSON object")),
            },
        };
        if value.get("hooks").is_some_and(|hooks| !hooks.is_object()) {
            return Err(wrong("\"hooks\" is not an object"));
        }
        for event in events() {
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
    /// it is.
    pub fn add_hooks(&mut self, program: &str) {
        // `read` has checked that these are what they are taken to be.
        let hooks = self.value.entry("hooks").or_insert_with(|| json!({}));
        for (event, timeout) in HOOKS {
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
                groups.push(json!({"hooks": [wanted]}));
            }
        }
    }

    /// Takes out our hooks, wherever they are, and any group or event that leaves empty.
    pub fn remove_hooks(&mut self) {
        let Some(hooks) = self.value.get_mut("hooks").and_then(Value::as_object_mut) else {
            return;
        };
        let mut removed = false;
        hooks.retain(|_, groups| {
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

    pub fn changed(&self) -> bool {
        self.value != self.before
    }

    /// Writes the file if it has changed, first keeping a copy of what was there, whose
    /// path is returned.
    pub fn save(&self) -> Result<Option<PathBuf>, String> {
        if !self.changed() {
            return Ok(None);
        }
        let failed = |e: std::io::Error| format!("{}: {e}", self.path.display());
        let target = follow(&self.path).map_err(failed)?;
        let read_only = fs::metadata(&target).is_ok_and(|m| m.permissions().readonly());
        if read_only {
            return Err(format!("{} is read-only; not changed", self.path.display()));
        }
        let backup = match self.original {
            Some(_) => Some(self.back_up().map_err(failed)?),
            None => None,
        };
        let original = self.original.as_deref().unwrap_or_default();
        let mut text = format!("{:#}", Value::Object(self.value.clone()));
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
        replace(&target, text.as_bytes())?;
        Ok(backup)
    }

    fn back_up(&self) -> std::io::Result<PathBuf> {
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
        // Keeps the permissions: the file can hold keys.
        fs::copy(&self.path, &backup)?;
        Ok(backup)
    }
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

/// Whether a hook runs Rusty-Mem.
pub fn is_ours(hook: &Value) -> bool {
    let Some(command) = hook["command"].as_str() else {
        return false;
    };
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command);
    let named = if cfg!(windows) {
        name.eq_ignore_ascii_case("rusty-mem") || name.eq_ignore_ascii_case("rusty-mem.exe")
    } else {
        name == "rusty-mem" || name == "rusty-mem.exe"
    };
    named && hook["args"][0] == "hook"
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

/// Writes a file whole, through a temporary one beside it, keeping its permissions.
pub(super) fn replace(file: &Path, bytes: &[u8]) -> Result<(), String> {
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
        fs::rename(&temporary, file)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&temporary);
        format!("{}: {e}", file.display())
    })
}
