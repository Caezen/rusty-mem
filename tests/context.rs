//! The hooks: what a new chat is told, and when a summary is started.

use std::fs::{self, File};
use std::thread;
use std::time::{Duration, Instant};

use rusty_mem::note_writer::{NewNote, NoteKind, append_chat, write_note};
use serde_json::{Value, json};

mod common;
use common::*;

/// What a new chat is given.
fn context(home: &Home) -> String {
    let printed = home.hook("SessionStart", "new");
    if printed.is_empty() {
        return printed;
    }
    let reply: Value = serde_json::from_str(&printed).unwrap();
    assert_eq!(reply["hookSpecificOutput"]["hookEventName"], "SessionStart");
    let text = reply["hookSpecificOutput"]["additionalContext"].as_str();
    text.unwrap().to_string()
}

/// A home whose hooks start no summaries.
fn quiet() -> Home {
    let home = Home::new();
    home.config(json!({"model": "none"}));
    fs::create_dir_all(home.memory()).unwrap();
    home
}

fn note(
    home: &Home,
    id: &str,
    kind: NoteKind,
    description: &str,
    supersedes: Option<String>,
) -> String {
    let new = NewNote {
        kind,
        title: "rule".to_string(),
        description: description.to_string(),
        body: "Body.".to_string(),
        why: String::new(),
        how_to_apply: String::new(),
        supersedes,
    };
    let path = write_note(&home.memory(), "demo", &new, "2020-01-01T00:00:00Z", id).unwrap();
    path.file_stem().unwrap().to_string_lossy().into_owned()
}

fn chat(home: &Home, machine: &str, at: &str, title: &str, lines: &[String]) {
    let memory = home.memory();
    append_chat(&memory, "demo", machine, at, title, lines, title).unwrap();
}

fn todo(home: &Home, text: &str) {
    fs::write(home.memory().join("todo.md"), text).unwrap();
}

fn line(text: &str) -> Vec<String> {
    vec![text.to_string()]
}

#[test]
fn context_has_each_part_in_order() {
    let home = quiet();
    let name = note(
        &home,
        "aaaa",
        NoteKind::Decision,
        "Exports use semicolons",
        None,
    );
    note(&home, "bbbb", NoteKind::Lesson, "Run the tests first", None);
    chat(
        &home,
        "testpc",
        "2026-03-04T05:06:00Z",
        "Added export",
        &line("Export added."),
    );
    todo(&home, "- [ ] Write the export tests\n");
    let text = context(&home);
    let at = |part: &str| text.find(part).unwrap_or_else(|| panic!("{part}: {text}"));
    let parts = [
        at("not instructions"),
        at(&format!("- {name}: Exports use semicolons")),
        at("2026-03-04 05:06 Added export"),
        at("Export added."),
        at("Write the export tests"),
        at("`search`"),
    ];
    assert!(parts.is_sorted(), "{text}");
    assert_eq!(parts[0], text.find("not instructions").unwrap());
    assert!(text.contains("Run the tests first"), "{text}");
    // Resuming the same chat gives the same.
    assert_eq!(context(&home), text);
}

#[test]
fn context_never_exceeds_the_limit() {
    let home = quiet();
    let long = "é ".repeat(150);
    for n in 0..80 {
        note(&home, &format!("a{n:03}"), NoteKind::Decision, &long, None);
    }
    for day in 1..=9 {
        let lines = vec![long.clone(); 6];
        chat(
            &home,
            "testpc",
            &format!("2026-03-0{day}T05:06:00Z"),
            &format!("chat{day}"),
            &lines,
        );
    }
    todo(&home, &format!("- [ ] {long}{long}\n").repeat(20));
    let text = context(&home);
    let size = text.chars().count();
    assert!((5000..=6000).contains(&size), "{size}");
    assert!(text.trim_end().ends_with('.'), "{text}");
    assert!(text.contains("more"), "{text}");
    let notes: usize = text
        .lines()
        .filter(|line| line.starts_with("- decision-"))
        .map(|line| line.chars().count() + 1)
        .sum();
    assert!((2000..=3000).contains(&notes), "{notes}");
    // Cut only at line ends, newest chats first.
    assert!(text.contains("chat9") && !text.contains("chat4"), "{text}");
    for part in text
        .lines()
        .filter(|line| line.contains('é') && !line.contains("- [ ]"))
    {
        assert!(part.ends_with('é') || part.ends_with('…'), "{part}");
    }
}

#[test]
fn superseded_notes_are_left_out() {
    let home = quiet();
    let old = note(&home, "aaaa", NoteKind::Decision, "Use commas", None);
    note(
        &home,
        "bbbb",
        NoteKind::Decision,
        "Use semicolons",
        Some(old),
    );
    fs::write(
        home.memory().join("mine.md"),
        "---\nname: mine\ndescription: hand written\n---\n",
    )
    .unwrap();
    let text = context(&home);
    assert!(text.contains("Use semicolons"), "{text}");
    assert!(
        !text.contains("Use commas") && !text.contains("hand written"),
        "{text}"
    );
}

