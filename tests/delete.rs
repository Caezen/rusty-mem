//! Runs `delete` as a person would, and checks that what was deleted stays so.
//! long-file: ok, the cases share one set of helpers.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};

mod common;
use common::*;

/// A word found nowhere else, so that its bytes can be looked for.
const WORD: &str = "zyzzogeton";

fn run(home: &Home, args: &[&str]) -> Output {
    home.command(args)
        .env_remove("RUSTY_MEM_TEST_TERMINAL")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn ok(home: &Home, args: &[&str]) -> String {
    let out = run(home, args);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// Answers the question a terminal would be asked.
fn answer(home: &Home, args: &[&str], typed: &str) -> Output {
    let mut child = home
        .command(args)
        .env("RUSTY_MEM_TEST_TERMINAL", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(typed.as_bytes()).unwrap();
    drop(stdin);
    child.wait_with_output().unwrap()
}

/// The ID of the item whose text holds `word`, of a kind.
fn id(home: &Home, kind: &str, word: &str) -> String {
    let text = ok(home, &["list", "--kind", kind, "--limit", "100", "--json"]);
    let found: Value = serde_json::from_str(&text).unwrap();
    let hit = found.as_array().unwrap().iter().find(|hit| {
        let holds = |key: &str| hit[key].as_str().unwrap().contains(word);
        holds("snippet") || holds("title")
    });
    hit.unwrap_or_else(|| panic!("{word}: {text}"))["id"].to_string()
}

fn records(home: &Home) -> i64 {
    home.number("SELECT count(*) FROM records")
}

/// Forgets how far the transcripts were read, so that they are read from the start.
fn read_again(home: &Home, session: &str) {
    home.database().execute("DELETE FROM sources", []).unwrap();
    home.hook("Stop", session);
}

/// Whether the word is anywhere in the data folder's files.
fn held(dir: &Path, word: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(held(&path, word));
        } else if fs::read(&path).is_ok_and(|bytes| {
            bytes
                .to_ascii_lowercase()
                .windows(word.len())
                .any(|part| part == word.as_bytes())
        }) {
            found.push(path);
        }
    }
    found
}

fn queued(text: &str, at: &str) -> Value {
    json!({"type": "attachment", "at": at, "attachment": {"type": "queued_command",
        "commandMode": "prompt", "origin": {"kind": "human"}, "prompt": text}})
}

/// A home where the hooks have run before, so that new transcripts are read.
fn installed() -> Home {
    let home = Home::new();
    home.hook("Stop", "none");
    home
}

#[test]
fn deleted_record_is_gone_everywhere() {
    let home = installed();
    let typed = format!("Please {WORD} the lighthouse");
    let at = home.time(&["-1 day"]);
    // Typed while Claude was working: the transcript holds it twice.
    home.write("s1", Some(&at), &[queued(&typed, &at), prompt(&typed)]);
    home.write("s1", None, &[reply("Painting it now.")]);
    home.hook("Stop", "s1");
    // More writes, so that the search index is in more than one piece.
    for n in 0..5 {
        home.write("s1", None, &[reply(&format!("Coat {n} is on."))]);
        home.hook("Stop", "s1");
    }
    assert_eq!(records(&home), 7);
    // What a summary run that was cut short leaves behind.
    fs::create_dir_all(home.data().join("claude-run")).unwrap();
    fs::write(home.data().join("claude-run/input.txt"), &typed).unwrap();
    let prompt_id = id(&home, "prompt", WORD);
    // Held open, so that the log is not removed by being closed.
    let open: Connection = home.database();
    open.query_row("SELECT count(*) FROM records", [], |r| r.get::<_, i64>(0))
        .unwrap();
    assert!(!held(&home.data(), WORD).is_empty());
    let text = ok(&home, &["delete", &prompt_id, "--yes"]);
    assert!(text.contains(WORD), "what goes is shown: {text}");
    assert!(text.contains("may still mention it"), "{text}");
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
    drop(open);
    assert_eq!(records(&home), 6);
    assert_eq!(
        home.number("SELECT count(*) FROM doc_vectors"),
        home.number("SELECT count(*) FROM docs")
    );
    assert_eq!(
        ok(&home, &["search", WORD, "--kind", "prompt"]),
        "Nothing found.\n"
    );
    // Neither of the two lines brings it back.
    read_again(&home, "s1");
    assert_eq!(records(&home), 6);
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
}

#[test]
fn a_twin_that_arrives_later_is_not_stored() {
    let home = installed();
    let typed = format!("Please {WORD} the lighthouse");
    let at = home.time(&["-1 day"]);
    home.write("s1", Some(&at), &[queued(&typed, &at)]);
    home.hook("Stop", "s1");
    ok(&home, &["delete", &id(&home, "prompt", WORD), "--yes"]);
    home.write("s1", Some(&at), &[prompt(&typed)]);
    home.hook("Stop", "s1");
    assert_eq!(records(&home), 0);
    // The same words another day are another prompt.
    home.write("s1", None, &[prompt(&typed)]);
    let later = home.time(&["-1 hour"]);
    home.write("s1", Some(&later), &[prompt("something else")]);
    home.hook("Stop", "s1");
    assert_eq!(records(&home), 1);
}

/// Two chats summarised into one chat file, `s1` first.
fn summarised() -> Home {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 1);
    home.chat("s2", &chat_lines());
    assert_eq!(home.summarise(&[]), 1);
    home
}

