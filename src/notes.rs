//! Indexes the Markdown notes in Claude Code's memory folders. Notes are only read.

use std::collections::HashMap;
use std::error::Error;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::{OptionalExtension, Transaction};

use crate::capture::first_cwd;
use crate::config::{self, Config};
use crate::index;
use crate::project::{ProjectRef, identify, norm};
use crate::scrub::{is_secret_path, scrub};
use crate::store::{Store, project_id, projects_called};
use crate::{log, paths};

pub(crate) mod parse;
use parse::{Note, parse};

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
    /// Claude Code's auto memory, where a note's header may name its project.
    by_header: bool,
    /// Other keys a chat may have given this project before the folder could be resolved.
    earlier_keys: Vec<String>,
    /// The project's ID, where the caller knows it.
    id: Option<i64>,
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

/// Brings the index of notes up to date: `*.md` in every `<projects_dir>/*/memory` and in
/// each extra folder. Nothing is written, and no lock taken, when nothing has changed.
pub fn refresh(
    store: &mut Store,
    projects_dir: &Path,
    extra: &[PathBuf],
) -> Result<(), Box<dyn Error>> {
    let config = Config {
        extra_note_folders: extra.to_vec(),
        ..Config::default()
    };
    refresh_with(store, projects_dir, &config)
}

/// `refresh` for one folder of notes only, quick enough for the start of a chat.
pub fn refresh_folder(
    store: &mut Store,
    config: &Config,
    dir: &Path,
    project: Option<i64>,
) -> Result<(), Box<dyn Error>> {
    // Named outright: resolving every project's folder to find this one is too slow.
    let resolved = fs::canonicalize(dir)?;
    let key = norm(&resolved);
    let auto = config.auto_memory.as_deref().map(fs::canonicalize);
    let name = dir.parent().and_then(Path::file_name).unwrap_or_default();
    let folder = Folder {
        by_header: auto.is_some_and(|auto| auto.is_ok_and(|auto| auto == resolved)),
        dir: resolved,
        chats: None,
        project: ProjectRef {
            key,
            name: name.to_string_lossy().into_owned(),
            root: PathBuf::new(),
            own_root: false,
        },
        earlier_keys: vec![norm(dir)],
        id: project,
    };
    refresh_some(store, vec![folder], config, true)
}

/// `refresh`, with all that the settings say.
fn refresh_with(
    store: &mut Store,
    projects_dir: &Path,
    config: &Config,
) -> Result<(), Box<dyn Error>> {
    index::update_model(store)?;
    refresh_some(store, folders(projects_dir, config), config, false)
}