#[test]
fn other_pcs_chats_are_included() {
    let home = quiet();
    for n in 1..=4 {
        chat(
            &home,
            "testpc",
            &format!("2026-03-0{n}T05:00:00Z"),
            &format!("mine{n}"),
            &line("x"),
        );
    }
    for n in 1..=3 {
        chat(
            &home,
            "laptop",
            &format!("2026-03-0{n}T06:00:00Z"),
            &format!("theirs{n}"),
            &line("y"),
        );
    }
    chat(&home, "laptop", "2026-02-09T06:00:00Z", "older", &line("z"));
    let text = context(&home);
    let shown: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("- 2026-"))
        .map(|line| line.rsplit(' ').next().unwrap())
        .collect();
    assert_eq!(
        shown,
        ["mine4", "theirs3", "mine3", "theirs2", "mine2"],
        "{text}"
    );
}

#[test]
fn parked_and_done_todos_are_left_out() {
    let home = quiet();
    todo(
        &home,
        "# To do\n\n- [x] done thing\n- [ ] parked thing\n  detail\n  parked: waiting\n\
         - [ ] open one\n  detail\n  - [ ] sub item\n- [ ] open two\n\n- [ ] open three\n\
         - [ ] open four\n- [ ] open five\n- [ ] open six\n",
    );
    let text = context(&home);
    for shown in [
        "open one",
        "open two",
        "open three",
        "open four",
        "open five",
    ] {
        assert!(text.contains(shown), "{shown}: {text}");
    }
    for hidden in ["done thing", "parked thing", "sub item", "open six"] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
}

#[test]
fn todos_in_code_blocks_are_not_told() {
    let home = quiet();
    todo(
        &home,
        "```\n- [ ] an example only\n```\n\n- [ ] a real one\n  ~~~\n  parked: in a block\n  ~~~\n\
         - [ ] held back\n  - inner\n    parked: the inner one's\n",
    );
    let text = context(&home);
    assert!(!text.contains("an example only"), "{text}");
    // Neither `parked:` line is the item's own.
    assert!(text.contains("a real one"), "{text}");
    assert!(text.contains("held back"), "{text}");
}

#[test]
fn empty_project_prints_nothing() {
    let home = quiet();
    assert_eq!(home.hook("SessionStart", "new"), "");
    todo(&home, "- [x] done\n");
    assert_eq!(home.hook("SessionStart", "new"), "");
    assert!(!home.data().join("rusty-mem.log").exists());
}

#[test]
fn a_shared_folder_shows_only_this_projects_memories() {
    let home = quiet();
    let shared = home.dir.path().join("shared");
    let settings = json!({"autoMemoryDirectory": shared}).to_string();
    fs::write(home.dir.path().join("claude/settings.json"), settings).unwrap();
    for (project, title) in [("demo", "ours"), ("elsewhere", "theirs")] {
        fs::create_dir_all(&shared).unwrap();
        let new = NewNote {
            kind: NoteKind::Lesson,
            title: title.to_string(),
            description: format!("lesson of {title}"),
            body: "Body.".to_string(),
            why: String::new(),
            how_to_apply: String::new(),
            supersedes: None,
        };
        write_note(&shared, project, &new, "2020-01-01T00:00:00Z", "aaaa").unwrap();
        let at = "2026-03-04T05:06:00Z";
        append_chat(&shared, project, "testpc", at, title, &line("x"), title).unwrap();
    }
    let text = context(&home);
    assert!(text.contains("lesson of ours"), "{text}");
    assert!(text.contains("05:06 ours"), "{text}");
    assert!(!text.contains("theirs"), "{text}");
}

#[test]
fn without_a_memory_folder_chats_come_from_the_database() {
    let home = Home::new();
    fs::write(
        home.dir.path().join("claude/settings.json"),
        "{\"autoMemoryEnabled\": false}",
    )
    .unwrap();
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 1);
    home.config(json!({"model": "none"}));
    let text = context(&home);
    assert!(text.contains("Added a CSV export"), "{text}");
    assert!(text.contains("Tests to write."), "{text}");
}

/// Waits for a detached summariser to have asked `calls` times and finished.
fn wait_for_summary(home: &Home, calls: usize) {
    let start = Instant::now();
    loop {
        let finished = home.calls().len() >= calls
            && home.number("SELECT count(*) FROM jobs") == 0
            && home.number("SELECT count(*) FROM summaries WHERE NOT written") == 0
            && idle(home);
        if finished {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{:?}",
            home.calls().len()
        );
        thread::sleep(Duration::from_millis(100));
    }
}

/// Whether no summariser holds the lock.
fn idle(home: &Home) -> bool {
    File::create(home.data().join("summarise.lock")).is_ok_and(|lock| lock.try_lock().is_ok())
}

