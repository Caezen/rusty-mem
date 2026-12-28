//! Works out what a `delete` would remove, and how to show it, before anything is asked.

use std::error::Error;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension};

use super::delete::chat_files;
use super::{note_path, own_note, real_name};
use crate::note_writer::chat_key;
use crate::search::{self, Item};
use crate::store::{Store, projects_called};

/// What is to go, worked out before anything is asked.
#[derive(Default)]
pub(super) struct Plan {
    /// Whole chats, by session ID.
    pub(super) chats: Vec<String>,
    pub(super) records: Vec<i64>,
    pub(super) summaries: Vec<i64>,
    pub(super) imports: Vec<i64>,
    pub(super) projects: Vec<i64>,
    /// Note files to remove: where each is, and its path in the index.
    pub(super) notes: Vec<(PathBuf, String)>,
    /// Keys of the entries to take out of chat files; one ending in `:` means every entry
    /// of a chat.
    pub(super) entries: Vec<String>,
    /// What the user is shown.
    pub(super) shown: String,
}

/// Where an item is kept: its source, its row there and its kind.
fn item(conn: &Connection, id: i64) -> Result<(String, i64, String), Box<dyn Error>> {
    let found = conn
        .query_row(
            "SELECT src, src_id, kind FROM docs WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(found.ok_or_else(|| format!("No item has the ID {id}."))?)
}

/// The chat and end of a summary, which its entry in a chat file is marked with.
fn summary_key(conn: &Connection, summary: i64) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT s.session_id, m.to_record FROM summaries m
         JOIN sessions s ON s.id = m.session_id WHERE m.id = ?1",
        [summary],
        |r| {
            let (session, to): (String, i64) = (r.get(0)?, r.get(1)?);
            Ok(chat_key(&format!("{session}:{to}")))
        },
    )
    .optional()
}

pub(super) fn by_ids(
    store: &Store,
    folders: &[PathBuf],
    ids: &[i64],
) -> Result<Plan, Box<dyn Error>> {
    let conn = store.conn();
    let mut plan = Plan::default();
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    for &id in &ids {
        let (src, row, _) = item(conn, id)?;
        match src.as_str() {
            "record" => plan.records.push(row),
            "summary" => {
                plan.summaries.push(row);
                plan.entries.extend(summary_key(conn, row)?);
            }
            "import" => plan.imports.push(row),
            _ => {
                let stored = note_path(conn, id)?.ok_or("the note has gone")?;
                let real = own_note(folders, Path::new(&stored))?;
                plan.notes.push((real, stored));
            }
        }
        for Item { hit, .. } in search::get(store, &[id], 0)? {
            plan.shown += &format!("  {}\n      {}\n", search::label(&hit), hit.snippet);
        }
        if let Some(path) = note_path(conn, id)? {
            plan.shown += &format!("      the file {}\n", real_name(&path));
        }
    }
    for (file, _, count) in chat_files(folders, &plan.entries)? {
        plan.shown += &entries_in(&file, count);
    }
    Ok(plan)
}

pub(super) fn by_chat(
    store: &Store,
    folders: &[PathBuf],
    wanted: &str,
) -> Result<Plan, Box<dyn Error>> {
    let conn = store.conn();
    let session = match wanted.parse::<i64>() {
        Ok(id) => {
            let (src, row, kind) = item(conn, id)?;
            let table = match src.as_str() {
                "record" => "records",
                "summary" => "summaries",
                _ => return Err(format!("{id} is a {kind}, not part of a captured chat.").into()),
            };
            conn.query_row(
                &format!(
                    "SELECT s.session_id FROM {table} t JOIN sessions s ON s.id = t.session_id
                     WHERE t.id = ?1"
                ),
                [row],
                |r| r.get(0),
            )?
        }
        Err(_) => wanted.to_string(),
    };
    let mut plan = Plan {
        entries: vec![format!("{}:", chat_key(&session))],
        ..Plan::default()
    };
    let count = |table: &str| {
        conn.query_row(
            &format!(
                "SELECT count(*) FROM {table} t JOIN sessions s ON s.id = t.session_id
                 WHERE s.session_id = ?1"
            ),
            [&session],
            |r| r.get::<_, i64>(0),
        )
    };
    let (records, summaries) = (count("records")?, count("summaries")?);
    let known = conn
        .query_row(
            "SELECT p.name FROM sessions s JOIN projects p ON p.id = s.project_id
             WHERE s.session_id = ?1",
            [&session],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    let files = chat_files(folders, &plan.entries)?;
    if known.is_none() && files.is_empty() {
        return Err(format!("No chat {session} is known.").into());
    }
    plan.shown = format!(
        "  chat {session} ({}): {}, {}, and whatever is said in it later\n",
        known.unwrap_or_else(|| "not captured on this PC".to_string()),
        counted(records, "record", "records"),
        counted(summaries, "summary", "summaries")
    );
    let first: Option<i64> = conn
        .query_row(
            "SELECT d.id FROM records r JOIN sessions s ON s.id = r.session_id
             JOIN docs d ON d.src = 'record' AND d.src_id = r.id
             WHERE s.session_id = ?1 AND r.kind = 'prompt' ORDER BY r.at, r.id LIMIT 1",
            [&session],
            |r| r.get(0),
        )
        .optional()?;
    for Item { hit, .. } in search::get(store, first.as_slice(), 0)? {
        plan.shown += &format!("  it starts: {}\n", hit.snippet);
    }
    for (file, _, count) in files {
        plan.shown += &entries_in(&file, count);
    }
    plan.chats.push(session);
    Ok(plan)
}

pub(super) fn by_project(store: &Store, name: &str) -> Result<Plan, Box<dyn Error>> {
    let conn = store.conn();
    let projects = projects_called(conn, name)?;
    if projects.is_empty() {
        let unknown = search::unknown_project(store, name)?;
        return Err(unknown.unwrap_or_default().into());
    }
    let mut plan = Plan::default();
    let mut kept = String::new();
    for &project in &projects {
        let number = |sql: &str| conn.query_row(sql, [project], |r| r.get::<_, i64>(0));
        let (called, key): (String, String) = conn.query_row(
            "SELECT name, key FROM projects WHERE id = ?1",
            [project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        plan.shown += &format!(
            "  project {called} ({key}):\n    chats: {}, records: {}, summaries: {}, \
             imported items: {}\n",
            number("SELECT count(*) FROM sessions WHERE project_id = ?1")?,
            number(
                "SELECT count(*) FROM records r JOIN sessions s ON s.id = r.session_id
                 WHERE s.project_id = ?1"
            )?,
            number(
                "SELECT count(*) FROM summaries m JOIN sessions s ON s.id = m.session_id
                 WHERE s.project_id = ?1"
            )?,
            number("SELECT count(*) FROM imports WHERE project_id = ?1")?,
        );
        let mut statement =
            conn.prepare("SELECT path FROM notes WHERE project_id = ?1 ORDER BY path")?;
        for path in statement.query_map([project], |r| r.get::<_, String>(0))? {
            kept += &format!("  {}\n", real_name(&path?));
        }
    }
    if !kept.is_empty() {
        plan.shown += &format!("These Markdown notes are kept, and stay searchable:\n{kept}");
    }
    plan.projects = projects;
    Ok(plan)
}

fn counted(number: i64, one: &str, many: &str) -> String {
    format!("{number} {}", if number == 1 { one } else { many })
}

/// The line that says which chat file will lose entries.
fn entries_in(file: &Path, count: usize) -> String {
    format!(
        "  {} in {}\n",
        counted(count as i64, "entry", "entries"),
        real_name(&file.to_string_lossy())
    )
}
