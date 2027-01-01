//! A chat that starts while another process is writing to the database is still told what is
//! stored, soon enough, and what could not be captured then is captured later.

use std::fs;
use std::io::Write;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use rusty_mem::note_writer::{NewNote, NoteKind, write_note};
use serde_json::{Value, json};

mod common;
use common::*;

/// Within the 10 seconds Claude Code gives the hook, with room for a PC busy with tests.
const SOON: Duration = Duration::from_secs(9);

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

/// A hook with nothing new only reads: it takes no write lock, however many files the chat
/// has, so it neither waits for another writer nor makes one wait.
#[test]
fn a_hook_with_nothing_new_takes_no_write_lock() {
    let home = started();
    home.write("s1", None, &chat_lines());
    let subagents = home.transcript("s1").with_extension("").join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    for n in 0..3 {
        home.write("part", None, &[prompt(&format!("Part {n}"))]);
        let file = subagents.join(format!("agent-{n}.jsonl"));
        fs::rename(home.transcript("part"), file).unwrap();
    }
    home.hook("Stop", "s1");
    // So that a chat's start has no summariser to start.
    home.summarise(&[]);
    assert_eq!(home.log(), "");

    let other = writing(&home);
    for event in ["Stop", "SessionEnd", "SessionStart"] {
        home.hook(event, "s1");
        assert_eq!(home.log(), "", "{event}");
    }
    // Nor is the lock wanted again by a second start.
    let text = home.hook("SessionStart", "s1");
    assert!(text.contains("Use semicolons"), "{text}");
    other.execute_batch("ROLLBACK").unwrap();

    // What is new is still captured, from a subagent's file too.
    let before = home.number("SELECT count(*) FROM records");
    home.write("part", None, &[prompt("Part again")]);
    let more = fs::read_to_string(home.transcript("part")).unwrap();
    let file = subagents.join("agent-1.jsonl");
    let so_far = fs::read_to_string(&file).unwrap();
    fs::write(&file, so_far + &more).unwrap();
    home.hook("Stop", "s1");
    assert_eq!(home.number("SELECT count(*) FROM records"), before + 1);
}

/// A long capture is stored in batches, each cut off by the time it has held the lock, and
/// between them another writer gets in. Nothing is lost or stored twice by the cutting.
#[test]
fn a_long_capture_lets_other_writers_in() {
    let home = started();
    let call = json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "cargo test"}}]}});
    let printed = json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": "t1", "content": "3 passed"}]}});
    let mut lines = chat_lines();
    lines.extend([call, printed, reply("All three pass.")]);
    lines.extend((0..8).map(|n| reply(&format!("Reply {n}"))));
    home.write("s1", None, &lines);
    let input = json!({"session_id": "s1", "transcript_path": home.transcript("s1"),
        "cwd": home.work()});
    // Every line is a batch of its own, where a released program allows each a second.
    let mut capture = home
        .command(&["hook", "Stop"])
        .env("RUSTY_MEM_TEST_HOLD_MS", "0")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = capture.stdin.take().unwrap();
    stdin.write_all(input.to_string().as_bytes()).unwrap();
    drop(stdin);

    let other = home.database();
    other.busy_timeout(Duration::from_secs(10)).unwrap();
    let mut seen = Vec::new();
    while capture.try_wait().unwrap().is_none() {
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let count = "SELECT count(*) FROM records";
        let stored: i64 = other.query_row(count, [], |r| r.get(0)).unwrap();
        other.execute_batch("ROLLBACK").unwrap();
        seen.push(stored);
        thread::sleep(Duration::from_millis(20));
    }

    let all = home.number("SELECT count(*) FROM records");
    assert!(seen.iter().any(|&n| n > 0 && n < all), "{seen:?} of {all}");
    assert_eq!(home.log(), "");
    let output = "SELECT count(*) FROM records WHERE kind = 'output' AND text LIKE '%3 passed%'";
    assert_eq!(home.number(output), 1);
    // As many as one batch would have stored.
    let whole = started();
    whole.write("s1", None, &lines);
    whole.hook("Stop", "s1");
    assert_eq!(all, whole.number("SELECT count(*) FROM records"));
}

/// A chat's start captures for a few seconds only, so that its context is printed in time.
/// The next hook reads on from there: nothing is skipped or stored twice, though the chat is
/// new to the database.
#[test]
fn a_chat_start_leaves_a_long_capture_for_later() {
    let home = started();
    let lines: Vec<Value> = (0..40).map(|n| reply(&format!("Reply {n}"))).collect();
    home.write("part", None, &[prompt("From a subagent")]);
    home.write("long", None, &lines);
    let subagents = home.transcript("long").with_extension("").join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    fs::rename(home.transcript("part"), subagents.join("agent-0.jsonl")).unwrap();

    // Every line is a batch of its own, so that the whole takes twice the time there is.
    let slow = [("RUSTY_MEM_TEST_HOLD_MS", "0")];
    let printed = home.hook_with("SessionStart", "long", &slow);
    assert!(printed.contains("Use semicolons"), "{printed}");
    let count = "SELECT count(*) FROM records";
    let at_start = home.number(count);
    assert!(at_start < 41, "{at_start}");

    home.hook("Stop", "long");
    assert_eq!(home.number(count), 41);
    let different = "SELECT count(DISTINCT text) FROM records";
    assert_eq!(home.number(different), 41);
    assert_eq!(home.log(), "");
}
