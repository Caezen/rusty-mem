//! Indexes the Markdown notes in Claude Code's memory folders. Notes are only read.

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::{OptionalExtension, Transaction};

use crate::capture::first_cwd;
use crate::config;
use crate::index;
use crate::paths;
use crate::project::{ProjectRef, identify, norm};
use crate::scrub::scrub;
use crate::store::{Store, project_id};

/// Larger files are not notes.
const MAX_NOTE: u64 = 1024 * 1024;
/// How much of a transcript is read to find where its chat was.
const TRANSCRIPT_START: u64 = 256 * 1024;

/// A folder of notes, with links resolved.
struct Folder {
    dir: PathBuf,
    /// The Claude Code project folder that a memory folder is in.
    chats: Option<PathBuf>,
    /// The project the notes belong to.
    project: ProjectRef,
    /// Other keys a chat may have given this project before the folder could be resolved.
    earlier_keys: Vec<String>,
}

/// A file that may need indexing.
struct File {
    /// The path as it is stored.
    key: String,
    path: PathBuf,
    folder: usize,
    /// Nanoseconds since 1970.
    modified: i64,
    size: i64,
}

struct Note {
    name: String,
    description: String,
    kind: &'static str,
    source: String,
    supersedes: String,
    body: String,
}

/// Brings the index of notes up to date: `*.md` in every `<projects_dir>/*/memory` and in
/// each extra folder. Nothing is written, and no lock taken, when nothing has changed.
pub fn refresh(
    store: &mut Store,
    projects_dir: &Path,
    extra: &[PathBuf],
) -> Result<(), Box<dyn Error>> {
    index::update_model(store)?;
    let mut folders = folders(projects_dir, extra);
    let mut known = HashMap::new();
    let mut statement = store
        .conn()
        .prepare("SELECT path, modified, size FROM notes")?;
    let rows = statement.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?),
        ))
    })?;
    for row in rows {
        let (path, stamp) = row?;
        known.insert(path, stamp);
    }
    drop(statement);
    // Read and scrubbed before taking the lock.
    let mut changed = Vec::new();
    for file in folders.iter().enumerate().flat_map(files) {
        if known.get(&file.key) == Some(&(file.modified, file.size)) {
            known.remove(&file.key);
        } else if let Some(note) = read(&file.path) {
            known.remove(&file.key);
            changed.push((file, note));
        }
    }
    // Whatever is left in `known` has gone, or can no longer be read.
    if changed.is_empty() && known.is_empty() {
        return Ok(());
    }
    for (file, _) in &changed {
        name_new_project(store, &mut folders[file.folder])?;
    }
    store.write(|tx| -> rusqlite::Result<()> {
        for path in known.keys() {
            forget(tx, path)?;
        }
        for (file, note) in &changed {
            save(tx, &folders[file.folder], file, note)?;
        }
        mark_superseded(tx)
    })?;
    Ok(())
}

/// `refresh` with Claude Code's projects folder and the folders listed in the settings.
pub fn refresh_configured(store: &mut Store, data_dir: &Path) -> Result<(), Box<dyn Error>> {
    let extra = config::load(data_dir).extra_note_folders;
    let projects = paths::projects_dir().ok_or("no home folder")?;
    refresh(store, &projects, &extra)
}

/// The folders to read; ones that resolve to the same place appear once.
fn folders(projects_dir: &Path, extra: &[PathBuf]) -> Vec<Folder> {
    let mut chats: Vec<PathBuf> = fs::read_dir(projects_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    chats.sort();
    let name = |path: &Path| {
        let name = path.file_name().unwrap_or(path.as_os_str());
        name.to_string_lossy().into_owned()
    };
    let memories = chats.iter().map(|chat| {
        let memory = chat.join("memory");
        let mut earlier = vec![memory.clone()];
        earlier.extend(fs::canonicalize(chat).map(|chat| chat.join("memory")));
        (memory, name(chat), earlier, Some(chat.clone()))
    });
    let others = extra
        .iter()
        .map(|folder| (folder.clone(), name(folder), Vec::new(), None));
    let mut seen = HashSet::new();
    let mut folders = Vec::new();
    for (folder, name, earlier, chats) in memories.chain(others) {
        let Ok(dir) = fs::canonicalize(&folder) else {
            continue;
        };
        if !dir.is_dir() || !seen.insert(norm(&dir)) {
            continue;
        }
        let key = norm(&dir);
        folders.push(Folder {
            project: ProjectRef {
                key,
                name,
                root: PathBuf::new(),
                own_root: false,
            },
            dir,
            chats,
            earlier_keys: earlier.iter().map(|path| norm(path)).collect(),
        });
    }
    folders
}

/// Names a memory folder's project after the folder its chats were in, if the project is
/// about to be created. The stored project is the record of it, so this happens once.
fn name_new_project(store: &Store, folder: &mut Folder) -> rusqlite::Result<()> {
    let Some(chats) = &folder.chats else {
        return Ok(());
    };
    let mut statement = store
        .conn()
        .prepare("SELECT 1 FROM projects WHERE key = ?1")?;
    for key in std::iter::once(&folder.project.key).chain(&folder.earlier_keys) {
        if statement.exists([key])? {
            return Ok(());
        }
    }
    if let Some((transcript, cwd)) = latest_transcript(chats)
        .and_then(|file| first_cwd(&file, TRANSCRIPT_START).map(|cwd| (file, cwd)))
    {
        folder.project.name = identify(&transcript, &cwd).name;
    }
    // Settled: the other notes of this folder need not look again.
    folder.chats = None;
    Ok(())
}

fn latest_transcript(chats: &Path) -> Option<PathBuf> {
    fs::read_dir(chats)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "jsonl"))
        .max_by_key(|path| {
            let modified = fs::metadata(path).and_then(|meta| meta.modified());
            (modified.ok(), path.clone())
        })
}

