//! What `delete` does when not everything can go: it says so, keeps what it needs to
//! finish, and the same command then finishes.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use rusty_mem::capture::capture_session;
use rusty_mem::store::Store;
use serde_json::json;

mod common;
mod deleting;
use common::*;
use deleting::*;

#[test]
fn an_unreadable_chats_file_is_not_passed_over() {
    for by_record in [false, true] {
        let home = summarised();
        let file = chats_file(&home);
        let record = home.number(
            "SELECT d.id FROM docs d JOIN records r ON d.src = 'record' AND r.id = d.src_id
             JOIN sessions s ON s.id = r.session_id WHERE s.session_id = 's1' LIMIT 1",
        );
        let record = record.to_string();
        let target = if by_record { record.as_str() } else { "s1" };
        let args = ["delete", "--chat", target, "--yes"];
        let held = hold(&file);
        let text = unfinished(&run(&home, &args));
        // In the preview and at the end.
        assert!(text.matches(&name(&file)).count() >= 2, "{text}");
        assert!(text.contains("same command again"), "{text}");
        assert!(text.contains("may remain"), "{text}");
        // The database's copy goes whatever becomes of the file.
        assert_eq!(
            home.number("SELECT count(*) FROM sessions WHERE session_id = 's1'"),
            0
        );
        assert_eq!(home.number("SELECT count(*) FROM summaries"), 1);
        // Meanwhile the chat is neither captured nor summarised.
        let stored = records(&home);
        home.write("s1", None, &[prompt("one more"), edit("/work/demo/x.rs")]);
        home.hook("Stop", "s1");
        home.hook("SessionEnd", "s1");
        assert_eq!(records(&home), stored);
        assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
        drop(held);
        assert_eq!(entries(&file), 2);
        let text = ok(&home, &args);
        assert!(text.contains("Deleted."), "{text}");
        assert_eq!(entries(&file), 1);
        assert_eq!(
            home.number("SELECT count(*) FROM sessions WHERE session_id = 's1'"),
            0
        );
        assert_eq!(home.number("SELECT count(*) FROM summaries"), 1);
    }
}

#[test]
fn an_unreadable_folder_is_not_passed_over() {
    let home = summarised();
    let args = ["delete", "--chat", "s1", "--yes"];
    let held = hold(&home.memory());
    unfinished(&run(&home, &args));
    drop(held);
    ok(&home, &args);
    assert_eq!(entries(&chats_file(&home)), 1);
}

#[test]
fn a_summary_is_kept_while_its_entry_cannot_go() {
    let home = summarised();
    let file = chats_file(&home);
    let summary = id(&home, "summary", "Added a CSV export");
    let args = ["delete", summary.as_str(), "--yes"];
    let pinned = pin(&file);
    unfinished(&run(&home, &args));
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 2);
    drop(pinned);
    ok(&home, &args);
    assert_eq!(
        (
            entries(&file),
            home.number("SELECT count(*) FROM summaries")
        ),
        (1, 1)
    );
}

#[test]
fn an_entry_that_cannot_be_told_apart_is_reported() {
    let home = summarised();
    let file = chats_file(&home);
    let text = fs::read_to_string(&file).unwrap();
    // The first entry's heading loses its date by hand.
    fs::write(&file, text.replacen("\n## 2", "\n## on 2", 1)).unwrap();
    let args = ["delete", "--chat", "s1", "--yes"];
    let said = unfinished(&run(&home, &args));
    assert!(said.contains("by hand"), "{said}");
    fs::write(&file, text).unwrap();
    ok(&home, &args);
    assert_eq!(entries(&file), 1);
}

/// A decision note as `edit` leaves it after a broken header was mended.
fn noted(home: &Home) -> PathBuf {
    fs::create_dir_all(home.memory()).unwrap();
    let file = home.memory().join("decision-tides-ab12.md");
    let text = "---\nname: decision-tides-ab12\ndescription: tides\nmetadata:\n  \
                source: rusty-mem\n---\n\nWatch the tides.\n";
    fs::write(&file, text).unwrap();
    file
}

