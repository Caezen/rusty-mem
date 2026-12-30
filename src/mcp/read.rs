//! The tools that look things up: `search`, `get` and `timeline`.

use std::path::Path;

use serde_json::{Map, Value};

use super::{BACKGROUND, cut, open};
use crate::notes;
use crate::search::{self, MAX_PAGE, Query, Sort};
use crate::store::Store;

pub(super) const MAX_IDS: usize = 20;
pub(super) const MAX_AROUND: u64 = 5;
pub(super) const MAX_KINDS: usize = 20;
/// The items `timeline` shows on each side, if not told, and at most.
pub(super) const SPAN: u64 = 5;
pub(super) const MAX_SPAN: u64 = 20;

type Arguments = Map<String, Value>;

pub(super) fn run_search(data_dir: &Path, arguments: &Arguments) -> Result<String, String> {
    let query = query(arguments)?;
    let store = indexed(data_dir)?;
    let failed = |e: rusqlite::Error| format!("search failed: {e}");
    if let Some(unknown) = unknown(&store, &query).map_err(failed)? {
        return Ok(unknown);
    }
    let page = search::search_page(&store, &query).map_err(failed)?;
    let mut text = format!("{BACKGROUND}{}", search::list(&page.hits));
    if !page.hits.is_empty() {
        text += "\nCall get with the IDs in brackets for the full text.\n";
    }
    let next = query.offset + query.limit.max(1);
    if page.more && next < MAX_PAGE {
        text += &format!("There may be more: search again with offset {next}.\n");
    } else if page.more {
        text += &format!("There may be more than {MAX_PAGE}: narrow the search.\n");
    }
    Ok(cut(text))
}

pub(super) fn run_timeline(data_dir: &Path, arguments: &Arguments) -> Result<String, String> {
    let id = match given(arguments, "id") {
        None => None,
        Some(value) => Some(value.as_i64().ok_or("id must be a result number")?),
    };
    let asked = string(arguments, "query")?.filter(|text| !text.trim().is_empty());
    if id.is_some() == asked.is_some() {
        return Err("give an id or a query, not both".to_string());
    }
    let query = Query {
        text: asked.unwrap_or_default(),
        project: string(arguments, "project")?,
        kinds: kinds(arguments)?,
        ..Query::default()
    };
    let span = |name: &str| match given(arguments, name) {
        None => Ok(SPAN as usize),
        Some(value) => value
            .as_u64()
            .map(|count| count.min(MAX_SPAN) as usize)
            .ok_or(format!(
                "{name} must be a whole number from 0 to {MAX_SPAN}"
            )),
    };
    let (before, after) = (span("before")?, span("after")?);
    let store = indexed(data_dir)?;
    let failed = |e: rusqlite::Error| format!("timeline failed: {e}");
    if let Some(unknown) = unknown(&store, &query).map_err(failed)? {
        return Ok(unknown);
    }
    let id = match id {
        Some(id) => id,
        None => match search::anchor_for(&store, &query).map_err(failed)? {
            Some(id) => id,
            None => return Ok(format!("{BACKGROUND}Nothing found.\n")),
        },
    };
    let found = search::timeline(&store, id, &query.kinds, before, after).map_err(failed)?;
    let Some(found) = found else {
        return Ok(format!("{BACKGROUND}No item has the ID {id}.\n"));
    };
    if let Some(name) = &query.project
        && !search::project_holds(&store, name, id).map_err(failed)?
    {
        let project = &found.anchor.project;
        return Err(format!("{id} is in the project {project}, not {name}"));
    }
    Ok(cut(format!(
        "{BACKGROUND}{}",
        search::timeline_text(&found)
    )))
}

/// The database, with the notes indexed. Problems are logged there; what is already indexed
/// can still be looked through.
fn indexed(data_dir: &Path) -> Result<Store, String> {
    let mut store = open(data_dir)?;
    notes::refresh_configured(&mut store, data_dir);
    Ok(store)
}

/// What to say if the query names no project there is.
fn unknown(store: &Store, query: &Query) -> rusqlite::Result<Option<String>> {
    let Some(name) = &query.project else {
        return Ok(None);
    };
    let unknown = search::unknown_project(store, name)?;
    Ok(unknown.map(|unknown| format!("{BACKGROUND}{unknown}\n")))
}

