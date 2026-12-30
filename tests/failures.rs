//! What goes wrong around a summary: `claude` itself, the folders, the settings, and what
//! must not be summarised at all.

use std::fs;
use std::path::PathBuf;

use serde_json::json;

mod common;
use common::*;

/// Three chats waiting, each told apart by what was asked.
fn three_chats(home: &Home) {
    for (session, what) in [("s1", "tides"), ("s2", "birds"), ("s3", "boats")] {
        let mut lines = chat_lines();
        lines[0] = prompt(&format!("Add an export of {what}"));
        home.chat(session, &lines);
    }
}

fn attempts(home: &Home) -> (i64, i64) {
    (
        home.number("SELECT count(*) FROM jobs"),
        home.number("SELECT coalesce(sum(attempts), 0) FROM jobs"),
    )
}

/// The seconds left of the pause.
fn pause(home: &Home) -> i64 {
    home.number(
        "SELECT coalesce(max(CAST(value AS INTEGER) - unixepoch()), -1) FROM meta
         WHERE key LIKE 'paused_until:%'",
    )
}

fn end_pause(home: &Home) {
    home.database()
        .execute(
            "UPDATE meta SET value = 0 WHERE key LIKE 'paused_until:%'",
            [],
        )
        .unwrap();
}

#[test]
fn a_general_failure_pauses_every_chat_and_costs_no_attempts() {
    for mode in ["exit1", "error", "missing"] {
        let home = Home::new();
        let missing = home.dir.path().join("no-such-claude");
        if mode == "missing" {
            home.config(json!({"claude_path": missing}));
        }
        three_chats(&home);
        let envs = [("FAKE_CLAUDE_MODE", mode)];
        let made = if mode == "missing" { 0 } else { 1 };
        // Waits of ten minutes, an hour, then six hours for as long as it takes.
        for (run, wait) in [600, 3600, 21600, 21600, 21600, 21600, 21600]
            .into_iter()
            .enumerate()
        {
            end_pause(&home);
            assert_eq!(home.summarise(&envs), 0, "{mode}");
            assert_eq!(home.calls().len(), made * (run + 1), "{mode}");
            let left = pause(&home);
            assert!((wait - 10..=wait).contains(&left), "{mode} {run}: {left}");
            assert_eq!(attempts(&home), (3, 0), "{mode}");
            // Paused: nothing is asked.
            assert_eq!(home.good(), 0);
            assert_eq!(home.calls().len(), made * (run + 1), "{mode}");
        }
        assert!(home.log().contains("summary"), "{mode}: {}", home.log());
        // A chat that claude cannot take must not stand in front of the others for ever.
        if made == 1 {
            assert_ne!(home.input(0), home.input(1), "{mode}");
            assert_ne!(home.input(1), home.input(2), "{mode}");
        }
        home.config(json!({}));
        end_pause(&home);
        assert_eq!(home.good(), 3, "{mode}");
        assert_eq!(attempts(&home), (0, 0));
        assert_eq!(pause(&home), -1, "{mode}");
        // The next failure starts the waits again.
        home.chat("s4", &chat_lines());
        home.summarise(&[("FAKE_CLAUDE_MODE", "exit1")]);
        assert!((590..=600).contains(&pause(&home)));
    }
}

#[test]
fn a_bad_reply_counts_for_its_chat_and_the_run_goes_on() {
    let home = Home::new();
    three_chats(&home);
    assert_eq!(home.summarise(&[("FAKE_CLAUDE_MODE", "badjson")]), 0);
    assert_eq!(home.calls().len(), 3);
    assert_eq!(attempts(&home), (3, 3));
    assert_eq!(pause(&home), -1);
}

#[test]
fn a_timeout_counts_for_its_chat_and_ends_the_run() {
    let home = Home::new();
    three_chats(&home);
    let envs = [
        ("FAKE_CLAUDE_MODE", "hang"),
        ("RUSTY_MEM_TEST_TIMEOUT_MS", "1500"),
    ];
    assert_eq!(home.summarise(&envs), 0);
    assert_eq!(home.calls().len(), 1);
    assert_eq!(attempts(&home), (3, 1));
}

