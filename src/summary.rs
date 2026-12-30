//! Summarises chats that have finished, one at a time: one model call, then notes.
//!
//! A chat waits in `jobs`. The model's reply is saved before any note is written, so that
//! a run cut short is taken up again without asking twice.

use std::error::Error;
use std::fs::TryLockError;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Transaction};

use crate::claude::Failure;
use crate::config::{self, Config};
use crate::note_writer::{append_chat, machine, note_name, write_note};
use crate::paths::{create_private_dir, private_file};
use crate::project::{ProjectRef, folder_key, is_own_folder, memory_dir, notes_dir};
use crate::scrub::scrub;
use crate::store::deleted::{CHAT, empty_log, is_deleted};
use crate::store::{Store, chat_ref};
use crate::{claude, index, log};

mod finding;
mod input;
mod part;
mod queue;
mod reply;
mod tidy;
pub use part::{checkpoint, unsummarised};
pub use queue::{
    MAX_ATTEMPTS, allowed, excluded, queue, retry, turned_off, turned_on, uninstalled, wanted,
};
use reply::Reply;

/// Whether the transcripts have not been looked through lately.
pub fn unswept(conn: &Connection, projects_dir: &Path) -> rusqlite::Result<bool> {
    Ok(!queue::swept_lately(conn, &folder_key(projects_dir))?)
}

/// The most chats one run takes on.
const MAX_JOBS: usize = 10;

/// Why a chat was not summarised, or its notes not written.
enum Trouble {
    /// No reply from `claude`, or not one that can be used.
    Claude(Failure),
    /// The memory folder could not be written.
    Folder(String),
    Other(Box<dyn Error>),
}

impl From<rusqlite::Error> for Trouble {
    fn from(e: rusqlite::Error) -> Trouble {
        Trouble::Other(e.into())
    }
}

/// Works through the due chats of one projects folder and returns how many were
/// summarised. Returns at once if summaries are not allowed or another process is at it.
/// Unless `full`, the memory folders and transcripts are not looked through again if that
/// was done lately.
pub fn run(data_dir: &Path, projects_dir: &Path, full: bool) -> Result<usize, Box<dyn Error>> {
    let config = config::load_for(data_dir, Some(projects_dir));
    create_private_dir(data_dir)?;
    let lock = private_file()
        .create(true)
        .write(true)
        .truncate(false)
        .open(data_dir.join("summarise.lock"))?;
    // Released when the file is closed, however this process ends.
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(0),
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    let mut store = Store::open(data_dir)?;
    // A saved reply must be on the disk before notes are written from it.
    store.conn().pragma_update(None, "synchronous", "FULL")?;
    // What a delete could not finish.
    empty_log(store.conn(), Duration::from_secs(1), true)?;
    let summaries = allowed(&mut store, data_dir, &config)?;
    if uninstalled(store.conn(), projects_dir)? {
        return Ok(0);
    }
    let folder = folder_key(projects_dir);
    let round = full || !queue::swept_lately(store.conn(), &folder)?;
    if !summaries {
        // With summaries off, what no hook captured is still not to be lost.
        if round && !config.exclude.unknown {
            queue::catch_up(&mut store, data_dir, projects_dir, &config.exclude)?;
        }
        return Ok(0);
    }
    tidy::leftovers(data_dir, projects_dir, round);
    if round {
        queue::sweep(&mut store, data_dir, projects_dir, &config.exclude)?;
    }
    let mut run = Run {
        store,
        config,
        folder,
        data_dir,
        projects_dir,
    };
    let (mut taken, mut done) = (0, 0);
    while taken < MAX_JOBS
        && !uninstalled(run.store.conn(), projects_dir)?
        && let Some(session) = queue::due(run.store.conn(), &run.folder)?
    {
        match run.summarise(session) {
            Ok(false) => continue,
            Ok(true) => done += 1,
            Err(trouble) => {
                if !run.note(session, trouble)? {
                    break;
                }
            }
        }
        taken += 1;
    }
    Ok(done)
}

struct Run<'a> {
    store: Store,
    config: Config,
    /// The projects folder as the database knows it.
    folder: String,
    data_dir: &'a Path,
    projects_dir: &'a Path,
}

/// A summary saved but not yet written as notes.
struct Saved {
    id: i64,
    to: i64,
}

/// The project a chat's notes are for, and what the chat is called.
struct Target {
    project: ProjectRef,
    session_id: String,
}

