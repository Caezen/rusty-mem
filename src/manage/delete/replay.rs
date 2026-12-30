//! Takes out of a restored database what has been deleted since its backup was made, and
//! keeps the numbers used since from being used again.

use std::error::Error;

use rusqlite::{Connection, OptionalExtension, Transaction};

use super::{forget_chat, forget_finding, forget_import, forget_record, forget_row};
use crate::store::Store;
use crate::store::deleted::{CHAT, CHAT_OF, FINDING, ID, IMPORT, RECORD, finding_key, hash, mark};

/// Whether two are copies of one database, so that a number means the same thing in both.
fn same_database(one: &Connection, other: &Connection) -> rusqlite::Result<bool> {
    let id = |conn: &Connection| {
        conn.query_row(
            "SELECT value FROM meta WHERE key = 'database_id'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
    };
    Ok(id(one)?.is_some_and(|one| id(other).is_ok_and(|other| other == Some(one))))
}

/// Applies the deletions recorded in `from` to `to`, and takes over how far its numbers had
/// got. What is named by a number is only applied within one database.
pub fn apply_deleted(to: &mut Store, from: &Connection) -> Result<(), Box<dyn Error>> {
    let same = same_database(to.conn(), from)?;
    let listed = from
        .prepare("SELECT kind, key, at FROM deleted")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?;
    let going = rows(
        from,
        "SELECT key, value FROM meta WHERE key LIKE 'note_going:%' AND ?1",
        same,
    )?;
    let numbers = from
        .prepare("SELECT name, seq FROM sqlite_sequence")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, i64)>>>()?;
    to.write(|tx| -> rusqlite::Result<()> {
        let by_number = |kind: &str| kind == ID || kind == CHAT_OF;
        for (kind, key, at) in listed.iter().filter(|(kind, ..)| same || !by_number(kind)) {
            tx.execute(
                "INSERT OR IGNORE INTO deleted(kind, key, at) VALUES (?1, ?2, ?3)",
                (kind, key, at),
            )?;
            forget(tx, kind, key, at)?;
        }
        for (key, value) in &going {
            tx.execute(
                "INSERT OR IGNORE INTO meta(key, value) VALUES (?1, ?2)",
                (key, value),
            )?;
        }
        for (table, seq) in &numbers {
            let raised = tx.execute(
                "UPDATE sqlite_sequence SET seq = max(seq, ?2) WHERE name = ?1",
                (table, seq),
            )?;
            if raised == 0 {
                tx.execute(
                    "INSERT INTO sqlite_sequence(name, seq) VALUES (?1, ?2)",
                    (table, seq),
                )?;
            }
        }
        Ok(())
    })?;
    Ok(())
}

fn rows(conn: &Connection, sql: &str, same: bool) -> rusqlite::Result<Vec<(String, String)>> {
    conn.prepare(sql)?
        .query_map([same], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// Removes what one line of the list names, if it is there.
fn forget(tx: &Transaction, kind: &str, key: &str, at: &str) -> rusqlite::Result<()> {
    let find = |sql: &str, value: &str| {
        tx.query_row(sql, [value], |r| r.get::<_, i64>(0))
            .optional()
    };
    match kind {
        CHAT => forget_chat(tx, key),
        RECORD => match find("SELECT id FROM records WHERE uid = ?1", key)? {
            Some(record) => forget_record(tx, record),
            None => Ok(()),
        },
        IMPORT => {
            let parts: Vec<&str> = key.split('\0').collect();
            let [origin, source, source_id] = parts[..] else {
                return Ok(());
            };
            let found = tx
                .query_row(
                    "SELECT id FROM imports WHERE origin = ?1 AND source = ?2
                         AND source_id = ?3",
                    [origin, source, source_id],
                    |r| r.get(0),
                )
                .optional()?;
            found.map_or(Ok(()), |import| forget_import(tx, import))
        }
        FINDING => forget_titled(tx, key),
        // All that tells a deleted summary apart is its number.
        ID => {
            let found: Option<(String, i64)> = tx
                .query_row("SELECT src, src_id FROM docs WHERE id = ?1", [key], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            match found {
                Some((src, row)) if src == "record" => forget_record(tx, row),
                Some((src, row)) if src == "summary" => forget_row(tx, "summary", "summaries", row),
                Some((src, row)) if src == "finding" => forget_finding(tx, row),
                Some((src, row)) if src == "import" => forget_import(tx, row),
                _ => Ok(()),
            }
        }
        "prompt" | "queued" => forget_twin(tx, kind, key, at),
        _ => mark(tx, kind, key),
    }
}

/// The findings of a chat under a deleted title.
fn forget_titled(tx: &Transaction, key: &str) -> rusqlite::Result<()> {
    let chat = key.split('\0').next().unwrap_or_default();
    let found = tx
        .prepare(
            "SELECT f.id, f.title FROM findings f JOIN sessions s ON s.id = f.session_id
             WHERE s.session_id = ?1",
        )?
        .query_map([chat], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(i64, String)>>>()?;
    for (finding, title) in found {
        if finding_key(chat, &title) == key {
            forget_finding(tx, finding)?;
        }
    }
    // Kept whether or not the backup had it, so that it is not saved again.
    mark(tx, FINDING, key)
}

/// The other transcript line of a deleted prompt, if the backup stored that one.
fn forget_twin(tx: &Transaction, form: &str, key: &str, at: &str) -> rusqlite::Result<()> {
    let found = tx
        .prepare(
            "SELECT id, uid, text FROM records WHERE kind = 'prompt'
                 AND abs(julianday(at) - julianday(?1)) * 86400 <= 30",
        )?
        .query_map([at], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(i64, String, String)>>>()?;
    for (record, uid, text) in found {
        // `prompt` marks a deleted typed line, so it is the queued one that is left.
        if uid.ends_with(":q") == (form == "prompt") && hash(&text) == key {
            forget_record(tx, record)?;
        }
    }
    Ok(())
}
