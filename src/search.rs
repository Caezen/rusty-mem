//! Finds items by keyword and by meaning.

use rusqlite::{Connection, OptionalExtension, params_from_iter};

use crate::store::{Store, projects_called};

mod files;
mod filter;
mod rank;
mod render;
mod timeline;
pub use files::{file_history, file_summaries, wanted_file};
use filter::{Filter, filter};
use rank::Asked;
use render::snippet;
pub use render::{full, label, list, to_json};
pub use timeline::{Timeline, anchor_for, project_holds, timeline, timeline_text};

/// The most items one listing shows.
const LISTED: usize = 1000;
/// How far into the results of a search its pages go.
pub const MAX_PAGE: usize = 200;
/// How many project names are offered when one is not known.
const NAMES: usize = 20;
/// The order of a search's results.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Best,
    Newest,
    Oldest,
}

impl Sort {
    pub fn parse(name: &str) -> Option<Sort> {
        match name {
            "best" => Some(Sort::Best),
            "newest" => Some(Sort::Newest),
            "oldest" => Some(Sort::Oldest),
            _ => None,
        }
    }
}

pub struct Query {
    pub text: String,
    pub rewordings: Vec<String>,
    pub project: Option<String>,
    /// Any of these kinds; every kind if empty.
    pub kinds: Vec<String>,
    /// Only what is about this file: the end of its path, on whole segments.
    pub file: Option<String>,
    pub sort: Sort,
    pub offset: usize,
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
            kinds: Vec::new(),
            file: None,
            sort: Sort::Best,
            offset: 0,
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

/// Results, and whether there are others after them.
pub struct Page {
    pub hits: Vec<Hit>,
    pub more: bool,
}

/// The best matches for a question and its rewordings, best first.
pub fn search(store: &Store, q: &Query) -> rusqlite::Result<Vec<Hit>> {
    Ok(search_page(store, q)?.hits)
}

/// The matches from `offset` on, in the order asked for.
pub fn search_page(store: &Store, q: &Query) -> rusqlite::Result<Page> {
    let conn = store.conn();
    let mut page = Page {
        hits: Vec::new(),
        more: false,
    };
    let offset = q.offset.min(MAX_PAGE);
    let end = offset + q.limit.clamp(1, 50).min(MAX_PAGE - offset);
    let Some(filter) = filter(conn, q)? else {
        return Ok(page);
    };
    if offset == end {
        return Ok(page);
    }
    let asked = Asked::new(q);
    let (ids, cut) = match q.sort {
        // Asked for by kind, there is nothing to keep places for.
        Sort::Best => rank::best(store, &asked, &filter, end, q.kinds.is_empty())?,
        Sort::Newest => (rank::by_date(store, &asked, &filter, end, true)?, false),
        Sort::Oldest => (rank::by_date(store, &asked, &filter, end, false)?, false),
    };
    page.more = cut || ids.len() > end;
    let terms = asked.terms.concat();
    for &id in ids.iter().take(end).skip(offset) {
        if let Some(found) = load(conn, id, &terms)? {
            page.hits.push(found.hit);
        }
    }
    Ok(page)
}

/// The newest items that pass the query's filters, newest first. Its words are not used.
pub fn recent(store: &Store, q: &Query) -> rusqlite::Result<Vec<Hit>> {
    let conn = store.conn();
    let Some(filter) = filter(conn, q)? else {
        return Ok(Vec::new());
    };
    let mut statement = conn.prepare(&format!(
        "SELECT d.id FROM docs d WHERE 1{} ORDER BY d.at DESC, d.id DESC LIMIT {}",
        filter.sql,
        q.limit.clamp(1, LISTED)
    ))?;
    let ids = statement
        .query_map(params_from_iter(&filter.values), |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut hits = Vec::new();
    for id in ids {
        hits.extend(load(conn, id, &[])?.map(|found| found.hit));
    }
    Ok(hits)
}

/// What to tell someone whose search names no project there is.
pub fn unknown_project(store: &Store, name: &str) -> rusqlite::Result<Option<String>> {
    let conn = store.conn();
    if !projects_called(conn, name)?.is_empty() {
        return Ok(None);
    }
    let mut statement =
        conn.prepare("SELECT DISTINCT name FROM projects ORDER BY lower(name), name")?;
    let names = statement
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    let mut message = format!("No project is called \"{name}\". ");
    if names.is_empty() {
        message += "No projects are known yet.";
    } else {
        let shown = names.len().min(NAMES);
        message += &format!("Known projects: {}", names[..shown].join(", "));
        if names.len() > shown {
            message += &format!(" and {} more", names.len() - shown);
        }
        message += ".";
    }
    Ok(Some(message))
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
    project_id: i64,
}

fn load(conn: &Connection, id: i64, terms: &[String]) -> rusqlite::Result<Option<Found>> {
    let mut statement = conn.prepare_cached(
        "SELECT d.kind, coalesce(p.name, ''), d.at, 
             coalesce(n.name, r.tool, m.title, f.title, i.title, ''),
             d.superseded, coalesce(r.text, n.body, m.body, f.body, i.body, ''),
             coalesce(n.description, ''),
             d.session_id, d.src_id, d.project_id
         FROM docs d
         LEFT JOIN projects p ON p.id = d.project_id
         LEFT JOIN records r ON d.src = 'record' AND r.id = d.src_id
         LEFT JOIN notes n ON d.src = 'note' AND n.id = d.src_id
         LEFT JOIN summaries m ON d.src = 'summary' AND m.id = d.src_id
         LEFT JOIN findings f ON d.src = 'finding' AND f.id = d.src_id
         LEFT JOIN imports i ON d.src = 'import' AND i.id = d.src_id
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
            project_id: r.get(9)?,
        })
    });
    found.optional()
}

/// True for a date there is, written `YYYY-MM-DD`.
pub fn is_date(text: &str) -> bool {
    let shaped = text.len() == 10
        && text.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        });
    if !shaped {
        return false;
    }
    let number = |from, to| text[from..to].parse::<u32>().unwrap_or(0);
    let (year, month, day) = (number(0, 4), number(5, 7), number(8, 10));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + u32::from(leap),
        _ => 0,
    };
    (1..=days).contains(&day)
}

#[cfg(test)]
mod tests;
