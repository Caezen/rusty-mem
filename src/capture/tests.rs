use super::*;
use crate::project::folder_name;
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

struct Home {
    dir: tempfile::TempDir,
    store: Store,
}

impl Home {
    fn new() -> Home {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("projects/p")).unwrap();
        let store = Store::open(&dir.path().join("data")).unwrap();
        Home { dir, store }
    }

    fn projects(&self) -> PathBuf {
        self.dir.path().join("projects")
    }

    fn file(&self, rel: &str) -> PathBuf {
        let path = self.projects().join("p").join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    fn append(&self, rel: &str, bytes: &[u8]) {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.file(rel))
            .unwrap();
        file.write_all(bytes).unwrap();
    }

    fn capture(&mut self, session: &str) -> usize {
        let transcript = self.file(&format!("{session}.jsonl"));
        let cwd = self.dir.path().to_path_buf();
        capture_session(
            &mut self.store,
            session,
            &transcript,
            &cwd,
            &Default::default(),
        )
        .unwrap()
    }

    /// Every stored record as `session agent text`, oldest first.
    fn stored(&mut self) -> Vec<String> {
        self.store
            .write(|tx| {
                tx.prepare(
                    "SELECT s.session_id || ' ' || coalesce(r.agent_id, '-') || ' ' || r.text
                     FROM records r JOIN sessions s ON s.id = r.session_id ORDER BY r.id",
                )?
                .query_map([], |row| row.get(0))?
                .collect()
            })
            .unwrap()
    }
}

fn line(value: Value) -> Vec<u8> {
    format!("{value}\n").into_bytes()
}

fn prompt(uuid: &str, text: &str) -> Vec<u8> {
    line(json!({"type": "user", "uuid": uuid, "message": {"content": text}}))
}

fn agent_edit(uuid: &str, path: &str) -> Vec<u8> {
    line(
        json!({"type": "assistant", "uuid": uuid, "agentId": "a1", "isSidechain": true,
        "message": {"content": [{"type": "tool_use", "name": "Edit",
                                 "input": {"file_path": path}}]}}),
    )
}

impl Home {
    /// A repo folder, and a chat's transcript under the name Claude Code would give it.
    fn repo(&self, name: &str) -> PathBuf {
        let repo = self.dir.path().join(name);
        fs::create_dir_all(repo.join(".git")).unwrap();
        repo
    }

    fn chat(&mut self, session: &str, started_in: &Path, lines: &[u8], cwd: &Path) {
        let folder = self.projects().join(folder_name(started_in));
        fs::create_dir_all(&folder).unwrap();
        let transcript = folder.join(format!("{session}.jsonl"));
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&transcript)
            .unwrap();
        file.write_all(lines).unwrap();
        capture_session(
            &mut self.store,
            session,
            &transcript,
            cwd,
            &Default::default(),
        )
        .unwrap();
    }

    fn column(&mut self, sql: &str) -> Vec<String> {
        self.store
            .write(|tx| -> rusqlite::Result<Vec<String>> {
                tx.prepare(sql)?.query_map([], |row| row.get(0))?.collect()
            })
            .unwrap()
    }

    fn projects_by_chat(&mut self) -> Vec<String> {
        self.column(
            "SELECT s.session_id || ' ' || p.name FROM sessions s
             JOIN projects p ON p.id = s.project_id ORDER BY s.id",
        )
    }

    fn offset_is_the_length(&mut self, path: &Path) {
        let sql = format!(
            "SELECT CAST(offset AS TEXT) FROM sources WHERE path = '{}'",
            norm(path).replace('\'', "''")
        );
        let length = fs::metadata(path).unwrap().len().to_string();
        assert_eq!(self.column(&sql), [length]);
    }
}

fn said_in(uuid: &str, cwd: &Path) -> Vec<u8> {
    line(json!({"type": "user", "uuid": uuid, "cwd": cwd, "message": {"content": uuid}}))
}

