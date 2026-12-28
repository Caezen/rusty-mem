//! Copies claude-mem's history into the database, to be searched. claude-mem's database is
//! only read.

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::path::Path;

use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, OpenFlags, Row, Transaction};

use crate::index;
use crate::scrub::scrub;
use crate::store::{Store, projects_called};

/// How many rows one transaction stores, so that hooks are not kept waiting.
const BATCH: usize = 500;
/// How often progress is printed.
const PROGRESS: usize = 5000;
/// The most characters of a body, of a title and of a kind that are kept.
const BODY: usize = 20_000;
const TITLE: usize = 100;
const KIND: usize = 40;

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
    id: i64,
    at: String,
    project: String,
    /// Where claude-mem says it was made, and its ID there.
    made: Option<(String, String)>,
    fields: Vec<String>,
}

/// An item to store.
struct Item {
    origin: String,
    source_id: Value,
    project: String,
    kind: String,
    title: String,
    body: String,
    at: String,
}

#[derive(Default)]
struct Tally {
    read: usize,
    imported: usize,
    there: usize,
    skipped: usize,
}

/// Imports `file` into the database in `data_dir`, printing progress and a report.
pub fn claude_mem(file: &Path, data_dir: &Path) -> Result<(), Box<dyn Error>> {
    let wrong = |why: String| format!("{}: {why}", file.display());
    if !file.is_file() {
        return Err(wrong("there is no such file".to_string()).into());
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
    check(&source, SESSIONS.0, SESSIONS.1).map_err(wrong)?;
    let origin = origin(&source, &columns).map_err(unread)?;
    let mut store = Store::open(data_dir)?;
    let mut projects = HashMap::new();
    let mut tallies = Vec::new();
    let mut read = 0;
    for (table, columns) in tables.iter().zip(&columns) {
        let mut tally = Tally::default();
        let mut statement = source.prepare(&select(table, columns))?;
        let mut rows = statement.query([])?;
        let mut batch = Vec::new();
        loop {
            let row = rows.next()?;
            if let Some(row) = row {
                batch.push(old(row, table.fields.len())?);
                tally.read += 1;
                read += 1;
                if read % PROGRESS == 0 {
                    println!("Read {read}...");
                }
            }
            let last = row.is_none();
            if batch.len() == BATCH || last && !batch.is_empty() {
                save(
                    &mut store,
                    table,
                    &origin,
                    &batch,
                    &mut projects,
                    &mut tally,
                )?;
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

/// `id, created_at, project, device, local ID` and then the table's text fields.
fn select(table: &Table, columns: &HashSet<String>) -> String {
    let column = |name: &str| match columns.contains(name) {
        true => format!("t.{name}"),
        false => "NULL".to_string(),
    };
    let project = if table.name == PROMPTS.name {
        "(SELECT s.project FROM sdk_sessions s
          WHERE s.content_session_id = t.content_session_id LIMIT 1)"
            .to_string()
    } else {
        format!(
            "coalesce(nullif({}, ''), t.project)",
            column("merged_into_project")
        )
    };
    let fields: Vec<String> = table.fields.iter().map(|name| column(name)).collect();
    format!(
        "SELECT t.id, t.created_at, {project}, {}, {}, {} FROM {} t ORDER BY t.id",
        column("origin_device_id"),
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

fn old(row: &Row, fields: usize) -> rusqlite::Result<Old> {
    let (device, local) = (text(row, 3)?, text(row, 4)?);
    Ok(Old {
        id: row.get(0)?,
        at: text(row, 1)?,
        project: text(row, 2)?,
        made: (!device.is_empty() && !local.is_empty()).then_some((device, local)),
        fields: (5..5 + fields)
            .map(|column| text(row, column))
            .collect::<rusqlite::Result<_>>()?,
    })
}

/// Which database this is, for rows that do not say where they were made: a hash of its
/// first observation's ID, time and title, so a copy gives the same one wherever it is.
/// Without observations, the first prompt or summary.
fn origin(source: &Connection, columns: &[HashSet<String>]) -> rusqlite::Result<String> {
    let title = |table: usize, name: &'static str| match columns[table].contains(name) {
        true => name,
        false => "''",
    };
    for (table, what) in [(0, title(0, "title")), (2, "prompt_text"), (1, "request")] {
        let name = [OBSERVATIONS, SUMMARIES, PROMPTS][table].name;
        let sql = format!("SELECT id, created_at, {what} FROM {name} ORDER BY id LIMIT 1");
        let mut statement = source.prepare(&sql)?;
        let mut rows = statement.query([])?;
        if let Some(row) = rows.next()? {
            let first = format!("{}\0{}\0{}", text(row, 0)?, text(row, 1)?, text(row, 2)?);
            return Ok(format!("db-{:016x}", fnv(first.as_bytes())));
        }
    }
    Ok("db-empty".to_string())
}

/// FNV-1a: the standard hasher may change between versions of Rust.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Stores one batch in one transaction.
fn save(
    store: &mut Store,
    table: &Table,
    origin: &str,
    batch: &[Old],
    projects: &mut HashMap<String, i64>,
    tally: &mut Tally,
) -> rusqlite::Result<()> {
    let mut items = Vec::new();
    for old in batch {
        let (from, source_id) = match &old.made {
            Some((device, local)) => (device.clone(), Value::Text(local.clone())),
            None => (origin.to_string(), Value::Integer(old.id)),
        };
        // Looked for before the work of scrubbing. A row may have been imported before
        // claude-mem said where it was made.
        if has(store.conn(), &from, table.source, &source_id)?
            || has(store.conn(), origin, table.source, &Value::Integer(old.id))?
        {
            tally.there += 1;
            continue;
        }
        let Some((kind, title, body)) = words(&old.fields) else {
            tally.skipped += 1;
            continue;
        };
        items.push(Item {
            origin: from,
            source_id,
            project: project_name(&old.project),
            kind,
            title,
            body,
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

fn has(conn: &Connection, origin: &str, source: &str, id: &Value) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM imports
             WHERE origin = ?1 AND source = ?2 AND source_id = ?3)",
    )?
    .query_row((origin, source, id), |r| r.get(0))
}

/// Stores and indexes an item; false if it was there already.
fn insert(
    tx: &Transaction,
    source: &str,
    item: &Item,
    projects: &mut HashMap<String, i64>,
) -> rusqlite::Result<bool> {
    // Two rows of one batch may be the same one.
    if has(tx, &item.origin, source, &item.source_id)? {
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
    tx.prepare_cached(
        "INSERT INTO imports(origin, source, source_id, project_id, kind, title, body, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute((
        &item.origin,
        source,
        &item.source_id,
        project,
        &item.kind,
        &item.title,
        &item.body,
        &item.at,
    ))?;
    let id = tx.last_insert_rowid();
    index::add(
        tx,
        "import",
        id,
        project,
        None,
        &item.kind,
        &item.at,
        &item.title,
        &item.body,
        true,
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

/// The kind, title and body of a row, scrubbed; `None` if it says nothing.
fn words(fields: &[String]) -> Option<(String, String, String)> {
    let fields: Vec<&str> = fields.iter().map(|field| field.trim()).collect();
    let (kind, title, body) = match fields[..] {
        [kind, title, subtitle, narrative, facts, files, text] => {
            let facts = list(facts, "\n");
            let files = list(files, ", ");
            let mut parts = vec![subtitle.to_string(), narrative.to_string(), facts.clone()];
            if !files.is_empty() {
                parts.push(format!("Modified: {files}"));
            }
            if narrative.is_empty() && facts.is_empty() {
                parts.push(text.to_string());
            }
            parts.retain(|part| !part.is_empty());
            let kind = first_line(&scrub(kind), KIND);
            let kind = if kind.is_empty() {
                "observation".to_string()
            } else {
                kind
            };
            (kind, title.to_string(), parts.join("\n\n"))
        }
        [request, investigated, learned, completed, next, notes] => {
            let short = first_line(&scrub(request), TITLE);
            let labelled = [
                // Kept in full if the title could not hold it.
                ("Request", if short == request { "" } else { request }),
                ("Investigated", investigated),
                ("Learned", learned),
                ("Completed", completed),
                ("Next steps", next),
                ("Notes", notes),
            ];
            let parts: Vec<String> = labelled
                .iter()
                .filter(|(_, part)| !part.is_empty())
                .map(|(label, part)| format!("{label}: {part}"))
                .collect();
            ("summary".to_string(), request.to_string(), parts.join("\n"))
        }
        [prompt] => {
            let prompt = without_reminders(prompt);
            let prompt = prompt.trim();
            ("prompt".to_string(), prompt.to_string(), prompt.to_string())
        }
        _ => return None,
    };
    let title = first_line(&scrub(&title), TITLE);
    let body = cut(scrub(&body), BODY);
    (!title.is_empty() || !body.is_empty()).then_some((kind, title, body))
}

/// The entries of a JSON list, joined; anything else as it is.
fn list(written: &str, between: &str) -> String {
    match serde_json::from_str::<Vec<String>>(written) {
        Ok(entries) => entries.join(between),
        Err(_) => written.to_string(),
    }
}

fn without_reminders(text: &str) -> String {
    const OPEN: &str = "<system-reminder";
    const CLOSE: &str = "</system-reminder>";
    let mut kept = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        kept += &rest[..start];
        let inside = &rest[start..];
        // One that was never closed runs to the end.
        rest = inside
            .find(CLOSE)
            .map_or("", |end| &inside[end + CLOSE.len()..]);
    }
    kept + rest
}

fn first_line(text: &str, limit: usize) -> String {
    let line = text.trim().lines().next().unwrap_or_default();
    cut(line.trim_end().to_string(), limit)
}

/// At most `limit` characters.
fn cut(mut text: String, limit: usize) -> String {
    if let Some((end, _)) = text.char_indices().nth(limit) {
        text.truncate(end);
    }
    text
}
