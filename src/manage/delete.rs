//! `delete`: shows what will go, asks, and removes it from the database and from the files
//! Rusty-Mem wrote. What is deleted is listed, without its text, so that it stays deleted.
//! Where a file cannot be changed or checked, the same command finishes later.
// long-file: ok: one transaction removes each kind of thing, in an order that matters.

use std::env;
use std::error::Error;
use std::fs::{self, TryLockError};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::process;
use std::time::Duration;

use rusqlite::{OptionalExtension, Transaction};

use super::files::{Folders, chat_files, copies, memory_folders, own_note};
use super::plan::{Note, Plan, by_chat, by_excluded, by_ids, by_project};
use super::{Outcome, open};
use crate::backup;
use crate::note_writer::replace;
use crate::output;
use crate::paths::private_file;
use crate::project::norm;
use crate::store::Store;
use crate::store::deleted::{
    CHAT, CHAT_OF, EXCLUDED, FINDING, ID, IMPORT, PROJECT, RECORD, empty_log, finding_key, hash,
    import_key, log_pending, mark, mark_record, note_done, note_going,
};
use crate::transcript::Kind;
use crate::{config, index, notes, summary};

mod asking;
mod replay;
use asking::{confirmed, copies_left, remove_backups};
pub(crate) use replay::apply_deleted;

/// How long emptying the log waits for another process to finish with it.
const WAIT: Duration = Duration::from_secs(5);

/// What to delete.
pub enum Target {
    Ids(Vec<i64>),
    /// A session ID, or the ID of a record or summary of the chat.
    Chat(String),
    Project(String),
    /// Every chat from a folder that is now excluded.
    Excluded,
}

/// With `backups`, the backups of the database go too.
pub fn delete(
    data_dir: &Path,
    target: &Target,
    yes: bool,
    dry_run: bool,
    backups: bool,
) -> Outcome {
    let mut store = open(data_dir)?;
    // What an earlier delete left in the log, whatever becomes of this one.
    empty_log(store.conn(), Duration::ZERO, true)?;
    let folders = memory_folders(store.conn(), data_dir)?;
    let plan = match target {
        Target::Ids(ids) => by_ids(&store, data_dir, &folders, ids)?,
        Target::Chat(chat) => by_chat(&store, &folders, chat)?,
        Target::Project(name) => by_project(&store, name)?,
        Target::Excluded => by_excluded(&store, &folders, &config::load(data_dir))?,
    };
    if plan.is_empty() {
        print!("{}", plan.shown);
        let emptied = dry_run || empty_log(store.conn(), WAIT, false)?;
        match emptied {
            true => println!("Nothing left to delete."),
            false => println!("{}", log_left(data_dir)),
        }
        let mut removed = true;
        let copies = backup::count(data_dir);
        if backups && copies > 0 {
            println!("{}", copies_left(data_dir, true));
        }
        if backups && !dry_run {
            if copies > 0 && !yes && !confirmed()? {
                println!("Nothing was deleted.");
                return Ok(false);
            }
            removed = remove_backups(&backup::guard(data_dir)?, data_dir);
        }
        return Ok(emptied && removed);
    }
    print!("This will be deleted:\n{}", plan.shown);
    if !plan.problems.is_empty() {
        println!("Not all of it can be deleted now:");
        for problem in &plan.problems {
            println!("  {problem}");
        }
    }
    let copies = backup::count(data_dir);
    if dry_run {
        if copies > 0 {
            println!("{}", copies_left(data_dir, backups));
        }
        println!("Dry run: nothing was deleted.");
        return Ok(plan.problems.is_empty());
    }
    if backups && copies > 0 {
        println!("{}", copies_left(data_dir, true));
    }
    if !yes && !confirmed()? {
        println!("Nothing was deleted.");
        return Ok(false);
    }
    // No copy is made while this is half done, and no restore.
    let guard = backup::guard(data_dir)?;
    // On record before any note's file is touched, in case this is cut off.
    store.write(|tx| {
        plan.notes
            .iter()
            .try_for_each(|note| note_going(tx, note.id, &note.stored))
    })?;
    let mut problems = remove(&mut store, data_dir, &folders, &plan)?;
    problems.extend(forget_summary_input(data_dir));
    // The index of the files that changed, before the log is emptied.
    notes::refresh_configured(&mut store, data_dir);
    let emptied = empty_log(store.conn(), WAIT, false)?;
    report(&plan, problems.is_empty(), emptied);
    if !emptied {
        println!("{}", log_left(data_dir));
    }
    for problem in &problems {
        eprintln!("rusty-mem: {problem}");
    }
    let mut removed = true;
    if backups {
        removed = remove_backups(&guard, data_dir);
    } else if copies > 0 {
        println!("{}", copies_left(data_dir, false));
    }
    Ok(problems.is_empty() && emptied && removed)
}