#[test]
fn changing_folder_mid_chat_does_not_merge_projects() {
    let mut home = Home::new();
    let (a, b) = (home.repo("alpha"), home.repo("beta"));
    home.chat("s1", &a, &said_in("u1", &a), &a);
    home.chat("s1", &a, &said_in("u2", &b), &b);
    home.chat("s2", &b, &said_in("u3", &b), &b);
    assert_eq!(home.projects_by_chat(), ["s1 alpha", "s2 beta"]);
    let paths = "SELECT value FROM project_aliases WHERE kind = 'path' ORDER BY project_id";
    assert_eq!(home.column(paths), [norm(&a), norm(&b)]);
}

#[test]
fn a_first_hook_after_a_cd_uses_the_folder_the_chat_started_in() {
    let mut home = Home::new();
    let (a, b) = (home.repo("alpha"), home.repo("beta"));
    let lines = [said_in("u1", &a), said_in("u2", &b)].concat();
    home.chat("s1", &a, &lines, &b);
    home.chat("s2", &b, &said_in("u3", &b), &b);
    assert_eq!(home.projects_by_chat(), ["s1 alpha", "s2 beta"]);
}

#[test]
fn a_cd_in_a_chat_that_records_no_folder_claims_no_path() {
    let mut home = Home::new();
    let (a, b) = (home.repo("alpha"), home.repo("beta"));
    home.chat("s1", &a, &prompt("u1", "one"), &b);
    home.chat("s2", &b, &prompt("u2", "two"), &b);
    let ids = "SELECT CAST(project_id AS TEXT) FROM sessions ORDER BY id";
    assert_eq!(home.column(ids), ["1", "2"]);
}

#[test]
fn saved_offsets_are_the_file_lengths() {
    let mut home = Home::new();
    home.append("s1.jsonl", &prompt("u1", "one"));
    home.append("s1/subagents/agent-a1.jsonl", &agent_edit("u2", "a.rs"));
    home.capture("s1");
    let (main, sub) = (
        home.file("s1.jsonl"),
        home.file("s1/subagents/agent-a1.jsonl"),
    );
    home.offset_is_the_length(&main);
    home.offset_is_the_length(&sub);
}

#[test]
fn a_failed_batch_stores_nothing() {
    let mut home = Home::new();
    home.append("s1.jsonl", &prompt("u1", "one"));
    home.column(
        "CREATE TRIGGER stop BEFORE INSERT ON sources BEGIN SELECT RAISE(ABORT, 'no'); END",
    );
    let transcript = home.file("s1.jsonl");
    let cwd = home.dir.path().to_path_buf();
    assert!(
        capture_session(
            &mut home.store,
            "s1",
            &transcript,
            &cwd,
            &Default::default()
        )
        .is_err()
    );
    assert!(home.stored().is_empty());
}

#[test]
fn an_unreadable_subagent_file_does_not_stop_the_others() {
    let mut home = Home::new();
    home.append("s1.jsonl", &prompt("u1", "one"));
    home.append("s1/subagents/agent-a1.jsonl", &agent_edit("u2", "a.rs"));
    home.append("s1/subagents/agent-a2.jsonl", &agent_edit("u3", "b.rs"));
    let locked = home.file("s1/subagents/agent-a1.jsonl");
    #[cfg(windows)]
    let _held = {
        use std::os::windows::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked)
            .unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Root can read it anyway, which leaves nothing to test.
        if fs::File::open(&locked).is_ok() {
            return;
        }
    }
    let transcript = home.file("s1.jsonl");
    let cwd = home.dir.path().to_path_buf();
    let error = capture_session(
        &mut home.store,
        "s1",
        &transcript,
        &cwd,
        &Default::default(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("agent-a1"), "{error}");
    assert_eq!(home.stored(), ["s1 - one", "s1 a1 b.rs"]);
}

#[test]
fn second_run_adds_nothing() {
    let mut home = Home::new();
    home.append("s1.jsonl", &prompt("u1", "one"));
    assert_eq!(home.capture("s1"), 1);
    assert_eq!(home.capture("s1"), 0);
    home.append("s1.jsonl", &prompt("u2", "two"));
    assert_eq!(home.capture("s1"), 1);
    assert_eq!(home.stored(), ["s1 - one", "s1 - two"]);
}

