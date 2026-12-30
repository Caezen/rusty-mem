//! A temporary home with Claude Code's folders, Rusty-Mem's and a `fake_claude`.

// Each test program uses its own part of this.
#![allow(dead_code)]

use std::env::consts::EXE_SUFFIX;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime};

use rusqlite::Connection;
use rusty_mem::capture::capture_session;
use rusty_mem::store::Store;
use rusty_mem::summary;
use serde_json::{Value, json};

pub struct Home {
    pub dir: tempfile::TempDir,
    next: std::cell::Cell<u32>,
}

pub fn fake_claude() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_rusty-mem"))
        .with_file_name("examples")
        .join(format!("fake_claude{EXE_SUFFIX}"))
}

/// Put together here so that nothing that looks like a key is in the source.
pub fn secret(tag: &str) -> String {
    format!("sk-{tag}{}", "a1B2c3D4e5".repeat(3))
}

pub fn prompt(text: &str) -> Value {
    json!({"type": "user", "message": {"content": text}})
}

pub fn reply(text: &str) -> Value {
    json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}})
}

pub fn edit(path: &str) -> Value {
    json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Edit", "input": {"file_path": path}}]}})
}

/// A chat worth summarising.
pub fn chat_lines() -> Vec<Value> {
    vec![
        prompt("Add a CSV export to the report page"),
        reply("I will add it."),
        edit("/work/demo/export.rs"),
        prompt("Use semicolons as the separator"),
        prompt("That works, thank you"),
    ]
}

pub fn good_reply() -> Value {
    json!({"title": "Added a CSV export", "done": ["Added the export.", "Tests to write."],
        "notes": [{"kind": "decision", "title": "../../Semicolon separator",
            "description": "CSV exports use semicolons", "body": "Separate with semicolons.",
            "why": "The user asked for it.", "how_to_apply": "Any new export."}]})
}

impl Home {
    pub fn new() -> Home {
        let home = Home {
            dir: tempfile::tempdir().unwrap(),
            next: Default::default(),
        };
        fs::create_dir_all(home.projects().join("demo")).unwrap();
        fs::create_dir_all(home.data()).unwrap();
        home.config(json!({}));
        home
    }

    pub fn config(&self, extra: Value) {
        let mut config = json!({"claude_path": fake_claude(), "machine_name": "testpc"});
        for (key, value) in extra.as_object().unwrap() {
            config[key] = value.clone();
        }
        fs::write(self.data().join("config.json"), config.to_string()).unwrap();
    }

    pub fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    pub fn projects(&self) -> PathBuf {
        self.dir.path().join("claude/projects")
    }

    pub fn memory(&self) -> PathBuf {
        self.projects().join("demo/memory")
    }

    pub fn call_log(&self) -> PathBuf {
        self.dir.path().join("calls.jsonl")
    }

    pub fn transcript(&self, session: &str) -> PathBuf {
        self.projects().join(format!("demo/{session}.jsonl"))
    }

    pub fn work(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    /// Adds lines to a chat's transcript.
    pub fn write(&self, session: &str, at: Option<&str>, lines: &[Value]) {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.transcript(session))
            .unwrap();
        for line in lines {
            self.next.set(self.next.get() + 1);
            let n = self.next.get();
            let mut line = line.clone();
            line["uuid"] = json!(format!("u{n}"));
            // A day ago: idle, and not so old that it is left alone.
            let past = self.time(&["-1 day", &format!("+{n} seconds")]);
            line["timestamp"] = json!(at.map_or(past, str::to_string));
            if line.get("cwd").is_none() {
                line["cwd"] = json!(self.work());
            }
            writeln!(file, "{line}").unwrap();
        }
    }