#[test]
fn a_note_that_cannot_go_is_kept_and_the_same_command_finishes() {
    let home = Home::new();
    let file = noted(&home);
    home.chat("s1", &[prompt(&format!("{WORD} one"))]);
    let record = id(&home, "prompt", WORD);
    let note = id(&home, "decision", "tides");
    let args = ["delete", record.as_str(), note.as_str(), "--yes"];
    let pinned = pin(&file);
    let text = unfinished(&run(&home, &args));
    assert!(text.contains("decision-tides"), "{text}");
    assert_eq!(records(&home), 0);
    assert!(file.exists());
    // Still listed, and not counted as deleted.
    assert_eq!(id(&home, "decision", "tides"), note);
    let marked = format!("SELECT count(*) FROM deleted WHERE kind = 'id' AND key = '{note}'");
    assert_eq!(home.number(&marked), 0);
    drop(pinned);
    let text = ok(&home, &args);
    assert!(text.contains("already deleted"), "{text}");
    assert!(!file.exists());
    // Once more: there is nothing left, and nothing wrong.
    let text = ok(&home, &args);
    assert!(text.contains("Nothing left to delete"), "{text}");
}

#[test]
fn a_notes_originals_go_with_it() {
    let home = Home::new();
    let file = noted(&home);
    let originals = [".original", ".q1w2.original"].map(|end| {
        let original = home.memory().join(format!("decision-tides-ab12.md{end}"));
        fs::write(&original, format!("The {WORD} was here.")).unwrap();
        original
    });
    let other = home.memory().join("decision-tides-ab123.md.original");
    fs::write(&other, "another's").unwrap();
    let note = id(&home, "decision", "tides");
    let text = ok(&home, &["delete", &note, "--yes"]);
    for original in &originals {
        assert!(text.contains(&name(original)), "{text}");
        assert!(!original.exists(), "{original:?}");
    }
    assert!(!file.exists() && other.exists());
}

