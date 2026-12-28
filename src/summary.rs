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

use crate::config::{self, Config, NO_MODEL};
use crate::note_writer::{append_chat, machine, write_note};
use crate::paths::{create_private_dir, private_file};
use crate::project::{ProjectRef, is_own_folder, memory_dir, notes_dir};
use crate::scrub::scrub;
use crate::store::{Store, project_ref};
use crate::{capture, claude, index, log};

mod input;
mod reply;
use reply::Reply;

/// How long nothing must have happened for a chat to be taken as over, or left open.
const IDLE: Duration = Duration::from_secs(30 * 60);
/// The longest a chat start goes without having the transcripts looked through, in seconds.
const SWEEP_EVERY: i64 = 30 * 60;
/// The most chats one run takes on.
const MAX_JOBS: usize = 10;
const MAX_ATTEMPTS: i64 = 5;
/// The wait, in seconds, after the first failure, the second and so on.
const WAITS: [i64; 4] = [10 * 60, 60 * 60, 6 * 60 * 60, 24 * 60 * 60];

/// Puts a chat in the queue. New activity since it was last queued starts its attempts again.
pub fn queue(tx: &Transaction, session: i64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO jobs(session_id, queued_at, not_before, seen_to)
         VALUES (?1, unixepoch(), unixepoch(),
             (SELECT coalesce(max(id), 0) FROM records WHERE session_id = ?1))
         ON CONFLICT(session_id) DO UPDATE SET
             attempts = 0, not_before = excluded.not_before, last_error = NULL,
             seen_to = excluded.seen_to
         WHERE excluded.seen_to > jobs.seen_to",
        [session],
    )?;
    Ok(())
}

/// Whether part of a chat is worth a summary: it changed a file, or was asked three things.
fn worth(conn: &Connection, session: i64, from: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT coalesce(sum(kind = 'file_change'), 0) > 0
             OR coalesce(sum(kind = 'prompt' AND agent_id IS NULL), 0) >= 3
         FROM records WHERE session_id = ?1 AND id > ?2",
        (session, from),
        |r| r.get(0),
    )
}

fn due(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT session_id FROM jobs WHERE attempts < ?1 AND not_before <= unixepoch()
         ORDER BY queued_at, session_id LIMIT 1",
        [MAX_ATTEMPTS],
        |r| r.get(0),
    )
    .optional()
}

/// Whether there is anything for a summariser to do: a chat is due, or the transcripts
/// have not been looked through lately.
pub fn wanted(conn: &Connection) -> rusqlite::Result<bool> {
    if due(conn)?.is_some() {
        return Ok(true);
    }
    conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM meta
             WHERE key = 'swept' AND unixepoch() - CAST(value AS INTEGER) < ?1)",
        [SWEEP_EVERY],
        |r| r.get(0),
    )
}

/// Captures what no hook did and queues every chat that has gone quiet with something new.
fn sweep(store: &mut Store, data_dir: &Path, projects_dir: &Path) -> rusqlite::Result<()> {
    store.write(|tx| {
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('swept', unixepoch())",
            [],
        )
    })?;
    // What cannot be read is logged; the rest is still summarised.
    if let Err(e) = capture::sweep(store, projects_dir, IDLE) {
        log::write(data_dir, &scrub(&format!("sweep: {e}")));
    }
    store.write(|tx| {
        let mut statement = tx.prepare(
            "SELECT id, coalesce(summarised_to, 0) FROM sessions s
             WHERE (julianday('now') - julianday(last_at)) * 86400 >= ?1 AND EXISTS(
                 SELECT 1 FROM records r
                 WHERE r.session_id = s.id AND r.id > coalesce(s.summarised_to, 0))",
        )?;
        let quiet = statement
            .query_map([IDLE.as_secs() as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(i64, i64)>>>()?;
        for (session, from) in quiet {
            if worth(tx, session, from)? {
                queue(tx, session)?;
            }
        }
        Ok(())
    })
}

/// Works through the due chats and returns how many were summarised. Returns at once if
/// summaries are turned off or another process is at it.
pub fn run(data_dir: &Path, projects_dir: &Path) -> Result<usize, Box<dyn Error>> {
    let config = config::load(data_dir);
    if config.model() == NO_MODEL {
        return Ok(0);
    }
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
    sweep(&mut store, data_dir, projects_dir)?;
    let mut run = Run {
        store,
        config,
        data_dir,
        projects_dir,
    };
    let (mut taken, mut done) = (0, 0);
    while taken < MAX_JOBS
        && let Some(session) = due(run.store.conn())?
    {
        match run.summarise(session) {
            Ok(false) => continue,
            Ok(true) => done += 1,
            Err(e) => run.failed(session, &e.to_string())?,
        }
        taken += 1;
    }
    Ok(done)
}

struct Run<'a> {
    store: Store,
    config: Config,
    data_dir: &'a Path,
    projects_dir: &'a Path,
}

/// A summary saved but not yet written as notes.
struct Saved {
    id: i64,
    to: i64,
    reply: Reply,
}