    /// Adds lines to a chat's transcript, captures them and queues the chat, as the hooks do.
    pub fn chat(&self, session: &str, lines: &[Value]) {
        self.write(session, None, lines);
        let transcript = self.transcript(session);
        let mut store = Store::open(&self.data()).unwrap();
        capture_session(
            &mut store,
            session,
            &transcript,
            self.dir.path(),
            &Default::default(),
        )
        .unwrap();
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

    /// The time now, moved by SQLite's modifiers, as a transcript writes it.
    pub fn time(&self, moved: &[&str]) -> String {
        let moved: String = moved.iter().map(|by| format!(", '{by}'")).collect();
        let sql = format!("SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now'{moved})");
        Connection::open_in_memory()
            .unwrap()
            .query_row(&sql, [], |r| r.get(0))
            .unwrap()
    }

    /// Runs a hook as Claude Code would and returns what it printed.
    pub fn hook(&self, event: &str, session: &str) -> String {
        self.hook_with(event, session, &[])
    }

    pub fn hook_with(&self, event: &str, session: &str, envs: &[(&str, &str)]) -> String {
        let input = json!({"session_id": session, "transcript_path": self.transcript(session),
            "cwd": self.work()});
        let mut child = self
            .command(&["hook", event])
            .envs(envs.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Dates a chat's transcript back, as if nothing had happened for an hour.
    pub fn leave_alone(&self, session: &str) {
        age(&self.transcript(session));
    }

    pub fn log(&self) -> String {
        fs::read_to_string(self.data().join("rusty-mem.log")).unwrap_or_default()
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rusty-mem"));
        command
            .args(args)
            .env("RUSTY_MEM_DATA_DIR", self.data())
            .env("RUSTY_MEM_PROJECTS_DIR", self.projects())
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("claude"))
            .env("RUSTY_MEM_BIN_DIR", self.dir.path().join("bin"))
            .env("FAKE_CLAUDE_LOG", self.call_log())
            .env_remove("FAKE_CLAUDE_REPLY")
            .env_remove("FAKE_CLAUDE_MODE")
            .env_remove("FAKE_CLAUDE_REFUSE")
            .env_remove("RUSTY_MEM_TEST_TIMEOUT_MS")
            .env_remove("RUSTY_MEM_TEST_SUMMARISER")
            .env_remove("RUSTY_MEM_CHILD");
        command
    }

    /// Waits first for a summariser that a hook left running: while it has its turn, another
    /// does nothing.
    pub fn summarise(&self, envs: &[(&str, &str)]) -> usize {
        wait_until("a summariser is still running", || {
            fs::File::create(self.data().join("summarise.lock"))
                .is_ok_and(|lock| lock.try_lock().is_ok())
        });
        self.summarise_now(envs)
    }

    pub fn summarise_now(&self, envs: &[(&str, &str)]) -> usize {
        let output: Output = self
            .command(&["summarise"])
            .envs(envs.iter().copied())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let said = String::from_utf8_lossy(&output.stdout);
        let count = said.trim().strip_prefix("Summarised ").unwrap_or_default();
        count
            .trim_end_matches('.')
            .parse()
            .unwrap_or_else(|_| panic!("{output:?}"))
    }

    pub fn good(&self) -> usize {
        self.summarise(&[("FAKE_CLAUDE_REPLY", &good_reply().to_string())])
    }

    pub fn calls(&self) -> Vec<Value> {
        let log = fs::read_to_string(self.call_log()).unwrap_or_default();
        // A call still being written has no line end yet.
        let whole = log.rfind('\n').map_or("", |end| &log[..end]);
        whole
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn input(&self, call: usize) -> String {
        self.calls()[call]["input"].as_str().unwrap().to_string()
    }

    /// The names and text of the files in the memory folder.
    pub fn notes(&self) -> Vec<(String, String)> {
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

    pub fn database(&self) -> Connection {
        Connection::open(self.data().join("rusty-mem.db")).unwrap()
    }

    pub fn number(&self, sql: &str) -> i64 {
        self.database().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    pub fn make_due(&self) {
        self.database()
            .execute("UPDATE jobs SET not_before = 0", [])
            .unwrap();
    }
}

/// Sets a file's time of change to an hour or so ago.
pub fn age(path: &Path) {
    let file = fs::File::options().append(true).open(path).unwrap();
    let then = SystemTime::now() - Duration::from_secs(2 * 60 * 60);
    file.set_modified(then).unwrap();
}

/// Enough new text for a part summary before the chat is over.
pub fn big_lines() -> Vec<Value> {
    let filler = "word ".repeat(1500);
    let mut lines = chat_lines();
    lines.extend((0..6).map(|n| reply(&format!("part {n} {filler}"))));
    lines
}

/// Waits until `done`, or fails.
pub fn wait_until(what: &str, done: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Home {
    /// Adds lines said `ago`, such as `-1 minute`.
    pub fn say(&self, session: &str, ago: &str, lines: &[Value]) {
        self.write(session, Some(&self.time(&[ago])), lines);
    }

    /// Waits for a summariser started by a hook or the helper to finish `calls` calls.
    pub fn wait_for_summary(&self, calls: usize) {
        wait_until("no summary", || {
            self.calls().len() >= calls
                && self.number("SELECT count(*) FROM jobs") == 0
                && self.number("SELECT count(*) FROM summaries WHERE NOT written") == 0
                && fs::File::create(self.data().join("summarise.lock"))
                    .is_ok_and(|lock| lock.try_lock().is_ok())
        });
    }
}

impl Home {
    /// Our hooks in Claude Code's settings, as `install` leaves them.
    pub fn hooks_on(&self) {
        let stop = json!({"type": "command", "command": "rusty-mem", "args": ["hook", "Stop"]});
        let settings = json!({"hooks": {"Stop": [{"hooks": [stop]}]}});
        let file = self.dir.path().join("claude/settings.json");
        fs::write(file, settings.to_string()).unwrap();
    }

    /// The calls that asked for a summary.
    pub fn asked(&self) -> usize {
        self.calls()
            .iter()
            .filter(|call| call["input"].is_string())
            .count()
    }
}
