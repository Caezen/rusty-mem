//! Runs `rusty-mem summarise` against the `fake_claude` example.

use std::env::consts::EXE_SUFFIX;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use rusty_mem::capture::capture_session;
use rusty_mem::store::Store;
use rusty_mem::summary;
use serde_json::{Value, json};

struct Home {
    dir: tempfile::TempDir,
    next: std::cell::Cell<u32>,
}

fn fake_claude() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_rusty-mem"))
        .with_file_name("examples")
        .join(format!("fake_claude{EXE_SUFFIX}"))
}

/// Put together here so that nothing that looks like a key is in the source.
fn secret(tag: &str) -> String {
    format!("sk-{tag}{}", "a1B2c3D4e5".repeat(3))
}

fn prompt(text: &str) -> Value {
    json!({"type": "user", "message": {"content": text}})
}

fn reply(text: &str) -> Value {
    json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}})
}

fn edit(path: &str) -> Value {
    json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Edit", "input": {"file_path": path}}]}})
}

/// A chat worth summarising.
fn chat_lines() -> Vec<Value> {
    vec![
        prompt("Add a CSV export to the report page"),
        reply("I will add it."),
        edit("/work/demo/export.rs"),
        prompt("Use semicolons as the separator"),
        prompt("That works, thank you"),
    ]
}

fn good_reply() -> Value {
    json!({"title": "Added a CSV export", "summary": ["Added the export.", "Tests to write."],
        "notes": [{"kind": "decision", "title": "../../Semicolon separator",
            "description": "CSV exports use semicolons", "body": "Separate with semicolons.",
            "why": "The user asked for it.", "how_to_apply": "Any new export."}]})
}

impl Home {
    fn new() -> Home {
        let home = Home {
            dir: tempfile::tempdir().unwrap(),
            next: Default::default(),
        };
        fs::create_dir_all(home.projects().join("demo")).unwrap();
        fs::create_dir_all(home.data()).unwrap();
        home.config(json!({}));
        home
    }

    fn config(&self, extra: Value) {
        let mut config = json!({"claude_path": fake_claude(), "machine_name": "testpc"});
        for (key, value) in extra.as_object().unwrap() {
            config[key] = value.clone();
        }
        fs::write(self.data().join("config.json"), config.to_string()).unwrap();
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn projects(&self) -> PathBuf {
        self.dir.path().join("claude/projects")
    }

    fn memory(&self) -> PathBuf {
        self.projects().join("demo/memory")
    }

    fn call_log(&self) -> PathBuf {
        self.dir.path().join("calls.jsonl")
    }

    /// Adds lines to a chat's transcript, captures them and queues the chat, as the hooks do.
    fn chat(&self, session: &str, lines: &[Value]) {
        let transcript = self.projects().join(format!("demo/{session}.jsonl"));
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&transcript)
            .unwrap();
        for line in lines {
            self.next.set(self.next.get() + 1);
            let n = self.next.get();
            let mut line = line.clone();
            line["uuid"] = json!(format!("u{n}"));
            line["timestamp"] = json!(format!("2026-01-01T10:{:02}:{:02}Z", n / 60, n % 60));
            line["cwd"] = json!(self.dir.path().join("work"));
            writeln!(file, "{line}").unwrap();
        }
        drop(file);
        let mut store = Store::open(&self.data()).unwrap();
        capture_session(&mut store, session, &transcript, self.dir.path()).unwrap();
        store
            .write(|tx| {
                let found = tx.query_row(
                    "SELECT id FROM sessions WHERE session_id = ?1",
                    [session],
                    |r| r.get(0),
                )?;
                summary::queue(tx, found)
            })
            .unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rusty-mem"));
        command
            .args(args)
            .env("RUSTY_MEM_DATA_DIR", self.data())
            .env("RUSTY_MEM_PROJECTS_DIR", self.projects())
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("claude"))
            .env("FAKE_CLAUDE_LOG", self.call_log())
            .env_remove("FAKE_CLAUDE_REPLY")
            .env_remove("FAKE_CLAUDE_MODE")
            .env_remove("RUSTY_MEM_TEST_TIMEOUT_MS")
            .env_remove("RUSTY_MEM_CHILD");
        command
    }

    fn summarise(&self, envs: &[(&str, &str)]) -> usize {
        let output: Output = self
            .command(&["summarise"])
            .envs(envs.iter().copied())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let said = String::from_utf8_lossy(&output.stdout);
        let count = said.trim().strip_prefix("Summarised ").unwrap_or_default();
        count.trim_end_matches('.').parse().unwrap_or_else(|_| panic!("{output:?}"))
    }

    fn good(&self) -> usize {
        self.summarise(&[("FAKE_CLAUDE_REPLY", &good_reply().to_string())])
    }

    fn calls(&self) -> Vec<Value> {
        fs::read_to_string(self.call_log())
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn input(&self, call: usize) -> String {
        self.calls()[call]["input"].as_str().unwrap().to_string()
    }

    /// The names and text of the files in the memory folder.
    fn notes(&self) -> Vec<(String, String)> {
        let mut notes: Vec<(String, String)> = fs::read_dir(self.memory())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (name, fs::read_to_string(entry.path()).unwrap())
            })
            .collect();
        notes.sort();
        notes
    }

    fn database(&self) -> Connection {
        Connection::open(self.data().join("rusty-mem.db")).unwrap()
    }

    fn number(&self, sql: &str) -> i64 {
        self.database().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn make_due(&self) {
        self.database()
            .execute("UPDATE jobs SET not_before = 0", [])
            .unwrap();
    }
}

