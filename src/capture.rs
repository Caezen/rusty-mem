//! Copies new transcript lines into the database, remembering how far each file has been read.

use std::error::Error;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, Transaction};

use crate::project::{ProjectRef, identify, norm};
use crate::store::{Store, insert, project_id, session_row};
use crate::transcript::parse_line;

/// Lines over this length are skipped.
const MAX_LINE: usize = 16 * 1024 * 1024;
/// How much of a file one transaction covers, so other hooks are not kept waiting.
const BATCH: u64 = 4 * 1024 * 1024;
/// How far below the projects folder transcripts are looked for.
const DEPTH: usize = 6;

/// Marks every existing transcript as already seen. Only the first call does anything.
pub fn baseline(store: &mut Store, projects_dir: &Path) -> rusqlite::Result<()> {
    if store.write(baselined)? {
        return Ok(());
    }
    // Walked before taking the lock, so that other hooks are not kept waiting.
    let files = transcripts(projects_dir, DEPTH);
    store.write(|tx| {
        if baselined(tx)? {
            return Ok(());
        }
        let mut save = tx.prepare("INSERT OR IGNORE INTO sources(path, offset) VALUES (?1, ?2)")?;
        for file in &files {
            if let Ok(meta) = fs::metadata(file) {
                save.execute((norm(file), meta.len() as i64))?;
            }
        }
        tx.execute(
            "INSERT INTO meta(key, value) VALUES ('baseline', 'done')",
            [],
        )?;
        Ok(())
    })
}

fn baselined(tx: &Transaction) -> rusqlite::Result<bool> {
    tx.query_row("SELECT 1 FROM meta WHERE key = 'baseline'", [], |_| Ok(()))
        .optional()
        .map(|found| found.is_some())
}

/// Every `*.jsonl` under `dir`; folders that cannot be read are passed over.
fn transcripts(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth > 0 {
                found.extend(transcripts(&path, depth - 1));
            }
        } else if path.extension().is_some_and(|e| e == "jsonl") {
            found.push(path);
        }
    }
    found.sort();
    found
}

/// The chat whose files are being read.
struct Chat<'a> {
    session_id: &'a str,
    project: ProjectRef,
    cwd: String,
}

/// What one transaction did.
struct Step {
    added: usize,
    more: bool,
}

/// Stores what is new in a chat's transcript and its subagents'; returns how many records.
pub fn capture_session(
    store: &mut Store,
    session_id: &str,
    transcript: &Path,
    cwd: &Path,
) -> Result<usize, Box<dyn Error>> {
    let chat = Chat {
        session_id,
        project: identify(transcript, cwd),
        cwd: cwd.to_string_lossy().into_owned(),
    };
    let subagents = transcript.with_extension("").join("subagents");
    let mut files = vec![transcript.to_path_buf()];
    files.extend(transcripts(&subagents, DEPTH));
    let mut added = 0;
    for file in files {
        loop {
            let step = store.write(|tx| Ok(read_batch(tx, &chat, &file)))??;
            added += step.added;
            if !step.more {
                break;
            }
        }
    }
    Ok(added)
}

