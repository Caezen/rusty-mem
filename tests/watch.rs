//! The MCP helper's timer, which covers one very long turn with no `Stop`.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

mod common;
use common::*;
use rusty_mem::project::folder_key;

struct Helper {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn mcp(home: &Home, every: &str) -> Command {
    let mut command = home.command(&["mcp"]);
    command
        .env("RUSTY_MEM_TEST_WATCH_MS", every)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

impl Helper {
    fn run(mut command: Command) -> Helper {
        let mut child = command.spawn().unwrap();
        Helper {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }

    fn start(home: &Home, every: &str) -> Helper {
        Helper::run(mcp(home, every))
    }

    fn ping(&mut self) {
        let input = self.input.as_mut().unwrap();
        writeln!(input, r#"{{"jsonrpc":"2.0","id":1,"method":"ping"}}"#).unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], 1, "{line}");
    }
}

/// A home that has seen one hook, so that what is written next is captured.
fn started() -> Home {
    let home = Home::new();
    home.hooks_on();
    home.hook("Stop", "first");
    home
}

fn records(home: &Home) -> i64 {
    home.number("SELECT count(*) FROM records")
}

#[test]
fn a_long_turn_with_no_stop_is_summarised() {
    let home = started();
    // Found by the profile's own folder, as Claude Code gives it.
    let mut command = mcp(&home, "200");
    command.env_remove("RUSTY_MEM_PROJECTS_DIR");
    let mut helper = Helper::run(command);
    home.say("s1", "-1 minute", &big_lines());
    home.wait_for_summary(1);
    helper.ping();
    assert_eq!(records(&home), 11);
    // Nothing further is asked for what has not changed.
    thread::sleep(Duration::from_secs(1));
    assert_eq!(home.calls().len(), 1);
    assert_eq!(home.log(), "");
}

#[test]
fn two_helpers_do_the_work_once() {
    let home = started();
    let _one = Helper::start(&home, "300");
    let _other = Helper::start(&home, "300");
    home.say("s1", "-1 minute", &big_lines());
    home.wait_for_summary(1);
    thread::sleep(Duration::from_secs(1));
    assert_eq!(home.calls().len(), 1);
    assert_eq!(records(&home), 11);
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 1);
    assert_eq!(home.log(), "");
}

#[test]
fn stdout_holds_only_protocol_lines() {
    let home = started();
    let mut helper = Helper::start(&home, "200");
    home.say("s1", "-1 minute", &big_lines());
    home.wait_for_summary(1);
    helper.ping();
    drop(helper.input.take());
    let mut rest = String::new();
    helper.output.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "");
    assert!(helper.child.wait().unwrap().success());
}

#[test]
fn killing_the_chat_after_a_checkpoint_keeps_the_summary() {
    let home = started();
    let mut command = mcp(&home, "200");
    // `claude` answers only once the helper is gone.
    command.env("FAKE_CLAUDE_MODE", "wait");
    let mut helper = Helper::run(command);
    home.say("s1", "-1 minute", &big_lines());
    wait_until("not asked", || home.calls().len() == 1);
    helper.child.kill().unwrap();
    helper.child.wait().unwrap();
    std::fs::write(format!("{}.go", home.call_log().display()), "").unwrap();
    home.wait_for_summary(1);
    assert_eq!(
        home.number("SELECT count(*) FROM summaries WHERE written"),
        1
    );
}

#[test]
fn the_end_of_stdin_gets_a_last_look() {
    let home = started();
    // Far too long for the timer to have a part in it.
    let mut helper = Helper::start(&home, "600000");
    helper.ping();
    home.say("s1", "-1 minute", &big_lines());
    drop(helper.input.take());
    assert!(helper.child.wait().unwrap().success());
    home.wait_for_summary(1);
    assert_eq!(records(&home), 11);
}

/// The helper is left well alone for long enough to have looked several times.
fn looks_at_nothing(home: &Home, command: Command) {
    let helper = Helper::run(command);
    home.say("s1", "-1 minute", &big_lines());
    thread::sleep(Duration::from_secs(1));
    drop(helper);
    assert_eq!(records(home), 0);
    assert!(home.calls().is_empty());
}

#[test]
fn a_helper_of_our_own_claude_does_nothing() {
    let home = started();
    let mut command = mcp(&home, "200");
    command.env("RUSTY_MEM_CHILD", "1");
    looks_at_nothing(&home, command);
}

#[test]
fn turned_off_the_helper_does_nothing() {
    for off in [json!({"as_it_goes": false}), json!({"model": "none"})] {
        let home = started();
        home.config(off);
        looks_at_nothing(&home, mcp(&home, "200"));
    }
}

#[test]
fn a_helper_left_running_after_uninstall_does_nothing() {
    let home = started();
    let gone = home.command(&["uninstall"]).output().unwrap();
    assert!(gone.status.success(), "{gone:?}");
    // Hooks put back by hand: the record of the uninstall still holds.
    home.hooks_on();
    looks_at_nothing(&home, mcp(&home, "200"));
}

#[test]
fn installed_again_the_helper_looks_again() {
    let home = started();
    for command in ["uninstall", "install"] {
        let done = home.command(&[command]).output().unwrap();
        assert!(done.status.success(), "{done:?}");
    }
    let _helper = Helper::start(&home, "200");
    home.say("s1", "-1 minute", &big_lines());
    // `install` asked things of `claude` too, so it is the summary that is waited for.
    wait_until("no summary", || {
        home.number("SELECT count(*) FROM summaries WHERE written") == 1
    });
}

#[test]
fn chats_of_our_own_claude_are_never_captured() {
    let home = started();
    // Where Claude Code would keep the chats of a `claude -p` run from the data folder.
    let run = home.data().join("claude-run").join("empty");
    let name: String = run
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let own = home.projects().join(name);
    std::fs::create_dir_all(&own).unwrap();
    home.say("s1", "-1 minute", &big_lines());
    std::fs::rename(home.transcript("s1"), own.join("s1.jsonl")).unwrap();
    let _helper = Helper::start(&home, "200");
    thread::sleep(Duration::from_secs(1));
    assert_eq!(records(&home), 0);
}

#[test]
fn a_helper_makes_no_data_folder() {
    let home = Home::new();
    let _helper = Helper::start(&home, "200");
    home.say("s1", "-1 minute", &big_lines());
    thread::sleep(Duration::from_secs(1));
    assert!(!home.data().join("rusty-mem.db").exists());
}

#[test]
fn a_helper_passes_over_an_excluded_chat() {
    let home = started();
    home.config(json!({ "exclude_projects": [home.work()] }));
    looks_at_nothing(&home, mcp(&home, "200"));
}

#[test]
fn with_hooks_off_the_helper_does_nothing() {
    for settings in [
        r#"{"disableAllHooks": true, "hooks": {"Stop": [{"hooks":
        [{"type": "command", "command": "rusty-mem", "args": ["hook", "Stop"]}]}]}}"#,
        "{}",
        "{",
    ] {
        let home = started();
        std::fs::write(home.dir.path().join("claude/settings.json"), settings).unwrap();
        looks_at_nothing(&home, mcp(&home, "200"));
        // Nor does the last look, taken as stdin ends.
        let mut helper = Helper::start(&home, "600000");
        helper.ping();
        drop(helper.input.take());
        assert!(helper.child.wait().unwrap().success());
        thread::sleep(Duration::from_secs(1));
        assert_eq!((records(&home), home.calls().len()), (0, 0), "{settings}");
    }
}

