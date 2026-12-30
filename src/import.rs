//! Copies claude-mem's history into the database, to be searched. claude-mem's database is
//! only read.

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Row, Transaction};

use crate::scrub::scrub;
use crate::store::deleted::{CHAT, IMPORT, fnv, import_key, is_deleted};
use crate::store::{Store, projects_called};
use crate::{config, index};

mod words;
use words::{Words, words};

/// How many rows one transaction stores, so that hooks are not kept waiting.
const BATCH: usize = 500;
/// How often progress is printed.
const PROGRESS: usize = 5000;

/// The `origin` of what is imported from claude-mem.
const ORIGIN: &str = "claude-mem";

/// What is taken from one of claude-mem's tables.
struct Table {
    name: &'static str,
    /// What its items are called in the database, and in the report.
    source: &'static str,
    label: &'static str,
    /// Without these the table cannot be read.
    required: &'static [&'static str],
    /// Text columns, any of which an older or newer layout may lack.
    fields: &'static [&'static str],
}

const OBSERVATIONS: Table = Table {
    name: "observations",
    source: "observation",
    label: "observations",
    required: &["id", "project", "type", "created_at"],
    fields: &[
        "type",
        "title",
        "subtitle",
        "narrative",
        "facts",
        "concepts",
        "files_read",
        "files_modified",
        "text",
    ],
};

const SUMMARIES: Table = Table {
    name: "session_summaries",
    source: "summary",
    label: "session summaries",
    required: &["id", "project", "request", "created_at"],
    fields: &[
        "request",
        "investigated",
        "learned",
        "completed",
        "next_steps",
        "notes",
    ],
};

const PROMPTS: Table = Table {
    name: "user_prompts",
    source: "prompt",
    label: "prompts",
    required: &["id", "content_session_id", "prompt_text", "created_at"],
    fields: &["prompt_text"],
};

/// Prompts have their project in the chat's row.
const SESSIONS: (&str, &[&str]) = ("sdk_sessions", &["content_session_id", "project"]);

/// A row of claude-mem's.
struct Old {
    at: String,
    project: String,
    /// What tells it apart from every other row, on whichever PC it is read.
    key: String,
    /// Claude Code's ID of the chat it came from, where claude-mem says.
    chat: String,
    fields: Vec<String>,
}

/// An item to store.
struct Item {
    key: String,
    chat: String,
    project: String,
    words: Words,
    at: String,
}

#[derive(Default)]
struct Tally {
    read: usize,
    imported: usize,
    there: usize,
    skipped: usize,
    deleted: usize,
}

/// Imports `file` into the database in `data_dir`, printing progress and a report.
pub fn claude_mem(file: &Path, data_dir: &Path) -> Result<(), Box<dyn Error>> {
    let wrong = |why: String| format!("{}: {why}", file.display());
    if !file.is_file() {
        return Err(wrong("there is no such file".to_string()).into());
    }
    let config = config::load(data_dir);
    if config.exclude.unknown {
        return Err(format!(
            "Nothing was imported: what config.json excludes is not known. {}",
            config.problems.join("; ")
        )
        .into());
    }
    // Read-only, and never `immutable`: claude-mem may be writing to it.
    let source = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.busy_timeout(std::time::Duration::from_secs(5))?;
    let unread = |e: rusqlite::Error| wrong(format!("not a claude-mem database: {e}"));
    // One read transaction, so that everything is read as it was at one moment.
    source.execute_batch("BEGIN").map_err(unread)?;
    let tables = [OBSERVATIONS, SUMMARIES, PROMPTS];
    let mut columns = Vec::new();
    for table in &tables {
        columns.push(check(&source, table.name, table.required).map_err(wrong)?);
    }
    let chats = check(&source, SESSIONS.0, SESSIONS.1).map_err(wrong)?;
    // What the chats table calls the ID that observations and summaries hold.
    let link = ["memory_session_id", "sdk_session_id"]
        .into_iter()
        .find(|name| chats.contains(*name));
    let mut store = Store::open(data_dir)?;
    let mut projects = HashMap::new();
    let mut tallies = Vec::new();
    let mut read = 0;
    for (table, columns) in tables.iter().zip(&columns) {
        let mut tally = Tally::default();
        let mut statement = source.prepare(&select(table, columns, link))?;
        let mut rows = statement.query([])?;
        let mut batch = Vec::new();
        loop {
            let row = rows.next()?;
            if let Some(row) = row {
                batch.push(old(row, table)?);
                tally.read += 1;
                read += 1;
                if read % PROGRESS == 0 {
                    println!("Read {read}...");
                }
            }
            let last = row.is_none();
            if batch.len() == BATCH || last && !batch.is_empty() {
                save(&mut store, table, &batch, &mut projects, &mut tally)?;
                batch.clear();
            }
            if last {
                break;
            }
        }
        tallies.push((table.label, tally));
    }
    for (label, tally) in tallies {
        println!(
            "{label}: {} read, {} imported, {} already there, {} skipped",
            tally.read, tally.imported, tally.there, tally.skipped
        );
        if tally.deleted > 0 {
            println!("    {} deleted earlier and left out", tally.deleted);
        }
    }
    let deleted_chats: bool = store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM deleted WHERE kind = ?1)",
        [CHAT],
        |r| r.get(0),
    )?;
    if link.is_none() && deleted_chats {
        println!(
            "In this database the observations and session summaries of a deleted chat \
             cannot be told from others, so any it has were imported."
        );
    }
    println!("Nothing in claude-mem was changed.");
    Ok(())
}

