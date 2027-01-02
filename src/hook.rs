//! What each Claude Code hook does. The hook's JSON arrives on stdin.

use std::error::Error;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{ErrorCode, OptionalExtension};
use serde_json::{Value, json};

use crate::capture::{baseline, capture_session_until, chat_folder};
use crate::config::{self, Config};
use crate::project::{identify, is_own_folder, memory_dir, memory_path};
use crate::store::deleted::empty_log;
use crate::store::{Store, find_project, find_session, project_id, project_ref};
use crate::{backup, context, detach, file_history, log, notes, scrub, summary};

/// All four capture what is new.
const EVENTS: [&str; 4] = ["SessionStart", "Stop", "PreCompact", "SessionEnd"];

/// A chat's start has 10 seconds in all. These are how long it waits, over all its writes, for
/// other processes, and how long it goes on capturing before a later hook is left the rest.
const START_WAIT: Duration = Duration::from_secs(2);
const START_CAPTURE: Duration = Duration::from_secs(3);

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
    if event == "SessionStart" {
        store.limit_writes(START_WAIT)?;
    }
    let config = config::load_for(data_dir, Some(projects));
    let captured = baseline(&mut store, projects)
        .map_err(Box::<dyn Error>::from)
        .and_then(|()| {
            let until = (event == "SessionStart").then(|| Instant::now() + START_CAPTURE);
            let exclude = &config.exclude;
            capture_session_until(&mut store, session_id, transcript, cwd, exclude, until)
        });
    if event == "SessionStart" {
        let chat = (session_id, transcript, cwd);
        return session_start(&mut store, data_dir, &config, projects, chat, captured);
    }
    captured?;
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
    Ok(None)
}

/// The rest of `SessionStart`, after the capture. What a chat is told is only read, so
/// another process writing must not take it away: from the first write that cannot be had,
/// no more is written or waited for, and a later hook does what is left.
fn session_start(
    store: &mut Store,
    data_dir: &Path,
    config: &Config,
    projects: &Path,
    chat: (&str, &Path, &Path),
    captured: Result<usize, Box<dyn Error>>,
) -> Result<Option<String>, Box<dyn Error>> {
    let (session_id, transcript, cwd) = chat;
    let mut locked = false;
    unless_locked(&mut locked, captured)?;
    if !locked {
        // What a delete could not finish; not waited for, so as not to hold up the chat.
        let emptied = empty_log(store.conn(), Duration::ZERO, true);
        unless_locked(&mut locked, emptied)?;
        // It puts back the usual wait.
        store.conn().busy_timeout(START_WAIT)?;
    }
    let mut summaries = false;
    if !locked {
        let allowed = summary::allowed(store, data_dir, config);
        summaries = unless_locked(&mut locked, allowed)? == Some(true);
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
        start_context(store, config, projects, chat, &mut locked)
    };
    if locked {
        let problem = "SessionStart: database is locked; what was not written is left for later";
        log::write(data_dir, problem);
    }
    // Started last, so that it does not make this hook wait for the database, and whatever
    // became of the context.
    if due && let Err(e) = detach::summariser(projects) {
        let problem = format!("SessionStart: the summariser was not started: {e}");
        log::write(data_dir, &scrub::scrub(&problem));
    }
    backup::start_if_due(data_dir, config);
    text
}

/// What `SessionStart` prints: the context for the chat's project, if there is any.
fn start_context(
    store: &mut Store,
    config: &Config,
    projects: &Path,
    (session_id, transcript, cwd): (&str, &Path, &Path),
    locked: &mut bool,
) -> Result<Option<String>, Box<dyn Error>> {
    // A chat already stored is only looked up: there is nothing to write.
    let stored: Option<(i64, Option<String>)> = store
        .conn()
        .query_row(
            "SELECT project_id, memory FROM sessions WHERE session_id = ?1",
            [session_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    // A project that is not stored, and cannot be, has no ID that anything is stored under.
    let (mut project, mut memory) = (None, None);
    if let Some((id, folder)) = stored {
        (project, memory) = (Some(id), folder);
    } else {
        let own = identify(transcript, cwd);
        if !*locked {
            let made = store.write(|tx| project_id(tx, &own));
            project = unless_locked(locked, made)?;
        }
        if project.is_none() {
            project = find_project(store.conn(), &own)?.map(|(id, _)| id);
        }
    }
    let mut chat = match project {
        Some(id) => project_ref(store.conn(), id)?,
        None => identify(transcript, cwd),
    };
    chat.key =
        memory.unwrap_or_else(|| memory_path(transcript, cwd).to_string_lossy().into_owned());
    let dir = memory_dir(projects, &chat);
    // Only this project's folder, to stay quick.
    if let Some(dir) = &dir
        && !*locked
    {
        // A folder of the chat's own holds this project's notes, whatever its path.
        let own = project.filter(|_| is_own_folder(dir, &chat.key));
        unless_locked(locked, notes::refresh_folder(store, config, dir, own))?;
    }
    let text = context::build(
        store,
        dir.as_deref(),
        // No row has this ID.
        project.unwrap_or(0),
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

/// What `done` made, or `None`, noting it in `locked`, if another process held the database
/// for longer than was waited.
fn unless_locked<T, E: Into<Box<dyn Error>>>(
    locked: &mut bool,
    done: Result<T, E>,
) -> Result<Option<T>, Box<dyn Error>> {
    let e = match done {
        Ok(done) => return Ok(Some(done)),
        Err(e) => e.into(),
    };
    let code = e
        .downcast_ref::<rusqlite::Error>()
        .and_then(rusqlite::Error::sqlite_error_code);
    if code != Some(ErrorCode::DatabaseBusy) {
        return Err(e);
    }
    *locked = true;
    Ok(None)
}