/// The project a chat's notes are for, and what the chat is called.
struct Target {
    project: ProjectRef,
    session_id: String,
}

impl Run<'_> {
    /// False if the chat was not worth a summary.
    fn summarise(&mut self, session: i64) -> Result<bool, Box<dyn Error>> {
        let target = self.target(session)?;
        let saved = match self.unwritten(session)? {
            Some(saved) => saved,
            None => match self.ask(session, &target)? {
                Some(saved) => saved,
                None => return Ok(false),
            },
        };
        self.write_notes(&target, &saved)?;
        self.store.write(|tx| -> rusqlite::Result<()> {
            tx.execute("UPDATE summaries SET written = 1 WHERE id = ?1", [saved.id])?;
            // A job queued for something newer stays.
            tx.execute(
                "DELETE FROM jobs WHERE session_id = ?1 AND seen_to <= ?2",
                (session, saved.to),
            )?;
            Ok(())
        })?;
        Ok(true)
    }

    fn target(&self, session: i64) -> rusqlite::Result<Target> {
        let conn = self.store.conn();
        let (project, session_id): (i64, String) = conn.query_row(
            "SELECT project_id, session_id FROM sessions WHERE id = ?1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(Target {
            project: project_ref(conn, project)?,
            session_id,
        })
    }

    fn unwritten(&self, session: i64) -> Result<Option<Saved>, Box<dyn Error>> {
        let found: Option<(i64, i64, String)> = self
            .store
            .conn()
            .query_row(
                "SELECT id, to_record, reply FROM summaries
                 WHERE session_id = ?1 AND NOT written ORDER BY id LIMIT 1",
                [session],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((id, to, saved)) = found else {
            return Ok(None);
        };
        let reply = reply::read(&serde_json::from_str(&saved)?).ok_or("saved reply is damaged")?;
        Ok(Some(Saved { id, to, reply }))
    }

    /// Asks for a summary of what is new and saves it; `None` if there is too little.
    fn ask(&mut self, session: i64, target: &Target) -> Result<Option<Saved>, Box<dyn Error>> {
        let conn = self.store.conn();
        let (from, to): (i64, i64) = conn.query_row(
            "SELECT coalesce(summarised_to, 0),
                 (SELECT coalesce(max(id), 0) FROM records WHERE session_id = ?1)
             FROM sessions WHERE id = ?1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if !worth(conn, session, from)? {
            self.store
                .write(|tx| tx.execute("DELETE FROM jobs WHERE session_id = ?1", [session]))?;
            return Ok(None);
        }
        let notes = memory_dir(self.projects_dir, &target.project).map(|dir| {
            let shared = !is_own_folder(&dir, &target.project.key);
            input::existing_notes(&dir, shared.then_some(target.project.name.as_str()))
        });
        let text = input::build(conn, session, (from, to), &notes.unwrap_or_default())?;
        let value = claude::ask(
            &self.config,
            &self.data_dir.join("claude-run"),
            reply::SYSTEM,
            &reply::schema(),
            &text,
        )?;
        let at: String =
            conn.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now')", [], |r| {
                r.get(0)
            })?;
        let reply = reply::check(&value, at)?;
        let id = self
            .store
            .write(|tx| save(tx, session, (from, to), &reply))?;
        Ok(Some(Saved { id, to, reply }))
    }

    fn write_notes(&self, target: &Target, saved: &Saved) -> io::Result<()> {
        // With no memory folder, the summary stays in the database.
        let Some(dir) = &notes_dir(self.projects_dir, &target.project) else {
            return Ok(());
        };
        let reply = &saved.reply;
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
        let key = format!("{}:{}", target.session_id, saved.to);
        append_chat(
            dir,
            project,
            &machine(&self.config),
            &reply.at,
            &reply.title,
            &reply.summary,
            &key,
        )?;
        Ok(())
    }

    fn failed(&mut self, session: i64, why: &str) -> rusqlite::Result<()> {
        let why = scrub(why);
        log::write(self.data_dir, &format!("summary failed: {why}"));
        self.store.write(|tx| {
            tx.execute(
                "UPDATE jobs SET not_before = unixepoch()
                     + CASE attempts WHEN 0 THEN ?3 WHEN 1 THEN ?4 WHEN 2 THEN ?5 ELSE ?6 END,
                     attempts = attempts + 1, last_error = ?2
                 WHERE session_id = ?1",
                (session, &why, WAITS[0], WAITS[1], WAITS[2], WAITS[3]),
            )
        })?;
        Ok(())
    }
}

/// Saves a reply and marks the chat summarised that far, in the one transaction.
fn save(
    tx: &Transaction,
    session: i64,
    (from, to): (i64, i64),
    reply: &Reply,
) -> rusqlite::Result<i64> {
    let body = reply.summary.join("\n");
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
    let project = tx.query_row(
        "SELECT project_id FROM sessions WHERE id = ?1",
        [session],
        |r| r.get(0),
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
        true,
    )?;
    Ok(id)
}