/// The columns of a table, or why it cannot be read.
fn check(source: &Connection, table: &str, required: &[&str]) -> Result<HashSet<String>, String> {
    let read = || -> rusqlite::Result<HashSet<String>> {
        source
            .prepare("SELECT name FROM pragma_table_info(?1)")?
            .query_map([table], |r| r.get(0))?
            .collect()
    };
    let columns = read().map_err(|e| format!("not a claude-mem database: {e}"))?;
    let refused = "so this is not a claude-mem database that can be read";
    if columns.is_empty() {
        return Err(format!("there is no table {table}, {refused}"));
    }
    match required.iter().find(|name| !columns.contains(**name)) {
        Some(name) => Err(format!("there is no column {table}.{name}, {refused}")),
        None => Ok(columns),
    }
}

/// `id, created_at, project, session, ID where it was made, chat` and the table's text
/// fields.
fn select(table: &Table, columns: &HashSet<String>, link: Option<&str>) -> String {
    let column = |name: &str| match columns.contains(name) {
        true => format!("t.{name}"),
        false => "NULL".to_string(),
    };
    let (project, session) = if table.name == PROMPTS.name {
        let project = "(SELECT s.project FROM sdk_sessions s
             WHERE s.content_session_id = t.content_session_id LIMIT 1)";
        (project.to_string(), "t.content_session_id".to_string())
    } else {
        let project = format!(
            "coalesce(nullif({}, ''), t.project)",
            column("merged_into_project")
        );
        // An older layout had another name for it.
        let session = format!(
            "coalesce({}, {})",
            column("memory_session_id"),
            column("sdk_session_id")
        );
        (project, session)
    };
    let fields: Vec<String> = table.fields.iter().map(|name| column(name)).collect();
    let chat = match link {
        _ if table.name == PROMPTS.name => session.clone(),
        Some(link) => format!(
            "(SELECT s.content_session_id FROM sdk_sessions s WHERE s.{link} = {session} LIMIT 1)"
        ),
        None => "NULL".to_string(),
    };
    format!(
        "SELECT t.id, t.created_at, {project}, {session}, {}, {chat}, {} FROM {} t ORDER BY t.id",
        column("origin_local_id"),
        fields.join(", "),
        table.name
    )
}

/// The text of a column; empty if it holds none.
fn text(row: &Row, column: usize) -> rusqlite::Result<String> {
    Ok(match row.get_ref(column)? {
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        ValueRef::Integer(number) => number.to_string(),
        _ => String::new(),
    })
}

/// A row's key: a hash of its table, its ID on the PC that made it and when it was made.
/// claude-mem's sync gives a copy of a row that ID as `origin_local_id` and keeps the time,
/// so a copy and its original have one key, as do two copies of a database, whatever is
/// later added to or pruned from either.
///
/// The chat is part of a prompt's key. It is left out for the rest, since claude-mem can give
/// a chat a new ID and move those rows to it, unless a row has no time to go by.
fn old(row: &Row, table: &Table) -> rusqlite::Result<Old> {
    let at = text(row, 1)?;
    let made = text(row, 4)?;
    let id = if made.is_empty() { text(row, 0)? } else { made };
    let named = if table.name == PROMPTS.name || at.is_empty() {
        text(row, 3)?
    } else {
        String::new()
    };
    let identity = format!("{}\0{id}\0{at}\0{named}", table.name);
    Ok(Old {
        project: text(row, 2)?,
        key: format!("{:016x}", fnv(identity.as_bytes())),
        chat: text(row, 5)?,
        fields: (6..6 + table.fields.len())
            .map(|column| text(row, column))
            .collect::<rusqlite::Result<_>>()?,
        at,
    })
}

