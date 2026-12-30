//! What the user has deleted, so that it is not captured or imported again. It is kept by
//! the identity capture and import go by, and holds no text.

use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Transaction};

use crate::transcript::{Kind, Record};

/// A whole chat, by its session ID.
pub const CHAT: &str = "chat";
/// A chat that `delete --excluded` removed, by its session ID: so that running it again can
/// finish what it could not.
pub const EXCLUDED: &str = "excluded_chat";
/// One record, by its transcript ID.
pub const RECORD: &str = "record";
/// One imported item, by `import_key`.
pub const IMPORT: &str = "import";
/// A finding the user deleted, by `finding_key`, so that a later part of its chat that says
/// it again does not bring it back.
pub const FINDING: &str = "finding";
/// A search result's ID, and the hash of a project as it was asked for: so that asking
/// again is not an error.
pub const ID: &str = "id";
pub const PROJECT: &str = "project";
/// `<search ID>:<session ID>`, of what went with a whole chat: so that the chat can still be
/// named by one of its items.
pub const CHAT_OF: &str = "chat_of";
/// The `meta` keys, `note_going:<search ID>`, of notes whose files are being removed. The
/// value is the note's path.
const GOING: &str = "note_going:";

/// The `meta` key set while deleted text may still be in the database's log.
const PENDING: &str = "log_to_empty";

/// A prompt is in the transcript as a user line, a queued one, or both. A deleted one is
/// also kept by a hash of its words and its time, so that the other line is known.
const TYPED: &str = "prompt";
const QUEUED: &str = "queued";

pub fn is_deleted(conn: &Connection, kind: &str, key: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM deleted WHERE kind = ?1 AND key = ?2)")?
        .query_row((kind, key), |r| r.get(0))
}

pub fn mark(tx: &Transaction, kind: &str, key: &str) -> rusqlite::Result<()> {
    mark_at(tx, kind, key, "")
}

fn mark_at(tx: &Transaction, kind: &str, key: &str, at: &str) -> rusqlite::Result<()> {
    tx.prepare_cached("INSERT OR IGNORE INTO deleted(kind, key, at) VALUES (?1, ?2, ?3)")?
        .execute((kind, key, at))?;
    Ok(())
}

/// The chat an item that went with one was part of.
pub fn chat_of(conn: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    let start = format!("{id}:");
    conn.query_row(
        "SELECT substr(key, ?3) FROM deleted WHERE kind = ?4 AND key >= ?1 AND key < ?2",
        (&start, format!("{id};"), start.len() as i64 + 1, CHAT_OF),
        |r| r.get(0),
    )
    .optional()
}

/// Marks a note's ID as deleted before its file is touched, so that a delete cut off after
/// that can be finished.
pub fn note_going(tx: &Transaction, id: i64, path: &str) -> rusqlite::Result<()> {
    mark(tx, ID, &id.to_string())?;
    tx.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
        (format!("{GOING}{id}"), path),
    )?;
    Ok(())
}

/// The path of a note whose delete was begun and not finished.
pub fn going(conn: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        [format!("{GOING}{id}")],
        |r| r.get(0),
    )
    .optional()
}

/// The note has gone, or with `kept` it has not and is as it was.
pub fn note_done(tx: &Transaction, id: i64, kept: bool) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM meta WHERE key = ?1", [format!("{GOING}{id}")])?;
    if kept {
        tx.execute(
            "DELETE FROM deleted WHERE kind = ?1 AND key = ?2",
            (ID, id.to_string()),
        )?;
    }
    Ok(())
}

pub fn log_pending(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, 1)",
        [PENDING],
    )?;
    Ok(())
}

/// Writes the log into the database and cuts it to nothing, waiting at most `wait` for
/// others to finish with it; false if it is still in use. With `only_pending`, does nothing
/// unless a delete left it to be done.
pub fn empty_log(conn: &Connection, wait: Duration, only_pending: bool) -> rusqlite::Result<bool> {
    let pending = conn
        .query_row("SELECT 1 FROM meta WHERE key = ?1", [PENDING], |_| Ok(()))
        .optional()?
        .is_some();
    if only_pending && !pending {
        return Ok(true);
    }
    conn.busy_timeout(wait)?;
    let busy = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        r.get::<_, i64>(0)
    });
    conn.busy_timeout(super::BUSY)?;
    let emptied = busy? == 0;
    if emptied && pending {
        conn.execute("DELETE FROM meta WHERE key = ?1", [PENDING])?;
    }
    Ok(emptied)
}

/// Marks a stored record as deleted.
pub fn mark_record(
    tx: &Transaction,
    uid: &str,
    kind: &str,
    text: &str,
    at: &str,
) -> rusqlite::Result<()> {
    mark(tx, RECORD, uid)?;
    if kind == Kind::Prompt.as_str() {
        let form = if uid.ends_with(":q") { QUEUED } else { TYPED };
        mark_at(tx, form, &hash(text), at)?;
    }
    Ok(())
}

/// Whether this record, or for a prompt its other line, has been deleted.
pub(super) fn record_is_deleted(tx: &Transaction, r: &Record) -> rusqlite::Result<bool> {
    if is_deleted(tx, RECORD, &r.uid)? {
        return Ok(true);
    }
    if r.kind != Kind::Prompt {
        return Ok(false);
    }
    let other = if r.uid.ends_with(":q") { TYPED } else { QUEUED };
    tx.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM deleted WHERE kind = ?1 AND key = ?2
             AND abs(julianday(at) - julianday(?3)) * 86400 <= ?4)",
    )?
    .query_row(
        (other, hash(&r.text), &r.at, super::SAME_PROMPT_SECONDS),
        |row| row.get(0),
    )
}

/// An imported item's key in the list.
pub fn import_key(origin: &str, source: &str, source_id: &str) -> String {
    format!("{origin}\0{source}\0{source_id}")
}

/// A finding's title as it is compared: two that differ only in case, surrounding space or
/// final punctuation are one.
pub fn plain_title(title: &str) -> String {
    let end = |c: char| c.is_whitespace() || ".!?,;:…".contains(c);
    title.trim_start().trim_end_matches(end).to_lowercase()
}

/// A finding's key in the list: its chat, and a hash of its title.
pub fn finding_key(session_id: &str, title: &str) -> String {
    format!("{session_id}\0{}", hash(&plain_title(title)))
}

pub fn hash(text: &str) -> String {
    format!("{:016x}", fnv(text.as_bytes()))
}

/// FNV-1a: the standard hasher may change between versions of Rust.
pub(crate) fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}