/// Reads whole lines from the saved offset, up to about `BATCH` bytes, and saves the new one.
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
    if len == offset {
        return Ok(step);
    }
    // A shorter file has been rewritten; records already stored are recognised by their ID.
    if len < offset {
        offset = 0;
    }
    let start = offset;
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(start))?;
    let mut line = Vec::new();
    let mut session = None;
    while let Some(read) = next_line(&mut reader, &mut line)? {
        offset += read;
        for record in parse_line(&line) {
            let session = match session {
                Some(id) => id,
                None => {
                    let project = project_id(tx, &chat.project)?;
                    let id = session_row(tx, chat.session_id, project, &chat.cwd)?;
                    *session.insert(id)
                }
            };
            step.added += usize::from(insert(tx, session, &record)?);
        }
        if offset - start >= BATCH {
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
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::PathBuf;

    struct Home {
        dir: tempfile::TempDir,
        store: Store,
    }

    impl Home {
        fn new() -> Home {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir_all(dir.path().join("projects/p")).unwrap();
            let store = Store::open(&dir.path().join("data")).unwrap();
            Home { dir, store }
        }

        fn projects(&self) -> PathBuf {
            self.dir.path().join("projects")
        }

        fn file(&self, rel: &str) -> PathBuf {
            let path = self.projects().join("p").join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            path
        }

        fn append(&self, rel: &str, bytes: &[u8]) {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.file(rel))
                .unwrap();
            file.write_all(bytes).unwrap();
        }

        fn capture(&mut self, session: &str) -> usize {
            let transcript = self.file(&format!("{session}.jsonl"));
            let cwd = self.dir.path().to_path_buf();
            capture_session(&mut self.store, session, &transcript, &cwd).unwrap()
        }

        /// Every stored record as `session agent text`, oldest first.
        fn stored(&mut self) -> Vec<String> {
            self.store
                .write(|tx| {
                    tx.prepare(
                        "SELECT s.session_id || ' ' || coalesce(r.agent_id, '-') || ' ' || r.text
                         FROM records r JOIN sessions s ON s.id = r.session_id ORDER BY r.id",
                    )?
                    .query_map([], |row| row.get(0))?
                    .collect()
                })
                .unwrap()
        }
    }

    fn line(value: Value) -> Vec<u8> {
        format!("{value}\n").into_bytes()
    }

    fn prompt(uuid: &str, text: &str) -> Vec<u8> {
        line(json!({"type": "user", "uuid": uuid, "message": {"content": text}}))
    }

    fn agent_edit(uuid: &str, path: &str) -> Vec<u8> {
        line(
            json!({"type": "assistant", "uuid": uuid, "agentId": "a1", "isSidechain": true,
            "message": {"content": [{"type": "tool_use", "name": "Edit",
                                     "input": {"file_path": path}}]}}),
        )
    }

    #[test]
    fn second_run_adds_nothing() {
        let mut home = Home::new();
        home.append("s1.jsonl", &prompt("u1", "one"));
        assert_eq!(home.capture("s1"), 1);
        assert_eq!(home.capture("s1"), 0);
        home.append("s1.jsonl", &prompt("u2", "two"));
        assert_eq!(home.capture("s1"), 1);
        assert_eq!(home.stored(), ["s1 - one", "s1 - two"]);
    }

    #[test]
    fn half_written_line_waits() {
        let mut home = Home::new();
        let whole = prompt("u2", "two");
        let (start, rest) = whole.split_at(20);
        home.append("s1.jsonl", &prompt("u1", "one"));
        home.append("s1.jsonl", start);
        assert_eq!(home.capture("s1"), 1);
        home.append("s1.jsonl", rest);
        assert_eq!(home.capture("s1"), 1);
        assert_eq!(home.stored(), ["s1 - one", "s1 - two"]);
    }

    #[test]
    fn truncated_file_is_reread_without_duplicates() {
        let mut home = Home::new();
        home.append("s1.jsonl", &prompt("u1", "one"));
        home.append("s1.jsonl", &prompt("u2", "two with a much longer text"));
        assert_eq!(home.capture("s1"), 2);
        let shorter = [prompt("u1", "one"), prompt("u3", "new")].concat();
        fs::write(home.file("s1.jsonl"), shorter).unwrap();
        assert_eq!(home.capture("s1"), 1);
        assert_eq!(home.stored().len(), 3);
    }

    #[test]
    fn forked_chat_is_stored_once() {
        let mut home = Home::new();
        home.append("s1.jsonl", &prompt("u1", "one"));
        home.capture("s1");
        home.append("s2.jsonl", &prompt("u1", "one"));
        home.append("s2.jsonl", &prompt("u2", "two"));
        assert_eq!(home.capture("s2"), 1);
        assert_eq!(home.stored(), ["s1 - one", "s2 - two"]);
    }

    #[test]
    fn subagent_changes_belong_to_the_parent() {
        let mut home = Home::new();
        home.append("s1.jsonl", &prompt("u1", "one"));
        home.append("s1/subagents/agent-a1.jsonl", &agent_edit("u2", "a.rs"));
        home.append(
            "s1/subagents/flow/agent-a2.jsonl",
            &agent_edit("u3", "b.rs"),
        );
        home.append("s1/subagents/agent-a1.meta.json", b"{}\n");
        assert_eq!(home.capture("s1"), 3);
        assert_eq!(home.stored(), ["s1 - one", "s1 a1 a.rs", "s1 a1 b.rs"]);
    }

    #[test]
    fn late_subagent_file_is_collected() {
        let mut home = Home::new();
        home.append("s1.jsonl", &prompt("u1", "one"));
        assert_eq!(home.capture("s1"), 1);
        home.append("s1/subagents/agent-a1.jsonl", &agent_edit("u2", "a.rs"));
        assert_eq!(home.capture("s1"), 1);
    }

    #[test]
    fn existing_transcripts_are_baselined() {
        let mut home = Home::new();
        home.append("s1.jsonl", &prompt("u1", "old"));
        home.append("s1/subagents/agent-a1.jsonl", &agent_edit("u2", "old.rs"));
        let projects = home.projects();
        baseline(&mut home.store, &projects).unwrap();
        assert_eq!(home.capture("s1"), 0);
        home.append("s1.jsonl", &prompt("u3", "new"));
        home.append("s2.jsonl", &prompt("u4", "later chat"));
        baseline(&mut home.store, &projects).unwrap();
        home.capture("s1");
        home.capture("s2");
        assert_eq!(home.stored(), ["s1 - new", "s2 - later chat"]);
    }

    #[test]
    fn bad_line_does_not_stop_later_lines() {
        let mut home = Home::new();
        home.append("s1.jsonl", b"\xff\xfe not text\n");
        home.append("s1.jsonl", &prompt("u1", &"x".repeat(17 * 1024 * 1024)));
        home.append("s1.jsonl", &prompt("u2", "good"));
        assert_eq!(home.capture("s1"), 1);
        assert_eq!(home.stored(), ["s1 - good"]);
        assert_eq!(home.capture("s1"), 0);
    }

    #[test]
    fn long_backlog_is_read_in_full() {
        let mut home = Home::new();
        let filler = "x".repeat(1024 * 1024);
        for n in 0..10 {
            home.append("s1.jsonl", &prompt(&format!("u{n}"), &filler));
        }
        assert_eq!(home.capture("s1"), 10);
    }

    #[test]
    fn missing_file_is_ok() {
        let mut home = Home::new();
        assert_eq!(home.capture("gone"), 0);
        assert!(home.stored().is_empty());
    }
}