/// Brings the index of these folders up to date. With `partial`, they are not all there are.
fn refresh_some(
    store: &mut Store,
    mut folders: Vec<Folder>,
    config: &Config,
    partial: bool,
) -> Result<(), Box<dyn Error>> {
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
    // Whatever is left in `known` has gone, or can no longer be read. When the settings
    // cannot be read, or not every folder was asked for, only a folder that was looked in
    // can be said to have lost a note.
    if config.unread || partial {
        known.retain(|path, _| {
            let parent = path.rsplit_once('/').map(|(parent, _)| parent);
            folders
                .iter()
                .any(|folder| parent == Some(folder.project.key.as_str()))
        });
    }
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

/// `refresh` with Claude Code's projects folder and the folders the settings name. What
/// went wrong is logged and returned; the search is still worth running on what is indexed.
pub fn refresh_configured(store: &mut Store, data_dir: &Path) -> Vec<String> {
    let config = config::load(data_dir);
    let outcome = match paths::projects_dir() {
        Some(projects) => refresh_with(store, &projects, &config),
        None => Err("no home folder".into()),
    };
    let mut problems = config.problems;
    if let Err(e) = outcome {
        problems.push(format!("notes not refreshed: {e}"));
    }
    for problem in &problems {
        log::write(data_dir, &scrub(problem));
    }
    problems
}

/// The memory folders there are, links resolved: each project's and the one that
/// `autoMemoryDirectory` names. Rusty-Mem changes nothing outside these.
pub(crate) fn memory_folders(projects_dir: &Path, config: &Config) -> Vec<PathBuf> {
    let config = Config {
        auto_memory: config.auto_memory.clone(),
        ..Config::default()
    };
    let found = folders(projects_dir, &config);
    found.into_iter().map(|folder| folder.dir).collect()
}

/// The folders to read; ones that resolve to the same place appear once.
fn folders(projects_dir: &Path, config: &Config) -> Vec<Folder> {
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
    let auto = config.auto_memory.iter();
    let others = auto
        .map(|folder| (folder, true))
        .chain(
            config
                .extra_note_folders
                .iter()
                .map(|folder| (folder, false)),
        )
        .map(|(folder, auto)| (folder.clone(), name(folder), Vec::new(), None, auto));
    let memories = memories.map(|(dir, name, earlier, chats)| (dir, name, earlier, chats, false));
    let mut seen = HashMap::new();
    let mut folders: Vec<Folder> = Vec::new();
    for (folder, name, earlier, chats, by_header) in memories.chain(others) {
        let Ok(dir) = fs::canonicalize(&folder) else {
            continue;
        };
        if !dir.is_dir() {
            continue;
        }
        let key = norm(&dir);
        // The auto memory folder may also be a project's own.
        if let Some(&at) = seen.get(&key) {
            let found: &mut Folder = &mut folders[at];
            found.by_header |= by_header;
            continue;
        }
        seen.insert(key.clone(), folders.len());
        folders.push(Folder {
            by_header,
            project: ProjectRef {
                key,
                name,
                root: PathBuf::new(),
                own_root: false,
            },
            dir,
            chats,
            earlier_keys: earlier.iter().map(|path| norm(path)).collect(),
            id: None,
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
        // A linked file could point anywhere; a linked folder was chosen by someone.
        let linked = entry.file_type().is_ok_and(|kind| kind.is_symlink());
        if linked && !fs::canonicalize(&path).is_ok_and(|target| may_follow(&target)) {
            continue;
        }
        // The entry's own metadata does not follow links, but costs nothing on Windows.
        let meta = if linked {
            fs::metadata(&path)
        } else {
            entry.metadata()
        };
        let Ok(meta) = meta else {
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

/// Whether what a linked note points at may be read.
fn may_follow(target: &Path) -> bool {
    target
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        && !is_secret_path(&target.to_string_lossy())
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

pub(crate) fn forget(tx: &Transaction, path: &str) -> rusqlite::Result<()> {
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

/// The project with the name a note gives, made if there is none.
fn project_named(tx: &Transaction, name: &str) -> rusqlite::Result<i64> {
    if let Some(&id) = projects_called(tx, name)?.first() {
        return Ok(id);
    }
    tx.execute(
        "INSERT OR IGNORE INTO projects(key, name) VALUES (?1, ?2)",
        (format!("name:{}", name.to_lowercase()), name),
    )?;
    tx.query_row(
        "SELECT id FROM projects WHERE key = ?1",
        [format!("name:{}", name.to_lowercase())],
        |r| r.get(0),
    )
}

fn save(tx: &Transaction, folder: &Folder, file: &File, note: &Note) -> rusqlite::Result<()> {
    let project = if folder.by_header && !note.project.is_empty() {
        project_named(tx, &note.project)?
    } else if let Some(id) = folder.id {
        id
    } else {
        project(tx, folder)?
    };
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
    let meaning = index::with_title(&title, &note.body);
    index::add(
        tx,
        "note",
        id,
        project,
        None,
        note.kind,
        &at,
        &title,
        &note.body,
        Some(&meaning),
    )?;
    Ok(())
}

/// Marks each note that another of its project's notes says it replaces.
pub(crate) fn mark_superseded(tx: &Transaction) -> rusqlite::Result<()> {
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
