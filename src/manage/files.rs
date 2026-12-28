//! The files `edit` and `delete` may change: Rusty-Mem's own, in a memory folder. What
//! cannot be read is reported, never passed over.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::note_writer::without_entries;
use crate::notes::parse::parse;
use crate::project::norm;
use crate::{config, notes, paths};

/// The memory folders there are, and what of them could not be looked into.
pub(super) struct Folders {
    pub(super) dirs: Vec<PathBuf>,
    pub(super) problems: Vec<String>,
}

/// The memory folders of this profile and of every profile a chat has been in.
pub(super) fn memory_folders(conn: &Connection, data_dir: &Path) -> rusqlite::Result<Folders> {
    let column = |name: &str| -> rusqlite::Result<Vec<PathBuf>> {
        conn.prepare(&format!(
            "SELECT DISTINCT {name} FROM sessions WHERE {name} IS NOT NULL"
        ))?
        .query_map([], |r| Ok(PathBuf::from(r.get::<_, String>(0)?)))?
        .collect()
    };
    let mut profiles: Vec<PathBuf> = paths::projects_dir().into_iter().collect();
    profiles.extend(column("projects")?);
    let mut looked = column("memory")?;
    let mut dirs: Vec<PathBuf> = looked
        .iter()
        .filter_map(|memory| fs::canonicalize(memory).ok())
        .collect();
    let mut problems = Vec::new();
    for profile in profiles {
        let config = config::load_for(data_dir, Some(&profile));
        if config.settings_unread {
            problems.push(format!(
                "{}: its settings cannot be read, so its memory folder is not known",
                profile.display()
            ));
        }
        match fs::read_dir(&profile) {
            Ok(chats) => looked.extend(chats.flatten().map(|chat| chat.path().join("memory"))),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => problems.push(unreadable(&profile, &e)),
        }
        // A folder that settings name is expected to be there: a drive may be unplugged.
        if let Some(folder) = &config.auto_memory
            && fs::symlink_metadata(folder).is_err_and(|e| e.kind() == ErrorKind::NotFound)
        {
            problems.push(format!(
                "{}: the memory folder set in settings is missing",
                folder.display()
            ));
        }
        looked.extend(config.auto_memory.clone());
        dirs.extend(notes::memory_folders(&profile, &config));
    }
    for folder in looked {
        // A link to a folder that is away is there, though the folder is not.
        let absent = fs::symlink_metadata(&folder).is_err_and(|e| e.kind() == ErrorKind::NotFound);
        if !absent
            && let Err(e) = fs::read_dir(&folder)
            && e.kind() != ErrorKind::NotADirectory
        {
            problems.push(unreadable(&folder, &e));
        }
    }
    dirs.sort();
    dirs.dedup();
    problems.sort();
    problems.dedup();
    Ok(Folders { dirs, problems })
}

fn unreadable(path: &Path, error: &io::Error) -> String {
    format!("{}: cannot be read ({error})", path.display())
}

/// A file that Rusty-Mem wrote and may change: one of its notes, itself not a link, in a
/// memory folder. Returns where it really is, or why it is left alone.
pub(super) fn own_note(folders: &Folders, path: &Path) -> Result<PathBuf, String> {
    let refused = |why: &str| format!("{}: {why}, so it is left as it is", path.display());
    let meta = fs::symlink_metadata(path).map_err(|e| refused(&e.to_string()))?;
    if !meta.is_file() {
        return Err(refused("it is a link or not a file"));
    }
    let real = fs::canonicalize(path).map_err(|e| refused(&e.to_string()))?;
    let folder = real.parent().map(norm);
    if !folders.dirs.iter().any(|known| Some(norm(known)) == folder) {
        return Err(refused("it is not in a memory folder"));
    }
    let name = real.file_name().unwrap_or_default().to_string_lossy();
    let text = fs::read_to_string(&real).map_err(|e| refused(&e.to_string()))?;
    let stem = name.strip_suffix(".md").unwrap_or(&name);
    let kept = ["MEMORY.md", "todo.md"]
        .iter()
        .any(|kept| name.eq_ignore_ascii_case(kept));
    if kept || parse(stem, &text).source != "rusty-mem" {
        return Err(refused("Rusty-Mem did not write it"));
    }
    Ok(real)
}