#[test]
fn half_written_line_waits() {
    let mut home = Home::new();
    let whole = prompt("u2", "two");
    let (start, rest) = whole.split_at(20);
    home.append("s1.jsonl", &prompt("u1", "one"));
    home.append("s1.jsonl", start);
    assert_eq!(home.capture("s1"), 1);
    home.append("s1.jsonl", rest);
    assert_eq!(home.capture("s1"), 1);
    assert_eq!(home.stored(), ["s1 - one", "s1 - two"]);
}

#[test]
fn truncated_file_is_reread_without_duplicates() {
    let mut home = Home::new();
    home.append("s1.jsonl", &prompt("u1", "one"));
    home.append("s1.jsonl", &prompt("u2", "two with a much longer text"));
    assert_eq!(home.capture("s1"), 2);
    let shorter = [prompt("u1", "one"), prompt("u3", "new")].concat();
    fs::write(home.file("s1.jsonl"), shorter).unwrap();
    assert_eq!(home.capture("s1"), 1);
    assert_eq!(home.stored().len(), 3);
}

#[test]
fn forked_chat_is_stored_once() {
    let mut home = Home::new();
    home.append("s1.jsonl", &prompt("u1", "one"));
    home.capture("s1");
    home.append("s2.jsonl", &prompt("u1", "one"));
    home.append("s2.jsonl", &prompt("u2", "two"));
    assert_eq!(home.capture("s2"), 1);
    assert_eq!(home.stored(), ["s1 - one", "s2 - two"]);
}

#[test]
fn subagent_changes_belong_to_the_parent() {
    let mut home = Home::new();
    home.append("s1.jsonl", &prompt("u1", "one"));
    home.append("s1/subagents/agent-a1.jsonl", &agent_edit("u2", "a.rs"));
    home.append(
        "s1/subagents/flow/agent-a2.jsonl",
        &agent_edit("u3", "b.rs"),
    );
    home.append("s1/subagents/agent-a1.meta.json", b"{}\n");
    assert_eq!(home.capture("s1"), 3);
    assert_eq!(home.stored(), ["s1 - one", "s1 a1 a.rs", "s1 a1 b.rs"]);
}

#[test]
fn late_subagent_file_is_collected() {
    let mut home = Home::new();
    home.append("s1.jsonl", &prompt("u1", "one"));
    assert_eq!(home.capture("s1"), 1);
    home.append("s1/subagents/agent-a1.jsonl", &agent_edit("u2", "a.rs"));
    assert_eq!(home.capture("s1"), 1);
}

#[test]
fn existing_transcripts_are_baselined() {
    let mut home = Home::new();
    home.append("s1.jsonl", &prompt("u1", "old"));
    home.append("s1/subagents/agent-a1.jsonl", &agent_edit("u2", "old.rs"));
    let projects = home.projects();
    baseline(&mut home.store, &projects).unwrap();
    assert_eq!(home.capture("s1"), 0);
    home.append("s1.jsonl", &prompt("u3", "new"));
    home.append("s2.jsonl", &prompt("u4", "later chat"));
    baseline(&mut home.store, &projects).unwrap();
    home.capture("s1");
    home.capture("s2");
    assert_eq!(home.stored(), ["s1 - new", "s2 - later chat"]);
}

#[test]
fn bad_line_does_not_stop_later_lines() {
    let mut home = Home::new();
    home.append("s1.jsonl", b"\xff\xfe not text\n");
    home.append("s1.jsonl", &prompt("u1", &"x".repeat(17 * 1024 * 1024)));
    home.append("s1.jsonl", &prompt("u2", "good"));
    assert_eq!(home.capture("s1"), 1);
    assert_eq!(home.stored(), ["s1 - good"]);
    assert_eq!(home.capture("s1"), 0);
}

#[test]
fn long_backlog_is_read_in_full() {
    let mut home = Home::new();
    let filler = "x".repeat(1024 * 1024);
    for n in 0..10 {
        home.append("s1.jsonl", &prompt(&format!("u{n}"), &filler));
    }
    assert_eq!(home.capture("s1"), 10);
}

#[test]
fn missing_file_is_ok() {
    let mut home = Home::new();
    assert_eq!(home.capture("gone"), 0);
    assert!(home.stored().is_empty());
}