/// Removes everything in the plan, holding the database's write lock throughout, so that no
/// summary is being written meanwhile. Files go first. A chat goes from the database whatever
/// becomes of them; a summary or note that was asked for by ID stays while its file does.
/// Returns why anything was left.
fn remove(
    store: &mut Store,
    data_dir: &Path,
    folders: &Folders,
    plan: &Plan,
) -> Result<Vec<String>, Box<dyn Error>> {
    store.write(|tx| {
        let (files, mut problems) = chat_files(folders, &plan.entries);
        for (file, without, _) in files {
            match replace(&file, without.as_bytes()) {
                Ok(()) => notes::forget(tx, &norm(&file))?,
                Err(e) => problems.push(format!("{}: {e}", file.display())),
            }
        }
        // An entry that may be left keeps its summary, to be asked for again.
        let entries_gone = problems.is_empty();
        for chat in &plan.chats {
            forget_chat(tx, chat)?;
            if plan.excluded {
                mark(tx, EXCLUDED, chat)?;
            }
        }
        for &record in &plan.records {
            forget_record(tx, record)?;
        }
        if entries_gone {
            for &summary in &plan.summaries {
                for finding in ids(tx, "SELECT id FROM findings WHERE summary_id = ?1", summary)? {
                    forget_finding(tx, finding)?;
                }
                forget_row(tx, "summary", "summaries", summary)?;
            }
        }
        for &import in &plan.imports {
            forget_import(tx, import)?;
        }
        for &finding in &plan.findings {
            forget_finding(tx, finding)?;
        }
        for &project in &plan.projects {
            forget_project(tx, project)?;
        }
        if let Some(name) = &plan.project {
            mark(tx, PROJECT, &hash(name))?;
        }
        for note in &plan.notes {
            match remove_note(data_dir, folders, note) {
                Ok(()) => {
                    note_done(tx, note.id, false)?;
                    notes::forget(tx, &note.stored)?;
                    let stem = note.file.file_stem().unwrap_or_default().to_string_lossy();
                    summary::forget_note(tx, &stem)?;
                }
                Err(why) => {
                    // Still on record if the file went and something else failed.
                    if note.file.try_exists().unwrap_or(false) {
                        note_done(tx, note.id, true)?;
                    }
                    problems.push(why);
                }
            }
        }
        notes::mark_superseded(tx)?;
        // Deleted words stay in the search index until its pieces are merged.
        tx.execute("INSERT INTO docs_fts(docs_fts) VALUES ('optimize')", [])?;
        log_pending(tx)?;
        Ok(problems)
    })
}

/// Removes a note's copies and then the note, which stays if a copy does.
fn remove_note(data_dir: &Path, folders: &Folders, note: &Note) -> Result<(), String> {
    let failed = |path: &Path, e: io::Error| format!("{}: {e}", path.display());
    match fs::read(&note.file) {
        Ok(now) if now != note.was => {
            return Err(format!(
                "{}: it changed while the question waited, so it was not deleted",
                note.file.display()
            ));
        }
        Ok(_) => {
            own_note(folders, &note.file)?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(failed(&note.file, e)),
    }
    let others = copies(data_dir, &note.file).map_err(|e| failed(&note.file, e))?;
    for other in others.iter().chain([&note.file]) {
        match fs::remove_file(other) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(failed(other, e)),
            _ => {}
        }
        // Tests cut a delete off here; a released program does not read the variable.
        if other == &note.file
            && cfg!(debug_assertions)
            && env::var_os("RUSTY_MEM_TEST_CRASH").is_some()
        {
            process::exit(9);
        }
        // An edit's folder, if that left it empty.
        if let Some(folder) = other.parent()
            && folder.parent() == Some(data_dir)
        {
            let _ = fs::remove_dir(folder);
        }
    }
    Ok(())
}

/// Notes a search result's ID as deleted, so that asking for it again is not an error.
fn mark_id<T: rusqlite::ToSql>(
    tx: &Transaction,
    src: &str,
    row: &str,
    key: T,
) -> rusqlite::Result<()> {
    let id: Option<i64> = tx
        .query_row(
            &format!("SELECT id FROM docs WHERE src = '{src}' AND src_id = ({row})"),
            [key],
            |r| r.get(0),
        )
        .optional()?;
    match id {
        Some(id) => mark(tx, ID, &id.to_string()),
        None => Ok(()),
    }
}

fn forget_record(tx: &Transaction, record: i64) -> rusqlite::Result<()> {
    let found = tx
        .query_row(
            "SELECT uid, kind, text, at, session_id, coalesce(tool, '') FROM records
             WHERE id = ?1",
            [record],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )
        .optional()?;
    if let Some((uid, kind, text, at, session, tool)) = found {
        mark_record(tx, &uid, &kind, &text, &at)?;
        // No summary is made from output.
        if kind != Kind::Output.as_str() {
            forget_unwritten(tx, session, record)?;
        }
        forget_row(tx, "record", "records", record)?;
        // What a command printed goes with it, and is not stored if it has yet to come.
        if kind != Kind::Output.as_str() && output::may_print(&tool) {
            let printed = output::uid_for(&uid);
            mark(tx, RECORD, &printed)?;
            let row = tx
                .query_row("SELECT id FROM records WHERE uid = ?1", [&printed], |r| {
                    r.get(0)
                })
                .optional()?;
            if let Some(row) = row {
                forget_record(tx, row)?;
            }
        }
    }
    Ok(())
}

