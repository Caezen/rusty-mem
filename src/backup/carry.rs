//! What a restore takes from the database it replaces, so that nothing is read from a
//! transcript or sent to a model again because of it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::types::Value;
use rusqlite::{Connection, Params, Row};

use crate::capture::skip_existing;
use crate::manage::same_database;
use crate::paths;
use crate::project::folder_key;
use crate::store::Store;
use crate::summary;

/// The `meta` rows that say what has been on or off, and since when.
const MARKS: &str = "key = 'summaries_off' OR key LIKE 'on_since%' OR key LIKE 'baseline:%'
    OR key LIKE 'swept:%' OR key LIKE 'uninstalled:%'";

/// Marks every summary as written, and drops the jobs for what is already summarised.
const WRITTEN: &str = "UPDATE summaries SET written = 1";
const COVERED: &str = "DELETE FROM jobs
    WHERE session_id NOT IN (SELECT session_id FROM summaries WHERE NOT written)
        AND seen_to <= coalesce(
            (SELECT summarised_to FROM sessions s WHERE s.id = jobs.session_id), 0)";

fn read<T>(
    conn: &Connection,
    sql: &str,
    values: impl Params,
    row: impl FnMut(&Row) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    conn.prepare(sql)?.query_map(values, row)?.collect()
}

/// Brings `ready`, made from a backup, up to what `live` knows: how far each transcript has
/// been read, how far each chat is summarised, which notes are written and what is on.
pub fn carry(ready: &mut Store, live: &Connection) -> rusqlite::Result<()> {
    // Numbers are only comparable within one database.
    let same = same_database(ready.conn(), live)?;
    let sources = read(
        live,
        "SELECT path, session_id, offset FROM sources",
        [],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )?;
    let marks = read(
        live,
        &format!("SELECT key, value FROM meta WHERE {MARKS}"),
        [],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Value>(1)?)),
    )?;
    let summarised = read(
        live,
        "SELECT session_id, summarised_to FROM sessions WHERE summarised_to IS NOT NULL",
        [],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
    )?;
    let summaries = read(
        live,
        "SELECT id, from_record, to_record, reply, written FROM summaries WHERE ?1",
        [same],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, bool>(4)?,
            ))
        },
    )?;
    ready.write(|tx| {
        for (path, session, offset) in &sources {
            tx.execute(
                "INSERT INTO sources(path, session_id, offset) VALUES (?1, ?2, ?3)
                 ON CONFLICT(path) DO UPDATE SET offset = max(offset, excluded.offset)",
                (path, session.filter(|_| same), offset),
            )?;
        }
        tx.execute(&format!("DELETE FROM meta WHERE {MARKS}"), [])?;
        for (key, value) in &marks {
            tx.execute("INSERT INTO meta(key, value) VALUES (?1, ?2)", (key, value))?;
        }
        for (chat, to) in &summarised {
            // In another database's numbers, all that is here counts as summarised.
            tx.execute(
                "UPDATE sessions SET summarised_to = max(coalesce(summarised_to, 0), ?2,
                     CASE WHEN ?3 THEN 0 ELSE coalesce(
                         (SELECT max(id) FROM records WHERE session_id = sessions.id), 0) END)
                 WHERE session_id = ?1",
                (chat, to, same),
            )?;
        }
        // One that is no longer there, such as one deleted, is not written again; the rest
        // are as they now are, without the notes deleted since.
        tx.execute(WRITTEN, [])?;
        for (id, from, to, reply, written) in &summaries {
            tx.execute(
                "UPDATE summaries SET reply = ?4, written = ?5
                 WHERE id = ?1 AND from_record = ?2 AND to_record = ?3",
                (id, from, to, reply, written),
            )?;
        }
        tx.execute(COVERED, [])?;
        Ok(())
    })
}

/// For when the database being replaced cannot be read: nothing is waiting, everything
/// stored counts as summarised, and the transcripts count as read as far as they now go.
pub fn nothing_again(ready: &mut Store) -> rusqlite::Result<()> {
    ready.write(|tx| -> rusqlite::Result<()> {
        tx.execute("DELETE FROM jobs", [])?;
        tx.execute(WRITTEN, [])?;
        tx.execute(
            "UPDATE sessions SET summarised_to = coalesce(
                 (SELECT max(id) FROM records WHERE session_id = sessions.id), summarised_to)",
            [],
        )?;
        Ok(())
    })?;
    // This profile's transcripts, and those of every other the backup knows of.
    let known = read(
        ready.conn(),
        "SELECT substr(key, length('baseline:') + 1) FROM meta WHERE key LIKE 'baseline:%'",
        [],
        |r| r.get::<_, String>(0),
    )?;
    let folders: BTreeMap<String, PathBuf> = known
        .into_iter()
        .map(PathBuf::from)
        .chain(paths::projects_dir())
        .filter(|folder| Path::is_dir(folder))
        .map(|folder| (folder_key(&folder), folder))
        .collect();
    for folder in folders.values() {
        skip_existing(ready, folder)?;
        summary::turned_on(ready, folder)?;
    }
    Ok(())
}