/// A chat file, what it would hold without the entries, and how many would go.
pub(super) type Rewrite = (PathBuf, String, usize);

/// Our own chat files that hold any of these entries, and why any entry may be left. A key
/// ending in `:` means every entry of a chat.
pub(super) fn chat_files(folders: &Folders, keys: &[String]) -> (Vec<Rewrite>, Vec<String>) {
    let (mut found, mut problems) = (Vec::new(), Vec::new());
    if keys.is_empty() {
        return (found, problems);
    }
    problems = folders.problems.clone();
    let wanted = |marked: &str| {
        keys.iter().any(|key| match key.strip_suffix(':') {
            // The rest of a chat's key is a number.
            Some(_) => marked
                .strip_prefix(key.as_str())
                .is_some_and(|to| to.bytes().all(|b| b.is_ascii_digit())),
            None => marked == key,
        })
    };
    let mut seen = Vec::new();
    for folder in &folders.dirs {
        let entries = fs::read_dir(folder).and_then(|all| all.collect::<io::Result<Vec<_>>>());
        let entries = match entries {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => {
                problems.push(unreadable(folder, &e));
                continue;
            }
        };
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if !(name.starts_with("chats-") && name.ends_with(".md")) || path.is_dir() {
                continue;
            }
            let linked = entry.file_type().is_ok_and(|kind| kind.is_symlink());
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == ErrorKind::NotFound && !linked => continue,
                Err(e) => {
                    problems.push(unreadable(&path, &e));
                    continue;
                }
            };
            let text = String::from_utf8_lossy(&bytes);
            if parse(name.trim_end_matches(".md"), &text).source != "rusty-mem" {
                continue;
            }
            let (without, count) = without_entries(&text, wanted);
            let left = marked(&without).any(wanted);
            if count == 0 && !left {
                continue;
            }
            let file = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen.contains(&file) {
                continue;
            }
            seen.push(file.clone());
            let shown = path.display();
            if linked {
                problems.push(format!("{shown}: it is a link, so it is left as it is"));
            } else if std::str::from_utf8(&bytes).is_err() {
                problems.push(format!(
                    "{shown}: it is not UTF-8 text, so it is left as it is"
                ));
            } else {
                if left {
                    problems.push(format!(
                        "{shown}: an entry has no dated heading; take it out by hand"
                    ));
                }
                if count > 0 {
                    found.push((file, without, count));
                }
            }
        }
    }
    found.sort();
    problems.sort();
    problems.dedup();
    (found, problems)
}

/// The keys marked in a chat file.
fn marked(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter_map(|line| {
        line.trim_end()
            .strip_prefix("<!-- rusty-mem:")?
            .strip_suffix(" -->")
    })
}

/// The files that hold a note's text besides the note: the originals an edit kept beside
/// it, and copies kept in the data folder by edits that could not be saved.
pub(super) fn copies(data_dir: &Path, note: &Path) -> io::Result<Vec<PathBuf>> {
    let name = note.file_name().unwrap_or_default().to_string_lossy();
    let start = format!("{name}.");
    let mut found = Vec::new();
    for entry in fs::read_dir(note.parent().unwrap_or(Path::new("")))? {
        let entry = entry?;
        let other = entry.file_name().to_string_lossy().into_owned();
        // `<name>.original` or `<name>.<id>.original`.
        if other.starts_with(&start) && other.ends_with(".original") {
            found.push(entry.path());
        }
    }
    for entry in fs::read_dir(data_dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with("edit-") {
            let copy = entry.path().join(name.as_ref());
            if copy.try_exists()? {
                found.push(copy);
            }
        }
    }
    found.sort();
    Ok(found)
}