#[test]
fn a_note_changed_while_the_question_waited_is_kept() {
    let home = Home::new();
    let file = noted(&home);
    let note = id(&home, "decision", "tides");
    let mut child = home
        .command(&["delete", &note])
        .env("RUSTY_MEM_TEST_TERMINAL", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut shown = Vec::new();
    while !shown.ends_with(b"[y/N] ") {
        let mut byte = [0];
        stdout.read_exact(&mut byte).unwrap();
        shown.push(byte[0]);
    }
    let mut text = fs::read_to_string(&file).unwrap();
    text.push_str("Synced from another PC.\n");
    fs::write(&file, &text).unwrap();
    child.stdin.take().unwrap().write_all(b"y\n").unwrap();
    let mut rest = String::new();
    let mut line = String::new();
    while stdout.read_line(&mut line).unwrap() > 0 {
        rest.push_str(&line);
        line.clear();
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{rest} {out:?}");
    assert!(!rest.contains("Deleted."), "{rest}");
    assert!(said(&out).contains("changed"), "{out:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn a_chat_file_is_not_deleted_as_a_note() {
    let home = summarised();
    let file = chats_file(&home);
    let note = id(&home, "chats", "chats-");
    let text = unfinished(&run(&home, &["delete", &note, "--yes"]));
    assert!(text.contains("--chat"), "{text}");
    assert_eq!(entries(&file), 2);
}

/// How Claude Code names the folder of a chat started in `cwd`.
fn folder_of(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Captures a chat started in `<home>/<parent>/demo`, a project called `demo`.
fn demo_in(home: &Home, parent: &str, session: &str) -> PathBuf {
    let cwd = home.dir.path().join(parent).join("demo");
    fs::create_dir_all(&cwd).unwrap();
    let folder = home.projects().join(folder_of(&cwd));
    fs::create_dir_all(&folder).unwrap();
    let transcript = folder.join(format!("{session}.jsonl"));
    let line = json!({"type": "user", "uuid": format!("{session}-1"), "cwd": cwd,
        "timestamp": home.time(&["-1 day"]), "message": {"content": "hello"}});
    fs::write(&transcript, format!("{line}\n")).unwrap();
    let mut store = Store::open(&home.data()).unwrap();
    capture_session(&mut store, session, &transcript, &cwd, &Default::default()).unwrap();
    cwd
}

#[test]
fn projects_of_one_name_are_told_apart() {
    let home = Home::new();
    let first = demo_in(&home, "a", "s1");
    let second = demo_in(&home, "b", "s2");
    let text = unfinished(&run(&home, &["delete", "--project", "demo", "--yes"]));
    let shown = |cwd: &Path| rusty_mem::project::norm(cwd);
    assert!(text.contains(&shown(&first)), "{text}");
    assert!(text.contains(&shown(&second)), "{text}");
    assert_eq!(records(&home), 2);
    // By its folder.
    let text = ok(
        &home,
        &["delete", "--project", first.to_str().unwrap(), "--yes"],
    );
    assert!(
        text.contains(&shown(&first)) && !text.contains(&shown(&second)),
        "{text}"
    );
    assert_eq!(records(&home), 1);
    // By its key.
    let key: String = home
        .database()
        .query_row(
            "SELECT p.key FROM projects p JOIN sessions s ON s.project_id = p.id
             WHERE s.session_id = 's2'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let text = ok(&home, &["delete", "--project", &key, "--yes"]);
    assert!(text.contains(&key), "{text}");
    assert_eq!(records(&home), 0);
    // Asking again is no error, and what was asked for is not kept as text.
    let text = ok(&home, &["delete", "--project", &key, "--yes"]);
    assert!(text.contains("already deleted"), "{text}");
    assert_eq!(
        home.number("SELECT count(*) FROM deleted WHERE key LIKE '%demo%'"),
        0
    );
}

/// A claude-mem database with a prompt, an observation and a summary of the chat `s1`, and
/// an observation of another.
fn claude_mem_chats(home: &Home) -> PathBuf {
    let file = home.dir.path().join("chats.db");
    let db = Connection::open(&file).unwrap();
    db.execute_batch(
        "CREATE TABLE observations(id INTEGER PRIMARY KEY, memory_session_id TEXT,
             project TEXT, type TEXT, narrative TEXT, created_at TEXT);
         CREATE TABLE session_summaries(id INTEGER PRIMARY KEY, memory_session_id TEXT,
             project TEXT, request TEXT, created_at TEXT);
         CREATE TABLE sdk_sessions(content_session_id TEXT, memory_session_id TEXT,
             project TEXT);
         CREATE TABLE user_prompts(id INTEGER PRIMARY KEY, content_session_id TEXT,
             prompt_text TEXT, created_at TEXT);
         INSERT INTO sdk_sessions VALUES ('s1', 'm1', 'harbour'), ('s9', 'm9', 'harbour');
         INSERT INTO observations VALUES (1, 'm1', 'harbour', 'discovery', 'gone', '2026-01-01'),
             (2, 'm9', 'harbour', 'discovery', 'stays', '2026-01-02');
         INSERT INTO session_summaries VALUES (1, 'm1', 'harbour', 'gone too', '2026-01-01');
         INSERT INTO user_prompts VALUES (1, 's1', 'gone as well', '2026-01-01');",
    )
    .unwrap();
    file
}

#[test]
fn a_first_import_leaves_out_a_deleted_chat() {
    let home = Home::new();
    home.chat("s1", &[prompt("hello")]);
    ok(&home, &["delete", "--chat", "s1", "--yes"]);
    let file = claude_mem_chats(&home);
    let text = ok(&home, &["import", "claude-mem", file.to_str().unwrap()]);
    assert_eq!(home.number("SELECT count(*) FROM imports"), 1, "{text}");
    assert_eq!(
        home.number("SELECT count(*) FROM imports WHERE body = 'stays'"),
        1
    );
    // Without claude-mem's chats table naming them, only prompts can be told.
    let home = Home::new();
    home.chat("s1", &[prompt("hello")]);
    ok(&home, &["delete", "--chat", "s1", "--yes"]);
    let file = claude_mem_chats(&home);
    Connection::open(&file)
        .unwrap()
        .execute_batch("ALTER TABLE sdk_sessions DROP COLUMN memory_session_id")
        .unwrap();
    let text = ok(&home, &["import", "claude-mem", file.to_str().unwrap()]);
    assert_eq!(home.number("SELECT count(*) FROM imports"), 3, "{text}");
    assert!(text.contains("cannot be told"), "{text}");
}

#[test]
fn a_record_deleted_while_being_summarised_is_left_out() {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    home.chat("s1", &chat_lines());
    let mut running = home
        .command(&["summarise"])
        .env("FAKE_CLAUDE_MODE", "wait")
        .env("FAKE_CLAUDE_REPLY", good_reply().to_string())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while home.calls().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(20), "{}", home.log());
        thread::sleep(Duration::from_millis(20));
    }
    ok(
        &home,
        &["delete", &id(&home, "prompt", "semicolons"), "--yes"],
    );
    fs::write(home.dir.path().join("calls.jsonl.go"), "").unwrap();
    assert!(running.wait().unwrap().success());
    assert_eq!(home.notes(), [], "{}", home.log());
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 0);
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 1);
    home.make_due();
    assert_eq!(home.good(), 1);
    assert!(!home.input(1).contains("semicolons as the separator"));
}

