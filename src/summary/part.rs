//! When part of a chat is worth a summary, and when an open chat is due one.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension};

use super::queue::{MAX_ATTEMPTS, excluded, on_since, paused, queue};
use crate::config::Config;
use crate::project::folder_key;
use crate::store::Store;

/// An open chat is summarised in part once this much is new, in bytes of what was said,
/// changed and run.
const PART_BYTES: i64 = 40 * 1024;
/// Or once the oldest of what is new is this old, in seconds.
const PART_AGE: i64 = 15 * 60;
/// The least time between parts of one chat, in seconds.
const PART_GAP: i64 = 10 * 60;
/// This much does not wait for the gap. With the notes and the earlier parts, a call has room
/// for about 67 KB of the chat, and more would lose its middle.
const PART_MOST: i64 = 60 * 1024;
/// Without a file changed or three prompts, this many commands make a part worth it,
const COMMANDS: i64 = 20;
/// or this much of Claude's replies, in bytes.
const REPLIES: i64 = 10 * 1024;

/// Whether part of a chat is worth a summary: it changed a file, was asked three things,
/// ran many commands or had long replies.
pub(super) fn worth(conn: &Connection, session: i64, from: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT coalesce(sum(kind = 'file_change'), 0) > 0
             OR coalesce(sum(kind = 'prompt' AND agent_id IS NULL), 0) >= 3
             OR coalesce(sum(kind = 'command'), 0) >= ?3
             OR coalesce(sum(length(CAST(text AS BLOB)))
                 FILTER (WHERE kind = 'reply' AND agent_id IS NULL), 0) >= ?4
         FROM records WHERE session_id = ?1 AND id > ?2",
        (session, from, COMMANDS, REPLIES),
        |r| r.get(0),
    )
}

/// The same for a chat that is over, or gone quiet: once part of it has been summarised,
/// anything more that was asked is worth it too, or how it ended would be lost.
pub(super) fn worth_ending(conn: &Connection, session: i64, from: i64) -> rusqlite::Result<bool> {
    if worth(conn, session, from)? {
        return Ok(true);
    }
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM summaries WHERE session_id = ?1)
             AND EXISTS(SELECT 1 FROM records
                 WHERE session_id = ?1 AND id > ?2 AND kind = 'prompt' AND agent_id IS NULL)",
        (session, from),
        |r| r.get(0),
    )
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
        "SELECT CASE WHEN EXISTS(SELECT 1 FROM summaries WHERE session_id = ?1
                 AND (julianday('now') - julianday(at)) * 86400 < ?5)
             THEN bytes >= ?6 ELSE bytes >= ?3 OR old END
         FROM (SELECT
             coalesce(sum(length(CAST(text AS BLOB)))
                 FILTER (WHERE kind IN ('prompt', 'reply', 'file_change', 'command')), 0) AS bytes,
             coalesce((julianday('now') - julianday(min(nullif(at, '')))) * 86400 >= ?4, 0) AS old
         FROM records WHERE session_id = ?1 AND id > ?2 AND kind != 'output')",
        (session, from, PART_BYTES, PART_AGE, PART_GAP, PART_MOST),
        |r| r.get(0),
    )
}

/// The chats of one projects folder, active within a day, that have something unsummarised.
/// They may have been idle since the hooks captured it.
pub fn unsummarised(conn: &Connection, projects_dir: &Path) -> rusqlite::Result<Vec<String>> {
    let folder = folder_key(projects_dir);
    let since = on_since(conn, &folder)?;
    conn.prepare(
        "SELECT session_id FROM sessions s
         WHERE projects = ?1 AND julianday(last_at) >= julianday('now', '-1 day')
             AND CAST(strftime('%s', last_at) AS INTEGER) >= ?2
             AND EXISTS(SELECT 1 FROM records r
                 WHERE r.session_id = s.id AND r.id > coalesce(s.summarised_to, 0))",
    )?
    .query_map((folder, since), |r| r.get(0))?
    .collect()
}
