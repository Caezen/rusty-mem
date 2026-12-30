//! Installing again, removing and looking after `install`, in temporary folders only.

use std::fs;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

mod common;
mod setup;
use common::*;
use setup::*;

#[test]
fn chats_from_the_gap_are_not_sent_to_the_model() {
    let home = Home::new();
    ok(&home, &["install"]);
    home.chat("old", &chat_lines());
    ok(&home, &["uninstall"]);
    // Switched off: the old chat goes on and another is had.
    home.write("old", None, &chat_lines());
    home.write("gap", None, &chat_lines());
    home.leave_alone("old");
    home.leave_alone("gap");
    ok(&home, &["install"]);
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
    assert_eq!(home.good(), 0);
    assert!(home.calls().iter().all(|call| call["args"][0] == "mcp"));
    assert_eq!(home.number("SELECT count(*) FROM records"), 5);
    // What happens from now on is captured.
    home.write("gap", None, &[prompt("After switching on again")]);
    home.hook("Stop", "gap");
    assert_eq!(home.number("SELECT count(*) FROM records"), 6);

    // Installing over an installed copy leaves what is waiting.
    home.chat("new", &chat_lines());
    ok(&home, &["install"]);
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 1);
}

/// The same program run for a second Claude Code profile.
fn other_profile(home: &Home, args: &[&str]) -> Output {
    let other = home.dir.path().join("work-profile");
    command(home, args)
        .env("CLAUDE_CONFIG_DIR", &other)
        .env("RUSTY_MEM_PROJECTS_DIR", other.join("projects"))
        .output()
        .unwrap()
}