#[test]
fn good_reply_writes_notes() {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 1);
    let notes = home.notes();
    assert_eq!(notes.len(), 2, "{notes:?}");
    let (chats, decision) = (&notes[0], &notes[1]);
    assert!(chats.0.starts_with("chats-") && chats.0.ends_with("-testpc.md"));
    assert!(chats.1.contains("Added a CSV export\n- Added the export.\n- Tests to write.\n"));
    assert!(chats.1.contains("<!-- rusty-mem:s1:5 -->"), "{}", chats.1);
    assert!(decision.0.starts_with("decision-semicolon-separator-"));
    assert!(decision.1.contains("source: rusty-mem\n  project: \"demo\"\n"));
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
    assert_eq!(home.number("SELECT summarised_to FROM sessions"), 5);
    assert_eq!(
        home.number(
            "SELECT count(*) FROM docs d JOIN doc_vectors v ON v.doc_id = d.id
             WHERE d.src = 'summary'"
        ),
        1
    );
    let found = home
        .command(&["search", "spreadsheet export", "--kind", "summary"])
        .output()
        .unwrap();
    let found = String::from_utf8_lossy(&found.stdout);
    assert!(found.contains("Added a CSV export"), "{found}");
    // Nothing is left to do.
    assert_eq!(home.good(), 0);
    assert_eq!(home.calls().len(), 1);
}

#[test]
fn arguments_and_environment_are_right() {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    let inherited = [
        ("CLAUDECODE", "1"),
        ("CLAUDE_CODE_ENTRYPOINT", "cli"),
        ("CLAUDE_CODE_SESSION_ID", "abc"),
    ];
    assert_eq!(home.summarise(&inherited), 1);
    let call = &home.calls()[0];
    let args: Vec<&str> = call["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    let fixed = [
        "-p",
        "--model",
        "sonnet",
        "--tools",
        "",
        "--strict-mcp-config",
        "--setting-sources",
        "",
        "--no-session-persistence",
        "--system-prompt",
    ];
    assert_eq!(args[..10], fixed);
    assert!(args[10].contains("data"), "{}", args[10]);
    assert_eq!(
        args[11..14],
        ["--output-format", "json", "--json-schema"]
    );
    let schema: Value = serde_json::from_str(args[14]).unwrap();
    assert_eq!(schema["properties"]["notes"]["maxItems"], 3);
    assert_eq!(args.len(), 15);
    assert_eq!(call["child"], "1");
    assert_eq!(call["inherited"], json!([]));
    assert_eq!(call["files_in_cwd"], 0);
    let cwd = fs::canonicalize(call["cwd"].as_str().unwrap()).unwrap();
    assert!(cwd.starts_with(fs::canonicalize(home.data()).unwrap()));
    let input = home.input(0);
    for part in [
        "User: Add a CSV export",
        "Claude: I will add it.",
        "User: Use semicolons",
        "- /work/demo/export.rs",
    ] {
        assert!(input.contains(part), "{part}: {input}");
    }
}