/// The memory folder cannot be used: nothing is lost, and nothing is asked twice.
fn kept_until(block: impl Fn(&Home), mend: impl Fn(&Home)) {
    let home = Home::new();
    block(&home);
    home.chat("s1", &chat_lines());
    for _ in 0..7 {
        home.make_due();
        assert_eq!(home.good(), 0);
    }
    assert_eq!(home.calls().len(), 1);
    assert_eq!(
        home.number("SELECT count(*) FROM summaries WHERE NOT written"),
        1
    );
    assert_eq!(attempts(&home), (1, 0));
    assert!(home.log().contains("summary"), "{}", home.log());
    mend(&home);
    home.make_due();
    assert_eq!(home.good(), 1);
    assert_eq!(home.calls().len(), 1);
    assert_eq!(home.notes().len(), 2, "{:?}", home.notes());
    assert_eq!(attempts(&home), (0, 0));
}

#[test]
fn an_unwritable_memory_folder_keeps_the_reply() {
    kept_until(
        |home| fs::write(home.memory(), "a file where the folder should be").unwrap(),
        |home| fs::remove_file(home.memory()).unwrap(),
    );
}

#[test]
fn unreadable_claude_settings_keep_the_reply() {
    let settings = |home: &Home| home.dir.path().join("claude/settings.json");
    kept_until(
        |home| fs::write(settings(home), "{ half written").unwrap(),
        |home| fs::remove_file(settings(home)).unwrap(),
    );
}

#[test]
fn a_broken_config_stops_summaries_and_says_so_once() {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    let file = home.data().join("config.json");
    fs::write(&file, "{\"model\": \"none\",").unwrap();
    let said = |home: &Home| home.log().matches("config.json").count();
    assert_eq!(home.good(), 0);
    assert_eq!(home.good(), 0);
    home.hook("SessionStart", "new");
    home.hook("SessionEnd", "s1");
    assert_eq!(said(&home), 1, "{}", home.log());
    fs::write(&file, "{\"model\": \"none\",,").unwrap();
    assert_eq!(home.good(), 0);
    assert_eq!(said(&home), 2, "{}", home.log());
    assert!(home.calls().is_empty());
    home.config(json!({}));
    assert_eq!(home.good(), 1);
}

/// A second Claude Code profile, with a chat of its own that no hook has seen.
fn other_profile(home: &Home) -> PathBuf {
    let projects = home.dir.path().join("work-profile/projects");
    fs::create_dir_all(projects.join("demo")).unwrap();
    let transcript = projects.join("demo/theirs.jsonl");
    home.write("mine", None, &chat_lines());
    fs::rename(home.transcript("mine"), &transcript).unwrap();
    age(&transcript);
    projects
}