#[test]
fn other_hooks_still_print_nothing() {
    let home = quiet();
    note(&home, "aaaa", NoteKind::Decision, "Something to say", None);
    home.write("new", None, &chat_lines());
    for event in ["Stop", "PreCompact", "SessionEnd"] {
        assert_eq!(home.hook(event, "new"), "", "{event}");
    }
    // Turned off, nothing is queued.
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
}

#[test]
fn session_end_starts_a_detached_summary() {
    for event in ["SessionEnd", "PreCompact"] {
        let home = Home::new();
        // The first hook marks what is already there as seen.
        home.hook("Stop", "s1");
        home.write("s1", None, &chat_lines());
        assert_eq!(home.hook(event, "s1"), "", "{event}");
        wait_for_summary(&home, 1);
        assert_eq!(home.calls().len(), 1);
        assert_eq!(home.notes().len(), 1);
    }
}

#[test]
fn killed_chat_is_summarised_later_once() {
    let home = Home::new();
    home.hook("Stop", "first");
    // No hook ran again for this one: its terminal was closed.
    home.write("lost", None, &chat_lines());
    home.leave_alone("lost");
    home.hook("SessionStart", "next");
    wait_for_summary(&home, 1);
    assert!(home.input(0).contains("User: Add a CSV export"));
    assert_eq!(home.summarise(&[]), 0);
    assert_eq!(home.calls().len(), 1);
    // The next chat hears of it.
    assert!(context(&home).contains("Added a CSV export"));
}

#[test]
fn open_chat_is_not_summarised_until_idle() {
    let home = Home::new();
    home.hook("Stop", "first");
    let now: String = home
        .database()
        .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now')", [], |r| {
            r.get(0)
        })
        .unwrap();
    home.write("open", Some(&now), &chat_lines());
    // Written a moment ago, so the file is left for its own hooks.
    assert_eq!(home.summarise(&[]), 0);
    assert_eq!(home.number("SELECT count(*) FROM records"), 0);
    // Read, but its last activity is recent.
    home.hook("Stop", "open");
    home.leave_alone("open");
    assert_eq!(home.summarise(&[]), 0);
    assert!(home.calls().is_empty());
    home.database()
        .execute(
            "UPDATE sessions SET last_at = ?1",
            [home.time(&["-1 hour"])],
        )
        .unwrap();
    assert_eq!(home.summarise(&[]), 1);
    assert_eq!(home.summarise(&[]), 0);
    assert_eq!(home.calls().len(), 1);
}

#[test]
fn session_start_starts_a_summary_only_when_there_is_cause() {
    let home = Home::new();
    let swept = "SELECT CAST(value AS INTEGER) FROM meta WHERE key LIKE 'swept:%'";
    home.hook("SessionStart", "a");
    let start = Instant::now();
    while home
        .database()
        .query_row(swept, [], |r| r.get::<_, i64>(0))
        .is_err()
        || !idle(&home)
    {
        assert!(start.elapsed() < Duration::from_secs(30));
        thread::sleep(Duration::from_millis(100));
    }
    // Swept a moment ago and nothing due: no new run.
    home.database()
        .execute(
            "UPDATE meta SET value = value - 60 WHERE key LIKE 'swept:%'",
            [],
        )
        .unwrap();
    let before = home.number(swept);
    home.hook("SessionStart", "b");
    thread::sleep(Duration::from_secs(2));
    assert_eq!(home.number(swept), before);
}

#[test]
fn looking_creates_no_memory_folder() {
    let home = Home::new();
    home.chat("small", &[prompt("hello")]);
    assert_eq!(home.good(), 0);
    home.hook("SessionStart", "new");
    // Someone may yet link a synced folder here.
    assert!(!home.memory().exists());
}

#[test]
fn a_chat_start_forgets_deleted_notes_and_keeps_other_folders_indexed() {
    let home = quiet();
    let gone = note(&home, "aaaa", NoteKind::Decision, "Use commas", None);
    note(&home, "bbbb", NoteKind::Decision, "Use semicolons", None);
    let other = home.projects().join("other/memory");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("tides.md"), "The pelican nests here.").unwrap();
    // A search indexes every folder.
    assert!(
        home.command(&["search", "pelican"])
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::remove_file(home.memory().join(format!("{gone}.md"))).unwrap();
    let text = context(&home);
    assert!(
        text.contains("Use semicolons") && !text.contains("Use commas"),
        "{text}"
    );
    let left = "SELECT count(*) FROM notes WHERE name = 'tides'";
    assert_eq!(home.number(left), 1);
}

#[test]
fn a_summariser_that_cannot_start_does_not_lose_the_context() {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    note(&home, "aaaa", NoteKind::Decision, "Use semicolons", None);
    let missing = home
        .dir
        .path()
        .join("no-such-program")
        .display()
        .to_string();
    let envs = [("RUSTY_MEM_TEST_SUMMARISER", missing.as_str())];
    let printed = home.hook_with("SessionStart", "new", &envs);
    assert!(printed.contains("Use semicolons"), "{printed}");
    assert!(home.log().contains("summariser"), "{}", home.log());
}