fn chats_file(home: &Home) -> PathBuf {
    let notes = home.notes();
    let name = &notes
        .iter()
        .find(|(name, _)| name.starts_with("chats-"))
        .unwrap()
        .0;
    home.memory().join(name)
}

#[test]
fn deleted_chat_stays_deleted() {
    let home = summarised();
    let file = chats_file(&home);
    let mut before = fs::read_to_string(&file).unwrap();
    before.push_str("A line added by hand.\n");
    fs::write(&file, &before).unwrap();
    // Without its own entry, byte for byte.
    let first = before.find("\n## ").unwrap();
    let second = first + 1 + before[first + 1..].find("\n## ").unwrap();
    let expected = format!("{}{}", &before[..first], &before[second..]);
    assert!(before[first..second].contains("rusty-mem:s1:"));
    home.write("s1", None, &[prompt(&format!("Also {WORD}"))]);
    home.chat("s1", &[edit("/work/demo/more.rs")]);

    let text = ok(&home, &["delete", "--chat", "s1", "--yes"]);
    assert!(
        text.contains("chat s1 (demo): 7 records, 1 summary,"),
        "{text}"
    );
    assert!(
        text.contains("1 entry in ") && !text.contains(r"\\?\"),
        "{text}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), expected);
    let gone = |home: &Home| {
        for sql in [
            "SELECT count(*) FROM sessions WHERE session_id != 's2'",
            "SELECT count(*) FROM records WHERE session_id NOT IN (SELECT id FROM sessions)",
            "SELECT count(*) FROM summaries WHERE session_id NOT IN (SELECT id FROM sessions)",
            "SELECT count(*) FROM jobs",
        ] {
            assert_eq!(home.number(sql), 0, "{sql}");
        }
    };
    gone(&home);
    // Later messages, from the chat or a subagent of it, by any hook or the sweep.
    home.write(
        "s1",
        None,
        &[prompt("one more thing"), edit("/work/demo/x.rs")],
    );
    let subagents = home.transcript("s1").with_extension("").join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    let line = json!({"type": "assistant", "uuid": "sub1", "agentId": "a1",
        "timestamp": home.time(&["-1 day"]),
        "message": {"content": [{"type": "text", "text": "from a helper"}]}});
    fs::write(subagents.join("agent-a1.jsonl"), format!("{line}\n")).unwrap();
    home.hook("Stop", "s1");
    home.hook("SessionEnd", "s1");
    read_again(&home, "s1");
    home.database().execute("DELETE FROM sources", []).unwrap();
    home.database()
        .execute("DELETE FROM meta WHERE key LIKE 'swept:%'", [])
        .unwrap();
    home.leave_alone("s1");
    home.summarise(&[]);
    gone(&home);
    // A chat resumed under a new ID starts with copies of the old lines.
    let copied = fs::read_to_string(home.transcript("s1")).unwrap();
    let old: String = copied.lines().take(5).map(|l| format!("{l}\n")).collect();
    fs::write(home.transcript("s3"), old).unwrap();
    home.hook("Stop", "s3");
    assert_eq!(
        home.number(
            "SELECT count(*) FROM records r JOIN sessions s ON s.id = r.session_id
             WHERE s.session_id = 's3'"
        ),
        0
    );
}

#[test]
fn a_chat_can_be_named_by_one_of_its_records() {
    let home = Home::new();
    home.chat("s1", &[prompt(&format!("{WORD} one")), prompt("two")]);
    home.chat("s2", &[prompt("three")]);
    let record = id(&home, "prompt", WORD);
    ok(&home, &["delete", "--chat", &record, "--yes"]);
    assert_eq!(records(&home), 1);
    let out = run(&home, &["delete", "--chat", "nothing-such", "--yes"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[test]
fn a_summary_finished_after_the_delete_is_not_written() {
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
    ok(&home, &["delete", "--chat", "s1", "--yes"]);
    fs::write(home.dir.path().join("calls.jsonl.go"), "").unwrap();
    assert!(running.wait().unwrap().success());
    assert_eq!(home.notes(), [], "{}", home.log());
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 0);
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
}

#[test]
fn a_deleted_summary_leaves_the_chat_file() {
    let home = summarised();
    let file = chats_file(&home);
    let summary = id(&home, "summary", "Added a CSV export");
    let entries = |file: &Path| fs::read_to_string(file).unwrap().matches("\n## ").count();
    assert_eq!(entries(&file), 2);
    ok(&home, &["delete", &summary, "--yes"]);
    assert_eq!(entries(&file), 1);
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 1);
    assert_eq!(home.summarise(&[]), 0);
    assert_eq!(entries(&file), 1);
}

#[test]
fn a_deleted_note_is_not_written_again() {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    // A folder where the chat file goes: the decision is written and the rest must wait.
    let month = home.time(&[])[..7].to_string();
    let blocked = home.memory().join(format!("chats-{month}-testpc.md"));
    fs::create_dir_all(&blocked).unwrap();
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 0);
    let note = id(&home, "decision", "separator");
    let text = ok(&home, &["delete", &note, "--yes"]);
    assert!(text.contains("git history"), "{text}");
    fs::remove_dir(&blocked).unwrap();
    home.make_due();
    assert_eq!(home.summarise(&[]), 1);
    let notes = home.notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].0.starts_with("chats-"));
    // The saved reply held the note's text; it is gone from there too.
    assert_eq!(
        home.number("SELECT count(*) FROM summaries WHERE reply LIKE '%semicolons%'"),
        0
    );
}