/// Removes one finding, and notes its chat and title so that it is not saved again.
fn forget_finding(tx: &Transaction, finding: i64) -> rusqlite::Result<()> {
    let found: Option<(String, String)> = tx
        .query_row(
            "SELECT s.session_id, f.title FROM findings f
             JOIN sessions s ON s.id = f.session_id WHERE f.id = ?1",
            [finding],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((chat, title)) = found {
        mark(tx, FINDING, &finding_key(&chat, &title))?;
        forget_row(tx, "finding", "findings", finding)?;
    }
    Ok(())
}

/// Drops a saved reply that was made from a record and is not yet in any note; the chat is
/// summarised again without the record.
fn forget_unwritten(tx: &Transaction, session: i64, record: i64) -> rusqlite::Result<()> {
    let made = tx
        .prepare(
            "SELECT id, from_record FROM summaries WHERE session_id = ?1 AND NOT written
                 AND from_record < ?2 AND to_record >= ?2",
        )?
        .query_map([session, record], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(i64, i64)>>>()?;
    for (summary, from) in made {
        // Its findings are made again with it.
        for finding in ids(tx, "SELECT id FROM findings WHERE summary_id = ?1", summary)? {
            forget_row(tx, "finding", "findings", finding)?;
        }
        forget_row(tx, "summary", "summaries", summary)?;
        tx.execute(
            "UPDATE sessions SET summarised_to = min(summarised_to, ?2) WHERE id = ?1",
            [session, from],
        )?;
    }
    Ok(())
}

/// Removes a row and its place in the search index.
fn forget_row(tx: &Transaction, src: &str, table: &str, row: i64) -> rusqlite::Result<()> {
    mark_id(tx, src, "?1", row)?;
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
    // The IDs that named it, so that it can still be named by them.
    for item in ids(
        tx,
        "SELECT id FROM docs WHERE src = 'record'
             AND src_id IN (SELECT id FROM records WHERE session_id = ?1)
         UNION ALL SELECT id FROM docs WHERE src = 'summary'
             AND src_id IN (SELECT id FROM summaries WHERE session_id = ?1)
         UNION ALL SELECT id FROM docs WHERE src = 'finding'
             AND src_id IN (SELECT id FROM findings WHERE session_id = ?1)",
        session,
    )? {
        mark(tx, CHAT_OF, &format!("{item}:{session_id}"))?;
    }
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
    for finding in ids(tx, "SELECT id FROM findings WHERE session_id = ?1", session)? {
        forget_row(tx, "finding", "findings", finding)?;
    }
    tx.execute("DELETE FROM jobs WHERE session_id = ?1", [session])?;
    tx.execute(
        "DELETE FROM history_shown WHERE session_id = ?1",
        [session_id],
    )?;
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

/// Removes what a summary run that was cut short left of a chat. While one is running it is
/// in use, and that run removes it.
fn forget_summary_input(data_dir: &Path) -> Option<String> {
    let folder = data_dir.join("claude-run");
    let failed = |e: io::Error| Some(format!("{}: {e}", folder.display()));
    let lock = private_file()
        .create(true)
        .write(true)
        .truncate(false)
        .open(data_dir.join("summarise.lock"));
    let lock = match lock {
        Ok(lock) => lock,
        Err(e) => return failed(e),
    };
    match lock.try_lock() {
        Ok(()) => match fs::remove_dir_all(&folder) {
            Err(e) if e.kind() != ErrorKind::NotFound => failed(e),
            _ => None,
        },
        Err(TryLockError::WouldBlock) => {
            println!("A summary is being made; its copy of the chat goes when it ends.");
            None
        }
        Err(TryLockError::Error(e)) => failed(e),
    }
}

fn log_left(data_dir: &Path) -> String {
    format!(
        "Not finished: another process is using the database, so its log could not be \
         emptied. The deleted text may still be in rusty-mem.db-wal and rusty-mem.db in {}. \
         When that process has finished, run this command again; any later delete, or \
         summary run, also finishes it.",
        data_dir.display()
    )
}

fn report(plan: &Plan, all: bool, emptied: bool) {
    match all {
        true if emptied => println!("Deleted."),
        true => println!("Removed from memory."),
        false if !plan.chats.is_empty() => println!(
            "The chat has gone from the database, but not every file could be checked or \
             changed, and its entry may remain in those named below. Put them right, then run \
             the same command again."
        ),
        false => println!(
            "Not everything was deleted. Put right what is said below, then run the same \
             command again."
        ),
    }
    println!("A summary, finding or note made from it may still mention it.");
    let stored = !(plan.chats.is_empty()
        && plan.records.is_empty()
        && plan.summaries.is_empty()
        && plan.imports.is_empty()
        && plan.findings.is_empty()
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