#[test]
fn a_saved_reply_is_dropped_when_its_record_is_deleted() {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    // A folder where the chat file goes, so that the reply waits.
    let month = home.time(&[])[..7].to_string();
    let blocked = home.memory().join(format!("chats-{month}-testpc.md"));
    fs::create_dir_all(&blocked).unwrap();
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 0);
    ok(
        &home,
        &["delete", &id(&home, "prompt", "semicolons"), "--yes"],
    );
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 0);
    fs::remove_dir(&blocked).unwrap();
    home.make_due();
    assert_eq!(home.summarise(&[]), 1);
    assert_eq!(home.calls().len(), 2);
}

#[test]
fn chat_entries_in_another_profiles_memory_folder_are_found() {
    let home = summarised();
    // A second profile, whose settings keep memory somewhere of its own.
    let profile = home.dir.path().join("work-profile");
    let shared = home.dir.path().join("work-memory");
    fs::create_dir_all(profile.join("projects")).unwrap();
    fs::create_dir_all(&shared).unwrap();
    let settings = json!({"autoMemoryDirectory": shared});
    fs::write(profile.join("settings.json"), settings.to_string()).unwrap();
    let moved = shared.join(name(&chats_file(&home)));
    fs::rename(chats_file(&home), &moved).unwrap();
    home.database()
        .execute(
            "UPDATE sessions SET projects = ?1 WHERE session_id = 's1'",
            [rusty_mem::project::folder_key(&profile.join("projects"))],
        )
        .unwrap();
    ok(&home, &["delete", "--chat", "s1", "--yes"]);
    assert_eq!(entries(&moved), 1);
}

#[test]
fn a_log_that_cannot_be_emptied_is_said_and_finished_later() {
    let home = Home::new();
    home.chat("s1", &[prompt(&format!("{WORD} one")), prompt("two")]);
    let record = id(&home, "prompt", WORD);
    let args = ["delete", record.as_str(), "--yes"];
    // Someone else in the middle of reading.
    let reader: Connection = home.database();
    reader.execute_batch("BEGIN").unwrap();
    reader
        .query_row("SELECT count(*) FROM records", [], |r| r.get::<_, i64>(0))
        .unwrap();
    let text = unfinished(&run(&home, &args));
    for part in ["rusty-mem.db-wal", "again"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    reader.execute_batch("COMMIT").unwrap();
    let text = ok(&home, &args);
    assert!(text.contains("already deleted"), "{text}");
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
    assert_eq!(
        home.number("SELECT count(*) FROM meta WHERE key = 'log_to_empty'"),
        0
    );
    drop(reader);
}

/// A summary run, or the next chat starting, finishes it too.
#[test]
fn ordinary_clean_up_empties_a_log_left_behind() {
    let clean_ups: [fn(&Home); 2] = [
        |home| {
            home.summarise(&[]);
        },
        |home| {
            home.hook("SessionStart", "s2");
        },
    ];
    for clean_up in clean_ups {
        let home = Home::new();
        home.chat("s1", &[prompt(&format!("{WORD} one")), prompt("two")]);
        home.write("s2", None, &[prompt("another chat")]);
        let record = id(&home, "prompt", WORD);
        let reader: Connection = home.database();
        reader.execute_batch("BEGIN").unwrap();
        reader
            .query_row("SELECT count(*) FROM records", [], |r| r.get::<_, i64>(0))
            .unwrap();
        unfinished(&run(&home, &["delete", &record, "--yes"]));
        reader.execute_batch("COMMIT").unwrap();
        clean_up(&home);
        assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
        drop(reader);
    }
}
