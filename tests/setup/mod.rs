//! A temporary home that `install`, `uninstall` and `status` are run against.

// Each test program uses its own part of this.
#![allow(dead_code)]

use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::common::Home;

pub const EVENTS: [&str; 5] = [
    "SessionStart",
    "Stop",
    "PreCompact",
    "SessionEnd",
    "PreToolUse",
];

pub fn bin(home: &Home) -> PathBuf {
    home.dir.path().join("bin")
}

pub fn program(home: &Home) -> PathBuf {
    bin(home).join(format!("rusty-mem{EXE_SUFFIX}"))
}

pub fn claude(home: &Home) -> PathBuf {
    home.dir.path().join("claude")
}

pub fn settings(home: &Home) -> PathBuf {
    claude(home).join("settings.json")
}

pub fn temporary(home: &Home) -> PathBuf {
    home.dir.path().join("tmp")
}

/// The program as a person would run it, with every folder it could touch a temporary one.
pub fn command(home: &Home, args: &[&str]) -> Command {
    let user = home.dir.path().join("user");
    let temporary = temporary(home);
    fs::create_dir_all(&temporary).unwrap();
    let mut command = home.command(args);
    command
        .env("RUSTY_MEM_BIN_DIR", bin(home))
        .env("HOME", &user)
        .env("USERPROFILE", &user)
        .env("LOCALAPPDATA", user.join("local"))
        // So that no real `claude` can be found.
        .env("PATH", home.dir.path())
        .env("TEMP", &temporary)
        .env("TMP", &temporary)
        .env("TMPDIR", &temporary)
        .env_remove("FAKE_CLAUDE_VERSION")
        .env_remove("ANTHROPIC_API_KEY");
    command
}

pub fn run(home: &Home, args: &[&str]) -> Output {
    command(home, args).output().unwrap()
}

pub fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

pub fn ok(home: &Home, args: &[&str]) -> String {
    let output = run(home, args);
    assert!(output.status.success(), "{output:?}");
    said(&output)
}

pub fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// Every hook in the settings that runs the installed program, with its event.
pub fn ours(home: &Home) -> Vec<(String, Value)> {
    let settings = read_json(&settings(home));
    let mut found = Vec::new();
    for (event, groups) in settings["hooks"].as_object().into_iter().flatten() {
        for group in groups.as_array().into_iter().flatten() {
            for hook in group["hooks"].as_array().into_iter().flatten() {
                if hook["command"] == json!(program(home)) {
                    found.push((event.clone(), hook.clone()));
                }
            }
        }
    }
    found
}

pub fn server(home: &Home) -> Value {
    let file = claude(home).join(".claude.json");
    match file.exists() {
        true => read_json(&file)["mcpServers"]["rusty-mem"].clone(),
        false => Value::Null,
    }
}

pub fn mcp_calls(home: &Home) -> usize {
    let calls = home.calls();
    calls.iter().filter(|call| call["args"][0] == "mcp").count()
}

pub fn backups(home: &Home) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(claude(home))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("settings.json.rusty-mem-backup-")
        })
        .collect();
    found.sort();
    found
}

/// Settings of someone who has their own, as Claude Code writes them.
pub fn theirs() -> String {
    let other =
        |command: &str| json!({"type": "command", "command": command, "args": ["hook", "Stop"]});
    let settings = json!({
        "model": "opus",
        "zeta": {"b": 1, "a": [2.5, null]},
        "permissions": {"allow": ["Bash(ls:*)"]},
        "hooks": {
            "Stop": [{"matcher": "", "hooks": [other("/opt/other-tool")]}],
            "PostToolUse": [{"matcher": "Edit", "hooks": [other("/opt/rusty-mem-helper")]}],
        },
        "alpha": true,
    });
    format!("{settings:#}\n")
}

/// Every file under the temporary home, with its bytes.
pub fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => {
                files.push((path.clone(), Vec::new()));
                files.extend(tree(&path));
            }
            false => files.push((path.clone(), fs::read(&path).unwrap())),
        }
    }
    files.sort();
    files
}

/// Linux may refuse to run a file just written while another test's child holds it open.
pub fn start(command: &mut Command) -> Child {
    loop {
        match command.spawn() {
            Err(e) if e.kind() == ErrorKind::ExecutableFileBusy => {
                thread::sleep(Duration::from_millis(20));
            }
            started => return started.unwrap(),
        }
    }
}

pub fn status(home: &Home) -> (i32, Value) {
    let output = run(home, &["status", "--json"]);
    let value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    (output.status.code().unwrap(), value)
}
