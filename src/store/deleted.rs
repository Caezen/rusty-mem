//! What the user has deleted, so that it is not captured or imported again. It is kept by
//! the identity capture and import go by, and holds no text.

use rusqlite::{Connection, Transaction};

use crate::transcript::{Kind, Record};

/// A whole chat, by its session ID.
pub const CHAT: &str = "chat";
/// One record, by its transcript ID.
pub const RECORD: &str = "record";
/// One imported item, by `import_key`.
pub const IMPORT: &str = "import";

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

fn hash(text: &str) -> String {
    format!("{:016x}", fnv(text.as_bytes()))
}

/// FNV-1a: the standard hasher may change between versions of Rust.
pub(crate) fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}
