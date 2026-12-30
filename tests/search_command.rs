//! Runs `rusty-mem search` as a person would.

use std::fs;
use std::process::{Command, Output};

use rusty_mem::project::ProjectRef;
use rusty_mem::store::{Store, insert, project_id, session_row};
use rusty_mem::transcript::{Kind, Record};
use serde_json::Value;

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Home {
        let home = Home {
            dir: tempfile::tempdir().unwrap(),
        };
        let memory = home.dir.path().join("claude/projects/-work-demo/memory");
        fs::create_dir_all(&memory).unwrap();
        fs::write(memory.join("tides.md"), "The pelican nests by the -x pier.").unwrap();
        home
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command("search", args)
    }

    fn command(&self, command: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_rusty-mem"))
            .arg(command)
            .args(args)
            .env("RUSTY_MEM_DATA_DIR", self.dir.path().join("data"))
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("claude"))
            .env(
                "RUSTY_MEM_PROJECTS_DIR",
                self.dir.path().join("claude/projects"),
            )
            .env("RUSTY_MEM_BIN_DIR", self.dir.path().join("bin"))
            .output()
            .unwrap()
    }

    fn text(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }
}

#[test]
fn notes_are_indexed_and_printed() {
    let home = Home::new();
    let text = home.text(&["pelican", "-x"]);
    assert!(text.contains("note, -work-demo"), "{text}");
    assert!(text.contains("The pelican nests by the -x pier."), "{text}");
    let json: Value = serde_json::from_str(&home.text(&["pelican", "--json"])).unwrap();
    assert_eq!(json[0]["title"], "tides");
}

#[test]
fn options_are_passed_on() {
    let home = Home::new();
    let none = "Nothing found.\n";
    let unknown = home.text(&["pelican", "--project", "other"]);
    assert_eq!(
        unknown,
        "No project is called \"other\". Known projects: -work-demo.\n"
    );
    let json = home.run(&["pelican", "--project", "other", "--json"]);
    assert_eq!(json.stdout, b"[]\n");
    assert!(String::from_utf8_lossy(&json.stderr).contains("-work-demo"));
    assert_eq!(home.text(&["pelican", "--kind", "reply"]), none);
    assert_eq!(home.text(&["pelican", "--until", "2000-01-01"]), none);
    let all = [
        "qqvx",
        "--also",
        "pelican pier",
        "--since",
        "2000-01-01",
        "--limit",
        "1",
    ];
    assert!(home.text(&all).contains("tides"));
    // Everything after `--` is part of the question.
    assert!(home.text(&["--", "--pelican"]).contains("tides"));
}

#[test]
fn a_bad_config_is_warned_about_and_logged() {
    let home = Home::new();
    let data = home.dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("config.json"), "{ not json").unwrap();
    let out = home.run(&["pelican"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("tides"));
    assert!(String::from_utf8_lossy(&out.stderr).contains("config.json"));
    let log = fs::read_to_string(data.join("rusty-mem.log")).unwrap();
    assert!(log.contains("config.json"), "{log}");
}

#[test]
fn wrong_options_are_refused() {
    let home = Home::new();
    for args in [
        &[][..],
        &["--also"],
        &["x", "--nonsense"],
        &["x", "--since", "yesterday"],
        &["x", "--until", "2026-13-45"],
        &["x", "--limit", "many"],
        &["x", "--sort", "random"],
        &["x", "--offset", "200"],
        &["x", "--offset", "-1"],
        &["x", "--file", " "],
        &["x", "--before", "1"],
    ] {
        let out = home.run(args);
        assert_eq!(out.status.code(), Some(1), "{args:?} {out:?}");
        assert!(!out.stderr.is_empty());
    }
    let out = home.run(&["x", "--since", "2026-13-45"]);
    let message = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        message.contains("--since needs a real date, YYYY-MM-DD"),
        "{message}"
    );
}

#[test]
fn kinds_order_pages_and_files() {
    let home = Home::new();
    let memory = home.dir.path().join("claude/projects/-work-demo/memory");
    fs::write(memory.join("birds.md"), "A pelican too.").unwrap();
    for kinds in [
        &["pelican", "--kind", "reply", "--kind", "note"][..],
        &["pelican", "--kind", "reply,note"],
    ] {
        assert!(home.text(kinds).contains("tides"), "{kinds:?}");
    }
    let first = home.text(&["pelican", "--sort", "oldest", "--limit", "1"]);
    assert!(
        first.ends_with("There may be more: --offset 1.\n"),
        "{first}"
    );
    let rest = home.text(&[
        "pelican", "--sort", "oldest", "--limit", "1", "--offset", "1",
    ]);
    assert!(!rest.contains("may be more"), "{rest}");
    assert_ne!(first.lines().next(), rest.lines().next());
    assert_eq!(
        home.text(&["pelican", "--file", "tides.md"]),
        "Nothing found.\n"
    );
}

