//! What the user has deleted, so that it is not captured or imported again. It is kept by
//! the identity capture and import go by, and holds no text.

use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Transaction};

use crate::transcript::{Kind, Record};

/// A whole chat, by its session ID.
pub const CHAT: &str = "chat";
/// One record, by its transcript ID.
pub const RECORD: &str = "record";
/// One imported item, by `import_key`.
pub const IMPORT: &str = "import";
/// A search result's ID, and the hash of a project as it was asked for: so that asking
/// again is not an error.
pub const ID: &str = "id";
pub const PROJECT: &str = "project";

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

pub fn hash(text: &str) -> String {
    format!("{:016x}", fnv(text.as_bytes()))
}

/// FNV-1a: the standard hasher may change between versions of Rust.
pub(crate) fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}
