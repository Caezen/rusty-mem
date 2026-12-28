//! `delete`: shows what will go, asks, and removes it from the database and from the files
//! Rusty-Mem wrote. What is deleted is listed, without its text, so that it stays deleted.

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Transaction};

use super::plan::{Plan, by_chat, by_ids, by_project};
use super::{Outcome, memory_folders, open, own_note};
use crate::note_writer::{replace, without_entries};
use crate::paths::private_file;
use crate::store::Store;
use crate::store::deleted::{CHAT, IMPORT, import_key, mark, mark_record};
use crate::{index, notes, summary};

/// What to delete.
pub enum Target {
    Ids(Vec<i64>),
    /// A session ID, or the ID of a record or summary of the chat.
    Chat(String),
    Project(String),
}

pub fn delete(data_dir: &Path, target: &Target, yes: bool, dry_run: bool) -> Outcome {
    let mut store = open(data_dir)?;
    let folders = memory_folders(store.conn(), data_dir)?;
    let plan = match target {
        Target::Ids(ids) => by_ids(&store, &folders, ids)?,
        Target::Chat(chat) => by_chat(&store, &folders, chat)?,
        Target::Project(name) => by_project(&store, name)?,
    };
    print!("This will be deleted:\n{}", plan.shown);
    if dry_run {
        println!("Dry run: nothing was deleted.");
        return Ok(true);
    }
    if !yes && !confirmed()? {
        println!("Nothing was deleted.");
        return Ok(false);
    }
    let problems = remove(&mut store, &folders, &plan)?;
    forget_copies(data_dir, &plan);
    // The index of the files that changed, before the log is emptied.
    notes::refresh_configured(&mut store, data_dir);
    let emptied = empty_log(store.conn())?;
    report(&plan, problems.is_empty());
    if !emptied {
        println!(
            "The database's log could not be emptied because another process is using it. \
             The text stays in that file until it is next emptied."
        );
    }
    for problem in &problems {
        eprintln!("rusty-mem: {problem}");
    }
    Ok(problems.is_empty())
}

