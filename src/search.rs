//! Finds items by keyword and by meaning, and merges the two rankings.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::thread;

use rusqlite::{Connection, OptionalExtension, params_from_iter};
use serde_json::{Value, json};

use crate::embed::{self, Vector};
use crate::store::{self, Store};

/// The most wordings of one question that are searched.
const WORDINGS: usize = 4;
/// How far down each ranking is read.
const DEPTH: i64 = 50;
/// How many keyword matches are looked up to order equal ones by date.
const LEADING: i64 = 4 * DEPTH;
/// How alike two vectors must be to count as a match by meaning.
const ALIKE: f32 = 0.25;
/// The most words of one wording that are searched.
const TERMS: usize = 64;
const SNIPPET: usize = 200;
/// The most a recent item gains: enough to settle a close result and no more.
const RECENCY: f64 = 0.0005;
/// Words too common to search for.
const COMMON: &str = "a about an and any are as at be been but by can could did do does for from \
    had has have how i if in is it its me my of on or our should so some than that the their \
    them then there these they this those to us was we were what when where which who why will \
    with would you your";

pub struct Query {
    pub text: String,
    pub rewordings: Vec<String>,
    pub project: Option<String>,
    pub kind: Option<String>,
    pub since: Option<String>,
    pub until: Option<String>,
    pub limit: usize,
}

impl Default for Query {
    fn default() -> Query {
        Query {
            text: String::new(),
            rewordings: Vec::new(),
            project: None,
            kind: None,
            since: None,
            until: None,
            limit: 10,
        }
    }
}

pub struct Hit {
    pub id: i64,
    pub kind: String,
    pub project: String,
    pub at: String,
    pub title: String,
    pub snippet: String,
    pub superseded: bool,
}

pub struct Item {
    pub hit: Hit,
    pub text: String,
    pub before: Vec<Hit>,
    pub after: Vec<Hit>,
}

/// The best matches for a question and its rewordings, best first.
pub fn search(store: &Store, q: &Query) -> rusqlite::Result<Vec<Hit>> {
    let conn = store.conn();
    let Some(filter) = filter(conn, q)? else {
        return Ok(Vec::new());
    };
    let wordings: Vec<&str> = std::iter::once(&q.text)
        .chain(&q.rewordings)
        .take(WORDINGS)
        .map(String::as_str)
        .collect();
    let terms: Vec<Vec<String>> = wordings.iter().map(|text| terms(text)).collect();
    let vectors: Vec<Vector> = wordings.iter().filter_map(|t| embed::embed(t)).collect();
    // Scoring every match takes tens of milliseconds a wording over many records, so each
    // wording has its own thread and connection while this one compares the vectors.
    let lists = thread::scope(|scope| -> rusqlite::Result<_> {
        let filter = &filter;
        let keywords: Vec<_> = terms
            .iter()
            .filter(|words| !words.is_empty())
            .map(|words| {
                let file = store.file();
                scope.spawn(move || by_keyword(&store::reader(file)?, words, filter))
            })
            .collect();
        let mut lists = by_meaning(conn, &vectors, filter)?;
        for keyword in keywords {
            match keyword.join() {
                Ok(list) => lists.push(list?),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok(lists)
    })?;

    let mut scores: HashMap<i64, f64> = HashMap::new();
    for list in &lists {
        for (position, id) in list.iter().enumerate() {
            *scores.entry(*id).or_default() += 1.0 / (60.0 + position as f64);
        }
    }
    let mut weigh = conn.prepare(
        "SELECT superseded, julianday('now') - julianday(at), at FROM docs WHERE id = ?1",
    )?;
    let mut ranked = Vec::new();
    for (id, mut score) in scores {
        let found = weigh.query_row([id], |r| {
            Ok((
                r.get::<_, bool>(0)?,
                r.get::<_, Option<f64>>(1)?,
                r.get::<_, String>(2)?,
            ))
        });
        // Another process may have dropped it since it was ranked.
        let Some((superseded, age, at)) = found.optional()? else {
            continue;
        };
        if superseded {
            score *= 0.5;
        }
        // An item with no date gains nothing.
        score += age.map_or(0.0, |days| RECENCY * (-days.max(0.0) / 90.0).exp2());
        ranked.push((score, at, id));
    }
    ranked.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| (&b.1, b.2).cmp(&(&a.1, a.2)))
    });
    ranked.truncate(q.limit.clamp(1, 50));
    let terms = terms.concat();
    let mut hits = Vec::new();
    for (_, _, id) in ranked {
        if let Some(found) = load(conn, id, &terms)? {
            hits.push(found.hit);
        }
    }
    Ok(hits)
}

