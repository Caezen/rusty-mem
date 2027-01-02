//! Copies new transcript lines into the database, remembering how far each file has been read.
// long-file: ok: what is read, in what batches and when the lock is taken belong together.

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, thread};

use rusqlite::{Connection, OptionalExtension, Transaction};

use crate::exclude::Exclusions;
use crate::output::{self, Outputs};
use crate::project::{folder_key, identify, memory_path, norm};
use crate::store::deleted::{CHAT, RECORD, is_deleted, mark as mark_deleted};
use crate::store::{Store, find_session, insert, project_id, session_row};
use crate::transcript::{Kind, parse_with};
use serde_json::Value;

/// Lines over this length are skipped.
const MAX_LINE: usize = 16 * 1024 * 1024;
/// How much of a file one transaction covers, so other hooks are not kept waiting.
pub(crate) const BATCH: u64 = 4 * 1024 * 1024;
/// How long one transaction goes on reading. On a slow or busy PC `BATCH` takes several
/// seconds, and a chat's start waits 2 for the write lock.
const HOLD: Duration = Duration::from_secs(1);
/// SQLite's busy wait looks again after at most 100 ms, so between batches this lets whoever
/// is waiting for the lock have it.
const PAUSE: Duration = Duration::from_millis(150);
/// How far below the projects folder transcripts are looked for.
const DEPTH: usize = 6;

/// Marks every existing transcript as already seen. Only the first call for a projects
/// folder does anything.
pub fn baseline(store: &mut Store, projects_dir: &Path) -> rusqlite::Result<()> {
    let key = format!("baseline:{}", folder_key(projects_dir));
    // A plain read: it is done on all but the first run, and `mark` looks again under the lock.
    if baselined(store.conn(), &key)? {
        return Ok(());
    }
    mark(store, projects_dir, &key, false)
}

/// Marks every transcript as seen as far as it now goes, whatever was read before: what
/// happened while Rusty-Mem was switched off is not to be captured.
pub fn skip_existing(store: &mut Store, projects_dir: &Path) -> rusqlite::Result<()> {
    let key = format!("baseline:{}", folder_key(projects_dir));
    mark(store, projects_dir, &key, true)
}

fn mark(store: &mut Store, projects_dir: &Path, key: &str, again: bool) -> rusqlite::Result<()> {
    // Walked before taking the lock, so that other hooks are not kept waiting.
    let files = transcripts(projects_dir, DEPTH);
    store.write(|tx| -> rusqlite::Result<()> {
        if !again && baselined(tx, key)? {
            return Ok(());
        }
        let mut save = tx.prepare(if again {
            "INSERT INTO sources(path, offset) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET offset = excluded.offset"
        } else {
            "INSERT OR IGNORE INTO sources(path, offset) VALUES (?1, ?2)"
        })?;
        for file in &files {
            if let Ok(meta) = fs::metadata(file) {
                save.execute((norm(file), meta.len() as i64))?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, 'done')",
            [key],
        )?;
        Ok(())
    })
}

fn baselined(conn: &Connection, key: &str) -> rusqlite::Result<bool> {
    conn.query_row("SELECT 1 FROM meta WHERE key = ?1", [key], |_| Ok(()))
        .optional()
        .map(|found| found.is_some())
}

/// The `*.jsonl` files and the folders directly in `dir`; nothing if it cannot be read.
fn listing(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut files, mut folders) = (Vec::new(), Vec::new());
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        // The listing says what most entries are; only a link has to be asked about.
        let folder = match entry.file_type() {
            Ok(kind) if !kind.is_symlink() => kind.is_dir(),
            _ => path.is_dir(),
        };
        if folder {
            folders.push(path);
        } else if path.extension().is_some_and(|e| e == "jsonl") {
            files.push(path);
        }
    }
    files.sort();
    (files, folders)
}

/// Every `*.jsonl` under `dir`; folders that cannot be read are passed over.
fn transcripts(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let (mut found, folders) = listing(dir);
    if depth > 0 {
        for folder in folders {
            found.extend(transcripts(&folder, depth - 1));
        }
    }
    found.sort();
    found
}