/// An npm installation of Claude Code is a batch file, whose arguments Windows reads twice.
#[cfg(windows)]
#[test]
fn a_batch_file_gets_the_same_arguments() {
    let home = Home::new();
    let batch = home.dir.path().join("claude.cmd");
    let text = format!("@echo off\r\n\"{}\" %*\r\n", fake_claude().display());
    fs::write(&batch, text).unwrap();
    home.chat("s1", &chat_lines());
    assert_eq!(home.summarise(&[]), 1);
    home.config(json!({"claude_path": batch}));
    home.chat("s2", &chat_lines());
    assert_eq!(home.summarise(&[]), 1);
    let calls = home.calls();
    assert_eq!(calls[1]["args"], calls[0]["args"]);
    // Killing the batch file must also stop what it started.
    home.chat("s3", &chat_lines());
    let envs = [("FAKE_CLAUDE_MODE", "hang"), ("RUSTY_MEM_TEST_TIMEOUT_MS", "1500")];
    assert_eq!(home.summarise(&envs), 0);
    assert_eq!(home.calls().len(), 3);
    thread::sleep(Duration::from_secs(4));
    assert!(!home.dir.path().join("calls.jsonl.finished").exists());
}

#[test]
fn secrets_are_not_sent_or_written() {
    let home = Home::new();
    let mut lines = chat_lines();
    lines.push(prompt(&format!("the key is {}", secret("chat"))));
    home.chat("s1", &lines);
    // A note edited by hand since it was written.
    fs::create_dir_all(home.memory()).unwrap();
    let note = format!(
        "---\nname: lesson-keys-aaaa\ndescription: never paste {}\nmetadata:\n  \
         source: rusty-mem\n---\nx\n",
        secret("note")
    );
    fs::write(home.memory().join("lesson-keys-aaaa.md"), &note).unwrap();
    let mut reply = good_reply();
    reply["title"] = json!(format!("Set {}", secret("title")));
    reply["summary"] = json!([format!("Used {}", secret("line"))]);
    for field in ["title", "description", "body", "why", "how_to_apply"] {
        reply["notes"][0][field] = json!(format!("value {}", secret(field)));
    }
    let envs = [("FAKE_CLAUDE_REPLY", &*reply.to_string())];
    assert_eq!(home.summarise(&envs), 1);
    let input = home.input(0);
    assert!(input.contains("lesson-keys-aaaa: never paste [removed"), "{input}");
    let mut everything = input;
    for (name, text) in home.notes() {
        if name != "lesson-keys-aaaa.md" {
            everything += &name;
            everything += &text;
        }
    }
    let stored: String = home
        .database()
        .query_row("SELECT title || body || reply FROM summaries", [], |r| {
            r.get(0)
        })
        .unwrap();
    everything += &stored;
    assert!(!everything.to_lowercase().contains("a1b2c3d4e5"), "{everything}");
}

#[test]
fn bad_replies_are_retried_later() {
    for mode in ["badjson", "schema", "error", "exit1", "missing"] {
        let home = Home::new();
        if mode == "missing" {
            home.config(json!({"claude_path": home.dir.path().join("no-such-claude")}));
        }
        home.chat("s1", &chat_lines());
        let envs = [("FAKE_CLAUDE_MODE", mode)];
        assert_eq!(home.summarise(&envs), 0, "{mode}");
        assert!(home.notes().is_empty(), "{mode}");
        assert_eq!(home.number("SELECT count(*) FROM summaries"), 0, "{mode}");
        assert_eq!(home.number("SELECT attempts FROM jobs"), 1, "{mode}");
        let wait = home.number("SELECT not_before - unixepoch() FROM jobs");
        assert!((590..=600).contains(&wait), "{mode}: {wait}");
        assert_eq!(
            home.number("SELECT count(*) FROM jobs WHERE length(last_error) > 0"),
            1
        );
        let log = fs::read_to_string(home.data().join("rusty-mem.log")).unwrap();
        assert!(log.contains("summary"), "{mode}: {log}");
    }
}

#[test]
fn retries_stop_until_the_chat_moves_on() {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    let envs = [("FAKE_CLAUDE_MODE", "exit1")];
    for (attempt, wait) in [(1, 600), (2, 3600), (3, 21600), (4, 86400), (5, 86400)] {
        home.make_due();
        home.summarise(&envs);
        assert_eq!(home.calls().len(), attempt);
        let left = home.number("SELECT not_before - unixepoch() FROM jobs");
        assert!((wait - 10..=wait).contains(&left), "{attempt}: {left}");
        // Not due yet.
        home.summarise(&envs);
        assert_eq!(home.calls().len(), attempt);
    }
    home.make_due();
    home.summarise(&envs);
    assert_eq!(home.calls().len(), 5);
    // Queued again with nothing new, it stays given up.
    home.chat("s1", &[]);
    assert_eq!(home.number("SELECT attempts FROM jobs"), 5);
    home.chat("s1", &[prompt("one more thing")]);
    assert_eq!(home.number("SELECT attempts FROM jobs"), 0);
    assert_eq!(home.good(), 1);
}

