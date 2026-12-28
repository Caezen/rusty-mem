//! What each Claude Code hook does. The hook's JSON arrives on stdin.

use std::env;
use std::error::Error;
use std::ffi::OsStr;
use std::path::Path;

use serde_json::{Value, json};

use crate::capture::{baseline, capture_session};
use crate::config::{self, Config, NO_MODEL};
use crate::project::{identify, memory_dir};
use crate::store::{Store, find_session, project_id, project_ref};
use crate::{context, detach, notes, summary};

/// All four capture what is new.
const EVENTS: [&str; 4] = ["SessionStart", "Stop", "PreCompact", "SessionEnd"];

/// Handles one hook event, keeping data in `data_dir`, and returns what to print.
pub fn run(event: &str, input: &str, data_dir: &Path) -> Result<Option<String>, Box<dyn Error>> {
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
    let config = config::load_for(data_dir, Some(projects));
    let summaries = config.model() != NO_MODEL;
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
    // Started first, so that trouble in what follows does not hold up summaries.
    if summaries && summary::wanted(store.conn())? {
        summarise(projects)?;
    }
    let project = store.write(|tx| -> rusqlite::Result<i64> {
        match find_session(tx, session_id)? {
            Some(session) => tx.query_row(
                "SELECT project_id FROM sessions WHERE id = ?1",
                [session],
                |r| r.get(0),
            ),
            None => project_id(tx, &identify(transcript, cwd)),
        }
    })?;
    start_text(&mut store, &config, projects, project)
}

/// What `SessionStart` prints: the context for this project, if there is any.
fn start_text(
    store: &mut Store,
    config: &Config,
    projects: &Path,
    project: i64,
) -> Result<Option<String>, Box<dyn Error>> {
    let dir = memory_dir(projects, &project_ref(store.conn(), project)?);
    // Only this project's folder, to stay quick.
    if let Some(dir) = &dir {
        notes::refresh_folder(store, projects, config, dir)?;
    }
    let text = context::build(store, dir.as_deref(), project)?;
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
    detach::spawn(&env::current_exe()?, &args)
}
