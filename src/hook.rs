//! What each Claude Code hook does. The hook's JSON arrives on stdin.

use std::error::Error;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::capture::{baseline, capture_session, chat_folder};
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
    // A chat still open may run the hooks it started with.
    if summary::uninstalled(store.conn(), projects)? {
        return Ok(None);
    }
    if event == "PreCompact" {
        // Claude will no longer have what it was told as it read files.
        store.write(|tx| {
            tx.execute(
                "DELETE FROM history_shown WHERE session_id = ?1",
                [session_id],
            )
        })?;
    }
    baseline(&mut store, projects)?;
    let config = config::load_for(data_dir, Some(projects));
    capture_session(&mut store, session_id, transcript, cwd, &config.exclude)?;
    if event == "Stop" {
        // Part of a long chat is summarised now, in case it never gets to end.
        if summary::allowed(&mut store, data_dir, &config)?
            && summary::checkpoint(&mut store, &config, projects, session_id)?
        {
            detach::summariser(projects)?;
        }
        return Ok(None);
    }
    // What a delete could not finish; not waited for, so as not to hold up the chat.
    empty_log(store.conn(), Duration::ZERO, true)?;
    let summaries = summary::allowed(&mut store, data_dir, &config)?;
    if event != "SessionStart" {
        let queued = summaries
            && store.write(|tx| -> rusqlite::Result<bool> {
                let session = find_session(tx, session_id)?;
                match session {
                    Some(session) if !summary::excluded(tx, session, &config.exclude)? => {
                        summary::queue(tx, session)?;
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            })?;
        if queued {
            detach::summariser(projects)?;
        }
        return Ok(None);
    }
    // With summaries off, the run only captures what no hook did.
    let due = match summaries {
        true => summary::wanted(store.conn(), projects)?,
        false => !config.exclude.unknown && summary::unswept(store.conn(), projects)?,
    };
    // An excluded chat is told nothing, wherever it has got to since it started.
    let start = chat_folder(store.conn(), session_id, transcript, cwd)?;
    let exclude = &config.exclude;
    let text = if exclude.unknown || exclude.folder(cwd) || exclude.folder(&start) {
        Ok(None)
    } else {
        start_context(&mut store, &config, projects, (session_id, transcript, cwd))
    };
    // Started last, so that it does not make this hook wait for the database, and whatever
    // became of the context.
    if due && let Err(e) = detach::summariser(projects) {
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
    let text = context::build(
        store,
        dir.as_deref(),
        project,
        &chat,
        projects,
        &config.exclude,
    )?;
    Ok((!text.is_empty()).then(|| {
        json!({"hookSpecificOutput":
            {"hookEventName": "SessionStart", "additionalContext": text}})
        .to_string()
    }))
}
