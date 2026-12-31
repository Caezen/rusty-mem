//! Works out what a `delete` would remove, and how to show it, before anything is asked.
// long-file: ok: one plan for each way of choosing what to delete, shown alike.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use super::files::{Folders, chat_files, copies, own_note};
use super::{note_path, real_name};
use crate::config::Config;
use crate::note_writer::chat_key;
use crate::project::norm;
use crate::search::{self, Item};
use crate::store::deleted::{CHAT, EXCLUDED, ID, PROJECT, chat_of, going, hash, is_deleted};
use crate::store::{Store, projects_called};

/// A note that is to go.
pub(super) struct Note {
    /// Its search ID.
    pub(super) id: i64,
    /// Where it is.
    pub(super) file: PathBuf,
    /// Its path in the index.
    pub(super) stored: String,
    /// What it held when it was shown; nothing if it had gone.
    pub(super) was: Vec<u8>,
}

/// What is to go, worked out before anything is asked.
#[derive(Default)]
pub(super) struct Plan {
    /// Whole chats, by session ID.
    pub(super) chats: Vec<String>,
    pub(super) records: Vec<i64>,
    pub(super) summaries: Vec<i64>,
    pub(super) imports: Vec<i64>,
    pub(super) findings: Vec<i64>,
    pub(super) projects: Vec<i64>,
    pub(super) notes: Vec<Note>,
    /// The chats are those of excluded folders.
    pub(super) excluded: bool,
    /// Keys of the entries to take out of chat files; one ending in `:` means every entry
    /// of a chat.
    pub(super) entries: Vec<String>,
    /// The project as it was asked for.
    pub(super) project: Option<String>,
    /// What the user is shown.
    pub(super) shown: String,
    /// Why some of it cannot be deleted now.
    pub(super) problems: Vec<String>,
}

impl Plan {
    /// Whether all that was asked for has gone already.
    pub(super) fn is_empty(&self) -> bool {
        self.chats.is_empty()
            && self.records.is_empty()
            && self.summaries.is_empty()
            && self.imports.is_empty()
            && self.findings.is_empty()
            && self.projects.is_empty()
            && self.notes.is_empty()
    }
}

