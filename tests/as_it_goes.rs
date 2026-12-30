//! Part summaries: written while a chat goes on, and read back as one chat.

use std::thread;
use std::time::Duration;

use rusty_mem::note_writer::append_chat;
use serde_json::{Value, json};

mod common;
use common::*;

/// A home that has seen one hook, so that what is written next is captured.
fn started() -> Home {
    let home = Home::new();
    home.hook("Stop", "first");
    home
}

/// Nothing was queued, so nothing was started.
fn nothing_started(home: &Home) {
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
    thread::sleep(Duration::from_millis(500));
    assert!(home.calls().is_empty());
}

#[test]
fn stop_on_a_small_chat_starts_nothing() {
    let home = started();
    home.say("s1", "-1 minute", &chat_lines());
    assert_eq!(home.hook("Stop", "s1"), "");
    nothing_started(&home);
}

#[test]
fn stop_past_40_kb_starts_a_part_summary() {
    let home = started();
    home.say("s1", "-1 minute", &big_lines());
    assert_eq!(home.hook("Stop", "s1"), "");
    home.wait_for_summary(1);
    assert_eq!(home.number("SELECT summarised_to FROM sessions"), 11);
    assert_eq!(home.log(), "");
}

#[test]
fn stop_with_something_15_minutes_old_starts_a_part_summary() {
    let home = started();
    home.say("s1", "-14 minutes", &chat_lines());
    home.hook("Stop", "s1");
    nothing_started(&home);
    home.say("s2", "-16 minutes", &chat_lines());
    home.hook("Stop", "s2");
    home.wait_for_summary(1);
    assert_eq!(home.calls().len(), 1);
}

#[test]
fn an_old_chat_not_worth_a_summary_is_left() {
    let home = started();
    home.say("s1", "-1 hour", &[prompt("hello"), reply("hi")]);
    home.hook("Stop", "s1");
    nothing_started(&home);
}

#[test]
fn stop_keeps_a_failing_chats_waits() {
    let home = started();
    home.say("s1", "-20 minutes", &chat_lines());
    let failing = [("FAKE_CLAUDE_MODE", "schema")];
    home.hook_with("Stop", "s1", &failing);
    let attempts = || home.number("SELECT coalesce(sum(attempts), 0) FROM jobs");
    wait_until("no attempt", || attempts() == 1);
    let due = home.number("SELECT not_before FROM jobs");
    home.say("s1", "-1 minute", &big_lines());
    home.hook_with("Stop", "s1", &failing);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(home.calls().len(), 1);
    assert_eq!(
        (attempts(), home.number("SELECT not_before FROM jobs")),
        (1, due)
    );
    // Once the wait is over it is tried again, and the count goes on from where it was.
    home.make_due();
    home.hook_with("Stop", "s1", &failing);
    wait_until("no second attempt", || attempts() == 2);
    // Given up, it stays so however much is said.
    home.database()
        .execute("UPDATE jobs SET attempts = 5, not_before = 0", [])
        .unwrap();
    home.say("s1", "-1 minute", &big_lines());
    home.hook("Stop", "s1");
    thread::sleep(Duration::from_millis(500));
    assert_eq!((attempts(), home.calls().len()), (5, 2));
}

#[test]
fn stop_respects_a_pause() {
    let home = started();
    home.say("s1", "-20 minutes", &chat_lines());
    home.hook_with("Stop", "s1", &[("FAKE_CLAUDE_MODE", "exit1")]);
    wait_until("no pause", || {
        home.number("SELECT count(*) FROM meta WHERE key LIKE 'paused_until:%'") == 1
    });
    home.say("s2", "-1 minute", &big_lines());
    home.hook("Stop", "s2");
    home.hook("Stop", "s1");
    thread::sleep(Duration::from_millis(500));
    assert_eq!(home.calls().len(), 1);
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 1);
}

#[test]
fn session_end_covers_only_the_rest() {
    let home = started();
    home.say("s1", "-20 minutes", &chat_lines());
    home.hook_with(
        "Stop",
        "s1",
        &[("FAKE_CLAUDE_REPLY", &good_reply().to_string())],
    );
    home.wait_for_summary(1);
    home.say(
        "s1",
        "-1 minute",
        &[edit("/work/demo/import.rs"), prompt("Now add an import")],
    );
    home.hook("SessionEnd", "s1");
    home.wait_for_summary(2);
    let input = home.input(1);
    assert!(input.contains("User: Now add an import"), "{input}");
    assert!(!input.contains("semicolons as the separator"), "{input}");
    // The earlier part is given as context, so that it is not told again.
    let earlier = input.find("Earlier in this chat").expect("earlier part");
    let new = input.find("Conversation:").unwrap();
    assert!(earlier < new, "{input}");
    for part in ["Added a CSV export", "Tests to write."] {
        assert!(input[earlier..new].contains(part), "{part}: {input}");
    }
    let notes = home.notes();
    let decisions = notes
        .iter()
        .filter(|(name, _)| name.starts_with("decision-"));
    assert_eq!(decisions.count(), 1, "{notes:?}");
    assert_eq!(notes[0].1.matches("\n## ").count(), 2, "{notes:?}");
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 2);
}

