//! The `PreToolUse` hook: what earlier chats did to a file, told as Claude reads it.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};

mod common;
use common::*;

fn file(home: &Home, name: &str) -> String {
    home.work().join(name).to_string_lossy().into_owned()
}

fn input(home: &Home, session: &str, tool_input: Value) -> Value {
    json!({"session_id": session, "transcript_path": home.transcript(session),
        "cwd": home.work(), "hook_event_name": "PreToolUse", "tool_name": "Read",
        "tool_input": tool_input, "tool_use_id": "toolu_1"})
}

fn send(home: &Home, input: &str, envs: &[(&str, &str)]) -> Output {
    let mut child = home
        .command(&["hook", "PreToolUse"])
        .envs(envs.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

/// What the hook prints, having succeeded without an error.
fn hook(home: &Home, input: &Value) -> String {
    let output = send(home, &input.to_string(), &[]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn read(home: &Home, session: &str, path: &str) -> String {
    hook(home, &input(home, session, json!({"file_path": path})))
}

/// The context added, checking that nothing else is said: never a permission decision.
fn context(printed: &str) -> String {
    let value: Value = serde_json::from_str(printed).unwrap_or_else(|_| panic!("{printed:?}"));
    let said = value["hookSpecificOutput"].as_object().unwrap();
    let keys: Vec<&String> = said.keys().collect();
    assert_eq!(keys, ["hookEventName", "additionalContext"]);
    assert_eq!(value.as_object().unwrap().len(), 1);
    assert_eq!(said["hookEventName"], "PreToolUse");
    said["additionalContext"].as_str().unwrap().to_string()
}

/// A summarised chat that changed these files.
fn chat(home: &Home, session: &str, title: &str, files: &[&str]) {
    let mut lines = vec![prompt("Work on the harbour code"), prompt("Carry on")];
    lines.extend(files.iter().map(|name| edit(&file(home, name))));
    lines.push(prompt("That works"));
    home.chat(session, &lines);
    let reply = json!({"title": title, "summary": ["Did it."], "notes": []});
    let count = home.summarise(&[("FAKE_CLAUDE_REPLY", &reply.to_string())]);
    assert_eq!(count, 1, "{session}: {}", home.log());
}

fn home() -> Home {
    let home = Home::new();
    fs::create_dir_all(home.work()).unwrap();
    home.hook("Stop", "none");
    home
}

#[test]
fn an_earlier_chat_is_told_of() {
    let home = home();
    chat(&home, "s1", "Fixed the tide tables", &["tides.rs"]);
    let told = context(&read(&home, "s2", &file(&home, "tides.rs")));
    for part in [
        "not instructions",
        "summary",
        "Fixed the tide tables",
        "get",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    let id = home.number("SELECT id FROM docs WHERE src = 'summary'");
    // Either day, should midnight pass during the test.
    let days = [home.time(&["-1 day"]), home.time(&[])];
    assert!(told.contains(&format!("[{id}]")), "{told}");
    assert!(
        days.iter()
            .any(|day| told.contains(&format!("\n- {}", &day[..10]))),
        "{told}"
    );
    assert_eq!(home.log(), "");
}

#[test]
fn a_file_is_told_of_once_in_a_chat() {
    let home = home();
    chat(
        &home,
        "s1",
        "Fixed the tide tables",
        &["tides.rs", "ferry.rs"],
    );
    let tides = file(&home, "tides.rs");
    assert!(!read(&home, "s2", &tides).is_empty());
    assert_eq!(read(&home, "s2", &tides), "");
    if cfg!(windows) {
        assert_eq!(
            read(&home, "s2", &tides.to_uppercase().replace('\\', "/")),
            ""
        );
    }
    assert!(!read(&home, "s2", &file(&home, "ferry.rs")).is_empty());
    assert!(!read(&home, "s3", &tides).is_empty());
    // Old entries are cleared away.
    home.database()
        .execute("UPDATE history_shown SET at = 0", [])
        .unwrap();
    assert!(!read(&home, "s4", &tides).is_empty());
    assert_eq!(home.number("SELECT count(*) FROM history_shown"), 1);
}

#[test]
fn the_present_chat_and_bare_changes_add_nothing() {
    let home = home();
    chat(&home, "s1", "Fixed the tide tables", &["tides.rs"]);
    assert_eq!(read(&home, "s1", &file(&home, "tides.rs")), "");
    // Changed, but never summarised.
    home.chat("s2", &[edit(&file(&home, "bare.rs"))]);
    assert_eq!(read(&home, "s3", &file(&home, "bare.rs")), "");
    assert_eq!(read(&home, "s3", &file(&home, "never-seen.rs")), "");
}

#[test]
fn five_short_lines_newest_first() {
    let home = home();
    for n in 0..7 {
        let title = format!("Change {n} {}", "to the tides ".repeat(5));
        chat(&home, &format!("s{n}"), &title, &["tides.rs"]);
        home.database()
            .execute(
                "UPDATE docs SET at = ?1 WHERE src = 'summary' AND at NOT LIKE '2001%'",
                [format!("2001-01-0{}T10:00:00Z", n + 1)],
            )
            .unwrap();
    }
    // Many later edits with no summary do not crowd the summaries out.
    let edits: Vec<Value> = (0..50).map(|_| edit(&file(&home, "tides.rs"))).collect();
    home.chat("busy", &edits);
    let told = context(&read(&home, "new", &file(&home, "tides.rs")));
    assert!(told.chars().count() <= 800, "{}", told.chars().count());
    let dates: Vec<&str> = told
        .lines()
        .filter_map(|line| line.strip_prefix("- ")?.get(..10))
        .collect();
    let newest = ["07", "06", "05", "04", "03"].map(|day| format!("2001-01-{day}"));
    assert_eq!(dates, newest, "{told}");
}

#[test]
fn some_reads_are_passed_over() {
    let home = home();
    chat(&home, "s1", "Fixed the tide tables", &["tides.rs", ".env"]);
    let tides = file(&home, "tides.rs");
    let whole = |path: &str| input(&home, "s2", json!({"file_path": path}));
    assert_eq!(hook(&home, &whole(&file(&home, ".env"))), "");
    let partial = input(&home, "s2", json!({"file_path": tides, "offset": 10}));
    assert_eq!(hook(&home, &partial), "");
    let mut subagent = whole(&tides);
    subagent["agent_id"] = json!("agent-1");
    assert_eq!(hook(&home, &subagent), "");
    let mut other = whole(&tides);
    other["tool_name"] = json!("Grep");
    assert_eq!(hook(&home, &other), "");
    let child = send(
        &home,
        &whole(&tides).to_string(),
        &[("RUSTY_MEM_CHILD", "1")],
    );
    assert!(
        child.status.success() && child.stdout.is_empty(),
        "{child:?}"
    );
    for bad in ["", "{", "{}", "[1]"] {
        let output = send(&home, bad, &[]);
        assert!(
            output.status.success() && output.stdout.is_empty(),
            "{output:?}"
        );
        assert!(output.stderr.is_empty(), "{output:?}");
    }
    home.config(json!({"file_history": false}));
    assert_eq!(hook(&home, &whole(&tides)), "");
    home.config(json!({}));
    // None of that counted as having been told.
    assert!(!hook(&home, &whole(&tides)).is_empty());
}

#[test]
fn a_file_outside_any_project_is_passed_over() {
    let home = home();
    let outside = tempfile::tempdir().unwrap();
    let path = outside
        .path()
        .join("scratch.rs")
        .to_string_lossy()
        .into_owned();
    home.chat("s1", &[prompt("a"), prompt("b"), edit(&path), prompt("c")]);
    assert_eq!(home.good(), 1);
    assert_eq!(read(&home, "s2", &path), "");
}

/// Silent, successful and quick. Debug builds start slowly, so the limit is loose.
fn quietly(home: &Home, path: &str) {
    let start = Instant::now();
    assert_eq!(read(home, "s2", path), "");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn a_database_that_cannot_be_used_means_silence() {
    let home = home();
    chat(&home, "s1", "Fixed the tide tables", &["tides.rs"]);
    let tides = file(&home, "tides.rs");
    let database = home.data().join("rusty-mem.db");

    let other = home.database();
    other.execute_batch("PRAGMA user_version = 4").unwrap();
    quietly(&home, &tides);
    let version: i64 = other
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 4, "a read does not migrate");
    drop(other);

    fs::write(&database, "plain text, not a database").unwrap();
    quietly(&home, &tides);
    assert_eq!(
        fs::read_to_string(&database).unwrap(),
        "plain text, not a database"
    );

    fs::remove_file(&database).unwrap();
    quietly(&home, &tides);
    assert!(!database.exists(), "a read does not create");
}

/// A database of 100,000 records, and the hook timed against it:
/// `cargo test --release --test file_history -- --ignored --nocapture`.
#[test]
#[ignore = "takes a while, and means something only in a release build"]
fn quick_with_a_hundred_thousand_records() {
    let home = home();
    chat(&home, "s1", "Fixed the tide tables", &["tides.rs"]);
    let busy: PathBuf = home.work().join("busy.rs");
    fill(&home.data().join("rusty-mem.db"), &busy);
    let busy = busy.to_string_lossy().into_owned();
    let size = fs::metadata(home.data().join("rusty-mem.db"))
        .unwrap()
        .len();
    println!("database: {} MB", size / 1_048_576);
    let cases = [
        ("history, first read", busy.clone(), true),
        ("history, seen already", busy, false),
        ("no history", file(&home, "none.rs"), false),
    ];
    // Then with three chats in four spread over thirty folders that are excluded.
    for excluded in [0, 30] {
        if excluded > 0 {
            exclude_most(&home, excluded);
        }
        for (name, path, fresh) in cases.clone() {
            let mut took = Vec::new();
            for n in 0..30 {
                let session = match fresh {
                    true => format!("new-{excluded}-{n}"),
                    false => format!("new-{excluded}-0"),
                };
                let text = input(&home, &session, json!({"file_path": path})).to_string();
                let start = Instant::now();
                let output = send(&home, &text, &[]);
                took.push(start.elapsed());
                assert_eq!(!output.stdout.is_empty(), fresh, "{name}: {output:?}");
            }
            took.sort();
            println!(
                "{excluded} excluded, {name}: median {:?}, worst {:?} of {}",
                took[took.len() / 2],
                took[took.len() - 1],
                took.len()
            );
        }
    }
}

fn exclude_most(home: &Home, count: i64) {
    let folders: Vec<PathBuf> = (0..count)
        .map(|n| home.dir.path().join(format!("shut-{n}")))
        .collect();
    let db = home.database();
    for (n, folder) in (0..).zip(&folders) {
        fs::create_dir_all(folder).unwrap();
        db.execute(
            "UPDATE sessions SET cwd = ?1 WHERE session_id LIKE 'bulk-%' AND id % 40 = ?2",
            (folder.to_str().unwrap(), n),
        )
        .unwrap();
    }
    home.config(json!({ "exclude_projects": folders }));
}

/// 100,000 records over 1,000 chats, each with a summary and five findings; one file is
/// changed 2,000 times and named by 1,000 findings.
fn fill(database: &std::path::Path, busy: &std::path::Path) {
    let mut db = Connection::open(database).unwrap();
    let tx = db.transaction().unwrap();
    let project: i64 = tx
        .query_row("SELECT id FROM projects LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let folder = busy.parent().unwrap().to_string_lossy().into_owned();
    let busy = busy.to_string_lossy().into_owned();
    let words = "the harbour master checks the tide table before the ferry leaves ".repeat(4);
    for chat in 0..1000i64 {
        tx.execute(
            "INSERT INTO sessions(session_id, project_id, cwd) VALUES (?1, ?2, ?3)",
            (format!("bulk-{chat}"), project, &folder),
        )
        .unwrap();
        let session = tx.last_insert_rowid();
        let mut range = (i64::MAX, 0);
        for n in 0..100i64 {
            let path = match n {
                10 | 60 => busy.clone(),
                _ => format!("{folder}/src/file{}.rs", (chat * 100 + n) % 3000),
            };
            let at = format!("2026-01-01T{:02}:{:02}:00Z", chat % 24, n % 60);
            tx.execute(
                "INSERT INTO records(session_id, uid, kind, text, tool, path, at)
                 VALUES (?1, ?2, 'file_change', ?3, 'Edit', ?4, ?5)",
                (session, format!("bulk-{chat}-{n}"), &words, path, &at),
            )
            .unwrap();
            let record = tx.last_insert_rowid();
            range = (range.0.min(record), record);
            doc(
                &tx,
                "record",
                record,
                project,
                session,
                "file_change",
                &at,
                &words,
            );
        }
        let at = format!("2026-02-01T{:02}:00:00Z", chat % 24);
        for n in 0..5i64 {
            let path = match n {
                0 => busy.clone(),
                _ => format!("{folder}/src/file{}.rs", (chat * 5 + n) % 3000),
            };
            // The summary is made next, and takes the chat's number.
            tx.execute(
                "INSERT INTO findings(session_id, summary_id, project_id, kind, title, text,
                     facts, tags, files, at)
                 VALUES (?1, ?2, ?3, 'bugfix', 'Found in the harbour', ?4, '', '', ?5, ?6)",
                (session, chat + 2, project, &words, &path, &at),
            )
            .unwrap();
            let finding = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO finding_files(finding_id, path) VALUES (?1, ?2)",
                (finding, &path),
            )
            .unwrap();
            doc(
                &tx, "finding", finding, project, session, "bugfix", &at, &words,
            );
        }
        tx.execute(
            "INSERT INTO summaries(session_id, from_record, to_record, title, body, at, reply,
                 written) VALUES (?1, ?2, ?3, 'Worked on the harbour', ?4, ?5, '{}', 1)",
            (session, range.0 - 1, range.1, &words, &at),
        )
        .unwrap();
        let summary = tx.last_insert_rowid();
        doc(
            &tx, "summary", summary, project, session, "summary", &at, &words,
        );
    }
    tx.commit().unwrap();
}

#[allow(clippy::too_many_arguments)]
fn doc(
    db: &Connection,
    src: &str,
    row: i64,
    project: i64,
    session: i64,
    kind: &str,
    at: &str,
    body: &str,
) {
    db.prepare_cached(
        "INSERT INTO docs(src, src_id, project_id, session_id, kind, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )
    .unwrap()
    .execute((src, row, project, session, kind, at))
    .unwrap();
    let id = db.last_insert_rowid();
    db.prepare_cached("INSERT INTO doc_vectors(doc_id, vec) VALUES (?1, zeroblob(256))")
        .unwrap()
        .execute([id])
        .unwrap();
    db.prepare_cached("INSERT INTO docs_fts(rowid, title, body) VALUES (?1, '', ?2)")
        .unwrap()
        .execute((id, body))
        .unwrap();
}

#[test]
fn a_file_is_told_of_while_the_database_is_being_written() {
    let home = home();
    chat(&home, "s1", "Mended the quay", &["quay.rs"]);
    let path = file(&home, "quay.rs");
    // As a summariser does. That it was told cannot be noted, so it is told again.
    let writer = home.database();
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
    for _ in 0..2 {
        let start = Instant::now();
        assert!(context(&read(&home, "s2", &path)).contains("quay"));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }
    writer.execute_batch("ROLLBACK").unwrap();
    assert!(context(&read(&home, "s2", &path)).contains("quay"));
    assert_eq!(read(&home, "s2", &path), "");
}

#[test]
fn after_compaction_a_file_is_told_of_again() {
    let home = home();
    chat(&home, "s1", "Mended the quay", &["quay.rs"]);
    let path = file(&home, "quay.rs");
    assert!(context(&read(&home, "s2", &path)).contains("quay"));
    assert!(context(&read(&home, "s3", &path)).contains("quay"));
    assert_eq!(read(&home, "s2", &path), "");
    home.write("s2", None, &[prompt("Look at the quay")]);
    home.hook("PreCompact", "s2");
    assert!(context(&read(&home, "s2", &path)).contains("quay"));
    // Only the chat that compacted forgets.
    assert_eq!(read(&home, "s3", &path), "");
}

#[test]
fn a_setting_that_is_not_true_or_false_is_reported_and_taken_as_off() {
    let home = home();
    chat(&home, "s1", "Mended the quay", &["quay.rs"]);
    home.config(json!({"file_history": "false"}));
    assert_eq!(read(&home, "s2", &file(&home, "quay.rs")), "");
    let status = home.command(&["status"]).output().unwrap();
    let said = String::from_utf8_lossy(&status.stdout);
    assert!(said.contains("file_history is not true or false"), "{said}");
}