impl Run<'_> {
    /// False if the chat was not worth a summary.
    fn summarise(&mut self, session: i64) -> Result<bool, Trouble> {
        // The user may delete the chat at any point from here on.
        let Some(target) = self.target(session).optional()? else {
            return Ok(false);
        };
        // Excluded since it was queued: nothing is asked, and no saved reply is written.
        if queue::excluded(self.store.conn(), session, &self.config.exclude)? {
            self.store
                .write(|tx| tx.execute("DELETE FROM jobs WHERE session_id = ?1", [session]))?;
            return Ok(false);
        }
        let saved = match self.unwritten(session)? {
            Some(saved) => saved,
            None => match self.ask(session, &target)? {
                Some(saved) => saved,
                None => return Ok(false),
            },
        };
        // Under the write lock, and from the reply as it now is, so that nothing the user
        // has deleted meanwhile is written back.
        let (config, projects_dir) = (&self.config, self.projects_dir);
        self.store.write(|tx| -> Result<bool, Trouble> {
            let found: Option<String> = tx
                .query_row(
                    "SELECT reply FROM summaries WHERE id = ?1",
                    [saved.id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(found) = found else {
                return Ok(false);
            };
            if kept_project(tx, session)?.is_none() {
                return Ok(false);
            }
            let reply = read_saved(&found)
                .ok_or_else(|| Trouble::Other("saved reply is damaged".into()))?;
            write_notes(config, projects_dir, &target, &reply, saved.to)
                .map_err(|e| Trouble::Folder(format!("notes not written: {e}")))?;
            tx.execute("UPDATE summaries SET written = 1 WHERE id = ?1", [saved.id])?;
            // A job queued for something newer stays.
            tx.execute(
                "DELETE FROM jobs WHERE session_id = ?1 AND seen_to <= ?2",
                (session, saved.to),
            )?;
            Ok(true)
        })
    }

    /// Records what went wrong; false if the run should end.
    fn note(&mut self, session: i64, trouble: Trouble) -> rusqlite::Result<bool> {
        let why = scrub(&match &trouble {
            Trouble::Claude(failure) => failure.to_string(),
            Trouble::Folder(why) => why.clone(),
            Trouble::Other(e) => e.to_string(),
        });
        log::write(self.data_dir, &format!("summary failed: {why}"));
        match trouble {
            Trouble::Claude(Failure::General(_)) => {
                // Met before, with other chats answered since: the trouble is this one's.
                if queue::refused(&mut self.store, &self.folder, session)? {
                    queue::failed(&mut self.store, session, &why)?;
                } else {
                    queue::pause(&mut self.store, &self.folder, session, &why)?;
                    return Ok(false);
                }
            }
            Trouble::Claude(Failure::TimedOut(_)) => {
                queue::failed(&mut self.store, session, &why)?;
                return Ok(false);
            }
            Trouble::Folder(_) => queue::defer(&mut self.store, session, &why)?,
            Trouble::Claude(Failure::Chat(_)) | Trouble::Other(_) => {
                queue::failed(&mut self.store, session, &why)?;
            }
        }
        Ok(true)
    }

    fn target(&self, session: i64) -> rusqlite::Result<Target> {
        let conn = self.store.conn();
        let session_id = conn.query_row(
            "SELECT session_id FROM sessions WHERE id = ?1",
            [session],
            |r| r.get(0),
        )?;
        Ok(Target {
            project: chat_ref(conn, session)?,
            session_id,
        })
    }

    fn unwritten(&self, session: i64) -> rusqlite::Result<Option<Saved>> {
        self.store
            .conn()
            .query_row(
                "SELECT id, to_record FROM summaries
                 WHERE session_id = ?1 AND NOT written ORDER BY id LIMIT 1",
                [session],
                |r| {
                    Ok(Saved {
                        id: r.get(0)?,
                        to: r.get(1)?,
                    })
                },
            )
            .optional()
    }

    /// Asks for a summary of what is new and saves it; `None` if there is too little.
    fn ask(&mut self, session: i64, target: &Target) -> Result<Option<Saved>, Trouble> {
        let conn = self.store.conn();
        let found: Option<(i64, i64)> = conn
            .query_row(
                "SELECT coalesce(summarised_to, 0),
                     (SELECT coalesce(max(id), 0) FROM records WHERE session_id = ?1)
                 FROM sessions WHERE id = ?1",
                [session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((from, to)) = found else {
            return Ok(None);
        };
        if !part::worth_ending(conn, session, from)? {
            self.store
                .write(|tx| tx.execute("DELETE FROM jobs WHERE session_id = ?1", [session]))?;
            return Ok(None);
        }
        let notes = memory_dir(self.projects_dir, &target.project).map(|dir| {
            let shared = !is_own_folder(&dir, &target.project.key);
            input::existing_notes(&dir, shared.then_some(target.project.name.as_str()))
        });
        // Counted first: one deleted from here on means the reply is not to be used.
        let part = Part {
            from,
            to,
            records: count(conn, session, (from, to))?,
        };
        let (text, files) = input::build(conn, session, (from, to), &notes.unwrap_or_default())?;
        let answer = claude::ask(
            &self.config,
            &self.data_dir.join("claude-run"),
            reply::SYSTEM,
            &reply::schema(),
            &text,
        );
        if matches!(answer, Ok(_) | Err(Failure::Chat(_))) {
            queue::unpause(&mut self.store, &self.folder)?;
        }
        if answer.is_ok() {
            queue::answered(&mut self.store, &self.folder)?;
        }
        let value = answer.map_err(Trouble::Claude)?;
        let at: String = self.store.conn().query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now')",
            [],
            |r| r.get(0),
        )?;
        let reply =
            reply::check(&value, at, &files).map_err(|why| Trouble::Claude(Failure::Chat(why)))?;
        let id = self.store.write(|tx| save(tx, session, &part, &reply))?;
        Ok(id.map(|id| Saved { id, to }))
    }
}

fn read_saved(saved: &str) -> Option<Reply> {
    reply::read(&serde_json::from_str(saved).ok()?)
}

fn write_notes(
    config: &Config,
    projects_dir: &Path,
    target: &Target,
    reply: &Reply,
    to: i64,
) -> io::Result<()> {
    // With memory off, or no folder for the project, the summary stays in the database.
    let Some(dir) = &notes_dir(projects_dir, &target.project)? else {
        return Ok(());
    };
    let project = &target.project.name;
    for (note, id) in &reply.notes {
        match write_note(dir, project, note, &reply.at, id) {
            // Written before the run was cut short, or since changed by hand.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            written => {
                written?;
            }
        }
    }
    let key = format!("{}:{to}", target.session_id);
    append_chat(
        dir,
        project,
        &machine(config),
        &reply.at,
        &reply.title,
        &reply.lines(),
        &key,
    )?;
    Ok(())
}

/// Takes a deleted note out of the saved replies, which hold its text.
pub(crate) fn forget_note(tx: &Transaction, name: &str) -> rusqlite::Result<()> {
    let saved = tx
        .prepare("SELECT id, reply FROM summaries")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(i64, String)>>>()?;
    for (id, saved) in saved {
        let Some(mut reply) = read_saved(&saved) else {
            continue;
        };
        let before = reply.notes.len();
        reply.notes.retain(|(note, id)| note_name(note, id) != name);
        if reply.notes.len() < before {
            tx.execute(
                "UPDATE summaries SET reply = ?2 WHERE id = ?1",
                (id, reply.saved()),
            )?;
        }
    }
    Ok(())
}

/// The records a reply was made from: how many there were between two IDs.
struct Part {
    from: i64,
    to: i64,
    records: i64,
}

fn count(conn: &Connection, session: i64, (from, to): (i64, i64)) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT count(*) FROM records WHERE session_id = ?1 AND id > ?2 AND id <= ?3",
        [session, from, to],
        |r| r.get(0),
    )
}

