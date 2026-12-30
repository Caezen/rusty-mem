//! What a restore leaves alone: it brings back what was stored, and nothing is read or sent
//! to a model again because of it.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use rusty_mem::capture::skip_existing;
use rusty_mem::store::Store;
use rusty_mem::summary;

mod common;
mod deleting;
use common::*;
use deleting::*;

/// Makes a backup and returns it.
fn backup(home: &Home) -> PathBuf {
    let said = ok(home, &["backup"]);
    PathBuf::from(said.trim().strip_prefix("Saved ").unwrap())
}

fn restore(home: &Home, copy: &Path) -> String {
    ok(home, &["restore", copy.to_str().unwrap(), "--yes"])
}

fn found(home: &Home, word: &str) -> bool {
    ok(home, &["search", word]) != "Nothing found.\n"
}

fn mark(home: &Home, key: &str) -> i64 {
    home.number(&format!(
        "SELECT count(*) FROM meta WHERE key LIKE '{key}%'"
    ))
}

/// What `install` does on a profile that was off.
fn switch_on(home: &Home) {
    let mut store = Store::open(&home.data()).unwrap();
    skip_existing(&mut store, &home.projects()).unwrap();
    summary::turned_on(&mut store, &home.projects()).unwrap();
}

fn switch_off(home: &Home) {
    let mut store = Store::open(&home.data()).unwrap();
    summary::turned_off(&mut store, &home.projects()).unwrap();
}

fn said_while_off(home: &Home) {
    home.write("s1", None, &[prompt("The narwhal was said while off")]);
    home.write("s2", None, &[prompt("A whole walrus chat while off")]);
}

/// Waits for any summariser a hook left running, which would make another do nothing.
fn no_summariser(home: &Home) {
    wait_until("a summariser is still running", || {
        fs::File::create(home.data().join("summarise.lock"))
            .is_ok_and(|lock| lock.try_lock().is_ok())
    });
}

/// Runs the summariser with the transcripts to look through, and makes sure that it did.
fn summariser_looks(home: &Home) {
    no_summariser(home);
    home.database()
        .execute("DELETE FROM meta WHERE key LIKE 'swept:%'", [])
        .unwrap();
    home.good();
    no_summariser(home);
    assert_eq!(mark(home, "swept:"), 1, "{}", home.log());
}

/// Has every hook and the summariser look at both chats.
fn look_again(home: &Home) {
    for session in ["s1", "s2"] {
        home.leave_alone(session);
        home.hook("Stop", session);
    }
    summariser_looks(home);
}

#[test]
fn what_was_said_while_off_is_not_read_after_a_restore() {
    let home = Home::new();
    home.hook("Stop", "none");
    home.write("s1", None, &[prompt("The pelican was said while on")]);
    home.hook("Stop", "s1");
    let copy = backup(&home);
    switch_off(&home);
    said_while_off(&home);
    switch_on(&home);
    restore(&home, &copy);
    assert_eq!(mark(&home, "on_since:"), 1);
    look_again(&home);
    assert!(found(&home, "pelican"));
    assert!(!found(&home, "narwhal"));
    assert!(!found(&home, "walrus"));
    for call in home.calls() {
        let input = call["input"].as_str().unwrap_or_default();
        assert!(!input.contains("while off"), "{input}");
    }
}

#[test]
fn the_marks_of_on_and_off_are_those_of_now() {
    let home = Home::new();
    home.hook("Stop", "none");
    switch_off(&home);
    let off = backup(&home);
    switch_on(&home);
    let on = backup(&home);
    restore(&home, &off);
    assert_eq!(mark(&home, "uninstalled:"), 0);
    switch_off(&home);
    home.database()
        .execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('summaries_off', 1)",
            [],
        )
        .unwrap();
    restore(&home, &on);
    assert_eq!(mark(&home, "uninstalled:"), 1);
    assert_eq!(mark(&home, "summaries_off"), 1);
}

fn decision(home: &Home) -> Option<String> {
    let notes = home.notes();
    let found = notes.iter().find(|(name, _)| name.starts_with("decision-"));
    found.map(|(name, _)| name.clone())
}

/// A chat waiting in the backup, summarised since, and its decision then deleted.
fn summarised_since(home: &Home) -> PathBuf {
    fs::create_dir_all(home.memory()).unwrap();
    home.hook("Stop", "none");
    home.chat("s1", &chat_lines());
    let copy = backup(home);
    assert_eq!(home.good(), 1);
    let item = id(home, "decision", "semicolons");
    ok(home, &["delete", &item, "--yes"]);
    assert_eq!(decision(home), None);
    copy
}

fn nothing_is_asked_or_written(home: &Home, asked: usize) {
    home.leave_alone("s1");
    home.hook("Stop", "s1");
    summariser_looks(home);
    assert_eq!(home.asked(), asked);
    assert_eq!(decision(home), None);
}

