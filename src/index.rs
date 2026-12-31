//! The search index: a row in `docs` and one in `docs_fts` for every searchable item. The
//! text itself stays in the item's own table.

use rusqlite::{OptionalExtension, Transaction};

use crate::embed::{self, MODEL_ID};
use crate::store::Store;
use crate::transcript::Kind;

/// How many vectors one transaction rebuilds, so that hooks are not kept waiting.
const REBUILD: usize = 1000;

/// Indexes an item, replacing any earlier entry for it, and returns its `docs` ID. It is
/// found by the words of `title` and `body`, and by the meaning of `meaning`, if given.
#[allow(clippy::too_many_arguments)]
pub fn add(
    tx: &Transaction,
    src: &str,
    src_id: i64,
    project: i64,
    session: Option<i64>,
    kind: &str,
    at: &str,
    title: &str,
    body: &str,
    meaning: Option<&str>,
) -> rusqlite::Result<i64> {
    let vec = meaning.and_then(vector);
    let found: Option<i64> = find(tx, src, src_id)?;
    // An item keeps its ID, so that one given out by a search still means the same thing.
    let id = match found {
        Some(id) => {
            unindex(tx, id)?;
            id
        }
        None => {
            tx.prepare_cached(
                "INSERT INTO docs(src, src_id, project_id, kind, at) VALUES (?1, ?2, 0, '', '')",
            )?
            .execute((src, src_id))?;
            tx.last_insert_rowid()
        }
    };
    tx.prepare_cached(
        "UPDATE docs SET project_id = ?2, session_id = ?3, kind = ?4, at = ?5, superseded = 0
         WHERE id = ?1",
    )?
    .execute((id, project, session, kind, at))?;
    set_vector(tx, id, vec)?;
    tx.prepare_cached("INSERT INTO docs_fts(rowid, title, body) VALUES (?1, ?2, ?3)")?
        .execute((id, title, body))?;
    Ok(id)
}

/// Takes an item out of the index, if it is there.
pub fn remove(tx: &Transaction, src: &str, src_id: i64) -> rusqlite::Result<()> {
    if let Some(id) = find(tx, src, src_id)? {
        unindex(tx, id)?;
        set_vector(tx, id, None)?;
        tx.prepare_cached("DELETE FROM docs WHERE id = ?1")?
            .execute([id])?;
    }
    Ok(())
}

fn find(tx: &Transaction, src: &str, src_id: i64) -> rusqlite::Result<Option<i64>> {
    tx.prepare_cached("SELECT id FROM docs WHERE src = ?1 AND src_id = ?2")?
        .query_row((src, src_id), |r| r.get(0))
        .optional()
}

fn unindex(tx: &Transaction, id: i64) -> rusqlite::Result<()> {
    tx.prepare_cached("DELETE FROM docs_fts WHERE rowid = ?1")?
        .execute([id])?;
    Ok(())
}

/// Stores an item's vector, or drops the one it had.
fn set_vector(tx: &Transaction, id: i64, vec: Option<Vec<u8>>) -> rusqlite::Result<()> {
    match vec {
        Some(vec) => tx
            .prepare_cached("INSERT OR REPLACE INTO doc_vectors(doc_id, vec) VALUES (?1, ?2)")?
            .execute((id, vec))?,
        None => tx
            .prepare_cached("DELETE FROM doc_vectors WHERE doc_id = ?1")?
            .execute([id])?,
    };
    Ok(())
}

/// The stored form of a text's vector, if it has any known words.
fn vector(text: &str) -> Option<Vec<u8>> {
    embed::embed(text).map(|v| embed::to_bytes(&v))
}

/// A title and body as one text, for their meaning.
pub(crate) fn with_title(title: &str, body: &str) -> String {
    if title.is_empty() {
        body.to_string()
    } else {
        format!("{title}\n{body}")
    }
}

/// What a note is found by, besides its text.
pub(crate) fn note_title(name: &str, description: &str) -> String {
    format!("{name} {description}")
}

/// Only what was said has a meaning worth comparing; paths and commands are found by word.
fn has_meaning(kind: &str) -> bool {
    kind == Kind::Prompt.as_str() || kind == Kind::Reply.as_str()
}

