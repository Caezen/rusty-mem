//! Folders, tools and commands the user has excluded, the chats other memory tools run for
//! themselves, and a `config.json` that does not say clearly what to exclude.
//! long-file: ok, one case for each way an excluded chat could get in.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

mod common;
mod deleting;
use common::*;
use deleting::{WORD, held, records};

/// A home that has seen one hook, so that what is written next is captured.
fn started() -> Home {
    let home = Home::new();
    home.hook("Stop", "first");
    home
}

/// `lines`, said in `folder`.
fn within(folder: &Path, lines: &[Value]) -> Vec<Value> {
    fs::create_dir_all(folder).unwrap();
    lines
        .iter()
        .map(|line| {
            let mut line = line.clone();
            line["cwd"] = json!(folder);
            line
        })
        .collect()
}

fn exclude(home: &Home, folders: &[String]) {
    home.config(json!({ "exclude_projects": folders }));
}

fn work(home: &Home) -> String {
    home.work().to_string_lossy().into_owned()
}

fn said(home: &Home, session: &str) {
    let lines = [prompt(&format!("Look for the {WORD}")), reply("Looking.")];
    let lines: Vec<Value> = lines.into_iter().chain(chat_lines()).collect();
    home.say(session, "-1 hour", &lines);
}

fn nothing_kept(home: &Home) {
    assert_eq!(records(home), 0);
    assert_eq!(home.number("SELECT count(*) FROM sessions"), 0);
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
    assert!(home.calls().is_empty());
}

