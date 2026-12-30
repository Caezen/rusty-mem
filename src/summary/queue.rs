//! Which chats are waiting for a summary and which may be worked on now. The baseline, the
//! sweep, the pause and the queue are each kept per projects folder, so that one Claude
//! Code profile's login is never used on another's chats.

use std::fs;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Transaction};

use crate::config::{Config, NO_MODEL};
use crate::exclude::Exclusions;
use crate::project::folder_key;
use crate::scrub::scrub;
use crate::store::Store;
use crate::{capture, log};

/// How long nothing must have happened for a chat to be taken as over, or left open.
const IDLE: Duration = Duration::from_secs(30 * 60);
/// An open chat is summarised in part once this much is new, in bytes of what was said,
/// changed and run.
const PART_BYTES: i64 = 40 * 1024;
/// Or once the oldest of what is new is this old, in seconds.
const PART_AGE: i64 = 15 * 60;
/// The longest a chat start goes without having the transcripts looked through, in seconds.
const SWEEP_EVERY: i64 = 30 * 60;
/// The sweep leaves older chats alone: a long backlog is not worth the allowance.
const BACKLOG: &str = "-7 days";
pub const MAX_ATTEMPTS: i64 = 5;
/// The wait, in seconds, after a chat's first failure, its second and so on.
const WAITS: [i64; 4] = [10 * 60, 60 * 60, 6 * 60 * 60, 24 * 60 * 60];
/// The pause after `claude` fails altogether, growing to the last and staying there.
const PAUSES: [i64; 3] = [10 * 60, 60 * 60, 6 * 60 * 60];
/// The wait after a memory folder could not be written.
const FOLDER_WAIT: i64 = 10 * 60;

/// Puts a chat in the queue. New activity since it was last queued starts its attempts again.
pub fn queue(tx: &Transaction, session: i64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO jobs(session_id, queued_at, not_before, seen_to)
         SELECT id, unixepoch(), unixepoch(),
             (SELECT coalesce(max(id), 0) FROM records WHERE session_id = ?1)
         FROM sessions WHERE id = ?1 AND session_id NOT IN
             (SELECT key FROM deleted WHERE kind = 'chat')
         ON CONFLICT(session_id) DO UPDATE SET
             attempts = 0, not_before = excluded.not_before, last_error = NULL,
             general_seen = NULL, seen_to = excluded.seen_to
         WHERE excluded.seen_to > jobs.seen_to",
        [session],
    )?;
    Ok(())
}

/// Whether a chat already captured is from a folder now excluded.
pub fn excluded(conn: &Connection, session: i64, exclude: &Exclusions) -> rusqlite::Result<bool> {
    let cwd: Option<String> = conn
        .query_row("SELECT cwd FROM sessions WHERE id = ?1", [session], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(cwd.is_some_and(|cwd| exclude.folder(Path::new(&cwd))))
}

/// Queues an open chat for a part summary if one is due, and says whether a summariser
/// should be started. A chat already queued is left as it is, since queuing it again would
/// start its attempts again, and nothing is started while it waits out a failure.
pub fn checkpoint(
    store: &mut Store,
    config: &Config,
    projects_dir: &Path,
    session_id: &str,
) -> rusqlite::Result<bool> {
    if config.as_it_goes_off {
        return Ok(false);
    }
    let folder = folder_key(projects_dir);
    store.write(|tx| {
        if paused(tx, &folder)? {
            return Ok(false);
        }
        let found: Option<(i64, i64, Option<bool>)> = tx
            .query_row(
                "SELECT s.id, coalesce(s.summarised_to, 0),
                     j.attempts >= ?2 OR j.not_before > unixepoch()
                 FROM sessions s LEFT JOIN jobs j ON j.session_id = s.id
                 WHERE s.session_id = ?1",
                (session_id, MAX_ATTEMPTS),
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((session, from, waiting)) = found else {
            return Ok(false);
        };
        if waiting == Some(true)
            || excluded(tx, session, &config.exclude)?
            || !worth(tx, session, from)?
            || !enough(tx, session, from)?
        {
            return Ok(false);
        }
        if waiting.is_none() {
            queue(tx, session)?;
        }
        Ok(true)
    })
}

/// Whether what is new in an open chat is large enough, or old enough, to summarise now.
fn enough(conn: &Connection, session: i64, from: i64) -> rusqlite::Result<bool> {
    // Read through `records_by_session`, so only what is new is looked at.
    conn.query_row(
        "SELECT coalesce(sum(length(CAST(text AS BLOB)))
                 FILTER (WHERE kind IN ('prompt', 'reply', 'file_change', 'command')), 0) >= ?3
             OR coalesce((julianday('now') - julianday(min(nullif(at, '')))) * 86400 >= ?4, 0)
         FROM records WHERE session_id = ?1 AND id > ?2",
        (session, from, PART_BYTES, PART_AGE),
        |r| r.get(0),
    )
}

fn meta(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT CAST(value AS TEXT) FROM meta WHERE key = ?1",
        [key],
        |r| r.get(0),
    )
    .optional()
}