#[test]
fn a_chat_summarised_since_the_backup_is_not_summarised_again() {
    let home = Home::new();
    let copy = summarised_since(&home);
    let asked = home.asked();
    restore(&home, &copy);
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
    nothing_is_asked_or_written(&home, asked);
}

#[test]
fn a_saved_reply_in_a_backup_brings_no_deleted_note_back() {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    home.hook("Stop", "none");
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 1);
    // As a backup made before the notes were written holds it.
    let set = |written: i64| {
        let sql = "UPDATE summaries SET written = ?1";
        home.database().execute(sql, [written]).unwrap();
    };
    set(0);
    let copy = backup(&home);
    set(1);
    let item = id(&home, "decision", "semicolons");
    ok(&home, &["delete", &item, "--yes"]);
    let asked = home.asked();
    restore(&home, &copy);
    assert_eq!(
        home.number("SELECT count(*) FROM summaries WHERE NOT written"),
        0
    );
    let held = "SELECT count(*) FROM summaries WHERE reply LIKE '%CSV exports use%'";
    assert_eq!(home.number(held), 0);
    nothing_is_asked_or_written(&home, asked);
}

#[test]
fn over_a_damaged_or_missing_database_nothing_is_read_or_sent_again() {
    for damaged in [true, false] {
        let home = Home::new();
        let copy = summarised_since(&home);
        home.write("s1", None, &[prompt("The narwhal came after the backup")]);
        home.hook("Stop", "s1");
        let asked = home.asked();
        for file in ["rusty-mem.db-wal", "rusty-mem.db-shm"] {
            let _ = fs::remove_file(home.data().join(file));
        }
        let live = home.data().join("rusty-mem.db");
        match damaged {
            true => fs::write(&live, "scribbled over").unwrap(),
            false => fs::remove_file(&live).unwrap(),
        }
        restore(&home, &copy);
        assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
        assert_eq!(mark(&home, "on_since:"), 1);
        nothing_is_asked_or_written(&home, asked);
        assert!(!found(&home, "narwhal"), "damaged: {damaged}");
    }
}

#[test]
fn numbers_deleted_in_one_database_say_nothing_of_another() {
    let other = summarised();
    let copy = backup(&other);
    let home = summarised();
    let item = id(&home, "summary", "Added a CSV export");
    ok(&home, &["delete", &item, "--yes"]);
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 1);
    let file = home.dir.path().join("from-another-pc.db");
    fs::copy(&copy, &file).unwrap();
    restore(&home, &file);
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 2);
    let listed = "SELECT count(*) FROM deleted WHERE kind = 'id'";
    assert_eq!(home.number(listed), 0);
}

#[test]
fn a_database_that_is_not_ours_is_refused_before_anything_is_done() {
    let home = Home::new();
    home.hook("Stop", "none");
    let file = home.dir.path().join("other.db");
    let db = Connection::open(&file).unwrap();
    db.execute_batch("CREATE TABLE meta(key TEXT); PRAGMA user_version = 3")
        .unwrap();
    drop(db);
    let output = run(&home, &["restore", file.to_str().unwrap(), "--yes"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        said(&output).contains("not a Rusty-Mem database"),
        "{output:?}"
    );
    assert!(!home.data().join("backups").exists(), "{output:?}");
}

/// A chat captured and waiting for its summary.
fn waiting(home: &Home, session: &str) {
    home.chat(session, &chat_lines());
}

fn nothing_waits(home: &Home) {
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
    if home.transcript("s1").exists() {
        home.leave_alone("s1");
    }
    summariser_looks(home);
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
}

#[test]
fn another_pcs_backup_has_nothing_sent() {
    let other = Home::new();
    other.hook("Stop", "none");
    waiting(&other, "s1");
    let copy = backup(&other);
    // This database has another ID and knows nothing of that chat.
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    home.hook("Stop", "none");
    restore(&home, &copy);
    nothing_waits(&home);
    assert_eq!(home.asked(), 0);
    assert_eq!(decision(&home), None);
    assert!(found(&home, "semicolons"));
}

#[test]
fn an_older_and_then_a_newer_backup_have_nothing_sent_again() {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    home.hook("Stop", "none");
    let older = backup(&home);
    waiting(&home, "s1");
    let newer = backup(&home);
    assert_eq!(home.good(), 1);
    let asked = home.asked();
    restore(&home, &older);
    restore(&home, &newer);
    nothing_waits(&home);
    assert_eq!(home.asked(), asked);
    // What is said from now on is still summarised.
    home.say("s1", "-1 hour", &chat_lines());
    home.hook("SessionEnd", "s1");
    no_summariser(&home);
    home.good();
    no_summariser(&home);
    assert_eq!(home.asked(), asked + 1);
}