/// An argument that is there and not null.
fn given<'a>(arguments: &'a Arguments, name: &str) -> Option<&'a Value> {
    arguments.get(name).filter(|value| !value.is_null())
}

fn string(arguments: &Arguments, name: &str) -> Result<Option<String>, String> {
    match given(arguments, name) {
        None => Ok(None),
        Some(value) => value
            .as_str()
            .map(|text| Some(text.to_string()))
            .ok_or_else(|| format!("{name} must be a string")),
    }
}

/// `kinds`, and the single `kind` that was taken before it.
fn kinds(arguments: &Arguments) -> Result<Vec<String>, String> {
    let mut kinds = match given(arguments, "kinds") {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .filter(|all| all.len() <= MAX_KINDS)
            .and_then(|all| all.iter().map(|v| v.as_str().map(String::from)).collect())
            .ok_or_else(|| format!("kinds must be a list of at most {MAX_KINDS} strings"))?,
    };
    kinds.extend(string(arguments, "kind")?);
    kinds.retain(|kind| !kind.is_empty());
    Ok(kinds)
}

/// The arguments of `search`, checked.
fn query(arguments: &Arguments) -> Result<Query, String> {
    let date = |name: &str| match string(arguments, name)? {
        Some(text) if !search::is_date(&text) => {
            Err(format!("{name} must be a real date, YYYY-MM-DD"))
        }
        date => Ok(date),
    };
    let mut query = Query {
        text: string(arguments, "query")?
            .filter(|text| !text.trim().is_empty())
            .ok_or("query is required")?,
        project: string(arguments, "project")?,
        kinds: kinds(arguments)?,
        file: string(arguments, "file")?,
        since: date("since")?,
        until: date("until")?,
        ..Query::default()
    };
    if query
        .file
        .as_deref()
        .is_some_and(|file| search::wanted_file(file).is_none())
    {
        return Err("file must be a file's name or path".to_string());
    }
    if let Some(sort) = string(arguments, "sort")? {
        query.sort = Sort::parse(&sort).ok_or("sort must be best, newest or oldest")?;
    }
    if let Some(value) = given(arguments, "rewordings") {
        query.rewordings = value
            .as_array()
            .and_then(|all| all.iter().map(|v| v.as_str().map(String::from)).collect())
            .ok_or("rewordings must be a list of strings")?;
    }
    if let Some(value) = given(arguments, "limit") {
        let limit = value.as_u64().ok_or("limit must be a whole number")?;
        query.limit = limit.clamp(1, 50) as usize;
    }
    if let Some(value) = given(arguments, "offset") {
        query.offset = value
            .as_u64()
            .filter(|offset| *offset < MAX_PAGE as u64)
            .ok_or_else(|| format!("offset must be a whole number below {MAX_PAGE}"))?
            as usize;
    }
    Ok(query)
}

pub(super) fn run_get(data_dir: &Path, arguments: &Arguments) -> Result<String, String> {
    let ids: Vec<i64> = arguments
        .get("ids")
        .and_then(Value::as_array)
        .and_then(|ids| ids.iter().map(Value::as_i64).collect())
        .filter(|ids: &Vec<i64>| (1..=MAX_IDS).contains(&ids.len()))
        .ok_or_else(|| format!("ids must be a list of 1 to {MAX_IDS} result numbers"))?;
    let around = match arguments.get("around") {
        None | Some(Value::Null) => 0,
        Some(value) => value
            .as_u64()
            .ok_or("around must be a whole number from 0 to 5")?,
    };
    let store = open(data_dir)?;
    let items = search::get(&store, &ids, around.min(MAX_AROUND) as usize)
        .map_err(|e| format!("get failed: {e}"))?;
    let mut text = BACKGROUND.to_string();
    for id in ids
        .iter()
        .filter(|id| items.iter().all(|item| item.hit.id != **id))
    {
        text += &format!("No item has the ID {id}.\n");
    }
    for item in &items {
        text += &search::full(item, None);
        text += "\n";
    }
    Ok(cut(text))
}
