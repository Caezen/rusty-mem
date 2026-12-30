//! `rusty-mem mcp`, run and talked to as Claude Code would.

// Not every test file uses all of it.
#![allow(dead_code)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

pub const BACKGROUND: &str = "These are stored notes";

pub struct Server {
    pub home: tempfile::TempDir,
    pub child: Child,
    pub input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    id: u64,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    pub fn start() -> Server {
        let home = tempfile::tempdir().unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_rusty-mem"))
            .arg("mcp")
            .env("RUSTY_MEM_DATA_DIR", home.path().join("data"))
            .env("CLAUDE_CONFIG_DIR", home.path().join("claude"))
            .env("CLAUDE_PROJECT_DIR", home.path().join("work"))
            .env(
                "RUSTY_MEM_PROJECTS_DIR",
                home.path().join("claude/projects"),
            )
            .env("RUSTY_MEM_BIN_DIR", home.path().join("bin"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Server {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()),
            home,
            child,
            id: 0,
        }
    }

    pub fn database(&self) -> PathBuf {
        self.home.path().join("data/rusty-mem.db")
    }

    pub fn note(&self, name: &str, text: &str) {
        let memory = self.home.path().join("claude/projects/-work-demo/memory");
        fs::create_dir_all(&memory).unwrap();
        fs::write(memory.join(format!("{name}.md")), text).unwrap();
    }

    pub fn send(&mut self, line: &[u8]) {
        let input = self.input.as_mut().unwrap();
        input.write_all(line).unwrap();
        input.write_all(b"\n").unwrap();
    }

    pub fn receive(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            self.output.read_line(&mut line).unwrap() > 0,
            "server stopped"
        );
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        reply
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let request = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        self.send(request.to_string().as_bytes());
        let reply = self.receive();
        assert_eq!(reply["id"], self.id);
        reply
    }

    /// The text of a tool call, and whether it was an error.
    pub fn call(&mut self, tool: &str, arguments: Value) -> (String, bool) {
        let reply = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        let result = &reply["result"];
        let text = result["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{reply}"));
        (text.to_string(), result["isError"] == true)
    }

    pub fn search(&mut self, query: &str) -> String {
        let (text, error) = self.call("search", json!({"query": query}));
        assert!(!error, "{text}");
        text
    }

    /// The ID of the first hit.
    pub fn first_id(text: &str) -> i64 {
        let start = text.find("\n[").expect("a hit") + 2;
        let end = start + text[start..].find(']').unwrap();
        text[start..end].parse().unwrap()
    }
}

impl Server {
    /// The memory folder of the project the server is run for, once Claude Code has a
    /// folder for that project.
    pub fn open_project(&self) -> PathBuf {
        self.open_project_of(&self.home.path().join("work"))
    }

    /// The same for the project of a chat started in `work`.
    pub fn open_project_of(&self, work: &Path) -> PathBuf {
        let name: String = work
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let folder = self.home.path().join("claude/projects").join(name);
        fs::create_dir_all(&folder).unwrap();
        folder.join("memory")
    }
}

/// The name `remember` says it saved.
pub fn saved(text: &str) -> String {
    let name = text
        .strip_prefix("Saved as ")
        .unwrap_or_else(|| panic!("{text}"));
    name.split_once('.').unwrap().0.to_string()
}
