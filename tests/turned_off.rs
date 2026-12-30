//! What is kept, and what is never sent, when summaries or Rusty-Mem are off for a while.

use std::fs;

use serde_json::json;

mod common;
use common::*;

/// A chat whose summary failed while summaries were on, and so is still waiting.
fn waiting() -> Home {
    let home = Home::new();
    home.hook("Stop", "first");
    home.chat("s1", &chat_lines());
    assert_eq!(home.summarise(&[("FAKE_CLAUDE_MODE", "schema")]), 0);
    home.config(json!({"model": "none"}));
    home.hook("Stop", "first");
    home
}

/// Turns summaries on again and runs whatever is then due.
fn on_again(home: &Home) -> usize {
    home.config(json!({}));
    home.hook("Stop", "first");
    home.make_due();
    home.good()
}

#[test]
fn turning_the_model_off_and_on_keeps_a_chat_that_is_waiting() {
    let home = waiting();
    assert_eq!(on_again(&home), 1);
    assert!(home.input(1).contains("semicolons"));
}

#[test]
fn nothing_said_while_off_is_sent_with_a_chat_that_is_waiting() {
    let home = waiting();
    home.say("s1", "-1 minute", &[prompt("said while off")]);
    home.hook("Stop", "s1");
    assert_eq!(on_again(&home), 0);
    assert_eq!(home.asked(), 1);
}

#[test]
fn hooks_put_back_by_hand_work_again_after_install() {
    let home = Home::new();
    let settings = home.dir.path().join("claude/settings.json");
    let run = |command: &str| {
        let output = home.command(&[command]).output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    run("install");
    let kept = fs::read(&settings).unwrap();
    assert!(!run("status").contains("marked as uninstalled"));
    run("uninstall");
    fs::write(&settings, kept).unwrap();
    // The hooks are there, and do nothing: `status` says why.
    let said = run("status");
    assert!(said.contains("marked as uninstalled"), "{said}");
    run("install");
    assert!(!run("status").contains("marked as uninstalled"));
    home.say("s1", "-1 minute", &chat_lines());
    home.hook("Stop", "s1");
    assert_eq!(home.number("SELECT count(*) FROM records"), 5);
}
