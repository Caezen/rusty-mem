//! What each Claude Code hook does. The hook's JSON arrives on stdin.

use std::env;
use std::error::Error;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::capture::{baseline, capture_session};
use crate::config::{self, Config};
use crate::project::{ProjectRef, identify, is_own_folder, memory_dir, memory_path};
use crate::store::deleted::empty_log;
use crate::store::{Store, find_session, project_id, project_ref};
use crate::{backup, context, detach, file_history, log, notes, scrub, summary};

/// All four capture what is new.
const EVENTS: [&str; 4] = ["SessionStart", "Stop", "PreCompact", "SessionEnd"];

/// Handles one hook event, keeping data in `data_dir`, and returns what to print.
pub fn run(event: &str, input: &str, data_dir: &Path) -> Result<Option<String>, Box<dyn Error>> {
    // Waited for before a file is read: it captures nothing, and fails in silence.
    if event == "PreToolUse" {
        return Ok(file_history::run(input, data_dir));
    }
    if !EVENTS.contains(&event) {
        return Err(format!("unknown event {event:?}").into());
    }
    let input: Value = serde_json::from_str(input)?;
    let field = |name: &str| {
        input[name]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("input has no {name}"))
    };
    let session_id = field("session_id")?;
    let transcript = Path::new(field("transcript_path")?);
    let cwd = Path::new(field("cwd")?);
    // The baseline walks two folders up from the transcript, so a relative path is refused.
    if !transcript.is_absolute() || transcript.extension().is_none_or(|e| e != "jsonl") {
        return Err("transcript_path is not a transcript".into());
    }
    let Some(projects) = transcript.parent().and_then(Path::parent) else {
        return Err("transcript_path is not a transcript".into());
    };
    let mut store = Store::open(data_dir)?;
    baseline(&mut store, projects)?;
    capture_session(&mut store, session_id, transcript, cwd)?;
    if event == "Stop" {
        return Ok(None);
    }
    // What a delete could not finish; not waited for, so as not to hold up the chat.
    empty_log(store.conn(), Duration::ZERO, true)?;
    let config = config::load_for(data_dir, Some(projects));
    let summaries = summary::allowed(&mut store, data_dir, &config)?;
    if event != "SessionStart" {
        let queued = summaries
            && store.write(|tx| -> rusqlite::Result<bool> {
                let session = find_session(tx, session_id)?;
                if let Some(session) = session {
                    summary::queue(tx, session)?;
                }
                Ok(session.is_some())
            })?;
        if queued {
            summarise(projects)?;
        }
        return Ok(None);
    }
    let due = summaries && summary::wanted(store.conn(), projects)?;
    let text = start_context(&mut store, &config, projects, (session_id, transcript, cwd));
    // Started last, so that it does not make this hook wait for the database, and whatever
    // became of the context.
    if due && let Err(e) = summarise(projects) {
        let problem = format!("SessionStart: the summariser was not started: {e}");
        log::write(data_dir, &scrub::scrub(&problem));
    }
    backup::start_if_due(data_dir, &config);
    text
}

/// What `SessionStart` prints: the context for the chat's project, if there is any.
fn start_context(
    store: &mut Store,
    config: &Config,
    projects: &Path,
    (session_id, transcript, cwd): (&str, &Path, &Path),
) -> Result<Option<String>, Box<dyn Error>> {
    let (project, chat) = store.write(|tx| -> rusqlite::Result<(i64, ProjectRef)> {
        let (project, memory): (i64, Option<String>) = match find_session(tx, session_id)? {
            Some(session) => tx.query_row(
                "SELECT project_id, memory FROM sessions WHERE id = ?1",
                [session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?,
            None => (project_id(tx, &identify(transcript, cwd))?, None),
        };
        let mut chat = project_ref(tx, project)?;
        chat.key =
            memory.unwrap_or_else(|| memory_path(transcript, cwd).to_string_lossy().into_owned());
        Ok((project, chat))
    })?;
    let dir = memory_dir(projects, &chat);
    // Only this project's folder, to stay quick.
    if let Some(dir) = &dir {
        // A folder of the chat's own holds this project's notes, whatever its path.
        let own = is_own_folder(dir, &chat.key).then_some(project);
        notes::refresh_folder(store, config, dir, own)?;
    }
    let text = context::build(store, dir.as_deref(), project, &chat, projects)?;
    Ok((!text.is_empty()).then(|| {
        json!({"hookSpecificOutput":
            {"hookEventName": "SessionStart", "additionalContext": text}})
        .to_string()
    }))
}

/// Starts a summariser of its own, which outlives this hook and the chat.
fn summarise(projects: &Path) -> std::io::Result<()> {
    let args = [
        OsStr::new("summarise"),
        OsStr::new("--projects"),
        projects.as_os_str(),
    ];
    // Tests name another program; a released one does not read the variable.
    let other = cfg!(debug_assertions)
        .then(|| env::var_os("RUSTY_MEM_TEST_SUMMARISER"))
        .flatten();
    let program = match other {
        Some(program) => PathBuf::from(program),
        None => env::current_exe()?,
    };
    detach::spawn(&program, &args)
}
