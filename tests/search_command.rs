//! Runs `rusty-mem search` as a person would.

use std::fs;
use std::process::{Command, Output};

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
        Command::new(env!("CARGO_BIN_EXE_rusty-mem"))
            .arg("search")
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
