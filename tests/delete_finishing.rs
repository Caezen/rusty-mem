//! A delete that could not do everything, or was cut off, can be finished.

use std::fs;
use std::path::PathBuf;

use serde_json::json;

mod common;
mod deleting;
use common::*;
use deleting::*;

/// Moves the chat `s2` into another profile, whose settings are `text`.
fn profile_with_settings(home: &Home, text: &str) -> PathBuf {
    let profile = home.dir.path().join("work-profile");
    fs::create_dir_all(profile.join("projects")).unwrap();
    fs::write(profile.join("settings.json"), text).unwrap();
    home.database()
        .execute(
            "UPDATE sessions SET projects = ?1 WHERE session_id = 's2'",
            [rusty_mem::project::folder_key(&profile.join("projects"))],
        )
        .unwrap();
    profile.join("settings.json")
}

fn sessions(home: &Home, chat: &str) -> i64 {
    home.number(&format!(
        "SELECT count(*) FROM sessions WHERE session_id = '{chat}'"
    ))
}

#[test]
fn a_problem_elsewhere_does_not_keep_a_chat() {
    let home = summarised();
    let settings = profile_with_settings(&home, "{broken");
    let args = ["delete", "--chat", "s1", "--yes"];
    for _ in 0..2 {
        let text = unfinished(&run(&home, &args));
        assert!(text.contains("work-profile"), "{text}");
        assert!(text.contains("may remain"), "{text}");
        assert_eq!(sessions(&home, "s1"), 0);
        assert_eq!(entries(&chats_file(&home)), 1);
    }
    fs::write(settings, "{}").unwrap();
    ok(&home, &args);
}

#[test]
fn a_deleted_record_does_not_name_its_chat() {
    let home = Home::new();
    home.chat("s1", &[prompt(&format!("{WORD} one")), prompt("two")]);
    let record = id(&home, "prompt", WORD);
    ok(&home, &["delete", &record, "--yes"]);
    let text = unfinished(&run(&home, &["delete", "--chat", &record, "--yes"]));
    assert!(text.contains("session ID"), "{text}");
    assert!(!text.contains("Nothing left"), "{text}");
    assert_eq!(records(&home), 1);
}

#[test]
fn a_mistyped_chat_is_not_marked_as_deleted() {
    let home = summarised();
    profile_with_settings(&home, "{broken");
    let text = unfinished(&run(&home, &["delete", "--chat", "s11", "--yes"]));
    assert!(text.contains("No chat s11"), "{text}");
    assert!(text.contains("work-profile"), "{text}");
    assert_eq!(
        home.number("SELECT count(*) FROM deleted WHERE kind = 'chat'"),
        0
    );
}

#[test]
fn a_memory_folder_that_is_missing_is_not_passed_over() {
    let home = summarised();
    let away = home.dir.path().join("unplugged");
    let settings = home.dir.path().join("claude/settings.json");
    fs::write(settings, json!({"autoMemoryDirectory": away}).to_string()).unwrap();
    let args = ["delete", "--chat", "s1", "--yes"];
    let text = unfinished(&run(&home, &args));
    assert!(text.contains("unplugged"), "{text}");
    assert_eq!(sessions(&home, "s1"), 0);
    assert_eq!(entries(&chats_file(&home)), 1);
    fs::create_dir(&away).unwrap();
    ok(&home, &args);
}

#[test]
fn a_project_that_never_had_a_memory_folder_is_no_problem() {
    let home = Home::new();
    home.chat("s1", &[prompt("hello")]);
    assert!(!home.memory().exists());
    let text = ok(&home, &["delete", "--chat", "s1", "--yes"]);
    assert!(text.contains("Deleted."), "{text}");
}

#[test]
fn a_note_delete_cut_off_after_the_file_went_is_finished() {
    let home = summarised();
    let note = id(&home, "decision", "separator");
    let args = ["delete", note.as_str(), "--yes"];
    let holding = "SELECT count(*) FROM summaries WHERE reply LIKE '%semicolons%'";
    assert!(home.number(holding) > 0);
    let notes = home.notes().len();
    let out = home
        .command(&args)
        .env("RUSTY_MEM_TEST_CRASH", "1")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(home.notes().len(), notes - 1);
    assert!(home.number(holding) > 0);
    // Another command notices the file has gone; the delete can still be finished.
    ok(&home, &["list"]);
    let text = ok(&home, &args);
    assert!(text.contains("Deleted."), "{text}");
    assert_eq!(home.number(holding), 0);
    let text = ok(&home, &args);
    assert!(text.contains("already deleted"), "{text}");
}