/// The project of a chat that has not been deleted.
fn kept_project(tx: &Transaction, session: i64) -> rusqlite::Result<Option<i64>> {
    let found: Option<(String, i64)> = tx
        .query_row(
            "SELECT session_id, project_id FROM sessions WHERE id = ?1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match found {
        Some((chat, project)) if !is_deleted(tx, CHAT, &chat)? => Ok(Some(project)),
        _ => Ok(None),
    }
}

/// Saves a reply and marks the chat summarised that far, in the one transaction.
fn save(
    tx: &Transaction,
    session: i64,
    part: &Part,
    reply: &Reply,
) -> rusqlite::Result<Option<i64>> {
    let (from, to) = (part.from, part.to);
    // Deleted while the model was answering.
    let Some(project) = kept_project(tx, session)? else {
        return Ok(None);
    };
    // The reply may say what a deleted record did: the chat waits, and is asked about anew.
    if count(tx, session, (from, to))? < part.records {
        tx.execute(
            "UPDATE jobs SET not_before = unixepoch() + 60 WHERE session_id = ?1",
            [session],
        )?;
        return Ok(None);
    }
    let body = reply.lines().join("\n");
    tx.execute(
        "INSERT INTO summaries(session_id, from_record, to_record, title, body, at, reply)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (
            session,
            from,
            to,
            &reply.title,
            &body,
            &reply.at,
            reply.saved(),
        ),
    )?;
    let id = tx.last_insert_rowid();
    tx.execute(
        "UPDATE sessions SET summarised_to = ?2 WHERE id = ?1",
        (session, to),
    )?;
    index::add(
        tx,
        "summary",
        id,
        project,
        None,
        "summary",
        &reply.at,
        &reply.title,
        &body,
        Some(&index::with_title(&reply.title, &body)),
    )?;
    let chat: String = tx.query_row(
        "SELECT session_id FROM sessions WHERE id = ?1",
        [session],
        |r| r.get(0),
    )?;
    finding::save(
        tx,
        (session, &chat),
        (id, project, &reply.at),
        &reply.findings,
    )?;
    Ok(Some(id))
}
