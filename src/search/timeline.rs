//! What happened around one item: its project's items before and after it, from every chat.

use rusqlite::Connection;

use super::{Hit, Query, load, search};
use crate::store::{Store, projects_called};

/// What is left out unless it is asked for.
const NOISY: [&str; 3] = ["tool", "command", "output"];

pub struct Timeline {
    /// Oldest first.
    pub before: Vec<Hit>,
    pub anchor: Hit,
    pub after: Vec<Hit>,
}

/// The best match for a question, to put a timeline around. Unless kinds are asked for, a
/// noisy item is taken only if nothing else matches.
pub fn anchor_for(store: &Store, q: &Query) -> rusqlite::Result<Option<i64>> {
    let mut asked = Query {
        text: q.text.clone(),
        project: q.project.clone(),
        kinds: q.kinds.clone(),
        limit: 50,
        ..Query::default()
    };
    let hits = search(store, &asked)?;
    let noisy = |hit: &&Hit| NOISY.contains(&hit.kind.as_str());
    let quiet = hits.iter().find(|hit| !q.kinds.is_empty() || !noisy(hit));
    if let Some(found) = quiet {
        return Ok(Some(found.id));
    }
    // Noisy matches can fill the first results, so ask again for the other kinds alone.
    if !hits.is_empty() {
        asked.kinds = quiet_kinds(store.conn())?;
        if !asked.kinds.is_empty()
            && let Some(found) = search(store, &asked)?.first()
        {
            return Ok(Some(found.id));
        }
    }
    Ok(hits.first().map(|hit| hit.id))
}

/// The kinds there are, without the noisy ones.
fn quiet_kinds(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut kinds = conn
        .prepare("SELECT DISTINCT kind FROM docs")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    kinds.retain(|kind| !NOISY.contains(&kind.as_str()));
    Ok(kinds)
}

/// Whether the item with this ID belongs to a project of this name.
pub fn project_holds(store: &Store, name: &str, id: i64) -> rusqlite::Result<bool> {
    let Some(item) = load(store.conn(), id, &[])? else {
        return Ok(false);
    };
    Ok(projects_called(store.conn(), name)?.contains(&item.project_id))
}

/// The item with this ID and up to `before` and `after` items around it in date order, of the
/// kinds asked for. `None` if there is no such item.
pub fn timeline(
    store: &Store,
    id: i64,
    kinds: &[String],
    before: usize,
    after: usize,
) -> rusqlite::Result<Option<Timeline>> {
    let conn = store.conn();
    let Some(anchor) = load(conn, id, &[])? else {
        return Ok(None);
    };
    let from = (anchor.project_id, anchor.hit.at.as_str(), id);
    let mut found = Timeline {
        before: beside(conn, from, kinds, before, ("<", "DESC"))?,
        after: beside(conn, from, kinds, after, (">", "ASC"))?,
        anchor: anchor.hit,
    };
    found.before.reverse();
    Ok(Some(found))
}

/// A project's items on one side of a moment, nearest first. Undated ones have no place.
fn beside(
    conn: &Connection,
    (project, at, id): (i64, &str, i64),
    kinds: &[String],
    count: usize,
    (side, order): (&str, &str),
) -> rusqlite::Result<Vec<Hit>> {
    if at.is_empty() || count == 0 {
        return Ok(Vec::new());
    }
    let (not, wanted): (&str, Vec<&str>) = if kinds.is_empty() {
        ("NOT ", NOISY.to_vec())
    } else {
        ("", kinds.iter().map(String::as_str).collect())
    };
    let marks = vec!["?"; wanted.len()].join(", ");
    let mut statement = conn.prepare(&format!(
        "SELECT id FROM docs WHERE project_id = {project} AND kind {not}IN ({marks})
             AND at != '' AND (at, id) {side} (?, {id})
         ORDER BY at {order}, id {order} LIMIT {count}"
    ))?;
    let values = wanted.into_iter().chain([at]);
    let ids = statement
        .query_map(rusqlite::params_from_iter(values), |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut hits = Vec::new();
    for id in ids {
        hits.extend(load(conn, id, &[])?.map(|found| found.hit));
    }
    Ok(hits)
}

/// A timeline as text, one line an item, with the anchor marked.
pub fn timeline_text(line: &Timeline) -> String {
    let mut text = format!("Project {}, oldest first:\n", line.anchor.project);
    let items = line.before.iter().chain([&line.anchor]).chain(&line.after);
    for hit in items {
        let mark = if hit.id == line.anchor.id { '>' } else { ' ' };
        let when = hit.at.get(..16).unwrap_or(&hit.at).replace('T', " ");
        text += &format!("{mark} [{}] {when} {}", hit.id, hit.kind);
        if !hit.title.is_empty() {
            text += &format!(", {}", hit.title);
        }
        if hit.superseded {
            text += " (superseded)";
        }
        text += &format!(": {}\n", hit.snippet);
    }
    text
}