#[test]
fn an_idle_chat_is_summarised_without_anything_new() {
    let home = started();
    home.config(json!({"as_it_goes": false}));
    home.say("s1", "-20 minutes", &chat_lines());
    home.hook("Stop", "s1");
    home.config(json!({}));
    home.leave_alone("s1");
    assert_eq!(home.calls().len(), 0);
    let _helper = Helper::start(&home, "200");
    home.wait_for_summary(1);
}

#[test]
fn a_helper_waits_while_another_has_the_turn() {
    let home = started();
    let key = format!("checked:{}", folder_key(&home.projects()));
    // Another helper's turn: ours is refused however late either of them runs, as the
    // database passes over its claim.
    let other = home.database();
    other
        .execute_batch(&format!(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('{key}', 0);
             CREATE TRIGGER taken BEFORE UPDATE ON meta WHEN new.key = '{key}'
             BEGIN SELECT RAISE(IGNORE); END;",
            key = key.replace('\'', "''"),
        ))
        .unwrap();
    let _helper = Helper::start(&home, "200");
    home.say("s1", "-1 minute", &big_lines());
    thread::sleep(Duration::from_secs(1));
    assert_eq!(records(&home), 0);
    other.execute_batch("DROP TRIGGER taken").unwrap();
    // Left to itself, it takes its turn.
    home.wait_for_summary(1);
}