fn status(home: &Home) -> String {
    let out = home.command(&["status"]).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

fn check(home: &Home) {
    let out = home
        .command(&["check", "--projects"])
        .arg(home.projects())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn an_excluded_chat_passes_every_hook_unrecorded() {
    let home = started();
    exclude(&home, &[work(&home)]);
    said(&home, "s1");
    for event in ["SessionStart", "Stop", "PreCompact", "SessionEnd"] {
        assert_eq!(home.hook(event, "s1"), "", "{event}");
    }
    nothing_kept(&home);
}

#[test]
fn an_excluded_chat_gets_no_context() {
    let home = started();
    fs::create_dir_all(home.memory()).unwrap();
    home.chat("s0", &chat_lines());
    assert_eq!(home.good(), 1);
    said(&home, "s1");
    assert!(
        home.hook("SessionStart", "s2")
            .contains("Added a CSV export")
    );
    exclude(&home, &[work(&home)]);
    assert_eq!(home.hook("SessionStart", "s2"), "");
    assert_eq!(home.hook("SessionStart", "s1"), "");
}

#[test]
fn sweeps_and_looks_pass_over_an_excluded_chat() {
    let home = started();
    exclude(&home, &[work(&home)]);
    said(&home, "s1");
    home.leave_alone("s1");
    assert_eq!(home.good(), 0);
    check(&home);
    nothing_kept(&home);
    // Its file counts as read, so it is not gone through again.
    let length = fs::metadata(home.transcript("s1")).unwrap().len();
    assert_eq!(
        home.number("SELECT offset FROM sources WHERE path LIKE '%s1.jsonl'"),
        length as i64
    );
}

#[test]
fn what_was_said_while_excluded_is_never_picked_up() {
    let home = started();
    exclude(&home, &[work(&home)]);
    said(&home, "s1");
    home.hook("Stop", "s1");
    home.config(json!({}));
    home.database()
        .execute("DELETE FROM meta WHERE key LIKE 'swept:%'", [])
        .unwrap();
    home.leave_alone("s1");
    home.hook("Stop", "s1");
    nothing_kept(&home);
    // A resumed chat starts with copies of the old lines, under another session ID.
    fs::copy(home.transcript("s1"), home.transcript("s2")).unwrap();
    home.hook("Stop", "s2");
    assert_eq!(records(&home), 0);
    home.say(
        "s1",
        "-1 minute",
        &[prompt("Said after the exclusion went")],
    );
    home.hook("Stop", "s1");
    assert_eq!(records(&home), 1);
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
}

#[test]
fn subfolders_are_excluded_and_longer_names_are_not() {
    let home = started();
    exclude(&home, &[work(&home)]);
    let below = home.work().join("src/deep");
    let beside = home.dir.path().join("work-other");
    home.say("s1", "-1 minute", &within(&below, &[prompt("below")]));
    home.say("s2", "-1 minute", &within(&beside, &[prompt("beside")]));
    home.hook("Stop", "s1");
    home.hook("Stop", "s2");
    let kept: String = home
        .database()
        .query_row("SELECT group_concat(text) FROM records", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, "beside");
}

#[test]
fn wildcards_home_and_either_slash() {
    let root = |home: &Home| home.dir.path().to_string_lossy().into_owned();
    let cases: [(&str, &str, bool); 9] = [
        ("{root}/clients/*", "clients/acme", true),
        ("{root}/clients/*", "clients/acme/app", true),
        ("{root}/clients/*", "clients", false),
        ("{root}/cli*/acme", "clients/acme", true),
        ("{root}/*/secret", "a/b/secret", false),
        ("{root}/**/secret", "a/b/secret", true),
        ("**/secret", "a/secret/below", true),
        ("~/diary", "home/diary/2026", true),
        ("{root}\\back\\", "back/below", cfg!(windows)),
    ];
    for (pattern, folder, excluded) in cases {
        let home = started();
        let pattern = pattern.replace("{root}", &root(&home));
        exclude(&home, std::slice::from_ref(&pattern));
        let folder = home.dir.path().join(folder);
        home.say("s1", "-1 minute", &within(&folder, &[prompt("hello")]));
        let user = home.dir.path().join("home");
        let user = user.to_str().unwrap();
        home.hook_with("Stop", "s1", &[("HOME", user), ("USERPROFILE", user)]);
        assert_eq!(records(&home) == 0, excluded, "{pattern} {folder:?}");
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn folders_are_matched_in_any_case() {
    let home = started();
    exclude(&home, &[work(&home).to_uppercase().replace('\\', "/")]);
    said(&home, "s1");
    home.hook("Stop", "s1");
    nothing_kept(&home);
}

#[test]
fn lines_said_in_an_excluded_folder_are_left_out() {
    let home = started();
    let private = home.work().join("private");
    exclude(&home, &[private.to_string_lossy().into_owned()]);
    home.say("s1", "-1 minute", &[prompt("before")]);
    let lines = [prompt(WORD), reply(WORD)];
    home.say("s1", "-1 minute", &within(&private, &lines));
    home.say("s1", "-1 minute", &[prompt("after")]);
    home.hook("Stop", "s1");
    assert_eq!(records(&home), 2);
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
}

#[test]
fn a_chat_captured_before_it_was_excluded_is_not_summarised() {
    let home = started();
    fs::create_dir_all(home.memory()).unwrap();
    home.chat("s1", &chat_lines());
    exclude(&home, &[work(&home)]);
    assert_eq!(home.good(), 0);
    home.hook("SessionEnd", "s1");
    home.say("s1", "-20 minutes", &big_lines());
    home.hook("Stop", "s1");
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
    assert!(home.calls().is_empty());
}

#[test]
fn excluded_tools_and_commands_are_not_recorded() {
    let home = started();
    home.config(json!({ "exclude_tools": ["mcp__mail__*", "Read"],
        "exclude_commands": ["vault *", "*--token*"] }));
    let tool = |name: &str, input: Value| {
        json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": name, "input": input}]}})
    };
    let command = |text: String| tool("Bash", json!({ "command": text }));
    home.say(
        "s1",
        "-1 minute",
        &[
            tool("mcp__mail__send", json!({ "path": WORD })),
            tool("Read", json!({ "file_path": WORD })),
            command(format!("vault read {WORD}")),
            tool(
                "PowerShell",
                json!({ "command": format!("x\nrun --TOKEN {WORD}") }),
            ),
            command(format!("{}vault --token={WORD}", "a ".repeat(400))),
            command("echo vault".to_string()),
            tool("mcp__calendar__list", json!({})),
        ],
    );
    home.hook("Stop", "s1");
    assert_eq!(records(&home), 2);
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
}

#[test]
fn chats_other_memory_tools_run_are_never_captured() {
    let home = started();
    let observer = home
        .dir
        .path()
        .join("home/.claude-mem/observer-sessions/12");
    let moved = home.dir.path().join("elsewhere");
    let other = home.dir.path().join("home/.claude-mem/notes");
    home.say("s1", "-1 minute", &within(&observer, &[prompt(WORD)]));
    home.say(
        "s2",
        "-1 minute",
        &within(&moved.join("observer-sessions/3"), &[prompt(WORD)]),
    );
    home.say("s3", "-1 minute", &within(&other, &[prompt("mine")]));
    let envs = [("CLAUDE_MEM_DATA_DIR", moved.to_str().unwrap())];
    for session in ["s1", "s2", "s3"] {
        assert_eq!(home.hook_with("SessionStart", session, &envs), "");
    }
    assert_eq!(records(&home), 1);
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
}

#[test]
fn a_config_that_cannot_be_understood_captures_nothing() {
    let bad = [
        "{ not json".to_string(),
        json!({"exclude_projects": "/work"}).to_string(),
        json!({"exclude_projects": [1]}).to_string(),
        json!({"exclude_projects": ["relative/folder"]}).to_string(),
        json!({"exclude_projects": [""]}).to_string(),
        json!({"exclude_tools": {}}).to_string(),
        json!({"exclude_commands": [null]}).to_string(),
        json!({"exclude_project": ["/work"]}).to_string(),
        json!({"exclude_commands": ["x".repeat(5000)]}).to_string(),
        json!({"Exclude_Everything": true}).to_string(),
    ];
    for text in bad {
        let home = started();
        home.say("s0", "-1 minute", &[prompt("Earlier")]);
        home.hook("Stop", "s0");
        fs::write(home.data().join("config.json"), &text).unwrap();
        said(&home, "s1");
        for event in ["SessionStart", "Stop", "PreCompact", "SessionEnd"] {
            assert_eq!(home.hook(event, "s1"), "", "{event} {text}");
        }
        home.leave_alone("s1");
        check(&home);
        assert_eq!(home.summarise(&[]), 0, "{text}");
        assert_eq!(records(&home), 1, "{text}");
        assert!(home.calls().is_empty(), "{text}");
        let status = status(&home);
        assert!(status.contains("Nothing is captured"), "{text}: {status}");
        assert!(home.log().contains("config.json"), "{text}");
        // Put right, what was not excluded is captured after all.
        home.config(json!({}));
        home.hook("Stop", "s1");
        assert_eq!(records(&home), 8, "{text}");
    }
}

/// A link to a folder that needs no rights to make.
fn link(target: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    #[cfg(windows)]
    {
        // `mklink` reads a `/` as the start of a switch.
        let native = |path: &Path| path.to_string_lossy().replace('/', "\\");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([native(at), native(target)])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

#[test]
fn a_path_through_a_link_excludes_what_it_leads_to() {
    for pattern in ["shortcut", "shortcut/*/app", "shortcut/not-made-yet"] {
        let home = started();
        let real = home.dir.path().join("real");
        fs::create_dir_all(real.join("a")).unwrap();
        link(&real, &home.dir.path().join("shortcut"));
        let written = home.dir.path().join(pattern);
        exclude(&home, &[written.to_string_lossy().into_owned()]);
        let folder = match pattern {
            "shortcut" => real.clone(),
            "shortcut/not-made-yet" => real.join("not-made-yet"),
            _ => real.join("a/app"),
        };
        home.say("s1", "-1 minute", &within(&folder, &[prompt(WORD)]));
        home.hook("Stop", "s1");
        assert_eq!(records(&home), 0, "{pattern}");
    }
}

#[test]
fn names_in_any_case_and_folders_with_spaces_around_are_read() {
    let home = started();
    home.config(json!({"Exclude_Projects": [format!("  {} ", work(&home))],
        "EXCLUDE_TOOLS": ["Read "]}));
    said(&home, "s1");
    home.hook("Stop", "s1");
    nothing_kept(&home);
    assert!(!status(&home).contains("Nothing is captured"));
}

#[test]
fn status_lists_what_is_excluded_and_what_is_not_there() {
    let home = started();
    fs::create_dir_all(home.work()).unwrap();
    let gone = home.dir.path().join("no-such-folder");
    let gone = gone.to_string_lossy().into_owned();
    home.config(json!({"exclude_projects": [work(&home), gone],
        "exclude_tools": ["mcp__mail__*"], "exclude_commands": ["vault *"]}));
    let text = status(&home);
    for listed in [&work(&home), &gone, "mcp__mail__*", "vault *"] {
        assert!(text.contains(listed), "{listed}: {text}");
    }
    let warning = format!("The excluded folder {gone} does not exist");
    assert!(text.contains(&warning), "{text}");
    let there = format!("The excluded folder {} does", work(&home));
    assert!(!text.contains(&there), "{text}");
}

#[test]
fn excluded_subagents_and_queued_prompts_are_left_out() {
    let home = started();
    exclude(&home, &[work(&home)]);
    let queued = json!({"type": "attachment", "attachment": {"type": "queued_command",
        "commandMode": "prompt", "origin": {"kind": "human"}, "prompt": WORD}});
    home.say("s1", "-1 minute", &[prompt("hello"), queued]);
    let agents = home.transcript("s1").with_extension("").join("subagents");
    fs::create_dir_all(&agents).unwrap();
    let mut line = reply(WORD);
    line["uuid"] = json!("agent-line");
    line["agentId"] = json!("a1");
    line["cwd"] = json!(home.work());
    fs::write(agents.join("agent-a1.jsonl"), format!("{line}\n")).unwrap();
    home.hook("Stop", "s1");
    nothing_kept(&home);
}

#[test]
fn a_chat_that_ended_while_the_config_was_broken_is_caught_up_with_summaries_off() {
    let home = started();
    fs::write(home.data().join("config.json"), "{ not json").unwrap();
    said(&home, "s1");
    home.leave_alone("s1");
    home.hook("SessionEnd", "s1");
    assert_eq!(records(&home), 0);
    home.config(json!({"model": "none"}));
    home.hook("SessionStart", "s2");
    wait_until("not captured", || records(&home) == 7);
    assert!(home.calls().is_empty());
}