/// The full text of the items asked for, each with up to `around` items on either side of
/// it in the same chat. IDs that are not there are passed over.
pub fn get(store: &Store, ids: &[i64], around: usize) -> rusqlite::Result<Vec<Item>> {
    let conn = store.conn();
    let mut items = Vec::new();
    for &id in ids {
        let Some(found) = load(conn, id, &[])? else {
            continue;
        };
        let mut item = Item {
            hit: found.hit,
            text: found.text,
            before: Vec::new(),
            after: Vec::new(),
        };
        if let Some(session) = found.session
            && around > 0
        {
            let from = (session, item.hit.at.as_str(), found.src_id);
            item.before = neighbours(conn, from, around, ("<", "DESC"))?;
            item.before.reverse();
            item.after = neighbours(conn, from, around, (">", "ASC"))?;
        }
        items.push(item);
    }
    Ok(items)
}

/// Records next to one in its chat, nearest first.
fn neighbours(
    conn: &Connection,
    (session, at, record): (i64, &str, i64),
    count: usize,
    (side, order): (&str, &str),
) -> rusqlite::Result<Vec<Hit>> {
    let mut statement = conn.prepare(&format!(
        "SELECT d.id FROM records r JOIN docs d ON d.src = 'record' AND d.src_id = r.id
         WHERE r.session_id = ?1 AND (r.at, r.id) {side} (?2, ?3)
         ORDER BY r.at {order}, r.id {order} LIMIT ?4"
    ))?;
    let ids = statement
        .query_map((session, at, record, count as i64), |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut hits = Vec::new();
    for id in ids {
        hits.extend(load(conn, id, &[])?.map(|found| found.hit));
    }
    Ok(hits)
}

/// An item as read from the database.
struct Found {
    hit: Hit,
    text: String,
    session: Option<i64>,
    src_id: i64,
}

fn load(conn: &Connection, id: i64, terms: &[String]) -> rusqlite::Result<Option<Found>> {
    let mut statement = conn.prepare_cached(
        "SELECT d.kind, coalesce(p.name, ''), d.at, coalesce(n.name, r.tool, ''), d.superseded,
             coalesce(r.text, n.body, ''), coalesce(n.description, ''), d.session_id, d.src_id
         FROM docs d
         LEFT JOIN projects p ON p.id = d.project_id
         LEFT JOIN records r ON d.src = 'record' AND r.id = d.src_id
         LEFT JOIN notes n ON d.src = 'note' AND n.id = d.src_id
         WHERE d.id = ?1",
    )?;
    let found = statement.query_row([id], |r| {
        let (body, description): (String, String) = (r.get(5)?, r.get(6)?);
        let text = if description.is_empty() {
            body
        } else {
            format!("{description}\n\n{body}")
        };
        Ok(Found {
            hit: Hit {
                id,
                kind: r.get(0)?,
                project: r.get(1)?,
                at: r.get(2)?,
                title: r.get(3)?,
                superseded: r.get(4)?,
                snippet: snippet(&text, terms),
            },
            text,
            session: r.get(7)?,
            src_id: r.get(8)?,
        })
    });
    found.optional()
}

/// SQL conditions on `docs d`, with their values.
struct Filter {
    sql: String,
    values: Vec<String>,
}

/// `None` when nothing could match.
fn filter(conn: &Connection, q: &Query) -> rusqlite::Result<Option<Filter>> {
    let mut sql = String::new();
    let mut values = Vec::new();
    if let Some(project) = &q.project {
        let ids = projects_called(conn, project)?;
        if ids.is_empty() {
            return Ok(None);
        }
        sql += &format!(" AND d.project_id IN ({})", ids.join(", "));
    }
    let conditions = [
        (&q.kind, " AND d.kind = ?"),
        (&q.since, " AND substr(d.at, 1, 10) >= ?"),
        (&q.until, " AND d.at != '' AND substr(d.at, 1, 10) <= ?"),
    ];
    for (value, condition) in conditions {
        if let Some(value) = value {
            sql += condition;
            values.push(value.clone());
        }
    }
    Ok(Some(Filter { sql, values }))
}

/// The IDs of the projects with this name or folder alias, ignoring case.
fn projects_called(conn: &Connection, name: &str) -> rusqlite::Result<Vec<String>> {
    let wanted = name.to_lowercase();
    let mut statement = conn.prepare(
        "SELECT id, name FROM projects
         UNION SELECT project_id, value FROM project_aliases WHERE kind = 'folder'",
    )?;
    let mut rows = statement.query([])?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        if row.get::<_, String>(1)?.to_lowercase() == wanted {
            ids.push(row.get::<_, i64>(0)?.to_string());
        }
    }
    Ok(ids)
}

