//! A look at the transcripts from the MCP helper while its chat is open, for one very long
//! turn, in which no `Stop` comes. Nothing is held between looks, and nothing is printed.

use std::collections::{BTreeSet, HashMap};
use std::error::Error;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, fs};

use crate::capture::{self, Recent, baseline, capture_session};
use crate::config::{self, Config, NO_MODEL};
use crate::install::settings::Settings;
use crate::project::{folder_key, folder_name};
use crate::store::Store;
use crate::{detach, log, scrub, summary};

/// How often the helper looks.
const EVERY: Duration = Duration::from_secs(5 * 60);
/// Transcripts changed longer ago than this are left to the hooks and the sweep.
const RECENT: Duration = Duration::from_secs(10 * 60);

/// What has been looked at: each transcript and its length, with its subagents'.
type Seen = HashMap<PathBuf, u64>;

/// Starts looking every few minutes, for as long as the process runs.
pub fn start(data_dir: PathBuf, projects_dir: PathBuf) {
    // Tests look more often; a released program does not read the variable.
    let every = cfg!(debug_assertions)
        .then(|| env::var("RUSTY_MEM_TEST_WATCH_MS").ok())
        .flatten()
        .and_then(|ms| ms.parse().ok())
        .map_or(EVERY, Duration::from_millis);
    thread::spawn(move || {
        let mut seen = Seen::new();
        loop {
            thread::sleep(every);
            look(&data_dir, &projects_dir, Some((every, &mut seen)));
        }
    });
}

/// The chat has closed: has one more look taken by a process of its own, so that the helper
/// does not keep Claude Code waiting.
pub fn last_look(data_dir: &Path, projects_dir: &Path) {
    if wanted(data_dir, projects_dir).is_some()
        && let Err(e) = detach::this_program("check", projects_dir)
    {
        report(data_dir, &e);
    }
}

/// The look that `last_look` asks for.
pub fn check(data_dir: &Path, projects_dir: &Path) {
    look(data_dir, projects_dir, None);
}

fn report(data_dir: &Path, problem: &dyn Display) {
    log::write(data_dir, &scrub::scrub(&format!("watch: {problem}")));
}

/// The settings, if there is anything to look for: part summaries are on, and Claude Code
/// has been told to run our hooks. Read before any transcript is.
fn wanted(data_dir: &Path, projects_dir: &Path) -> Option<Config> {
    // Without a database, Rusty-Mem is not set up, or its data has been deleted.
    if !data_dir.join("rusty-mem.db").is_file() {
        return None;
    }
    let config = config::load_for(data_dir, Some(projects_dir));
    if config.as_it_goes_off || config.exclude.unknown || config.model() == NO_MODEL {
        return None;
    }
    let settings = Settings::read(projects_dir.parent()?).ok()?;
    let hooked = !settings.hooks_disabled() && !settings.ours().is_empty();
    hooked.then_some(config)
}

/// The recently changed chats that are not as they were last seen. Only files are looked at.
fn changed(data_dir: &Path, projects_dir: &Path, seen: Option<&Seen>) -> Vec<Recent> {
    // The chats of our own `claude -p` are run from under here, and are never captured.
    let own = folder_name(&data_dir.join("claude-run")).to_lowercase();
    let own = |folder: &Path| {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        name.to_lowercase().starts_with(&own)
    };
    let mut chats = capture::recent(projects_dir, RECENT);
    chats.retain(|chat| {
        !own(&chat.folder) && seen.and_then(|seen| seen.get(&chat.transcript)) != Some(&chat.bytes)
    });
    chats
}

/// Captures what has changed and starts a summariser if any chat is due a part summary.
/// `turn` is the timer's: only one helper of several takes each.
fn look(data_dir: &Path, projects_dir: &Path, turn: Option<(Duration, &mut Seen)>) {
    let Some(config) = wanted(data_dir, projects_dir) else {
        return;
    };
    if let Err(e) = checkpoints(data_dir, projects_dir, &config, turn) {
        report(data_dir, &e);
    }
}

fn checkpoints(
    data_dir: &Path,
    projects_dir: &Path,
    config: &Config,
    turn: Option<(Duration, &mut Seen)>,
) -> Result<(), Box<dyn Error>> {
    let chats = changed(
        data_dir,
        projects_dir,
        turn.as_ref().map(|(_, seen)| &**seen),
    );
    let mut store = Store::open(data_dir)?;
    if summary::uninstalled(store.conn(), projects_dir)? {
        return Ok(());
    }
    let mut seen = match turn {
        Some((every, seen)) => {
            if !claim(&mut store, projects_dir, every)? {
                // Not remembered as seen: the next turn may be this helper's.
                return Ok(());
            }
            Some(seen)
        }
        None => None,
    };
    baseline(&mut store, projects_dir)?;
    let mut sessions = BTreeSet::new();
    let mut problems = Vec::new();
    for chat in chats {
        let session = chat.transcript.file_stem().unwrap_or_default();
        let session = session.to_string_lossy().into_owned();
        let cwd = fs::canonicalize(&chat.folder).unwrap_or(chat.folder);
        match capture_session(
            &mut store,
            &session,
            &chat.transcript,
            &cwd,
            &config.exclude,
        ) {
            Ok(_) => {
                sessions.insert(session);
                if let Some(seen) = &mut seen {
                    seen.insert(chat.transcript, chat.bytes);
                }
            }
            Err(e) => problems.push(e.to_string()),
        }
    }
    // After the capture, as in the hooks: what is stored when summaries are turned on
    // again is not sent.
    if !summary::allowed(&mut store, data_dir, config)? {
        return Ok(());
    }
    // And the chats gone idle since their hooks captured them.
    sessions.extend(summary::unsummarised(store.conn(), projects_dir)?);
    let mut due = false;
    for session in sessions {
        due |= summary::checkpoint(&mut store, config, projects_dir, &session)?;
    }
    drop(store);
    if due {
        detach::summariser(projects_dir)?;
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; ").into())
    }
}

/// True for the first helper to ask in each interval. The time is kept in the database.
fn claim(store: &mut Store, projects_dir: &Path, every: Duration) -> rusqlite::Result<bool> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |at| at.as_millis() as i64);
    // A little short of the interval, so that a helper is not refused its own next turn.
    let before = now - (every.as_millis() as i64) * 9 / 10;
    let key = format!("checked:{}", folder_key(projects_dir));
    store.write(|tx| {
        // A time ahead of now is from a clock since set back, and is not waited for.
        tx.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = ?2
             WHERE CAST(value AS INTEGER) <= ?3 OR CAST(value AS INTEGER) > ?2",
            (&key, now, before),
        )
        .map(|taken| taken == 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_takes_each_turn() {
        let dir = tempfile::tempdir().unwrap();
        let mut one = Store::open(dir.path()).unwrap();
        let mut other = Store::open(dir.path()).unwrap();
        let claim = |store: &mut Store, every| claim(store, dir.path(), every).unwrap();
        let hour = Duration::from_secs(60 * 60);
        assert!(claim(&mut one, hour));
        assert!(!claim(&mut other, hour));
        assert!(!claim(&mut one, hour));
        thread::sleep(Duration::from_millis(30));
        assert!(claim(&mut other, Duration::from_millis(20)));
    }
}
