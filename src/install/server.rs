//! The MCP server's entry in Claude Code, read from its file and changed through `claude`.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::{claude, config, paths};

/// The name of the MCP server.
const NAME: &str = "rusty-mem";

/// The first version of Claude Code whose hooks take `args`.
const OLDEST: (u64, u64, u64) = (2, 1, 139);

/// The server's entry, if there is one; `None` if Claude Code's file cannot be read.
pub fn entry() -> Option<Option<Value>> {
    let bytes = match fs::read(paths::claude_json()?) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
    };
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    Some(value["mcpServers"].get(NAME).cloned())
}

/// Whether this entry runs this program as the server.
pub fn runs(entry: &Value, program: &Path) -> bool {
    entry["command"] == *program.to_string_lossy() && entry["args"] == json!(["mcp"])
}

fn run(data: &Path, args: &[&str]) -> Result<String, String> {
    let program = claude::find(&config::load(data)).ok_or("claude was not found on the PATH")?;
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("claude could not be run: {e}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(format!("claude failed ({}) {}", output.status, said.trim()))
}

pub(super) fn register(data: &Path, program: &str) -> Result<(), String> {
    // Fails if there is none, which is as good.
    let _ = remove(data);
    let add = ["mcp", "add", "--scope", "user", NAME, "--", program, "mcp"];
    run(data, &add).map(drop)
}

pub(super) fn remove(data: &Path) -> Result<(), String> {
    run(data, &["mcp", "remove", "--scope", "user", NAME]).map(drop)
}

/// Refuses a Claude Code that would run our hooks without their arguments. One that cannot
/// be asked, or gives no version, is let through: `claude` may not be there at all.
pub(super) fn check_version(data: &Path) -> Result<(), String> {
    let Ok(said) = run(data, &["--version"]) else {
        return Ok(());
    };
    let mut parts = said
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .split('.');
    let mut number = || parts.next().and_then(|part| part.parse::<u64>().ok());
    let (Some(major), Some(minor), Some(patch)) = (number(), number(), number()) else {
        return Ok(());
    };
    if (major, minor, patch) >= OLDEST {
        return Ok(());
    }
    let (a, b, c) = OLDEST;
    Err(format!(
        "Claude Code {major}.{minor}.{patch} is too old: Rusty-Mem needs {a}.{b}.{c} or later. \
         Update it with `claude update`. Nothing was changed."
    ))
}