/// Asks at a terminal; anything but yes is no.
fn confirmed() -> Result<bool, Box<dyn Error>> {
    // Tests have no terminal; a released program does not read the variable.
    let pretend = cfg!(debug_assertions) && env::var_os("RUSTY_MEM_TEST_TERMINAL").is_some();
    if !(pretend || io::stdin().is_terminal()) {
        return Err("Nothing was deleted: there is no terminal to ask at, so add --yes.".into());
    }
    print!("Delete this? [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    let answer = answer.trim().to_ascii_lowercase();
    Ok(answer == "y" || answer == "yes")
}

/// A chat file, what it would hold without the entries, and how many would go.
type Rewrite = (PathBuf, String, usize);

/// Our own chat files that hold any of these entries.
pub(super) fn chat_files(
    folders: &[PathBuf],
    keys: &[String],
) -> Result<Vec<Rewrite>, Box<dyn Error>> {
    let mut found = Vec::new();
    if keys.is_empty() {
        return Ok(found);
    }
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
    for folder in folders {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("chats-") && name.ends_with(".md")) {
                continue;
            }
            // Anything else by that name is not ours to change.
            let Ok(file) = own_note(folders, &entry.path()) else {
                continue;
            };
            if seen.contains(&file) {
                continue;
            }
            seen.push(file.clone());
            let text = fs::read_to_string(&file)?;
            let (without, count) = without_entries(&text, wanted);
            if count > 0 {
                found.push((file, without, count));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Removes everything in the plan, holding the database's write lock throughout, so that no
/// summary is being written meanwhile. Returns what could not be done to files.
fn remove(
    store: &mut Store,
    folders: &[PathBuf],
    plan: &Plan,
) -> Result<Vec<String>, Box<dyn Error>> {
    store.write(|tx| {
        let mut problems = Vec::new();
        for chat in &plan.chats {
            forget_chat(tx, chat)?;
        }
        for &record in &plan.records {
            forget_record(tx, record)?;
        }
        for &summary in &plan.summaries {
            forget_row(tx, "summary", "summaries", summary)?;
        }
        for &import in &plan.imports {
            forget_import(tx, import)?;
        }
        for &project in &plan.projects {
            forget_project(tx, project)?;
        }
        for (file, stored) in &plan.notes {
            // Checked again: it may have changed while the question waited.
            let removed = own_note(folders, file)
                .and_then(|file| fs::remove_file(file).map_err(|e| e.to_string()));
            match removed {
                Ok(()) => {
                    notes::forget(tx, stored)?;
                    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
                    summary::forget_note(tx, &stem)?;
                }
                Err(why) => problems.push(why),
            }
        }
        match chat_files(folders, &plan.entries) {
            Ok(files) => {
                for (file, without, _) in files {
                    match replace(&file, without.as_bytes()) {
                        Ok(()) => notes::forget(tx, &crate::project::norm(&file))?,
                        Err(e) => problems.push(format!("{}: {e}", file.display())),
                    }
                }
            }
            Err(e) => problems.push(e.to_string()),
        }
        notes::mark_superseded(tx)?;
        // Deleted words stay in the search index until its pieces are merged.
        tx.execute("INSERT INTO docs_fts(docs_fts) VALUES ('optimize')", [])?;
        Ok(problems)
    })
}

fn forget_record(tx: &Transaction, record: i64) -> rusqlite::Result<()> {
    let found = tx
        .query_row(
            "SELECT uid, kind, text, at FROM records WHERE id = ?1",
            [record],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    if let Some((uid, kind, text, at)) = found {
        mark_record(tx, &uid, &kind, &text, &at)?;
        forget_row(tx, "record", "records", record)?;
    }
    Ok(())
}

/// Removes a row and its place in the search index.
fn forget_row(tx: &Transaction, src: &str, table: &str, row: i64) -> rusqlite::Result<()> {
    index::remove(tx, src, row)?;
    tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [row])?;
    Ok(())
}

fn ids(tx: &Transaction, sql: &str, of: i64) -> rusqlite::Result<Vec<i64>> {
    tx.prepare(sql)?.query_map([of], |r| r.get(0))?.collect()
}

fn forget_chat(tx: &Transaction, session_id: &str) -> rusqlite::Result<()> {
    mark(tx, CHAT, session_id)?;
    let session: Option<i64> = tx
        .query_row(
            "SELECT id FROM sessions WHERE session_id = ?1",
            [session_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(session) = session else {
        return Ok(());
    };
    // Each record too: a resumed chat starts with copies of them under another session ID.
    for record in ids(tx, "SELECT id FROM records WHERE session_id = ?1", session)? {
        forget_record(tx, record)?;
    }
    for summary in ids(
        tx,
        "SELECT id FROM summaries WHERE session_id = ?1",
        session,
    )? {
        forget_row(tx, "summary", "summaries", summary)?;
    }
    tx.execute("DELETE FROM jobs WHERE session_id = ?1", [session])?;
    tx.execute("DELETE FROM sessions WHERE id = ?1", [session])?;
    Ok(())
}

fn forget_import(tx: &Transaction, import: i64) -> rusqlite::Result<()> {
    let found = tx
        .query_row(
            "SELECT origin, source, source_id FROM imports WHERE id = ?1",
            [import],
            |r| {
                Ok(import_key(
                    &r.get::<_, String>(0)?,
                    &r.get::<_, String>(1)?,
                    &r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    if let Some(key) = found {
        mark(tx, IMPORT, &key)?;
        forget_row(tx, "import", "imports", import)?;
    }
    Ok(())
}

/// Everything the database holds for a project. Its row stays while it has notes.
fn forget_project(tx: &Transaction, project: i64) -> rusqlite::Result<()> {
    let chats = tx
        .prepare("SELECT session_id FROM sessions WHERE project_id = ?1")?
        .query_map([project], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    for chat in chats {
        forget_chat(tx, &chat)?;
    }
    for import in ids(tx, "SELECT id FROM imports WHERE project_id = ?1", project)? {
        forget_import(tx, import)?;
    }
    let noted: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM notes WHERE project_id = ?1)",
        [project],
        |r| r.get(0),
    )?;
    if !noted {
        tx.execute(
            "DELETE FROM project_aliases WHERE project_id = ?1",
            [project],
        )?;
        tx.execute("DELETE FROM projects WHERE id = ?1", [project])?;
    }
    Ok(())
}

/// Removes the copies of deleted text that lie in files in the data folder.
fn forget_copies(data_dir: &Path, plan: &Plan) {
    // What a summary run that was cut short left. While one is running it is in use, and
    // that run removes it.
    let lock = private_file()
        .create(true)
        .write(true)
        .truncate(false)
        .open(data_dir.join("summarise.lock"));
    if let Ok(lock) = lock
        && lock.try_lock().is_ok()
    {
        let _ = fs::remove_dir_all(data_dir.join("claude-run"));
    }
    // Copies kept by an edit that could not be saved.
    for entry in fs::read_dir(data_dir).into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().starts_with("edit-") {
            continue;
        }
        for (file, _) in &plan.notes {
            let _ = fs::remove_file(entry.path().join(file.file_name().unwrap_or_default()));
        }
        // Only if that left it empty.
        let _ = fs::remove_dir(entry.path());
    }
}

/// Writes the log into the database and cuts it to nothing; false if it is in use.
fn empty_log(conn: &Connection) -> rusqlite::Result<bool> {
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    Ok(busy == 0)
}

fn report(plan: &Plan, all: bool) {
    match all {
        true => println!("Deleted."),
        false => println!("Deleted, except for what is said below."),
    }
    println!("A summary or note made from it may still mention it.");
    let stored = !(plan.chats.is_empty()
        && plan.records.is_empty()
        && plan.summaries.is_empty()
        && plan.imports.is_empty()
        && plan.projects.is_empty());
    if stored {
        println!("Claude Code's own transcripts are not changed.");
    }
    if !plan.notes.is_empty() || !plan.entries.is_empty() {
        println!("Synced copies of the notes, and git history, may still hold it.");
    }
    if !plan.chats.is_empty() {
        println!(
            "Decisions and lessons noted in the chat are kept; delete them by their IDs. \
             Anything imported from claude-mem is separate."
        );
    }
}
