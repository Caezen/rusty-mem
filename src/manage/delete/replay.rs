//! Takes out of a restored database what has been deleted since its backup was made, and
//! keeps the numbers used since from being used again.

use std::error::Error;

use rusqlite::{Connection, OptionalExtension, Transaction};

use super::{forget_chat, forget_import, forget_record, forget_row};
use crate::store::Store;
use crate::store::deleted::{CHAT, ID, IMPORT, RECORD, hash, mark};

/// Applies the deletions recorded in `from` to `to`. With `current`, `from` is the database
/// being replaced, whose numbers and written summaries carry over too.
pub fn apply_deleted(
    to: &mut Store,
    from: &Connection,
    current: bool,
) -> Result<(), Box<dyn Error>> {
    let listed = from
        .prepare("SELECT kind, key, at FROM deleted")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?;
    let going = rows(
        from,
        "SELECT key, value FROM meta WHERE key LIKE 'note_going:%'",
    )?;
    let numbers = match current {
        true => from
            .prepare("SELECT name, seq FROM sqlite_sequence")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(String, i64)>>>()?,
        false => Vec::new(),
    };
    let unwritten = match current {
        true => Some(
            from.prepare("SELECT id FROM summaries WHERE NOT written")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?,
        ),
        false => None,
    };
    to.write(|tx| -> rusqlite::Result<()> {
        for (kind, key, at) in &listed {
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
        // One that has had its notes written since, or has been deleted, is not written
        // again: a note deleted afterwards would come back.
        if let Some(unwritten) = &unwritten {
            let ids: Vec<String> = unwritten.iter().map(i64::to_string).collect();
            let sql = format!(
                "UPDATE summaries SET written = 1 WHERE NOT written AND id NOT IN ({})",
                ids.join(", ")
            );
            tx.execute(&sql, [])?;
        }
        Ok(())
    })?;
    Ok(())
}

fn rows(conn: &Connection, sql: &str) -> rusqlite::Result<Vec<(String, String)>> {
    conn.prepare(sql)?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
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
                Some((src, row)) if src == "import" => forget_import(tx, row),
                _ => Ok(()),
            }
        }
        "prompt" | "queued" => forget_twin(tx, kind, key, at),
        _ => mark(tx, kind, key),
    }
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