#[test]
fn another_projects_folder_is_left_alone() {
    let home = Home::new();
    // The first profile has been in use.
    home.hook("Stop", "first");
    let other = other_profile(&home);
    home.chat("s1", &chat_lines());
    let summarise_other = || {
        let output = home
            .command(&["summarise", "--projects"])
            .arg(&other)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    // Its history counts as seen, and the first profile's chats are not for it.
    assert_eq!(summarise_other().trim(), "Summarised 0.");
    assert!(home.calls().is_empty());
    assert_eq!(home.good(), 1);
    assert!(home.input(0).contains("User: Add a CSV export"));
    assert_eq!(home.number("SELECT count(*) FROM sessions"), 1);
    assert_eq!(summarise_other().trim(), "Summarised 0.");
    assert_eq!(home.calls().len(), 1);
}

#[test]
fn old_chats_are_not_queued() {
    let home = Home::new();
    home.hook("Stop", "first");
    for (session, when) in [("old", "-8 days"), ("new", "-6 days")] {
        home.write(session, Some(&home.time(&[when])), &chat_lines());
        home.leave_alone(session);
    }
    assert_eq!(home.good(), 1);
    assert_eq!(home.good(), 0);
    assert_eq!(home.calls().len(), 1);
}

#[test]
fn chats_from_while_summaries_were_off_are_not_queued() {
    let home = Home::new();
    home.config(json!({"model": "none"}));
    home.hook("SessionStart", "off");
    home.write("off", None, &chat_lines());
    home.hook("Stop", "off");
    home.leave_alone("off");
    home.config(json!({}));
    assert_eq!(home.good(), 0);
    assert_eq!(home.good(), 0);
    assert!(home.calls().is_empty());
    // Had they been turned back on before that chat, it would be summarised.
    let turned_on = "UPDATE meta SET value = unixepoch() - 172800 WHERE key = 'on_since'";
    assert_eq!(home.database().execute(turned_on, []).unwrap(), 1);
    // And had what was stored by then not been passed over.
    home.database()
        .execute("UPDATE sessions SET summarised_to = NULL", [])
        .unwrap();
    assert_eq!(home.good(), 1);
}

#[test]
fn leftovers_are_removed() {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    let old = home.memory().join(".rusty-mem-aaaa.tmp");
    let fresh = home.memory().join(".rusty-mem-bbbb.tmp");
    let theirs = home.memory().join("theirs.tmp");
    for file in [&old, &fresh, &theirs] {
        fs::write(file, "half").unwrap();
    }
    age(&old);
    age(&theirs);
    let run = home.data().join("claude-run");
    fs::create_dir_all(&run).unwrap();
    fs::write(run.join("input.txt"), "part of a chat").unwrap();
    assert_eq!(home.good(), 0);
    assert!(!old.exists() && fresh.exists() && theirs.exists());
    assert!(!run.join("input.txt").exists());
    // Nor does a run leave the chat it sent lying there.
    for mode in ["good", "exit1"] {
        home.chat(mode, &chat_lines());
        end_pause(&home);
        home.summarise(&[("FAKE_CLAUDE_MODE", mode)]);
        for file in ["input.txt", "output.json", "errors.txt"] {
            assert!(!run.join(file).exists(), "{mode}: {file}");
        }
    }
}

/// Stopping the summariser, as a shut-down would, must not leave `claude` running.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn claude_dies_with_the_summariser() {
    use std::thread;
    use std::time::{Duration, Instant};

    let home = Home::new();
    home.chat("s1", &chat_lines());
    let mut summariser = home
        .command(&["summarise"])
        .env("FAKE_CLAUDE_MODE", "hang")
        .spawn()
        .unwrap();
    let start = Instant::now();
    while home.calls().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(20));
        thread::sleep(Duration::from_millis(20));
    }
    summariser.kill().unwrap();
    summariser.wait().unwrap();
    thread::sleep(Duration::from_secs(6));
    assert!(!home.dir.path().join("calls.jsonl.finished").exists());
}

#[test]
fn deferred_chats_do_not_stand_in_front_of_newer_ones() {
    let home = Home::new();
    fs::write(home.memory(), "a file where the folder should be").unwrap();
    for n in 0..11 {
        home.chat(&format!("s{n:02}"), &chat_lines());
    }
    home.good();
    assert_eq!(home.calls().len(), 10);
    home.make_due();
    home.good();
    assert_eq!(home.calls().len(), 11);
}

#[test]
fn a_chat_that_claude_always_refuses_is_given_up() {
    let home = Home::new();
    three_chats(&home);
    // `claude` reports an error for any chat about tides, the first of the three.
    let envs = [("FAKE_CLAUDE_REFUSE", "export of tides")];
    assert_eq!(home.summarise(&envs), 0);
    assert_eq!(attempts(&home), (3, 0));
    end_pause(&home);
    // The others go through, so the trouble is this chat's.
    assert_eq!(home.summarise(&envs), 2);
    assert_eq!(attempts(&home), (1, 1));
    assert_eq!(pause(&home), -1);
    for counted in 2..=5 {
        home.make_due();
        home.summarise(&envs);
        assert_eq!(attempts(&home), (1, counted));
        assert_eq!(pause(&home), -1);
    }
    let asked = home.calls().len();
    home.make_due();
    home.summarise(&envs);
    assert_eq!(home.calls().len(), asked);
    // Something new in the chat, and it is tried afresh.
    home.chat("s1", &[prompt("one more thing")]);
    assert_eq!(home.summarise(&envs), 0);
    assert_eq!(attempts(&home), (1, 0));
}