/// Captures every chat with something unread, in files that have not changed for `idle`:
/// chats whose hooks never ran, or ran before the last of it was written.
pub fn sweep(
    store: &mut Store,
    projects_dir: &Path,
    idle: Duration,
    exclude: &Exclusions,
) -> Result<(), Box<dyn Error>> {
    baseline(store, projects_dir)?;
    let read: HashMap<String, u64> = store
        .conn()
        .prepare("SELECT path, offset FROM sources")?
        .query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut problems = Vec::new();
    for (folder, transcript, files) in chats(projects_dir) {
        let name = transcript.file_stem().unwrap_or_default().to_string_lossy();
        let mut unread = false;
        let mut quiet = true;
        for file in &files {
            let Ok(meta) = fs::metadata(file) else {
                continue;
            };
            unread |= meta.len() != read.get(&norm(file)).copied().unwrap_or(0);
            quiet &= !changed_within(&meta, idle);
        }
        if unread
            && quiet
            && let Err(e) = capture_session(store, &name, &transcript, &folder, exclude)
        {
            problems.push(e.to_string());
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; ").into())
    }
}

/// Each chat under the projects folder: its project's folder, its transcript, and that with
/// its subagents' files.
fn chats(projects_dir: &Path) -> impl Iterator<Item = (PathBuf, PathBuf, Vec<PathBuf>)> {
    let folders = fs::read_dir(projects_dir).into_iter().flatten().flatten();
    folders.flat_map(|folder| {
        let folder = folder.path();
        let (found, within) = listing(&folder);
        // Only chats with a folder of their own can have subagents' files.
        let within: HashSet<PathBuf> = within.into_iter().collect();
        found
            .into_iter()
            // Older versions of Claude Code put subagents' files beside the chats'.
            .filter(|transcript| {
                let name = transcript.file_name().unwrap_or_default();
                !name.to_string_lossy().starts_with("agent-")
            })
            .map(move |transcript| {
                let mut files = vec![transcript.clone()];
                let own = transcript.with_extension("");
                if within.contains(&own) {
                    files.extend(transcripts(&own.join("subagents"), DEPTH));
                }
                (folder.clone(), transcript, files)
            })
    })
}

/// A time ahead of ours, from another PC's clock, counts as recent.
fn changed_within(meta: &fs::Metadata, age: Duration) -> bool {
    !meta
        .modified()
        .is_ok_and(|at| at.elapsed().is_ok_and(|since| since >= age))
}

/// A chat with a file that changed lately.
pub struct Recent {
    pub folder: PathBuf,
    pub transcript: PathBuf,
    /// The length of the transcript and its subagents' files together.
    pub bytes: u64,
}

/// The chats with a file changed within `age`, going by the files alone.
pub fn recent(projects_dir: &Path, age: Duration) -> Vec<Recent> {
    chats(projects_dir)
        .filter_map(|(folder, transcript, files)| {
            let mut changed = false;
            let mut bytes = 0;
            for meta in files.iter().filter_map(|file| fs::metadata(file).ok()) {
                changed |= changed_within(&meta, age);
                bytes += meta.len();
            }
            changed.then_some(Recent {
                folder,
                transcript,
                bytes,
            })
        })
        .collect()
}

/// The chat whose files are being read.
struct Chat<'a> {
    session_id: &'a str,
    transcript: &'a Path,
    /// The hook's folder, which may have changed since the chat started.
    cwd: &'a Path,
    exclude: &'a Exclusions,
    /// The chat started in an excluded folder.
    excluded: bool,
}

impl Chat<'_> {
    /// The chat's row. A chat keeps the project it was first given; a new one belongs to
    /// the folder it started in.
    fn session(&self, tx: &Transaction) -> rusqlite::Result<i64> {
        let id = match find_session(tx, self.session_id)? {
            Some(id) => id,
            None => {
                let start = first_cwd(self.transcript, BATCH);
                let start = start.unwrap_or_else(|| self.cwd.to_path_buf());
                let project = project_id(tx, &identify(self.transcript, &start))?;
                session_row(tx, self.session_id, project, &start.to_string_lossy())?
            }
        };
        // Which Claude Code profile the chat is in, `<projects>/<project>/<id>.jsonl`, and
        // its memory folder there. The project's row is shared by every profile.
        // Set once: a worktree that has since gone would give another answer.
        if let Some(projects) = self.transcript.parent().and_then(Path::parent) {
            let projects = folder_key(projects);
            let moved: Option<String> = tx
                .query_row(
                    "SELECT cwd FROM sessions WHERE id = ?1 AND projects IS NOT ?2",
                    (id, &projects),
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(cwd) = moved {
                let memory = memory_path(self.transcript, Path::new(&cwd));
                tx.execute(
                    "UPDATE sessions SET projects = ?2, memory = ?3 WHERE id = ?1",
                    (id, projects, memory.to_string_lossy()),
                )?;
            }
        }
        Ok(id)
    }
}