#[test]
fn timeline_from_the_command_line() {
    let home = Home::new();
    let memory = home.dir.path().join("claude/projects/-work-demo/memory");
    fs::write(memory.join("birds.md"), "A cormorant.").unwrap();
    let run = |args: &[&str]| {
        let out = home.command("timeline", args);
        (out.status.success(), String::from_utf8(out.stdout).unwrap())
    };
    let (done, text) = run(&["pelican"]);
    assert!(done && text.contains("cormorant"), "{text}");
    let anchor = text.lines().find(|line| line.starts_with("> [")).unwrap();
    let id = &anchor[3..anchor.find(']').unwrap()];
    let (done, by_id) = run(&[id, "--before", "0", "--after", "0"]);
    assert!(done && by_id.lines().count() == 2, "{by_id}");
    let (done, json) = run(&[id, "--json"]);
    let json: Value = serde_json::from_str(&json).unwrap();
    let marked = json
        .as_array()
        .unwrap()
        .iter()
        .filter(|hit| hit["anchor"] == true);
    assert!(done && marked.count() == 1, "{json}");
    for args in [
        &[][..],
        &["x", "--before", "lots"],
        &["x", "--sort", "newest"],
        &["x", "--file", "a.rs"],
        &["x", "--limit", "5"],
        &["x", "--limit", "10"],
        &["9999"],
    ] {
        assert!(!run(args).0, "{args:?}");
    }
}

#[test]
fn a_deleted_item_is_gone_from_file_and_timeline() {
    let home = Home::new();
    let data = home.dir.path().join("data");
    let mut store = Store::open(&data).unwrap();
    let project = ProjectRef {
        key: "/k/demo/memory".to_string(),
        name: "demo".to_string(),
        root: "/work/demo".into(),
        own_root: true,
    };
    store
        .write(|tx| -> rusqlite::Result<()> {
            let id = project_id(tx, &project)?;
            let session = session_row(tx, "s1", id, "/work/demo")?;
            for (n, file) in ["gone.rs", "kept.rs"].iter().enumerate() {
                let path = format!("/work/demo/src/{file}");
                let record = Record {
                    uid: format!("u{n}:0"),
                    agent_id: None,
                    kind: Kind::FileChange,
                    text: path.clone(),
                    tool: Some("Edit".to_string()),
                    path: Some(path),
                    at: format!("2026-01-0{}T10:00:00Z", n + 1),
                };
                insert(tx, session, &record)?;
            }
            Ok(())
        })
        .unwrap();
    drop(store);
    let run = |command: &str, args: &[&str]| {
        String::from_utf8(home.command(command, args).stdout).unwrap()
    };
    let listed = run("list", &["--file", "gone.rs"]);
    let id = listed[1..listed.find(']').expect(&listed)].to_string();
    let other = run("list", &["--file", "kept.rs"]);
    let kept = &other[1..other.find(']').expect(&other)];
    assert!(run("timeline", &[kept]).contains("gone.rs"));
    assert!(home.command("delete", &[&id, "--yes"]).status.success());
    assert_eq!(run("list", &["--file", "gone.rs"]), "Nothing found.\n");
    assert_eq!(
        run("search", &["src", "--file", "gone.rs"]),
        "Nothing found.\n"
    );
    let line = run("timeline", &[kept]);
    assert!(
        line.contains("kept.rs") && !line.contains("gone.rs"),
        "{line}"
    );
    assert!(!home.command("timeline", &[&id]).status.success());
}

#[test]
fn several_processes_can_upgrade_an_older_database_at_once() {
    for round in 0..6 {
        let home = Home::new();
        home.text(&["pelican"]);
        let file = home.dir.path().join("data/rusty-mem.db");
        // Versions 5 to 7 only added these.
        let back = match round % 3 {
            0 => {
                "DROP INDEX records_by_path; DROP INDEX summaries_by_session;
                  DROP TABLE findings; DROP TABLE finding_files; PRAGMA user_version = 4;"
            }
            1 => "DROP TABLE findings; DROP TABLE finding_files; PRAGMA user_version = 5;",
            _ => "PRAGMA user_version = 6;",
        };
        rusqlite::Connection::open(&file)
            .unwrap()
            .execute_batch(&format!(
                "DROP TABLE history_shown; DELETE FROM meta WHERE key = 'database_id'; {back}"
            ))
            .unwrap();
        std::thread::scope(|scope| {
            let running: Vec<_> = (0..6)
                .map(|_| scope.spawn(|| home.run(&["pelican"])))
                .collect();
            for process in running {
                let out = process.join().unwrap();
                assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
                assert!(String::from_utf8_lossy(&out.stdout).contains("tides"));
            }
        });
        let version: i64 = rusqlite::Connection::open(&file)
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 7);
    }
}