fn set_meta(conn: &Connection, key: &str, value: impl rusqlite::ToSql) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
        (key, value),
    )?;
    Ok(())
}

fn drop_meta(store: &mut Store, key: &str) -> rusqlite::Result<()> {
    // Looked for first, so that nothing is written when there is nothing to drop.
    if meta(store.conn(), key)?.is_some() {
        store.write(|tx| tx.execute("DELETE FROM meta WHERE key = ?1", [key]))?;
    }
    Ok(())
}

/// Gives the chats of one projects folder that used all their attempts a fresh start, and
/// ends a pause. Returns how many chats that was.
pub fn retry(data_dir: &Path, projects_dir: &Path) -> rusqlite::Result<usize> {
    let mut store = Store::open(data_dir)?;
    let folder = folder_key(projects_dir);
    unpause(&mut store, &folder)?;
    store.write(|tx| {
        tx.execute(
            "UPDATE jobs SET attempts = 0, not_before = unixepoch(), general_seen = NULL
             WHERE attempts >= ?2
                 AND session_id IN (SELECT id FROM sessions WHERE projects = ?1)",
            (&folder, MAX_ATTEMPTS),
        )
    })
}

/// Rusty-Mem has been uninstalled for this projects folder. Helpers of chats still open
/// must capture no more.
pub fn turned_off(store: &mut Store, projects_dir: &Path) -> rusqlite::Result<()> {
    let key = format!("uninstalled:{}", folder_key(projects_dir));
    store.write(|tx| set_meta(tx, &key, 1))
}

pub fn uninstalled(conn: &Connection, projects_dir: &Path) -> rusqlite::Result<bool> {
    let key = format!("uninstalled:{}", folder_key(projects_dir));
    meta(conn, &key).map(|found| found.is_some())
}

/// Rusty-Mem has been switched on again for this projects folder: what was waiting is
/// dropped, unless its reply is saved, and no chat from before now is caught up.
pub fn turned_on(store: &mut Store, projects_dir: &Path) -> rusqlite::Result<()> {
    let folder = folder_key(projects_dir);
    store.write(|tx| {
        tx.execute(
            "DELETE FROM jobs WHERE session_id IN (SELECT id FROM sessions WHERE projects = ?1)
                 AND session_id NOT IN (SELECT session_id FROM summaries WHERE NOT written)",
            [&folder],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, unixepoch())",
            [format!("on_since:{folder}")],
        )?;
        tx.execute(
            "DELETE FROM meta WHERE key = ?1",
            [format!("uninstalled:{folder}")],
        )?;
        Ok(())
    })
}

/// Whether chats are to be summarised. A `config.json` that cannot be understood stops it,
/// since it may say not to; that is logged once for each change to the file. Turning summaries
/// off and on again is noted, so that the chats in between are not caught up.
pub fn allowed(store: &mut Store, data_dir: &Path, config: &Config) -> rusqlite::Result<bool> {
    if config.exclude.unknown {
        let changed = fs::metadata(data_dir.join("config.json"))
            .and_then(|file| Ok((file.len(), file.modified()?)))
            .ok()
            .and_then(|(len, at)| Some((len, at.duration_since(UNIX_EPOCH).ok()?.as_nanos())));
        let seen = format!("{changed:?}");
        if meta(store.conn(), "config_broken")?.as_ref() != Some(&seen) {
            for problem in &config.problems {
                log::write(
                    data_dir,
                    &scrub(&format!("nothing is captured or summarised: {problem}")),
                );
            }
            store.write(|tx| set_meta(tx, "config_broken", &seen))?;
        }
        return Ok(false);
    }
    drop_meta(store, "config_broken")?;
    let off = meta(store.conn(), "summaries_off")?.is_some();
    if config.model() == NO_MODEL {
        if !off {
            store.write(|tx| set_meta(tx, "summaries_off", 1))?;
        }
        return Ok(false);
    }
    if off {
        store.write(|tx| -> rusqlite::Result<()> {
            tx.execute("DELETE FROM meta WHERE key = 'summaries_off'", [])?;
            tx.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES ('on_since', unixepoch())",
                [],
            )?;
            Ok(())
        })?;
    }
    Ok(true)
}