/// A claude-mem database holding one observation for a project.
fn claude_mem(home: &Home, project: &str) -> PathBuf {
    let file = home.dir.path().join("claude-mem.db");
    let db = Connection::open(&file).unwrap();
    db.execute_batch(
        "CREATE TABLE observations(id INTEGER PRIMARY KEY, project TEXT, type TEXT,
             narrative TEXT, created_at TEXT);
         CREATE TABLE session_summaries(id INTEGER PRIMARY KEY, project TEXT, request TEXT,
             created_at TEXT);
         CREATE TABLE sdk_sessions(content_session_id TEXT, project TEXT);
         CREATE TABLE user_prompts(id INTEGER PRIMARY KEY, content_session_id TEXT,
             prompt_text TEXT, created_at TEXT);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO observations(project, type, narrative, created_at)
         VALUES (?1, 'discovery', ?2, '2026-03-04T10:00:00Z')",
        (project, format!("The {WORD} nests here.")),
    )
    .unwrap();
    file
}

#[test]
fn deleted_import_stays_deleted() {
    let home = Home::new();
    let file = claude_mem(&home, "harbour");
    let import = ["import", "claude-mem", file.to_str().unwrap()];
    ok(&home, &import);
    ok(&home, &["delete", &id(&home, "discovery", WORD), "--yes"]);
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
    let text = ok(&home, &import);
    assert!(
        text.contains("observations: 1 read, 0 imported, 0 already there, 0 skipped"),
        "{text}"
    );
    assert!(text.contains("1 deleted earlier"), "{text}");
    assert_eq!(home.number("SELECT count(*) FROM imports"), 0);
    // Nor after a reinstall, which marks the transcripts as seen and leaves the data.
    assert_eq!(home.number("SELECT count(*) FROM deleted"), 1);
}

#[test]
fn delete_asks_first() {
    let home = Home::new();
    home.chat("s1", &[prompt(&format!("{WORD} one"))]);
    let record = id(&home, "prompt", WORD);
    for typed in ["n\n", "\n", ""] {
        let out = answer(&home, &["delete", &record], typed);
        assert_eq!(out.status.code(), Some(1), "{typed:?} {out:?}");
        let text = said(&out);
        assert!(text.contains(WORD) && text.contains("[y/N]"), "{text}");
        assert!(text.contains("Nothing was deleted"), "{text}");
        assert_eq!(records(&home), 1);
    }
    let out = answer(&home, &["delete", &record], "y\n");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(records(&home), 0);
}

