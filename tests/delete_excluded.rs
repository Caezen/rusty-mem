//! `delete --excluded`: what is already stored from folders that are now excluded.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;

mod common;
mod deleting;
use common::*;
use deleting::*;

/// Three chats summarised into one chat file: `s1` in a folder to be excluded, `s2` in the
/// usual one, and `s3` one of claude-mem's own.
fn three_chats() -> (Home, PathBuf) {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    let secret = home.dir.path().join("secret");
    let observer = home.dir.path().join(".claude-mem/observer-sessions/1");
    for (session, folder) in [("s1", Some(&secret)), ("s2", None), ("s3", Some(&observer))] {
        let mut lines = chat_lines();
        if let Some(folder) = folder {
            fs::create_dir_all(folder).unwrap();
            lines.push(prompt(&format!("The {WORD} of {session}")));
            for line in &mut lines {
                line["cwd"] = json!(folder);
            }
        }
        // `s3` predates the rule that leaves it out, so it is captured from elsewhere and
        // then given its folder.
        if session == "s3" {
            for line in &mut lines {
                line.as_object_mut().unwrap().remove("cwd");
            }
        }
        home.chat(session, &lines);
        assert_eq!(home.good(), 1, "{session}");
        if session == "s3" {
            home.database()
                .execute(
                    "UPDATE sessions SET cwd = ?1 WHERE session_id = 's3'",
                    [observer.to_str().unwrap()],
                )
                .unwrap();
        }
    }
    (home, secret)
}

fn exclude(home: &Home, folder: &Path) {
    home.config(json!({ "exclude_projects": [folder] }));
}

fn chats(home: &Home) -> String {
    home.database()
        .query_row("SELECT group_concat(session_id) FROM sessions", [], |r| {
            r.get(0)
        })
        .unwrap()
}

#[test]
fn a_dry_run_shows_and_deletes_nothing() {
    let (home, secret) = three_chats();
    exclude(&home, &secret);
    let before = records(&home);
    let text = ok(&home, &["delete", "--excluded", "--dry-run"]);
    assert!(text.contains("2 chats"), "{text}");
    assert!(
        text.contains("secret") && text.contains("observer-sessions"),
        "{text}"
    );
    assert!(text.contains("2 entries in "), "{text}");
    assert!(text.contains("Dry run: nothing was deleted."), "{text}");
    assert!(text.contains("delete --chat"), "{text}");
    assert_eq!(records(&home), before);
    assert_eq!(entries(&chats_file(&home)), 3);
    // Without a terminal to ask at, nothing goes.
    let out = run(&home, &["delete", "--excluded"]);
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(records(&home), before);
}

#[test]
fn excluded_chats_are_deleted_and_stay_deleted() {
    let (home, secret) = three_chats();
    exclude(&home, &secret);
    let out = answer(&home, &["delete", "--excluded"], "y\n");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(chats(&home), "s2");
    assert_eq!(records(&home), 5);
    assert_eq!(entries(&chats_file(&home)), 1);
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
    let again = ok(&home, &["delete", "--excluded", "--yes"]);
    assert!(again.contains("Nothing left to delete."), "{again}");
    home.config(json!({}));
    read_again(&home, "s1");
    assert_eq!(records(&home), 5);
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
}

#[test]
fn a_chat_file_that_cannot_be_changed_is_finished_by_the_same_command() {
    let (home, secret) = three_chats();
    exclude(&home, &secret);
    let file = chats_file(&home);
    let held = pin(&file);
    unfinished(&run(&home, &["delete", "--excluded", "--yes"]));
    assert_eq!(chats(&home), "s2");
    assert_eq!(entries(&file), 3);
    drop(held);
    ok(&home, &["delete", "--excluded", "--yes"]);
    assert_eq!(entries(&file), 1);
}

#[test]
fn a_config_that_cannot_be_understood_deletes_nothing() {
    let (home, _) = three_chats();
    home.config(json!({ "exclude_projects": "secret" }));
    let out = run(&home, &["delete", "--excluded", "--yes"]);
    assert!(!out.status.success(), "{out:?}");
    assert!(said(&out).contains("nothing was deleted"), "{}", said(&out));
    assert_eq!(chats(&home), "s1,s2,s3");
}