/// Whether `claude` has lately failed altogether, so that nothing should be asked of it.
pub(super) fn paused(conn: &Connection, folder: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM meta
             WHERE key = ?1 AND CAST(value AS INTEGER) > unixepoch())",
        [format!("paused_until:{folder}")],
        |r| r.get(0),
    )
}

/// Waits before asking again, longer each time, and puts the chat that met the failure
/// behind the others: it may be the only one that `claude` refuses. No attempt is counted.
pub(super) fn pause(
    store: &mut Store,
    folder: &str,
    session: i64,
    why: &str,
) -> rusqlite::Result<()> {
    store.write(|tx| {
        let times = format!("pauses:{folder}");
        let before = meta(tx, &times)?.and_then(|n| n.parse::<usize>().ok());
        let before = before.unwrap_or(0);
        let wait = PAUSES[before.min(PAUSES.len() - 1)];
        set_meta(tx, &times, (before + 1) as i64)?;
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, unixepoch() + ?2)",
            (format!("paused_until:{folder}"), wait),
        )?;
        tx.execute(
            "UPDATE jobs SET queued_at = (SELECT max(queued_at) + 1 FROM jobs), last_error = ?2
             WHERE session_id = ?1",
            (session, why),
        )?;
        Ok(())
    })
}

/// `claude` answered, so the next failure starts the waits again.
pub(super) fn unpause(store: &mut Store, folder: &str) -> rusqlite::Result<()> {
    drop_meta(store, &format!("pauses:{folder}"))?;
    drop_meta(store, &format!("paused_until:{folder}"))
}

/// `claude` gave a reply that can be used.
pub(super) fn answered(store: &mut Store, folder: &str) -> rusqlite::Result<()> {
    store.write(|tx| {
        tx.execute(
            "INSERT INTO meta(key, value) VALUES (?1, 1)
             ON CONFLICT(key) DO UPDATE SET value = CAST(value AS INTEGER) + 1",
            [format!("answers:{folder}")],
        )
    })?;
    Ok(())
}

/// Notes that this chat met a general failure, and says whether it is the chat that is
/// refused: it met one before, and `claude` has answered others since.
pub(super) fn refused(store: &mut Store, folder: &str, session: i64) -> rusqlite::Result<bool> {
    store.write(|tx| {
        let answers = meta(tx, &format!("answers:{folder}"))?.and_then(|n| n.parse().ok());
        let answers: i64 = answers.unwrap_or(0);
        tx.query_row(
            "UPDATE jobs SET general_seen = coalesce(general_seen, ?2)
             WHERE session_id = ?1 RETURNING general_seen < ?2",
            (session, answers),
            |r| r.get(0),
        )
        // The chat may have been deleted while it was being summarised.
        .optional()
        .map(|refused| refused.unwrap_or(false))
    })
}

/// A failure that is this chat's own: it counts, and after a few the chat is given up.
pub(super) fn failed(store: &mut Store, session: i64, why: &str) -> rusqlite::Result<()> {
    store.write(|tx| {
        tx.execute(
            "UPDATE jobs SET not_before = unixepoch()
                 + CASE attempts WHEN 0 THEN ?3 WHEN 1 THEN ?4 WHEN 2 THEN ?5 ELSE ?6 END,
                 attempts = attempts + 1, last_error = ?2
             WHERE session_id = ?1",
            (session, why, WAITS[0], WAITS[1], WAITS[2], WAITS[3]),
        )
    })?;
    Ok(())
}

