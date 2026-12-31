//! A chat that starts while another process is writing to the database is still told what is
//! stored, soon enough, and what could not be captured then is captured later.

use std::fs;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use rusty_mem::note_writer::{NewNote, NoteKind, write_note};
use serde_json::{Value, json};

mod common;
use common::*;

/// Claude Code gives the hook 10 seconds, and starting the program takes some of them.
const SOON: Duration = Duration::from_secs(5);

fn note(home: &Home, id: &str, description: &str) {
    let new = NewNote {
        kind: NoteKind::Decision,
        title: format!("rule-{id}"),
        description: description.to_string(),
        body: "Body.".to_string(),
        why: String::new(),
        how_to_apply: String::new(),
        supersedes: None,
    };
    write_note(&home.memory(), "demo", &new, "2020-01-01T00:00:00Z", id).unwrap();
}

/// Holds the database's write lock until dropped.
fn writing(home: &Home) -> Connection {
    let other = home.database();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    other
}

/// Runs `SessionStart` while another process writes, and returns what the chat is given.
fn start_while_locked(home: &Home, session: &str) -> String {
    let other = writing(home);
    let started = Instant::now();
    let printed = home.hook("SessionStart", session);
    let took = started.elapsed();
    other.execute_batch("ROLLBACK").unwrap();
    assert!(took < SOON, "{took:?}");
    assert!(home.log().contains("locked"), "{}", home.log());
    if printed.is_empty() {
        return printed;
    }
    let reply: Value = serde_json::from_str(&printed).unwrap();
    let text = reply["hookSpecificOutput"]["additionalContext"].as_str();
    text.unwrap().to_string()
}

/// A home with one note that a chat's start has indexed, and no summaries.
fn started() -> Home {
    let home = Home::new();
    home.config(json!({"model": "none"}));
    fs::create_dir_all(home.memory()).unwrap();
    note(&home, "aaaa", "Use semicolons");
    home.hook("SessionStart", "s1");
    assert_eq!(home.log(), "");
    home
}

/// As after a compaction: the chat is stored and has said more.
#[test]
fn a_chat_already_stored_is_still_told() {
    let home = started();
    home.write("s1", None, &chat_lines());
    home.hook("Stop", "s1");
    let before = home.number("SELECT count(*) FROM records");
    home.write("s1", None, &[prompt("And one more thing")]);

    let text = start_while_locked(&home, "s1");
    assert!(text.contains("Use semicolons"), "{text}");
    assert_eq!(home.number("SELECT count(*) FROM records"), before);

    home.hook("Stop", "s1");
    assert_eq!(home.number("SELECT count(*) FROM records"), before + 1);
}

#[test]
fn a_new_chat_is_still_told() {
    let home = started();
    // One that the index has not got to yet waits for a later look.
    note(&home, "bbbb", "Use tabs");

    let text = start_while_locked(&home, "new");
    assert!(text.contains("Use semicolons"), "{text}");
    assert!(!text.contains("Use tabs"), "{text}");

    let later = home.hook("SessionStart", "new");
    assert!(later.contains("Use tabs"), "{later}");
}

/// With no memory folder the chats come from the database, by the project, which a new chat
/// then has to find without writing.
#[test]
fn a_new_chat_finds_its_project_without_writing() {
    let home = Home::new();
    fs::write(
        home.dir.path().join("claude/settings.json"),
        "{\"autoMemoryEnabled\": false}",
    )
    .unwrap();
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 1);
    home.config(json!({"model": "none"}));
    home.hook("SessionStart", "s1");

    let text = start_while_locked(&home, "new");
    assert!(text.contains("Added a CSV export"), "{text}");
    assert_eq!(home.number("SELECT count(*) FROM projects"), 1);
}
