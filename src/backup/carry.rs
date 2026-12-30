//! What a restore takes from the database it replaces, and how it leaves what it brings
//! back, so that nothing is read from a transcript or sent to a model again because of it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::types::Value;
use rusqlite::{Connection, Params, Row};

use crate::capture::skip_existing;
use crate::paths;
use crate::project::folder_key;
use crate::store::Store;
use crate::summary;

/// The `meta` rows that say what has been on or off, and since when.
const MARKS: &str = "key = 'summaries_off' OR key LIKE 'on_since%' OR key LIKE 'baseline:%'
    OR key LIKE 'swept:%' OR key LIKE 'uninstalled:%'";

fn read<T>(
    conn: &Connection,
    sql: &str,
    values: impl Params,
    row: impl FnMut(&Row) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    conn.prepare(sql)?.query_map(values, row)?.collect()
}

/// Brings `ready`, made from a backup, up to what `live` knows: how far each transcript has
/// been read and what is on.
pub fn carry(ready: &mut Store, live: &Connection) -> rusqlite::Result<()> {
    let sources = read(live, "SELECT path, offset FROM sources", [], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })?;
    let marks = read(
        live,
        &format!("SELECT key, value FROM meta WHERE {MARKS}"),
        [],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Value>(1)?)),
    )?;
    ready.write(|tx| {
        for (path, offset) in &sources {
            tx.execute(
                "INSERT INTO sources(path, offset) VALUES (?1, ?2)
                 ON CONFLICT(path) DO UPDATE SET offset = max(offset, excluded.offset)",
                (path, offset),
            )?;
        }
        tx.execute(&format!("DELETE FROM meta WHERE {MARKS}"), [])?;
        for (key, value) in &marks {
            tx.execute("INSERT INTO meta(key, value) VALUES (?1, ?2)", (key, value))?;
        }
        Ok(())
    })
}

/// Counts everything restored as summarised, so that a restore never causes a call to a
/// model or writes a note: nothing is waiting, and every saved reply counts as written. The
/// replies go too, since they may hold notes deleted since.
pub fn settle(ready: &mut Store) -> rusqlite::Result<()> {
    ready.write(|tx| {
        tx.execute("DELETE FROM jobs", [])?;
        tx.execute("UPDATE summaries SET written = 1, reply = '{}'", [])?;
        tx.execute(
            "UPDATE sessions SET summarised_to = max(coalesce(summarised_to, 0), coalesce(
                 (SELECT max(id) FROM records WHERE session_id = sessions.id), 0))",
            [],
        )?;
        Ok(())
    })
}

/// For when the database being replaced cannot be read: the transcripts count as read as far
/// as they now go.
pub fn skip_all(ready: &mut Store) -> rusqlite::Result<()> {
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