/// The memory folder could not be written. That is no fault of the chat's, so it is tried
/// for as long as it takes, behind the others so that it does not crowd them out.
pub(super) fn defer(store: &mut Store, session: i64, why: &str) -> rusqlite::Result<()> {
    store.write(|tx| {
        tx.execute(
            "UPDATE jobs SET not_before = unixepoch() + ?3, last_error = ?2,
                 queued_at = (SELECT max(queued_at) + 1 FROM jobs)
             WHERE session_id = ?1",
            (session, why, FOLDER_WAIT),
        )
    })?;
    Ok(())
}

/// The next chat of this projects folder to work on. While paused, only one whose reply is
/// saved and needs no call.
pub(super) fn due(conn: &Connection, folder: &str) -> rusqlite::Result<Option<i64>> {
    let paused = paused(conn, folder)?;
    conn.query_row(
        "SELECT j.session_id FROM jobs j JOIN sessions s ON s.id = j.session_id
         WHERE s.projects = ?1 AND j.attempts < ?2 AND j.not_before <= unixepoch()
             AND (NOT ?3 OR EXISTS(SELECT 1 FROM summaries m
                 WHERE m.session_id = j.session_id AND NOT m.written))
         ORDER BY j.queued_at, j.session_id LIMIT 1",
        (folder, MAX_ATTEMPTS, paused),
        |r| r.get(0),
    )
    .optional()
}

/// Whether there is anything for a summariser to do: a chat is due, or the transcripts
/// have not been looked through lately.
pub fn wanted(conn: &Connection, projects_dir: &Path) -> rusqlite::Result<bool> {
    let folder = folder_key(projects_dir);
    if due(conn, &folder)?.is_some() {
        return Ok(true);
    }
    if paused(conn, &folder)? {
        return Ok(false);
    }
    conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM meta
             WHERE key = ?1 AND unixepoch() - CAST(value AS INTEGER) < ?2)",
        (format!("swept:{folder}"), SWEEP_EVERY),
        |r| r.get(0),
    )
}

/// Whether part of a chat is worth a summary: it changed a file, or was asked three things.
pub(super) fn worth(conn: &Connection, session: i64, from: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT coalesce(sum(kind = 'file_change'), 0) > 0
             OR coalesce(sum(kind = 'prompt' AND agent_id IS NULL), 0) >= 3
         FROM records WHERE session_id = ?1 AND id > ?2",
        (session, from),
        |r| r.get(0),
    )
}

/// Captures what no hook did and queues every chat that has lately gone quiet with
/// something new.
pub(super) fn sweep(
    store: &mut Store,
    data_dir: &Path,
    projects_dir: &Path,
    exclude: &Exclusions,
) -> rusqlite::Result<()> {
    let folder = folder_key(projects_dir);
    store.write(|tx| {
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, unixepoch())",
            [format!("swept:{folder}")],
        )
    })?;
    // What cannot be read is logged; the rest is still summarised.
    if let Err(e) = capture::sweep(store, projects_dir, IDLE, exclude) {
        log::write(data_dir, &scrub(&format!("sweep: {e}")));
    }
    // Set when summaries are turned on again, and when this profile is installed again.
    let mut on_since = 0;
    for key in ["on_since".to_string(), format!("on_since:{folder}")] {
        let at = meta(store.conn(), &key)?.and_then(|at| at.parse::<i64>().ok());
        on_since = on_since.max(at.unwrap_or(0));
    }
    store.write(|tx| {
        let mut statement = tx.prepare(
            "SELECT id, coalesce(summarised_to, 0) FROM sessions s
             WHERE projects = ?1
                 AND (julianday('now') - julianday(last_at)) * 86400 >= ?2
                 AND julianday(last_at) >= julianday('now', ?3)
                 AND CAST(strftime('%s', last_at) AS INTEGER) >= ?4
                 AND EXISTS(SELECT 1 FROM records r
                     WHERE r.session_id = s.id AND r.id > coalesce(s.summarised_to, 0))",
        )?;
        let values = (&folder, IDLE.as_secs() as i64, BACKLOG, on_since);
        let quiet = statement
            .query_map(values, |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(i64, i64)>>>()?;
        for (session, from) in quiet {
            if worth(tx, session, from)? && !excluded(tx, session, exclude)? {
                queue(tx, session)?;
            }
        }
        Ok(())
    })
}
