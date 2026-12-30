//! Hides what was stored between private tags before they were known.

use rusqlite::Transaction;
use serde_json::Value;

use super::deleted::log_pending;
use crate::index;
use crate::private::hide;

/// Only these rows can hold a tag, so the rest are not rewritten.
const TAGGED: &str = "'%<%private%'";

pub(super) fn hide_stored(tx: &Transaction) -> rusqlite::Result<()> {
    let changed = records(tx)? + imports(tx)? + summaries(tx)?;
    if changed > 0 {
        // As after a delete: old words stay in the index until its pieces are merged, and
        // old pages in the log until it is emptied.
        tx.execute("INSERT INTO docs_fts(docs_fts) VALUES ('optimize')", [])?;
        log_pending(tx)?;
    }
    Ok(())
}

fn records(tx: &Transaction) -> rusqlite::Result<usize> {
    let found = tx
        .prepare(&format!(
            "SELECT id, text, path FROM records WHERE text LIKE {TAGGED} OR path LIKE {TAGGED}"
        ))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(i64, String, Option<String>)>>>()?;
    let mut changed = 0;
    for (id, text, path) in found {
        let (new_text, new_path) = (hide(&text), path.as_deref().map(hide));
        if (&new_text, &new_path) != (&text, &path) {
            tx.execute(
                "UPDATE records SET text = ?2, path = ?3 WHERE id = ?1",
                (id, new_text, new_path),
            )?;
            index::record(tx, id)?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// An imported item's row, as far as it can hold text.
struct Import {
    id: i64,
    project: i64,
    at: String,
    /// Kind, title, body and meaning.
    text: [Option<String>; 4],
}

fn imports(tx: &Transaction) -> rusqlite::Result<usize> {
    let found = tx
        .prepare(&format!(
            "SELECT id, project_id, at, kind, title, body, meaning FROM imports
             WHERE kind LIKE {TAGGED} OR title LIKE {TAGGED} OR body LIKE {TAGGED}
                 OR meaning LIKE {TAGGED}"
        ))?
        .query_map([], |r| {
            Ok(Import {
                id: r.get(0)?,
                project: r.get(1)?,
                at: r.get(2)?,
                text: [r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?],
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut changed = 0;
    for item in found {
        let new = item.text.clone().map(|text| text.as_deref().map(hide));
        if new == item.text {
            continue;
        }
        let [kind, title, body, meaning] = new;
        tx.execute(
            "UPDATE imports SET kind = ?2, title = ?3, body = ?4, meaning = ?5 WHERE id = ?1",
            (item.id, &kind, &title, &body, &meaning),
        )?;
        let body = body.unwrap_or_default();
        index::add(
            tx,
            "import",
            item.id,
            item.project,
            None,
            &kind.unwrap_or_default(),
            &item.at,
            &title.unwrap_or_default(),
            &body,
            Some(meaning.as_deref().unwrap_or(&body)),
        )?;
        changed += 1;
    }
    Ok(changed)
}

/// A summary's row.
struct Summary {
    id: i64,
    project: i64,
    at: String,
    /// Title, body and the saved reply.
    text: [String; 3],
}

fn summaries(tx: &Transaction) -> rusqlite::Result<usize> {
    let found = tx
        .prepare(&format!(
            "SELECT m.id, s.project_id, m.at, m.title, m.body, m.reply
             FROM summaries m JOIN sessions s ON s.id = m.session_id
             WHERE m.title LIKE {TAGGED} OR m.body LIKE {TAGGED} OR m.reply LIKE {TAGGED}"
        ))?
        .query_map([], |r| {
            Ok(Summary {
                id: r.get(0)?,
                project: r.get(1)?,
                at: r.get(2)?,
                text: [r.get(3)?, r.get(4)?, r.get(5)?],
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut changed = 0;
    for summary in found {
        let [title, body, reply] = &summary.text;
        let new = [hide(title), hide(body), hide_reply(reply)];
        if new == summary.text {
            continue;
        }
        let [title, body, reply] = new;
        tx.execute(
            "UPDATE summaries SET title = ?2, body = ?3, reply = ?4 WHERE id = ?1",
            (summary.id, &title, &body, reply),
        )?;
        index::add(
            tx,
            "summary",
            summary.id,
            summary.project,
            None,
            "summary",
            &summary.at,
            &title,
            &body,
            Some(&index::with_title(&title, &body)),
        )?;
        changed += 1;
    }
    Ok(changed)
}

/// The saved reply is JSON, which hiding across it would break: each text is hidden alone.
fn hide_reply(reply: &str) -> String {
    fn walk(value: &mut Value) {
        match value {
            Value::String(text) => *text = hide(text),
            Value::Array(all) => all.iter_mut().for_each(walk),
            Value::Object(all) => all.values_mut().for_each(walk),
            _ => {}
        }
    }
    match serde_json::from_str::<Value>(reply) {
        Ok(mut value) => {
            walk(&mut value);
            value.to_string()
        }
        Err(_) => hide(reply),
    }
}