/// Indexes one stored record. Tool records are not indexed.
pub(crate) fn record(tx: &Transaction, id: i64) -> rusqlite::Result<()> {
    let mut statement = tx.prepare_cached(
        "SELECT s.project_id, r.session_id, r.kind, r.at, coalesce(r.tool, ''), r.text
         FROM records r JOIN sessions s ON s.id = r.session_id WHERE r.id = ?1",
    )?;
    let (project, session, kind, at, tool, text) = statement.query_row([id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;
    if kind == Kind::Tool.as_str() {
        return Ok(());
    }
    let by_meaning = has_meaning(&kind);
    // A tool's name in the title would lift its output above what was said.
    let untitled = by_meaning || kind == Kind::Output.as_str();
    let title = if untitled { "" } else { tool.as_str() };
    add(
        tx,
        "record",
        id,
        project,
        Some(session),
        &kind,
        &at,
        title,
        &text,
        by_meaning.then_some(text.as_str()),
    )?;
    Ok(())
}

/// Indexes one stored finding.
pub(crate) fn finding(tx: &Transaction, id: i64) -> rusqlite::Result<()> {
    let mut statement = tx.prepare_cached(
        "SELECT project_id, kind, at, title, body, text || char(10) || facts
         FROM findings WHERE id = ?1",
    )?;
    let (project, kind, at, title, body, told) = statement.query_row([id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;
    add(
        tx,
        "finding",
        id,
        project,
        None,
        &kind,
        &at,
        &title,
        &body,
        Some(&with_title(&title, &told)),
    )?;
    Ok(())
}

/// Notes which model the stored vectors were made with.
pub(crate) fn save_model(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('model', ?1)",
        [MODEL_ID],
    )?;
    Ok(())
}

/// Rebuilds every vector if they were made with another model.
pub(crate) fn update_model(store: &mut Store) -> rusqlite::Result<()> {
    let found: Option<String> = store
        .conn()
        .query_row("SELECT value FROM meta WHERE key = 'model'", [], |r| {
            r.get(0)
        })
        .optional()?;
    if found.as_deref() == Some(MODEL_ID) {
        return Ok(());
    }
    let mut after = 0;
    while let Some(last) = store.write(|tx| rebuild(tx, after))? {
        after = last;
    }
    store.write(save_model)
}

/// Rebuilds the next batch of vectors and returns the last ID done, or `None` at the end.
fn rebuild(tx: &Transaction, after: i64) -> rusqlite::Result<Option<i64>> {
    let mut statement = tx.prepare(
        "SELECT d.id, d.src, d.kind, r.text, n.name, n.description, n.body,
             m.title, m.body, coalesce(i.meaning, i.body),
             f.title, f.text || char(10) || f.facts
         FROM docs d
         LEFT JOIN imports i ON d.src = 'import' AND i.id = d.src_id
         LEFT JOIN records r ON d.src = 'record' AND r.id = d.src_id
         LEFT JOIN notes n ON d.src = 'note' AND n.id = d.src_id
         LEFT JOIN summaries m ON d.src = 'summary' AND m.id = d.src_id
         LEFT JOIN findings f ON d.src = 'finding' AND f.id = d.src_id
         WHERE d.id > ?1 ORDER BY d.id LIMIT ?2",
    )?;
    let mut rows = statement.query((after, REBUILD as i64))?;
    let mut last = None;
    let text = |value: Option<String>| value.unwrap_or_default();
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let src: String = row.get(1)?;
        let vec = if src == "note" {
            let title = note_title(&text(row.get(4)?), &text(row.get(5)?));
            vector(&with_title(&title, &text(row.get(6)?)))
        } else if src == "summary" {
            vector(&with_title(&text(row.get(7)?), &text(row.get(8)?)))
        } else if src == "finding" {
            vector(&with_title(&text(row.get(10)?), &text(row.get(11)?)))
        } else if src == "import" {
            vector(&text(row.get(9)?))
        } else if has_meaning(&row.get::<_, String>(2)?) {
            vector(&text(row.get(3)?))
        } else {
            None
        };
        set_vector(tx, id, vec)?;
        last = Some(id);
    }
    Ok(last)
}