#[test]
fn hung_process_is_killed() {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    let start = Instant::now();
    let envs = [("FAKE_CLAUDE_MODE", "hang"), ("RUSTY_MEM_TEST_TIMEOUT_MS", "1500")];
    assert_eq!(home.summarise(&envs), 0);
    assert!(start.elapsed() < Duration::from_secs(30), "{:?}", start.elapsed());
    assert_eq!(home.number("SELECT attempts FROM jobs"), 1);
    thread::sleep(Duration::from_secs(4));
    assert!(!home.dir.path().join("calls.jsonl.finished").exists());
    assert!(home.notes().is_empty());
}

#[test]
fn restart_after_saved_reply_does_not_ask_again() {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 1);
    let before = home.notes();
    // As if the PC had gone off after the reply was saved, with one note still to write.
    home.database()
        .execute_batch(
            "UPDATE summaries SET written = 0;
             INSERT INTO jobs(session_id, queued_at, not_before, seen_to) VALUES (1, 0, 0, 5)",
        )
        .unwrap();
    fs::remove_file(home.memory().join(&before[0].0)).unwrap();
    assert_eq!(home.summarise(&[("FAKE_CLAUDE_MODE", "exit1")]), 1);
    assert_eq!(home.calls().len(), 1);
    assert_eq!(home.notes(), before);
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
}

#[test]
fn only_one_runs_at_a_time() {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    let lock = fs::File::create(home.data().join("summarise.lock")).unwrap();
    lock.lock().unwrap();
    assert_eq!(home.good(), 0);
    assert!(home.calls().is_empty());
    drop(lock);
    assert_eq!(home.good(), 1);
}

#[test]
fn small_chats_are_skipped() {
    let home = Home::new();
    home.chat("s1", &[prompt("hello"), reply("hi"), prompt("bye")]);
    assert_eq!(home.good(), 0);
    assert!(home.calls().is_empty());
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
    // What was skipped counts towards the next look.
    home.chat("s1", &[prompt("one more")]);
    assert_eq!(home.good(), 1);
    assert!(home.input(0).contains("User: hello"));
    // One file change is enough.
    home.chat("s2", &[edit("/work/demo/a.rs")]);
    assert_eq!(home.good(), 1);
}

#[test]
fn second_summary_covers_only_new_activity() {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 1);
    home.chat("s1", &[edit("/work/demo/import.rs"), prompt("Now add an import")]);
    assert_eq!(home.summarise(&[]), 1);
    let input = home.input(1);
    assert!(input.contains("User: Now add an import"), "{input}");
    assert!(!input.contains("semicolons as the separator"), "{input}");
    // The note from the first summary is offered, so that it is not written again.
    assert!(input.contains("CSV exports use semicolons"), "{input}");
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 2);
    let chats = &home.notes()[0].1;
    assert_eq!(chats.matches("\n## ").count(), 2, "{chats}");
}

#[test]
fn long_chat_keeps_start_and_end() {
    let home = Home::new();
    let filler = "word ".repeat(1500);
    let mut lines: Vec<Value> = (0..30)
        .map(|n| prompt(&format!("marker{n:02} {filler}")))
        .collect();
    lines.push(edit("/work/demo/last.rs"));
    home.chat("s1", &lines);
    assert_eq!(home.good(), 1);
    let input = home.input(0);
    assert!(input.len() <= 100 * 1024, "{}", input.len());
    assert!(input.len() > 90 * 1024, "{}", input.len());
    for kept in ["marker00", "marker01", "marker29", "left out", "last.rs"] {
        assert!(input.contains(kept), "{kept}");
    }
    assert!(!input.contains("marker10"));
}

#[test]
fn model_none_does_nothing() {
    let home = Home::new();
    home.config(json!({"model": "none"}));
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 0);
    assert!(home.calls().is_empty() && home.notes().is_empty());
}

#[test]
fn without_a_memory_folder_the_summary_is_kept() {
    let home = Home::new();
    fs::write(
        home.dir.path().join("claude/settings.json"),
        "{\"autoMemoryEnabled\": false}",
    )
    .unwrap();
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 1);
    assert!(!home.memory().exists());
    assert_eq!(home.number("SELECT count(*) FROM summaries WHERE written"), 1);
    assert_eq!(home.number("SELECT count(*) FROM jobs"), 0);
}