/// Where an item is kept: its source, its row there and its kind.
fn item(conn: &Connection, id: i64) -> rusqlite::Result<Option<(String, i64, String)>> {
    conn.query_row(
        "SELECT src, src_id, kind FROM docs WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()
}

fn unknown(id: i64) -> Box<dyn Error> {
    format!("No item has the ID {id}.").into()
}

/// The search ID and row of what a command printed, if it is stored.
fn output_of(conn: &Connection, record: i64) -> rusqlite::Result<Option<(i64, i64)>> {
    conn.query_row(
        "SELECT d.id, o.id FROM records c
         JOIN records o ON o.uid = c.uid || ':out'
         JOIN docs d ON d.src = 'record' AND d.src_id = o.id
         WHERE c.id = ?1",
        [record],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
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
    data_dir: &Path,
    folders: &Folders,
    ids: &[i64],
) -> Result<Plan, Box<dyn Error>> {
    let conn = store.conn();
    let mut plan = Plan::default();
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    for &id in &ids {
        // A delete of a note that was cut off after its file went.
        if let Some(stored) = going(conn, id)?
            && !Path::new(&stored).try_exists()?
        {
            let file = PathBuf::from(&stored);
            plan.shown += &format!(
                "  [{id}] its file has gone, and the rest is to be finished: {}\n",
                shown(&file)
            );
            plan.notes.push(Note {
                id,
                file,
                stored,
                was: Vec::new(),
            });
            continue;
        }
        let Some((src, row, kind)) = item(conn, id)? else {
            if !is_deleted(conn, ID, &id.to_string())? {
                return Err(unknown(id));
            }
            plan.shown += &format!("  [{id}] was already deleted.\n");
            continue;
        };
        let mut note = None;
        match src.as_str() {
            "record" => plan.records.push(row),
            "summary" => {
                plan.summaries.push(row);
                plan.entries.extend(summary_key(conn, row)?);
            }
            "import" => plan.imports.push(row),
            "finding" => plan.findings.push(row),
            _ => {
                let stored = note_path(conn, id)?.ok_or("the note has gone")?;
                let file = own_note(folders, Path::new(&stored))?;
                if kind == "chats" {
                    return Err(format!(
                        "{id} is a chat file, with the entries of every chat that month. \
                         Delete a summary by its ID, or a chat with --chat."
                    )
                    .into());
                }
                let was = fs::read(&file)?;
                note = Some(Note {
                    id,
                    file,
                    stored,
                    was,
                });
            }
        }
        for Item { hit, .. } in search::get(store, &[id], 0)? {
            plan.shown += &format!("  {}\n      {}\n", search::label(&hit), hit.snippet);
        }
        // What a command printed goes with it.
        if src == "record"
            && let Some((printed, row)) = output_of(conn, row)?
            && !ids.contains(&printed)
        {
            for Item { hit, .. } in search::get(store, &[printed], 0)? {
                plan.shown += &format!("  {}\n      {}\n", search::label(&hit), hit.snippet);
            }
            plan.records.push(row);
        }
        if src == "summary" {
            let made: i64 = conn.query_row(
                "SELECT count(*) FROM findings WHERE summary_id = ?1",
                [row],
                |r| r.get(0),
            )?;
            if made > 0 {
                let made = counted(made, "finding", "findings");
                plan.shown += &format!("      and {made} made with it\n");
            }
        }
        if let Some(note) = note {
            plan.shown += &format!("      the file {}\n", shown(&note.file));
            for copy in copies(data_dir, &note.file)? {
                plan.shown += &format!("      and the copy of it {}\n", shown(&copy));
            }
            plan.notes.push(note);
        }
    }
    let (files, problems) = chat_files(folders, &plan.entries);
    for (file, _, count) in files {
        plan.shown += &entries_in(&file, count);
    }
    plan.problems = problems;
    Ok(plan)
}

/// The session ID of the chat an item is, or was, part of.
fn chat_holding(conn: &Connection, id: i64) -> Result<String, Box<dyn Error>> {
    let Some((src, row, kind)) = item(conn, id)? else {
        if let Some(session) = chat_of(conn, id)? {
            return Ok(session);
        }
        if !is_deleted(conn, ID, &id.to_string())? {
            return Err(unknown(id));
        }
        return Err(format!(
            "{id} was already deleted, and no longer says which chat it was in, so nothing \
             was done. Name the chat by its session ID, or by the ID of another of its items."
        )
        .into());
    };
    let table = match src.as_str() {
        "record" => "records",
        "summary" => "summaries",
        "finding" => "findings",
        _ => return Err(format!("{id} is a {kind}, not part of a captured chat.").into()),
    };
    Ok(conn.query_row(
        &format!(
            "SELECT s.session_id FROM {table} t JOIN sessions s ON s.id = t.session_id
             WHERE t.id = ?1"
        ),
        [row],
        |r| r.get(0),
    )?)
}

pub(super) fn by_chat(
    store: &Store,
    folders: &Folders,
    wanted: &str,
) -> Result<Plan, Box<dyn Error>> {
    let conn = store.conn();
    let session = match wanted.parse::<i64>() {
        Ok(id) => chat_holding(conn, id)?,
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
    let findings = match count("findings")? {
        0 => String::new(),
        found => format!(" {},", counted(found, "finding", "findings")),
    };
    let known = conn
        .query_row(
            "SELECT p.name FROM sessions s JOIN projects p ON p.id = s.project_id
             WHERE s.session_id = ?1",
            [&session],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    let (files, problems) = chat_files(folders, &plan.entries);
    let gone = is_deleted(conn, CHAT, &session)?;
    // Deleted chats with places still to be checked go on, to say which.
    if known.is_none() && files.is_empty() {
        if gone && problems.is_empty() {
            return Ok(Plan {
                shown: format!("Chat {session} was already deleted.\n"),
                ..Plan::default()
            });
        }
        if !gone {
            let mut why = format!("No chat {session} is known.");
            if !problems.is_empty() {
                why += &format!(" These could not be checked:\n  {}", problems.join("\n  "));
            }
            return Err(why.into());
        }
    }
    let unknown = match gone {
        true => "already gone from the database",
        false => "not captured on this PC",
    };
    plan.problems = problems;
    plan.shown = format!(
        "  chat {session} ({}): {}, {},{findings} and whatever is said in it later\n",
        known.unwrap_or_else(|| unknown.to_string()),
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

/// Every chat from a folder that is now excluded, and any an earlier run could not finish.
pub(super) fn by_excluded(
    store: &Store,
    folders: &Folders,
    config: &Config,
) -> Result<Plan, Box<dyn Error>> {
    if config.exclude.unknown {
        return Err(format!(
            "What is excluded is not known, so nothing was deleted. Put this right first:\n  {}",
            config.problems.join("\n  ")
        )
        .into());
    }
    let conn = store.conn();
    let mut plan = Plan {
        excluded: true,
        ..Plan::default()
    };
    let mut statement = conn.prepare(
        "SELECT session_id, cwd,
             (SELECT count(*) FROM records r WHERE r.session_id = s.id),
             (SELECT count(*) FROM summaries m WHERE m.session_id = s.id),
             (SELECT count(*) FROM findings f WHERE f.session_id = s.id)
         FROM sessions s ORDER BY cwd, id",
    )?;
    let mut rows = statement.query([])?;
    // Chats, records, summaries and findings, by folder.
    let mut found: BTreeMap<String, [i64; 4]> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let cwd: String = row.get(1)?;
        if !config.exclude.folder(Path::new(&cwd)) {
            continue;
        }
        plan.chats.push(row.get(0)?);
        let counts = found.entry(cwd).or_default();
        counts[0] += 1;
        counts[1] += row.get::<_, i64>(2)?;
        counts[2] += row.get::<_, i64>(3)?;
        counts[3] += row.get::<_, i64>(4)?;
    }
    for (folder, [chats, records, summaries, findings]) in found {
        let findings = match findings {
            0 => String::new(),
            found => format!(" {},", counted(found, "finding", "findings")),
        };
        plan.shown += &format!(
            "  {folder}: {}, {}, {},{findings} and whatever is said in them later\n",
            counted(chats, "chat", "chats"),
            counted(records, "record", "records"),
            counted(summaries, "summary", "summaries")
        );
    }
    if plan.chats.len() > 1 {
        plan.shown += &format!("  {} chats in all\n", plan.chats.len());
    }
    let earlier = conn
        .prepare("SELECT key FROM deleted WHERE kind = ?1")?
        .query_map([EXCLUDED], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    plan.entries = plan
        .chats
        .iter()
        .chain(&earlier)
        .map(|session| format!("{}:", chat_key(session)))
        .collect();
    let (files, problems) = chat_files(folders, &plan.entries);
    // What is left of chats already gone from the database is finished with them.
    if !(files.is_empty() && problems.is_empty()) {
        plan.chats.extend(earlier);
    }
    for (file, _, count) in files {
        plan.shown += &entries_in(&file, count);
    }
    plan.problems = problems;
    if plan.is_empty() {
        plan.shown = "No chat from an excluded folder is stored.\n".to_string();
    }
    plan.shown += "  Only chats that started in an excluded folder are chosen. For one that \
                   went into such a folder later, use `delete --chat`.\n";
    Ok(plan)
}

/// The projects `wanted` names: by key, else by folder, else by name.
fn named(conn: &Connection, wanted: &str) -> rusqlite::Result<Vec<i64>> {
    let ids = |sql: &str, one: &str, other: &str| -> rusqlite::Result<Vec<i64>> {
        conn.prepare(sql)?
            .query_map(params![one, other], |r| r.get(0))?
            .collect()
    };
    let path = Path::new(wanted);
    let sql = "SELECT id FROM projects WHERE key IN (?1, ?2) ORDER BY id";
    let mut found = ids(sql, wanted, &norm(path))?;
    if found.is_empty() && wanted.contains(['/', '\\']) {
        let typed: PathBuf = path
            .components()
            .filter(|part| *part != Component::CurDir)
            .collect();
        let real = fs::canonicalize(path).unwrap_or_else(|_| typed.clone());
        found = ids(
            "SELECT DISTINCT project_id FROM project_aliases
             WHERE kind = 'path' AND value IN (?1, ?2) ORDER BY project_id",
            &norm(&typed),
            &norm(&real),
        )?;
    }
    match found.is_empty() {
        true => projects_called(conn, wanted),
        false => Ok(found),
    }
}

/// A project's name, its key and every folder it is known by.
fn described(conn: &Connection, project: i64) -> rusqlite::Result<String> {
    let (name, key): (String, String) = conn.query_row(
        "SELECT name, key FROM projects WHERE id = ?1",
        [project],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut folders = conn
        .prepare(
            "SELECT value FROM project_aliases WHERE project_id = ?1 AND kind = 'path'
             UNION SELECT memory FROM sessions WHERE project_id = ?1 AND memory IS NOT NULL",
        )?
        .query_map([project], |r| Ok(norm(Path::new(&r.get::<_, String>(0)?))))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    folders.sort();
    folders.dedup();
    let mut text = format!("  project {name}\n    key: {key}\n");
    for folder in folders {
        text += &format!("    folder: {folder}\n");
    }
    Ok(text)
}

pub(super) fn by_project(store: &Store, name: &str) -> Result<Plan, Box<dyn Error>> {
    let conn = store.conn();
    let projects = named(conn, name)?;
    if projects.is_empty() {
        if is_deleted(conn, PROJECT, &hash(name))? {
            return Ok(Plan {
                shown: format!("The project {name} was already deleted.\n"),
                ..Plan::default()
            });
        }
        let unknown = search::unknown_project(store, name)?;
        return Err(unknown.unwrap_or_default().into());
    }
    if projects.len() > 1 {
        let mut all = format!("More than one project is called {name}:\n");
        for &project in &projects {
            all += &described(conn, project)?;
        }
        return Err(format!("{all}Give the key or a folder of the one to delete.").into());
    }
    let mut plan = Plan::default();
    let mut kept = String::new();
    for &project in &projects {
        let number = |sql: &str| conn.query_row(sql, [project], |r| r.get::<_, i64>(0));
        plan.shown += &described(conn, project)?;
        plan.shown += &format!(
            "    chats: {}, records: {}, summaries: {}, \
             imported items: {}, findings: {}\n",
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
            number("SELECT count(*) FROM findings WHERE project_id = ?1")?,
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
    plan.project = Some(name.to_string());
    Ok(plan)
}

fn shown(path: &Path) -> String {
    real_name(&path.to_string_lossy())
}

fn counted(number: i64, one: &str, many: &str) -> String {
    format!("{number} {}", if number == 1 { one } else { many })
}

/// The line that says which chat file will lose entries.
fn entries_in(file: &Path, count: usize) -> String {
    format!(
        "  {} in {}\n",
        counted(count as i64, "entry", "entries"),
        shown(file)
    )
}