/// The words worth searching for: lower-case, without the common ones.
fn terms(text: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        let word = word.to_lowercase();
        if word.is_empty() || COMMON.split_whitespace().any(|common| common == word) {
            continue;
        }
        if !terms.contains(&word) {
            terms.push(word);
            if terms.len() == TERMS {
                break;
            }
        }
    }
    terms
}

/// IDs holding any of the words, best first; equal matches newest first.
fn by_keyword(conn: &Connection, words: &[String], filter: &Filter) -> rusqlite::Result<Vec<i64>> {
    // Words hold letters and digits only, so quoting them leaves no query syntax.
    let quoted: Vec<String> = words.iter().map(|word| format!("\"{word}\"")).collect();
    let score = "bm25(docs_fts, 3.0, 1.0)";
    // `docs` rows are large and there can be a match in most of them. Without filters only
    // the leading matches are looked up; with them every match must be.
    let sql = if filter.sql.is_empty() {
        format!(
            "SELECT d.id FROM (SELECT rowid AS id, {score} AS score FROM docs_fts
                 WHERE docs_fts MATCH ? ORDER BY score, rowid DESC LIMIT {LEADING}) found
             CROSS JOIN docs d ON d.id = found.id
             ORDER BY found.score, d.at DESC, d.id DESC LIMIT {DEPTH}"
        )
    } else {
        format!(
            "SELECT d.id FROM docs_fts CROSS JOIN docs d ON d.id = docs_fts.rowid
             WHERE docs_fts MATCH ?{}
             ORDER BY {score}, d.at DESC, d.id DESC LIMIT {DEPTH}",
            filter.sql
        )
    };
    let mut statement = conn.prepare(&sql)?;
    let values = std::iter::once(quoted.join(" OR ")).chain(filter.values.iter().cloned());
    statement
        .query_map(params_from_iter(values), |r| r.get(0))?
        .collect()
}

/// A match by meaning, ordered best last: likeness, then date, then ID.
type Likeness = (i32, [u8; 24], i64);

