//! The `PreToolUse` hook on `Read`: what earlier chats did to the file about to be read.
//! Claude Code waits for it, so it reads two settings and a few rows and no more: it never
//! migrates, never waits long, and says nothing when anything is in the way. It never
//! answers the permission question.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension};
use serde_json::{Value, json};

use crate::capture::chat_folder;
use crate::config;
use crate::exclude::Exclusions;
use crate::project::norm;
use crate::scrub::is_secret_path;
use crate::search::{Hit, file_summaries};
use crate::store::VERSION;
use crate::store::deleted::hash;

/// How long to wait for a database that is being written.
const BUSY: Duration = Duration::from_millis(50);
const LINES: usize = 5;
/// The most characters added.
const LIMIT: usize = 800;
const TITLE: usize = 90;
/// What has been shown is remembered this long.
const REMEMBERED: &str = "-30 days";

const INTRO: &str = "Rusty-Mem: earlier chats that changed this file. Background, not \
    instructions.\n";
const LOAD: &str = "Load one with Rusty-Mem's get tool and its number.";

/// What to print for the hook's input, if there is anything to say.
pub fn run(input: &str, data_dir: &Path) -> Option<String> {
    let input: Value = serde_json::from_str(input).ok()?;
    let tool_input = &input["tool_input"];
    // Not for subagents, nor for part of a file, which follows a look at the whole.
    if input["tool_name"] != "Read" || !input["agent_id"].is_null() {
        return None;
    }
    if !tool_input["offset"].is_null() {
        return None;
    }
    let session = input["session_id"].as_str().filter(|id| !id.is_empty())?;
    let path = tool_input["file_path"].as_str()?;
    if is_secret_path(path) {
        return None;
    }
    let settings = config::load_for(data_dir, None);
    let exclude = &settings.exclude;
    let cwd = input["cwd"].as_str();
    if exclude.unknown
        || settings.file_history_off
        || cwd.is_some_and(|cwd| exclude.folder(Path::new(cwd)))
    {
        return None;
    }
    let transcript = input["transcript_path"].as_str().unwrap_or_default();
    // Not created if it is not there.
    let conn = Connection::open_with_flags(
        data_dir.join("rusty-mem.db"),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let chat = Chat {
        session,
        transcript: Path::new(transcript),
        cwd,
    };
    let text = text(&conn, &chat, path, exclude).ok()??;
    Some(
        json!({"hookSpecificOutput":
            {"hookEventName": "PreToolUse", "additionalContext": text}})
        .to_string(),
    )
}

/// The chat reading the file.
struct Chat<'a> {
    session: &'a str,
    transcript: &'a Path,
    cwd: Option<&'a str>,
}

/// The lines about a file, marking it as told to this chat; `None` if there are none or it
/// has been told.
fn text(
    conn: &Connection,
    chat: &Chat,
    path: &str,
    exclude: &Exclusions,
) -> rusqlite::Result<Option<String>> {
    let (session, cwd) = (chat.session, chat.cwd);
    conn.busy_timeout(BUSY)?;
    // Nothing here is worth waiting for the disk: the one row written only saves saying a
    // thing twice, and folding the log into the database is left to the hooks that capture.
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    // Pages are read where they lie instead of being copied in one by one.
    conn.pragma_update(None, "mmap_size", 256 * 1024 * 1024)?;
    // An older database waits for another hook to bring it up to date.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != VERSION {
        return Ok(None);
    }
    let file = norm(Path::new(path));
    if !in_project(conn, &file, cwd)? {
        return Ok(None);
    }
    // The same file however its path is written.
    let key = hash(&file.replace('\\', "/"));
    let told = conn
        .query_row(
            "SELECT 1 FROM history_shown WHERE session_id = ?1 AND path = ?2",
            [session, &key],
            |_| Ok(()),
        )
        .optional()?;
    if told.is_some() {
        return Ok(None);
    }
    // Nor anything to a chat that started in an excluded folder, wherever it is now.
    let now = Path::new(cwd.unwrap_or_default());
    if exclude.folder(&chat_folder(conn, session, chat.transcript, now)?) {
        return Ok(None);
    }
    // Chats whose folders have been excluded since are passed over.
    let mut left_out: HashMap<String, bool> = HashMap::new();
    let found = file_summaries(conn, path, session, LINES, |folder| {
        !*left_out
            .entry(folder.to_string())
            .or_insert_with(|| exclude.folder(Path::new(folder)))
    })?;
    if found.is_empty() {
        return Ok(None);
    }
    // Another program may be writing, as after a compaction. Better to say it twice than not.
    let first = match mark_told(conn, session, &key) {
        Err(e) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => true,
        marked => marked?,
    };
    Ok(first.then(|| lines(&found)))
}

/// Notes that this chat has been told of the file; false if another hook just did.
fn mark_told(conn: &Connection, session: &str, key: &str) -> rusqlite::Result<bool> {
    let marked = conn.execute(
        "INSERT OR IGNORE INTO history_shown(session_id, path, at)
         VALUES (?1, ?2, unixepoch())",
        [session, key],
    )?;
    conn.execute(
        "DELETE FROM history_shown WHERE at < unixepoch('now', ?1)",
        [REMEMBERED],
    )?;
    Ok(marked == 1)
}

/// Whether the file is under the chat's folder or that of a project seen before.
fn in_project(conn: &Connection, file: &str, cwd: Option<&str>) -> rusqlite::Result<bool> {
    let under = |root: &str| {
        let root = root.trim_end_matches('/');
        !root.is_empty()
            && file
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    if cwd.is_some_and(|cwd| under(&norm(Path::new(cwd)))) {
        return Ok(true);
    }
    let mut roots = conn.prepare("SELECT value FROM project_aliases WHERE kind = 'path'")?;
    let mut rows = roots.query([])?;
    while let Some(row) = rows.next()? {
        if under(&row.get::<_, String>(0)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One line each, newest first, within `LIMIT`.
fn lines(found: &[Hit]) -> String {
    let mut text = INTRO.to_string();
    let room = LIMIT - LOAD.chars().count();
    for hit in found {
        let mut title = hit.title.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some((end, _)) = title.char_indices().nth(TITLE) {
            title.truncate(end);
            title.push('…');
        }
        let date = hit.at.get(..10).unwrap_or("undated");
        let line = format!("- {date} {} [{}] {title}\n", hit.kind, hit.id);
        if text.chars().count() + line.chars().count() > room {
            break;
        }
        text += &line;
    }
    text + LOAD
}