#[test]
fn earlier_parts_stay_within_the_input_limit() {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    let long = "a long line about the export ".repeat(10);
    let reply = json!({"title": "Long", "summary": vec![long; 6], "notes": []}).to_string();
    for part in 0..12 {
        home.chat("s1", &[edit(&format!("/work/demo/{part}.rs"))]);
        assert_eq!(home.summarise(&[("FAKE_CLAUDE_REPLY", &reply)]), 1);
    }
    let filler = "word ".repeat(1500);
    let lines: Vec<Value> = (0..30).map(|_| prompt(&filler)).collect();
    home.chat("s1", &lines);
    assert_eq!(home.good(), 1);
    let input = home.input(12);
    assert!(input.contains("Earlier in this chat"));
    assert!(input.len() <= 100 * 1024, "{}", input.len());
}

#[test]
fn turned_off_a_stop_only_captures() {
    let home = started();
    home.config(json!({"as_it_goes": false}));
    home.say("s1", "-1 hour", &big_lines());
    home.hook("Stop", "s1");
    nothing_started(&home);
    assert!(home.number("SELECT count(*) FROM records") > 0);
    // The end of the chat is summarised as before.
    home.hook("SessionEnd", "s1");
    home.wait_for_summary(1);
}

/// What a new chat is given.
fn context(home: &Home) -> String {
    let printed = home.hook("SessionStart", "new");
    let reply: Value = serde_json::from_str(&printed).unwrap();
    let text = reply["hookSpecificOutput"]["additionalContext"].as_str();
    text.unwrap().to_string()
}

fn part(home: &Home, at: &str, key: &str, title: &str, line: &str) {
    let at = format!("2026-03-{at}:00Z");
    let lines = [line.to_string()];
    append_chat(&home.memory(), "demo", "testpc", &at, title, &lines, key).unwrap();
}

#[test]
fn the_parts_of_one_chat_count_as_one_of_five() {
    let home = Home::new();
    home.config(json!({"model": "none"}));
    std::fs::create_dir_all(home.memory()).unwrap();
    for n in 1..=5 {
        let key = format!("other{n}:1");
        part(
            &home,
            &format!("0{n}T09:00"),
            &key,
            &format!("Other {n}"),
            "x",
        );
    }
    for n in 1..=3 {
        let key = format!("long:{}", n * 10);
        part(
            &home,
            &format!("09T1{n}:00"),
            &key,
            &format!("Part {n}"),
            "y",
        );
    }
    let text = context(&home);
    for kept in ["Part 1", "Part 2", "Part 3", "Other 5", "Other 2"] {
        assert!(text.contains(kept), "{kept}: {text}");
    }
    assert!(!text.contains("Other 1"), "{text}");
    let at = |wanted: &str| text.find(wanted).unwrap();
    assert!(at("Part 3") < at("Part 2") && at("Part 2") < at("Part 1"));
    assert!(at("Part 1") < at("Other 5"), "{text}");
    // One entry at the top level for the long chat.
    assert_eq!(text.matches("\n- 2026-").count(), 5, "{text}");
}

#[test]
fn when_room_is_short_older_parts_give_way() {
    let home = Home::new();
    home.config(json!({"model": "none"}));
    std::fs::create_dir_all(home.memory()).unwrap();
    let long = "word ".repeat(160);
    for n in 1..=4 {
        let key = format!("other{n}:1");
        part(
            &home,
            &format!("0{n}T09:00"),
            &key,
            &format!("Other {n}"),
            &long,
        );
    }
    for n in 1..=9 {
        let key = format!("long:{}", n * 10);
        let title = format!("Part {n}");
        part(&home, &format!("09T1{n}:00"), &key, &title, &long);
    }
    let text = context(&home);
    assert!(text.chars().count() <= 6000, "{}", text.chars().count());
    for kept in ["Part 9", "Part 8", "Other 4", "Other 1"] {
        assert!(text.contains(kept), "{kept}: {text}");
    }
    assert!(!text.contains("Part 1 "), "{text}");
}
