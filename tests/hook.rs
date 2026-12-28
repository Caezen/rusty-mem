//! Runs the built program as Claude Code would.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

use rusqlite::Connection;
use serde_json::json;

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    /// Paths hold a space and an accent, as real user folders can.
    fn new() -> Home {
        let home = Home {
            dir: tempfile::tempdir().unwrap(),
        };
        fs::create_dir_all(home.cwd()).unwrap();
        fs::create_dir_all(home.transcript().parent().unwrap()).unwrap();
        home
    }

    fn cwd(&self) -> PathBuf {
        self.dir.path().join("my café app")
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn database(&self) -> PathBuf {
        self.data().join("rusty-mem.db")
    }

    fn transcript(&self) -> PathBuf {
        self.dir.path().join("projects/my caf\u{e9} app/s1.jsonl")
    }

    fn input(&self) -> Vec<u8> {
        json!({"session_id": "s1", "transcript_path": self.transcript(), "cwd": self.cwd()})
            .to_string()
            .into_bytes()
    }

    fn write_replies(&self, count: usize) {
        let lines: String = (0..count)
            .map(|n| {
                let line = json!({"type": "assistant", "uuid": format!("u{n}"),
                    "message": {"content": [{"type": "text", "text": format!("reply {n}")}]}});
                format!("{line}\n")
            })
            .collect();
        fs::write(self.transcript(), lines).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rusty-mem"));
        command
            .args(args)
            .env("RUSTY_MEM_DATA_DIR", self.data())
            .env("RUSTY_MEM_PROJECTS_DIR", self.dir.path().join("projects"))
            .env("RUSTY_MEM_BIN_DIR", self.dir.path().join("bin"))
            .env("CLAUDE_CONFIG_DIR", self.dir.path())
            .env_remove("RUSTY_MEM_CHILD")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Runs a hook and checks that it succeeded without printing anything.
    fn hook(&self, event: &str, input: &[u8]) {
        silent(finish(
            self.command(&["hook", event]).spawn().unwrap(),
            input,
        ));
    }

    fn count(&self) -> i64 {
        Connection::open(self.database())
            .unwrap()
            .query_row("SELECT count(*) FROM records", [], |r| r.get(0))
            .unwrap()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.data().join("rusty-mem.log")).unwrap_or_default()
    }
}

fn finish(mut child: Child, input: &[u8]) -> Output {
    // A hook that exits without reading closes the pipe first.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn silent(output: Output) {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn captures_a_chat() {
    let home = Home::new();
    home.hook("SessionStart", &home.input());
    home.write_replies(1);
    for (event, expected) in [("Stop", 1), ("PreCompact", 1), ("SessionEnd", 1)] {
        home.hook(event, &home.input());
        assert_eq!(home.count(), expected);
    }
    let offset: i64 = Connection::open(home.database())
        .unwrap()
        .query_row("SELECT offset FROM sources", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        offset as u64,
        fs::metadata(home.transcript()).unwrap().len()
    );
    assert_eq!(home.log(), "");
}

#[test]
fn empty_or_bad_stdin() {
    let home = Home::new();
    for input in [&b""[..], b"{", b"{}", b"\xff\xfe", b"[1]"] {
        home.hook("Stop", input);
    }
    assert_eq!(home.log().lines().count(), 5);
}

#[test]
fn unknown_event_is_logged() {
    let home = Home::new();
    home.hook("PostToolUse", &home.input());
    assert!(home.log().contains("unknown event"), "{}", home.log());
}

#[test]
fn damaged_database() {
    let home = Home::new();
    fs::create_dir_all(home.data()).unwrap();
    fs::write(home.database(), "this is plain text, not a database").unwrap();
    home.write_replies(1);
    home.hook("Stop", &home.input());
    assert!(home.log().contains("database"), "{}", home.log());
    let after = fs::read_to_string(home.database()).unwrap();
    assert_eq!(after, "this is plain text, not a database");
}

#[test]
fn locked_database() {
    let home = Home::new();
    home.hook("SessionStart", &home.input());
    home.write_replies(1);
    let other = Connection::open(home.database()).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();
    home.hook("Stop", &home.input());
    assert!(home.log().contains("locked"), "{}", home.log());
    other.execute_batch("ROLLBACK").unwrap();
    home.hook("Stop", &home.input());
    assert_eq!(home.count(), 1);
}

#[cfg(unix)]
#[test]
fn data_is_private_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    let home = Home::new();
    home.hook("SessionStart", &home.input());
    home.write_replies(1);
    // Held open, so that the -wal and -shm files are still there to look at.
    let other = Connection::open(home.database()).unwrap();
    other
        .query_row("SELECT count(*) FROM records", [], |_| Ok(()))
        .unwrap();
    home.hook("Stop", &home.input());
    home.hook("Stop", b"not json");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&home.data()), 0o700);
    for name in [
        "rusty-mem.db",
        "rusty-mem.db-wal",
        "rusty-mem.db-shm",
        "rusty-mem.log",
    ] {
        assert_eq!(mode(&home.data().join(name)), 0o600, "{name}");
    }
}

#[test]
fn unwritable_data_folder() {
    let home = Home::new();
    fs::write(home.data(), "a file where the folder should be").unwrap();
    home.hook("Stop", &home.input());
}

#[test]
fn child_guard_does_nothing() {
    let home = Home::new();
    home.write_replies(1);
    let child = home
        .command(&["hook", "Stop"])
        .env("RUSTY_MEM_CHILD", "1")
        .spawn()
        .unwrap();
    silent(finish(child, &home.input()));
    assert!(!home.data().exists());
}

#[test]
fn eight_hooks_at_once() {
    let home = Home::new();
    home.hook("SessionStart", &home.input());
    home.write_replies(100);
    let input = home.input();
    let children: Vec<Child> = (0..8)
        .map(|_| home.command(&["hook", "Stop"]).spawn().unwrap())
        .collect();
    for child in children {
        silent(finish(child, &input));
    }
    assert_eq!(home.count(), 100);
    assert_eq!(home.log(), "");
}

#[test]
fn version_and_usage() {
    let home = Home::new();
    let version = finish(home.command(&["--version"]).spawn().unwrap(), b"");
    assert!(version.status.success());
    let expected = format!("rusty-mem {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(String::from_utf8_lossy(&version.stdout), expected);
    let usage = finish(home.command(&["nonsense"]).spawn().unwrap(), b"");
    assert_eq!(usage.status.code(), Some(1));
    assert!(!usage.stderr.is_empty());
}