/// The Markdown files directly in a folder. `MEMORY.md` is only an index of the others.
fn files((folder, found): (usize, &Folder)) -> Vec<File> {
    let mut files = Vec::new();
    for entry in fs::read_dir(&found.dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let markdown = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md"));
        if !markdown || entry.file_name().eq_ignore_ascii_case("MEMORY.md") {
            continue;
        }
        // Follows links, unlike the entry's own metadata.
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_NOTE {
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_nanos() as i64);
        files.push(File {
            key: norm(&path),
            path,
            folder,
            modified,
            size: meta.len() as i64,
        });
    }
    // So that equal results come out in the same order everywhere.
    files.sort_by(|a, b| a.key.cmp(&b.key));
    files
}

/// `None` if the file cannot be read as text.
fn read(path: &Path) -> Option<Note> {
    let mut text = String::new();
    // It may have grown since it was measured.
    fs::File::open(path)
        .ok()?
        .take(MAX_NOTE)
        .read_to_string(&mut text)
        .ok()?;
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    Some(parse(&stem, &scrub(&text)))
}

/// Splits off the header between `---` lines: `key: value`, at most one level under
/// `metadata`.
fn parse(stem: &str, text: &str) -> Note {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut fields = HashMap::new();
    let mut body = text;
    let mut lines = text.split_inclusive('\n');
    if lines.next().is_some_and(|line| line.trim_end() == "---") {
        let mut read = text.find('\n').map_or(text.len(), |at| at + 1);
        let mut nested = "";
        for line in lines {
            read += line.len();
            let line = line.trim_end();
            if line == "---" {
                body = &text[read..];
                break;
            }
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let indented = key.starts_with([' ', '\t']);
            if !indented {
                nested = key;
            } else if nested != "metadata" {
                continue;
            }
            let value = value.trim().trim_matches(['"', '\'']);
            if !value.is_empty() {
                fields.entry(key.trim()).or_insert(value);
            }
        }
        // Without a closing line there was no header.
        if body.len() == text.len() {
            fields.clear();
        }
    }
    let field = |key: &str| fields.get(key).copied().unwrap_or_default().to_string();
    let source = field("source");
    let ours = |prefix: &str| source == "rusty-mem" && stem.starts_with(prefix);
    let kind = if ours("decision-") {
        "decision"
    } else if ours("lesson-") {
        "lesson"
    } else if stem.starts_with("chats-") {
        "chats"
    } else {
        "note"
    };
    let name = fields.get("name").copied().unwrap_or(stem).to_string();
    let supersedes = field("supersedes");
    Note {
        name,
        description: field("description"),
        kind,
        supersedes: supersedes.trim_end_matches(".md").to_string(),
        source,
        body: body.trim().to_string(),
    }
}

fn forget(tx: &Transaction, path: &str) -> rusqlite::Result<()> {
    let id: Option<i64> = tx
        .query_row("SELECT id FROM notes WHERE path = ?1", [path], |r| r.get(0))
        .optional()?;
    if let Some(id) = id {
        index::remove(tx, "note", id)?;
        tx.execute("DELETE FROM notes WHERE id = ?1", [id])?;
    }
    Ok(())
}

/// The folder's project, carrying over one a chat made before the folder was resolved.
fn project(tx: &Transaction, folder: &Folder) -> rusqlite::Result<i64> {
    let key = &folder.project.key;
    for earlier in folder.earlier_keys.iter().filter(|earlier| *earlier != key) {
        tx.execute(
            "UPDATE OR IGNORE projects SET key = ?1 WHERE key = ?2",
            (key, earlier),
        )?;
    }
    project_id(tx, &folder.project)
}

fn save(tx: &Transaction, folder: &Folder, file: &File, note: &Note) -> rusqlite::Result<()> {
    let project = project(tx, folder)?;
    let (id, at): (i64, String) = tx.query_row(
        "INSERT INTO notes(path, project_id, name, description, kind, source, supersedes, body,
             modified, size, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
             strftime('%Y-%m-%dT%H:%M:%SZ', ?9 / 1000000000, 'unixepoch'))
         ON CONFLICT(path) DO UPDATE SET project_id = ?2, name = ?3, description = ?4,
             kind = ?5, source = ?6, supersedes = ?7, body = ?8, modified = ?9, size = ?10,
             at = excluded.at
         RETURNING id, at",
        rusqlite::params![
            file.key,
            project,
            note.name,
            note.description,
            note.kind,
            note.source,
            note.supersedes,
            note.body,
            file.modified,
            file.size,
        ],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let title = index::note_title(&note.name, &note.description);
    index::add(
        tx, "note", id, project, None, note.kind, &at, &title, &note.body, true,
    )?;
    Ok(())
}

/// Marks each note that another of its project's notes says it replaces.
fn mark_superseded(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE docs SET superseded = EXISTS(
             SELECT 1 FROM notes old JOIN notes new
                 ON new.supersedes = old.name AND new.project_id = old.project_id
                     AND new.id != old.id
             WHERE old.id = docs.src_id)
         WHERE src = 'note'",
        [],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;