#[test]
fn no_terminal_needs_yes() {
    let home = Home::new();
    home.chat("s1", &[prompt(&format!("{WORD} one"))]);
    let record = id(&home, "prompt", WORD);
    let out = run(&home, &["delete", &record]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(said(&out).contains("--yes"), "{out:?}");
    assert_eq!(records(&home), 1);
}

#[test]
fn dry_run_changes_nothing() {
    let home = summarised();
    let before = (home.notes(), records(&home));
    let summary = id(&home, "summary", "Added a CSV export");
    for target in [
        &["--chat", "s1"][..],
        &["--project", "demo"],
        &[summary.as_str()],
    ] {
        let text = ok(&home, &[&["delete", "--dry-run"], target].concat());
        assert!(text.contains("Dry run"), "{text}");
    }
    assert_eq!((home.notes(), records(&home)), before);
    assert_eq!(home.number("SELECT count(*) FROM deleted"), 0);
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 2);
}

#[test]
fn other_notes_are_refused() {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    let hand = "---\nname: decision-mine-cd34\ndescription: mine\n---\nKeep the gulls.\n";
    fs::write(home.memory().join("decision-mine-cd34.md"), hand).unwrap();
    fs::write(home.memory().join("todo.md"), "- [ ] feed the puffins\n").unwrap();
    let extra = home.dir.path().join("extra");
    fs::create_dir_all(&extra).unwrap();
    let ours = "---\nname: decision-away-ef56\ndescription: d\nmetadata:\n  \
                source: rusty-mem\n---\nKeep the terns.\n";
    fs::write(extra.join("decision-away-ef56.md"), ours).unwrap();
    home.config(json!({"extra_note_folders": [extra]}));
    home.chat("s1", &[prompt(&format!("{WORD} one"))]);
    let record = id(&home, "prompt", WORD);
    for (kind, word) in [
        ("note", "gulls"),
        ("note", "puffins"),
        ("decision", "terns"),
    ] {
        let note = id(&home, kind, word);
        // Asked for with something that may go: nothing does.
        let out = run(&home, &["delete", &record, &note, "--yes"]);
        assert_eq!(out.status.code(), Some(1), "{word}: {out:?}");
        assert_eq!(records(&home), 1);
    }
    let out = run(&home, &["delete", "9999", "--yes"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(home.notes().len(), 2);
    assert!(extra.join("decision-away-ef56.md").exists());
    for args in [
        &["delete"][..],
        &["delete", "--yes"],
        &["delete", "1", "--chat", "s1"],
        &["delete", "--chat", "s1", "--project", "demo"],
        &["delete", "word"],
    ] {
        assert_eq!(run(&home, args).status.code(), Some(1), "{args:?}");
    }
}

#[test]
fn project_delete_keeps_markdown() {
    let home = summarised();
    // Another project, which stays.
    let other = home.projects().join("other");
    fs::create_dir_all(&other).unwrap();
    let line = json!({"type": "user", "uuid": "o1", "timestamp": home.time(&["-1 day"]),
        "cwd": home.dir.path().join("elsewhere"), "message": {"content": "keep me"}});
    fs::write(other.join("o.jsonl"), format!("{line}\n")).unwrap();
    home.leave_alone("s1");
    home.database()
        .execute("DELETE FROM meta WHERE key LIKE 'swept:%'", [])
        .unwrap();
    age(&other.join("o.jsonl"));
    home.summarise(&[]);
    let file = claude_mem(&home, "demo");
    let import = ["import", "claude-mem", file.to_str().unwrap()];
    ok(&home, &import);
    let notes = home.notes();
    let text = ok(&home, &["delete", "--project", "demo", "--yes"]);
    for (name, _) in &notes {
        assert!(text.contains(name.as_str()), "{name} is listed: {text}");
    }
    assert_eq!(home.notes(), notes);
    assert_eq!(records(&home), 1);
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 0);
    assert_eq!(home.number("SELECT count(*) FROM imports"), 0);
    ok(&home, &import);
    read_again(&home, "s1");
    read_again(&home, "s2");
    assert_eq!(home.number("SELECT count(*) FROM imports"), 0);
    assert_eq!(
        home.number(
            "SELECT count(*) FROM records r JOIN sessions s ON s.id = r.session_id
             WHERE s.session_id IN ('s1', 's2')"
        ),
        0
    );
    let out = run(&home, &["delete", "--project", "nowhere", "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(said(&out).contains("No project is called"));
}