/// Stores one batch in one transaction.
fn save(
    store: &mut Store,
    table: &Table,
    batch: &[Old],
    projects: &mut HashMap<String, i64>,
    tally: &mut Tally,
) -> rusqlite::Result<()> {
    let mut items = Vec::new();
    for old in batch {
        // Looked for before the work of scrubbing.
        if has(store.conn(), table.source, &old.key)? {
            tally.there += 1;
            continue;
        }
        if was_deleted(store.conn(), table.source, &old.key, &old.chat)? {
            tally.deleted += 1;
            continue;
        }
        let Some(words) = words(&old.fields) else {
            tally.skipped += 1;
            continue;
        };
        items.push(Item {
            key: old.key.clone(),
            chat: old.chat.clone(),
            project: project_name(&old.project),
            words,
            at: old.at.clone(),
        });
    }
    let (added, found) = store.write(|tx| -> rusqlite::Result<(usize, HashMap<String, i64>)> {
        let mut found = projects.clone();
        let mut added = 0;
        for item in &items {
            added += usize::from(insert(tx, table.source, item, &mut found)?);
        }
        Ok((added, found))
    })?;
    *projects = found;
    tally.imported += added;
    tally.there += items.len() - added;
    Ok(())
}

fn has(conn: &Connection, source: &str, key: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM imports
             WHERE origin = ?1 AND source = ?2 AND source_id = ?3)",
    )?
    .query_row((ORIGIN, source, key), |r| r.get(0))
}

/// Whether the item, or the chat it came from, has been deleted.
fn was_deleted(conn: &Connection, source: &str, key: &str, chat: &str) -> rusqlite::Result<bool> {
    Ok(
        is_deleted(conn, IMPORT, &import_key(ORIGIN, source, key))?
            || is_deleted(conn, CHAT, chat)?,
    )
}

/// Stores and indexes an item; false if it was there already, or has been deleted.
fn insert(
    tx: &Transaction,
    source: &str,
    item: &Item,
    projects: &mut HashMap<String, i64>,
) -> rusqlite::Result<bool> {
    // Two rows of one batch may be the same one.
    if has(tx, source, &item.key)? || was_deleted(tx, source, &item.key, &item.chat)? {
        return Ok(false);
    }
    let project = match projects.get(&item.project.to_lowercase()) {
        Some(id) => *id,
        None => {
            let id = project(tx, &item.project)?;
            projects.insert(item.project.to_lowercase(), id);
            id
        }
    };
    let words = &item.words;
    tx.prepare_cached(
        "INSERT INTO imports(origin, source, source_id, project_id, kind, title, body,
             meaning, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute((
        ORIGIN,
        source,
        &item.key,
        project,
        &words.kind,
        &words.title,
        &words.body,
        &words.meaning,
        &item.at,
    ))?;
    let id = tx.last_insert_rowid();
    index::add(
        tx,
        "import",
        id,
        project,
        None,
        &words.kind,
        &item.at,
        &words.title,
        &words.body,
        Some(words.meaning.as_deref().unwrap_or(&words.body)),
    )?;
    Ok(true)
}

/// The one project with this name or folder, else one of that name kept for what is
/// imported.
fn project(tx: &Transaction, name: &str) -> rusqlite::Result<i64> {
    if let [only] = projects_called(tx, name)?[..] {
        return Ok(only);
    }
    let key = format!("import:{}", name.to_lowercase());
    tx.execute(
        "INSERT OR IGNORE INTO projects(key, name) VALUES (?1, ?2)",
        (&key, name),
    )?;
    tx.query_row("SELECT id FROM projects WHERE key = ?1", [&key], |r| {
        r.get(0)
    })
}

fn project_name(written: &str) -> String {
    match scrub(written.trim()) {
        name if name.is_empty() => "claude-mem".to_string(),
        name => name,
    }
}