/// The folder a chat started in: as it was stored, else as its transcript says, else the
/// hook's.
pub(crate) fn chat_folder(
    conn: &Connection,
    session_id: &str,
    transcript: &Path,
    cwd: &Path,
) -> rusqlite::Result<PathBuf> {
    let stored: Option<String> = conn
        .query_row(
            "SELECT cwd FROM sessions WHERE session_id = ?1",
            [session_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(stored
        .map(PathBuf::from)
        .or_else(|| first_cwd(transcript, BATCH))
        .unwrap_or_else(|| cwd.to_path_buf()))
}

/// The first folder recorded in the first `limit` bytes of a transcript.
pub(crate) fn first_cwd(transcript: &Path, limit: u64) -> Option<PathBuf> {
    let mut reader = BufReader::new(File::open(transcript).ok()?.take(limit));
    let mut line = Vec::new();
    loop {
        next_line(&mut reader, &mut line).ok()??;
        if !line.windows(5).any(|w| w == b"\"cwd\"") {
            continue;
        }
        let value: Value = serde_json::from_slice(&line).unwrap_or_default();
        if let Some(cwd) = value["cwd"].as_str().map(PathBuf::from)
            && cwd.is_absolute()
        {
            return Some(cwd);
        }
    }
}

/// What one transaction did.
struct Step {
    added: usize,
    more: bool,
}

/// Stores what is new in a chat's transcript and its subagents'; returns how many records.
/// A file that cannot be read does not stop the others, and is reported at the end.
pub fn capture_session(
    store: &mut Store,
    session_id: &str,
    transcript: &Path,
    cwd: &Path,
    exclude: &Exclusions,
) -> Result<usize, Box<dyn Error>> {
    capture_session_until(store, session_id, transcript, cwd, exclude, None)
}

/// `capture_session` that begins no more once `until` is past. A later hook reads on from the
/// offsets saved.
pub fn capture_session_until(
    store: &mut Store,
    session_id: &str,
    transcript: &Path,
    cwd: &Path,
    exclude: &Exclusions,
    until: Option<Instant>,
) -> Result<usize, Box<dyn Error>> {
    let late = || until.is_some_and(|until| Instant::now() >= until);
    // Nothing is read, so that it can be captured once it is known what to leave out.
    if exclude.unknown {
        return Ok(0);
    }
    let start = chat_folder(store.conn(), session_id, transcript, cwd)?;
    let chat = Chat {
        session_id,
        transcript,
        cwd,
        exclude,
        excluded: exclude.folder(&start),
    };
    let subagents = transcript.with_extension("").join("subagents");
    let mut files = vec![transcript.to_path_buf()];
    files.extend(transcripts(&subagents, DEPTH));
    let mut added = 0;
    let mut unreadable = Vec::new();
    for file in files {
        if late() {
            break;
        }
        if nothing_new(store.conn(), &file)? {
            continue;
        }
        loop {
            match store.write(|tx| read_batch(tx, &chat, &file)) {
                Ok(step) => {
                    added += step.added;
                    if !step.more || late() {
                        break;
                    }
                    thread::sleep(PAUSE);
                }
                // A database error would only repeat, after another wait, for every file.
                Err(e) if e.is::<io::Error>() => {
                    unreadable.push(format!("{}: {e}", file.display()));
                    break;
                }
                Err(e) => return Err(e),
            }
        }
    }
    if unreadable.is_empty() {
        Ok(added)
    } else {
        Err(unreadable.join("; ").into())
    }
}

/// Whether a file has been read to its end, or is not there, so that the write lock is not
/// worth taking. `read_batch` looks again under the lock.
fn nothing_new(conn: &Connection, path: &Path) -> rusqlite::Result<bool> {
    let len = match fs::metadata(path) {
        Ok(meta) => meta.len(),
        // Any other trouble is for `read_batch` to report.
        Err(e) => return Ok(e.kind() == io::ErrorKind::NotFound),
    };
    let saved: Option<i64> = conn
        .prepare_cached("SELECT offset FROM sources WHERE path = ?1")?
        .query_row([norm(path)], |r| r.get(0))
        .optional()?;
    Ok(len == saved.unwrap_or(0) as u64)
}

/// `HOLD`, which tests shorten; a released program does not read the variable.
fn hold() -> Duration {
    cfg!(debug_assertions)
        .then(|| env::var("RUSTY_MEM_TEST_HOLD_MS").ok()?.parse().ok())
        .flatten()
        .map_or(HOLD, Duration::from_millis)
}

/// Reads whole lines from the saved offset, up to about `BATCH` bytes or for `HOLD`, and saves
/// the new one.
fn read_batch(tx: &Transaction, chat: &Chat, path: &Path) -> Result<Step, Box<dyn Error>> {
    let mut step = Step {
        added: 0,
        more: false,
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(step),
        Err(e) => return Err(e.into()),
    };
    let key = norm(path);
    let saved: i64 = tx
        .query_row("SELECT offset FROM sources WHERE path = ?1", [&key], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or(0);
    let len = file.metadata()?.len();
    let mut offset = saved as u64;
    // Nothing more of a deleted chat is stored, and what there is counts as read.
    if len != offset && is_deleted(tx, CHAT, chat.session_id)? {
        tx.execute(
            "INSERT INTO sources(path, offset) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET offset = excluded.offset",
            (&key, len as i64),
        )?;
        return Ok(step);
    }
    if len == offset {
        return Ok(step);
    }
    // A shorter file has been rewritten; records already stored are recognised by their ID.
    if len < offset {
        offset = 0;
    }
    let start = offset;
    let (began, hold) = (Instant::now(), hold());
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(start))?;
    let mut line = Vec::new();
    let mut session = None;
    let mut outputs = Outputs::new(path, start);
    while let Some(read) = next_line(&mut reader, &mut line)? {
        offset += read;
        let (records, excluded) = parse_with(&line, chat.exclude, &mut outputs);
        for record in records {
            // Noted as deleted, so that it is not picked up again: not from the copy a
            // resumed chat starts with, once the folder is no longer excluded.
            if chat.excluded || excluded {
                mark_deleted(tx, RECORD, &record.uid)?;
                continue;
            }
            // Output printed while it is off is not to be picked up later either. What was
            // stored before stays, and is not to be dropped by a later restore.
            if record.kind == Kind::Output && chat.exclude.output_off {
                if !output::is_stored(tx, &record.uid)? {
                    mark_deleted(tx, RECORD, &record.uid)?;
                }
                continue;
            }
            // Kept only with its command, so it starts no chat by itself.
            if record.kind == Kind::Output && output::call_session(tx, &record.uid)?.is_none() {
                continue;
            }
            let session = match session {
                Some(id) => id,
                None => *session.insert(chat.session(tx)?),
            };
            step.added += usize::from(insert(tx, session, &record)?);
        }
        if offset - start >= BATCH || began.elapsed() >= hold {
            step.more = true;
            break;
        }
    }
    tx.execute(
        "INSERT INTO sources(path, session_id, offset) VALUES (?1, ?2, ?3)
         ON CONFLICT(path) DO UPDATE SET
             session_id = coalesce(excluded.session_id, session_id), offset = excluded.offset",
        (&key, session, offset as i64),
    )?;
    Ok(step)
}

/// Reads the next whole line into `line` and returns the bytes passed over, or `None` if
/// only part of a line is left. A line over `MAX_LINE` is passed over and left empty.
fn next_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<Option<u64>> {
    line.clear();
    let read = reader
        .by_ref()
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', line)?;
    if line.ends_with(b"\n") {
        return Ok(Some(read as u64));
    }
    if read <= MAX_LINE {
        return Ok(None);
    }
    line.clear();
    let rest = reader.skip_until(b'\n')?;
    Ok(Some((read + rest) as u64))
}

#[cfg(test)]
mod tests;