#[test]
fn another_profile_keeps_the_program_and_data() {
    let home = Home::new();
    ok(&home, &["install"]);
    assert!(other_profile(&home, &["install"]).status.success());
    let other = home.dir.path().join("work-profile").display().to_string();

    let before = fs::read(settings(&home)).unwrap();
    let output = run(&home, &["uninstall", "--delete-data"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(said(&output).contains(&other), "{output:?}");
    assert_eq!(fs::read(settings(&home)).unwrap(), before);
    assert!(program(&home).exists());

    let text = ok(&home, &["uninstall"]);
    assert!(text.contains(&other), "{text}");
    assert!(ours(&home).is_empty());
    assert_eq!(server(&home), Value::Null);
    assert!(program(&home).exists(), "{text}");

    let output = other_profile(&home, &["uninstall", "--delete-data"]);
    assert!(output.status.success(), "{output:?}");
    assert!(!program(&home).exists(), "{output:?}");
    assert!(!home.data().join("rusty-mem.db").exists());
}

#[test]
fn the_installed_program_can_remove_itself() {
    let home = Home::new();
    ok(&home, &["install"]);
    let text = uninstall_itself(&home, 0);
    assert!(!program(&home).exists(), "{text}");
    assert!(!bin(&home).exists(), "{text}");
    assert!(ours(&home).is_empty());
    assert!(!text.contains("Claude Code is closed"), "{text}");
}

/// The installed copy, with the same temporary folders as `command` gives.
fn installed(home: &Home, args: &[&str]) -> Command {
    let mut own = Command::new(program(home));
    own.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (name, value) in command(home, args).get_envs() {
        match value {
            Some(value) => own.env(name, value),
            None => own.env_remove(name),
        };
    }
    own
}

fn uninstall_itself(home: &Home, code: i32) -> String {
    let child = start(&mut installed(home, &["uninstall"]));
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    said(&output)
}

#[cfg(windows)]
#[test]
fn a_program_that_cannot_be_moved_is_reported() {
    let home = Home::new();
    ok(&home, &["install"]);
    let mut own = installed(&home, &["uninstall"]);
    // Nothing can be moved into a temporary folder that is a file.
    fs::remove_dir_all(temporary(&home)).unwrap();
    fs::write(temporary(&home), "").unwrap();
    let output = own.output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(program(&home).exists());
    assert!(ours(&home).is_empty(), "{output:?}");
    assert!(said(&output).contains("os error"), "{output:?}");
}

#[test]
fn the_undo_command_works_in_each_shell() {
    let home = Home::new();
    let text = ok(&home, &["install"]);
    let program = program(&home).display().to_string();
    assert!(text.contains(&format!("\"{program}\" uninstall")), "{text}");
    let powershell = format!("& '{program}' uninstall");
    assert_eq!(text.contains(&powershell), cfg!(windows), "{text}");
}

#[test]
fn status_says_why_the_settings_cannot_be_read() {
    let home = Home::new();
    ok(&home, &["install"]);
    fs::write(settings(&home), "{\"model\": \"a\", \"model\": \"b\"}").unwrap();
    let (code, value) = status(&home);
    assert_eq!(code, 1, "{value}");
    let attention = value["attention"].to_string();
    assert!(attention.contains("twice"), "{attention}");
    assert!(
        !attention.contains("Hooks are not installed"),
        "{attention}"
    );
    assert_eq!(value["hooks"]["installed"], Value::Null);
    assert_eq!(value["hooks"]["missing"], json!([]));
    let text = said(&run(&home, &["status"]));
    assert!(text.contains("Hooks: unknown"), "{text}");
}

#[test]
fn hooks_switched_off_are_reported() {
    let home = Home::new();
    fs::write(settings(&home), "{\"disableAllHooks\": true}").unwrap();
    let text = ok(&home, &["install"]);
    assert!(text.contains("disableAllHooks"), "{text}");
    let (code, value) = status(&home);
    assert_eq!(code, 1, "{value}");
    assert!(value["attention"].to_string().contains("disableAllHooks"));
}

#[test]
fn settings_keep_their_numbers_and_indentation() {
    for theirs in [
        "{\n\t\"big\": 123456789012345678901234567890,\n\t\"fine\": 1.10,\n\t\"env\": {\n\t\t\"A\": \"1\"\n\t}\n}\n",
        "{\n    \"big\": 1e+400,\n    \"env\": {\n        \"A\": \"1\"\n    }\n}",
        "{\"big\":-0.100,\"env\":{\"A\":\"  two  spaces\"}}\n",
    ] {
        let home = Home::new();
        fs::write(settings(&home), theirs).unwrap();
        ok(&home, &["install"]);
        let installed = fs::read_to_string(settings(&home)).unwrap();
        assert_eq!(ours(&home).len(), 5, "{installed}");
        match theirs.lines().count() {
            1 => assert_eq!(installed.lines().count(), 1, "{installed}"),
            _ => {
                let indent = theirs.lines().nth(1).unwrap();
                let indent = &indent[..indent.len() - indent.trim_start().len()];
                let second = installed.lines().nth(1).unwrap();
                assert!(second.starts_with(&format!("{indent}\"")), "{installed}");
            }
        }
        ok(&home, &["uninstall"]);
        assert_eq!(fs::read_to_string(settings(&home)).unwrap(), theirs);
    }
}

#[test]
fn a_key_given_twice_is_refused() {
    for (theirs, key) in [
        ("{\"model\": \"a\", \"model\": \"b\"}", "model"),
        ("{\"env\": {\"A\": \"1\", \"\\u0041\": \"2\"}}", "A"),
        ("{\"x\": [{\"q\\\"\": 1, \"q\\\"\": 2}]}", "q"),
    ] {
        let home = Home::new();
        fs::write(settings(&home), theirs).unwrap();
        let output = run(&home, &["install"]);
        assert!(!output.status.success(), "{theirs}: {output:?}");
        let said = said(&output);
        assert!(said.contains("twice") && said.contains(key), "{said}");
        assert_eq!(fs::read_to_string(settings(&home)).unwrap(), theirs);
    }
    // The same key in different objects, or as a value, is as usual.
    let home = Home::new();
    let fine = "{\"a\": {\"a\": \"a\"}, \"b\": [{\"a\": 1}, {\"a\": 2}, \"a\", \"a\"]}";
    fs::write(settings(&home), fine).unwrap();
    ok(&home, &["install"]);
}

fn removals(home: &Home) -> usize {
    let calls = home.calls();
    calls
        .iter()
        .filter(|call| call["args"][1] == "remove")
        .count()
}

#[test]
fn an_mcp_entry_that_cannot_be_read_is_left_to_the_user() {
    let home = Home::new();
    ok(&home, &["install"]);
    let removed = removals(&home);
    fs::write(claude(&home).join(".claude.json"), "{ half").unwrap();
    let output = run(&home, &["uninstall"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let wanted = "claude mcp remove --scope user rusty-mem";
    assert!(said(&output).contains(wanted), "{output:?}");
    assert_eq!(removals(&home), removed);
}

#[test]
fn someone_elses_mcp_server_of_the_same_name_is_left() {
    let home = Home::new();
    ok(&home, &["install"]);
    let removed = removals(&home);
    let theirs = json!({"mcpServers": {"rusty-mem": {"command": "/opt/other", "args": []}}});
    fs::write(claude(&home).join(".claude.json"), theirs.to_string()).unwrap();
    let text = ok(&home, &["uninstall"]);
    assert!(text.contains("/opt/other"), "{text}");
    assert_eq!(removals(&home), removed);
    assert_eq!(server(&home)["command"], "/opt/other");
}

#[test]
fn a_failure_to_delete_data_still_says_what_was_done() {
    let home = Home::new();
    ok(&home, &["install"]);
    let log = home.data().join("rusty-mem.log");
    let _ = fs::remove_file(&log);
    // A folder cannot be deleted as a file.
    fs::create_dir(&log).unwrap();
    let output = run(&home, &["uninstall", "--delete-data"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let said = said(&output);
    assert!(said.contains("Remove the hooks"), "{said}");
    assert!(said.contains("rusty-mem.log"), "{said}");
}

#[test]
fn a_folder_that_was_there_is_left() {
    let home = Home::new();
    fs::create_dir(bin(&home)).unwrap();
    ok(&home, &["install"]);
    ok(&home, &["install"]);
    ok(&home, &["uninstall"]);
    assert!(bin(&home).is_dir());

    let home = Home::new();
    ok(&home, &["install"]);
    ok(&home, &["install"]);
    ok(&home, &["uninstall"]);
    assert!(!bin(&home).exists());
}

#[test]
fn status_names_a_program_that_is_not_there() {
    let home = Home::new();
    ok(&home, &["install"]);
    fs::remove_file(program(&home)).unwrap();
    let (code, value) = status(&home);
    assert_eq!(code, 1, "{value}");
    let attention = value["attention"].to_string();
    for part in ["The program is missing", "hooks name", "MCP server names"] {
        assert!(attention.contains(part), "{part}: {attention}");
    }
}

#[test]
fn a_claude_without_exec_hooks_is_refused() {
    let home = Home::new();
    let output = command(&home, &["install"])
        .env("FAKE_CLAUDE_VERSION", "2.1.138")
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(said(&output).contains("2.1.139"), "{output:?}");
    assert!(!program(&home).exists() && !settings(&home).exists());
    let output = command(&home, &["install"])
        .env("FAKE_CLAUDE_VERSION", "2.1.139")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn status_names_the_one_hook_that_is_not_there() {
    let home = Home::new();
    ok(&home, &["install"]);
    // As 0.1.0 left the settings, before there was a hook on reading a file.
    let mut value = read_json(&settings(&home));
    value["hooks"].as_object_mut().unwrap().remove("PreToolUse");
    fs::write(settings(&home), value.to_string()).unwrap();
    let (code, value) = status(&home);
    assert_eq!(code, 1, "{value}");
    let attention = value["attention"].to_string();
    assert!(
        attention.contains("PreToolUse hook is not installed"),
        "{attention}"
    );
    assert!(
        !attention.contains("Hooks are not installed"),
        "{attention}"
    );
}
