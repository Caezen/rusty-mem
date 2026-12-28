//! What the tests of `delete` share.

// Each test program uses its own part of this.
#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use rusqlite::Connection;
use serde_json::Value;

use crate::common::{Home, chat_lines};

/// A word found nowhere else, so that its bytes can be looked for.
pub const WORD: &str = "zyzzogeton";

pub fn run(home: &Home, args: &[&str]) -> Output {
    home.command(args)
        .env_remove("RUSTY_MEM_TEST_TERMINAL")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

pub fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

pub fn ok(home: &Home, args: &[&str]) -> String {
    let out = run(home, args);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// Answers the question a terminal would be asked.
pub fn answer(home: &Home, args: &[&str], typed: &str) -> Output {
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
pub fn id(home: &Home, kind: &str, word: &str) -> String {
    let text = ok(home, &["list", "--kind", kind, "--limit", "100", "--json"]);
    let found: Value = serde_json::from_str(&text).unwrap();
    let hit = found.as_array().unwrap().iter().find(|hit| {
        let holds = |key: &str| hit[key].as_str().unwrap().contains(word);
        holds("snippet") || holds("title")
    });
    hit.unwrap_or_else(|| panic!("{word}: {text}"))["id"].to_string()
}

pub fn records(home: &Home) -> i64 {
    home.number("SELECT count(*) FROM records")
}

/// Forgets how far the transcripts were read, so that they are read from the start.
pub fn read_again(home: &Home, session: &str) {
    home.database().execute("DELETE FROM sources", []).unwrap();
    home.hook("Stop", session);
}

/// Whether the word is anywhere in the data folder's files.
pub fn held(dir: &Path, word: &str) -> Vec<PathBuf> {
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

/// Two chats summarised into one chat file, `s1` first.
pub fn summarised() -> Home {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 1);
    home.chat("s2", &chat_lines());
    assert_eq!(home.summarise(&[]), 1);
    home
}

pub fn chats_file(home: &Home) -> PathBuf {
    let notes = home.notes();
    let name = &notes
        .iter()
        .find(|(name, _)| name.starts_with("chats-"))
        .unwrap()
        .0;
    home.memory().join(name)
}

/// A claude-mem database holding one observation for a project.
pub fn claude_mem(home: &Home, project: &str) -> PathBuf {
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

/// Failed, without claiming that it had deleted.
pub fn unfinished(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = said(out);
    assert!(!text.contains("Deleted."), "{text}");
    text
}

pub fn entries(file: &Path) -> usize {
    fs::read_to_string(file).unwrap().matches("\n## ").count()
}

pub fn name(file: &Path) -> String {
    file.file_name().unwrap().to_string_lossy().into_owned()
}

/// Keeps a file or folder from being used until dropped: `hold` from being read, changed or
/// removed, `pin` from being changed or removed only.
pub struct Held {
    #[cfg(windows)]
    _open: fs::File,
    #[cfg(unix)]
    was: Vec<(PathBuf, fs::Permissions)>,
}

#[cfg(windows)]
fn open_sharing(path: &Path, share: u32) -> Held {
    use std::os::windows::fs::OpenOptionsExt;
    // The flag lets a folder be opened.
    let open = fs::OpenOptions::new()
        .read(true)
        .share_mode(share)
        .custom_flags(0x0200_0000)
        .open(path)
        .unwrap();
    Held { _open: open }
}

#[cfg(unix)]
fn change_modes(modes: &[(&Path, u32)]) -> Held {
    use std::os::unix::fs::PermissionsExt;
    let was = modes
        .iter()
        .map(|(path, mode)| {
            let was = fs::metadata(path).unwrap().permissions();
            fs::set_permissions(path, fs::Permissions::from_mode(*mode)).unwrap();
            (path.to_path_buf(), was)
        })
        .collect();
    Held { was }
}

pub fn hold(path: &Path) -> Held {
    #[cfg(windows)]
    return open_sharing(path, 0);
    #[cfg(unix)]
    match path.is_dir() {
        true => change_modes(&[(path, 0o000)]),
        false => change_modes(&[(path, 0o000), (path.parent().unwrap(), 0o500)]),
    }
}

pub fn pin(path: &Path) -> Held {
    #[cfg(windows)]
    return open_sharing(path, 1);
    #[cfg(unix)]
    change_modes(&[(path.parent().unwrap(), 0o500)])
}

#[cfg(unix)]
impl Drop for Held {
    fn drop(&mut self) {
        for (path, was) in self.was.drain(..).rev() {
            let _ = fs::set_permissions(path, was);
        }
    }
}