/// For each vector, the IDs alike enough, best first. Every vector is read once.
fn by_meaning(
    conn: &Connection,
    vectors: &[Vector],
    filter: &Filter,
) -> rusqlite::Result<Vec<Vec<i64>>> {
    if vectors.is_empty() {
        return Ok(Vec::new());
    }
    let mut lists: Vec<Vec<Likeness>> = vec![Vec::new(); vectors.len()];
    let mut statement = conn.prepare(&format!(
        "SELECT d.id, v.vec, d.at FROM doc_vectors v CROSS JOIN docs d ON d.id = v.doc_id
         WHERE 1{}",
        filter.sql
    ))?;
    let mut rows = statement.query(params_from_iter(&filter.values))?;
    while let Some(row) = rows.next()? {
        let stored = row.get_ref(1)?.as_blob()?;
        let mut date = [0; 24];
        for (to, from) in date.iter_mut().zip(row.get_ref(2)?.as_str()?.bytes()) {
            *to = from;
        }
        let id = row.get(0)?;
        for (list, vector) in lists.iter_mut().zip(vectors) {
            let alike = embed::similarity(vector, stored);
            if alike >= ALIKE {
                list.push(((alike * 1e6) as i32, date, id));
                if list.len() == 4 * DEPTH as usize {
                    list.select_nth_unstable_by_key(DEPTH as usize, |found| Reverse(*found));
                    list.truncate(DEPTH as usize);
                }
            }
        }
    }
    Ok(lists
        .into_iter()
        .map(|mut list| {
            list.sort_unstable_by_key(|found| Reverse(*found));
            list.truncate(DEPTH as usize);
            list.into_iter().map(|(_, _, id)| id).collect()
        })
        .collect())
}

/// At most `SNIPPET` characters on one line, around the first of the words if it is there.
fn snippet(text: &str, terms: &[String]) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    if chars.len() <= SNIPPET {
        return flat;
    }
    // A plural also finds the singular.
    let stems: Vec<&str> = terms
        .iter()
        .map(|term| match term.strip_suffix('s') {
            Some(stem) if stem.len() > 2 => stem,
            _ => term,
        })
        .collect();
    let found = flat
        .split(|c: char| !c.is_alphanumeric())
        .find(|word| {
            let word = word.to_lowercase();
            !word.is_empty() && stems.iter().any(|stem| word.starts_with(stem))
        })
        .map_or(0, |word| {
            flat[..word.as_ptr() as usize - flat.as_ptr() as usize]
                .chars()
                .count()
        });
    // Room is left for an ellipsis at each end.
    let room = SNIPPET - 2;
    let mut start = found.saturating_sub(60).min(chars.len() - room);
    if start > 0
        && let Some(space) = chars[start..found.max(start)]
            .iter()
            .position(|c| *c == ' ')
    {
        start += space + 1;
    }
    let end = (start + room).min(chars.len());
    let mark = |cut: bool| if cut { "…" } else { "" };
    let middle: String = chars[start..end].iter().collect();
    format!("{}{middle}{}", mark(start > 0), mark(end < chars.len()))
}

/// One line saying what a hit is.
pub fn label(hit: &Hit) -> String {
    let mut label = format!("[{}] {}, {}", hit.id, hit.kind, hit.project);
    if let Some(date) = hit.at.get(..10) {
        label += &format!(", {date}");
    }
    if !hit.title.is_empty() {
        label += &format!(", {}", hit.title);
    }
    if hit.superseded {
        label += " (superseded)";
    }
    label
}

/// The hits as text, one label and snippet each.
pub fn list(hits: &[Hit]) -> String {
    if hits.is_empty() {
        return "Nothing found.\n".to_string();
    }
    hits.iter()
        .map(|hit| format!("{}\n    {}\n", label(hit), hit.snippet))
        .collect()
}

pub fn to_json(hits: &[Hit]) -> Value {
    hits.iter()
        .map(|hit| {
            json!({"id": hit.id, "kind": hit.kind, "project": hit.project, "at": hit.at,
                "title": hit.title, "snippet": hit.snippet, "superseded": hit.superseded})
        })
        .collect()
}

/// True for a date written `YYYY-MM-DD`.
pub fn is_date(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
}

#[cfg(test)]
mod tests;
