//! A temporary home with Claude Code's folders, Rusty-Mem's and a `fake_claude`.

// Each test program uses its own part of this.
#![allow(dead_code)]

use std::env::consts::EXE_SUFFIX;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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
    json!({"title": "Added a CSV export", "summary": ["Added the export.", "Tests to write."],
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
            let past = format!("2020-01-01T10:{:02}:{:02}Z", n / 60, n % 60);
            line["timestamp"] = json!(at.map_or(past, str::to_string));
            line["cwd"] = json!(self.work());
            writeln!(file, "{line}").unwrap();
        }
    }

    /// Adds lines to a chat's transcript, captures them and queues the chat, as the hooks do.
    pub fn chat(&self, session: &str, lines: &[Value]) {
        self.write(session, None, lines);
        let transcript = self.transcript(session);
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

    pub fn command(&self, args: &[&str]) -> Command {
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

    pub fn summarise(&self, envs: &[(&str, &str)]) -> usize {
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
        fs::read_to_string(self.call_log())
            .unwrap_or_default()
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
