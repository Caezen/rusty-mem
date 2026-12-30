//! `remember` with only a body, and what becomes of such a note.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::json;

mod mcp_server;
use mcp_server::{Server, saved};

/// A server with a project, and the memory folder of it.
fn project() -> (Server, PathBuf) {
    let server = Server::start();
    let memory = server.open_project();
    (server, memory)
}

fn remember(server: &mut Server, arguments: serde_json::Value) -> String {
    let (text, error) = server.call("remember", arguments);
    assert!(!error, "{text}");
    saved(&text)
}

fn read(memory: &Path, name: &str) -> String {
    fs::read_to_string(memory.join(format!("{name}.md"))).unwrap()
}

/// Runs a command on the server's home.
fn run(server: &Server, args: &[&str], input: &str) -> Output {
    let home = server.home.path();
    Command::new(env!("CARGO_BIN_EXE_rusty-mem"))
        .args(args)
        .env("RUSTY_MEM_DATA_DIR", home.join("data"))
        .env("CLAUDE_CONFIG_DIR", home.join("claude"))
        .env("RUSTY_MEM_PROJECTS_DIR", home.join("claude/projects"))
        .env("RUSTY_MEM_BIN_DIR", home.join("bin"))
        .env("EDITOR", input)
        .output()
        .unwrap()
}

/// What a new chat in the project is told.
fn chat_start(server: &Server) -> String {
    let home = server.home.path();
    let cwd = home.join("work");
    fs::create_dir_all(&cwd).unwrap();
    let folder = server.open_project().parent().unwrap().to_path_buf();
    let hook = json!({"session_id": "s1", "cwd": cwd, "source": "startup",
        "transcript_path": folder.join("s1.jsonl")});
    let mut child = Command::new(env!("CARGO_BIN_EXE_rusty-mem"))
        .args(["hook", "SessionStart"])
        .env("RUSTY_MEM_DATA_DIR", home.join("data"))
        .env("CLAUDE_CONFIG_DIR", home.join("claude"))
        .env("RUSTY_MEM_PROJECTS_DIR", home.join("claude/projects"))
        .env("RUSTY_MEM_BIN_DIR", home.join("bin"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        &mut child.stdin.take().unwrap(),
        hook.to_string().as_bytes(),
    )
    .unwrap();
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

#[test]
fn a_body_is_enough() {
    let (mut server, memory) = project();
    let name = remember(
        &mut server,
        json!({"body": "## The pelican ledger is in the blue folder. Ask before moving it."}),
    );
    assert!(
        name.starts_with("note-the-pelican-ledger-is-in-the-blue-folder-"),
        "{name}"
    );
    let note = read(&memory, &name);
    assert!(
        note.contains("description: \"The pelican ledger is in the blue folder.\""),
        "{note}"
    );
    assert!(note.contains("type: project"), "{note}");
    assert!(note.contains("source: rusty-mem"), "{note}");
    assert!(note.contains("Ask before moving it."), "{note}");
    assert!(!note.contains("**"), "{note}");
    let found = server.search("pelican");
    assert!(found.contains(&name), "{found}");
    let told = chat_start(&server);
    assert!(told.contains(&name), "{told}");
}

#[test]
fn decisions_and_lessons_need_no_reason() {
    let (mut server, memory) = project();
    for kind in ["decision", "lesson"] {
        let name = remember(
            &mut server,
            json!({"kind": kind, "body": "Tabs, not spaces."}),
        );
        assert!(
            name.starts_with(&format!("{kind}-tabs-not-spaces-")),
            "{name}"
        );
        let note = read(&memory, &name);
        assert!(
            !note.contains("Why") && !note.contains("How to apply"),
            "{note}"
        );
    }
}

#[test]
fn a_note_may_be_asked_for_by_its_kind() {
    let (mut server, memory) = project();
    let name = remember(
        &mut server,
        json!({"kind": "note", "body": "Pelicans nest in May."}),
    );
    assert!(name.starts_with("note-pelicans-nest-in-may-"), "{name}");
    assert!(read(&memory, &name).contains("type: project"));
    let (text, error) = server.call("remember", json!({"kind": "rumour", "body": "x"}));
    assert!(error && text.contains("note"), "{text}");
}

#[test]
fn odd_bodies_make_sound_notes() {
    let (mut server, memory) = project();
    let long = "pelican ".repeat(400);
    let name = remember(&mut server, json!({"body": long}));
    assert!(name.len() <= "note--abcd".len() + 50, "{name}");
    let note = read(&memory, &name);
    let line = note
        .lines()
        .find(|l| l.starts_with("description:"))
        .unwrap();
    assert!(
        line.chars().count() <= "description: \"\"".len() + 300,
        "{line}"
    );
    assert!(line.ends_with("pelican\""), "cut at a word: {line}");
    for body in ["???!!!", "### ---", "\n\n  . \n"] {
        let name = remember(&mut server, json!({"body": body}));
        assert!(name.starts_with("note-note-"), "{body:?}: {name}");
        assert!(
            !read(&memory, &name).contains("description: \"\""),
            "{body:?}"
        );
    }
    for arguments in [
        json!({}),
        json!({"body": "  "}),
        json!({"body": "x".repeat(4001)}),
    ] {
        let (text, error) = server.call("remember", arguments);
        assert!(error && text.contains("body"), "{text}");
    }
    // A secret that the cut would split is taken out first.
    let key = format!("sk-{}", "a1B2c3D4e5".repeat(3));
    let name = remember(
        &mut server,
        json!({"body": format!("{} {key}", "x".repeat(65))}),
    );
    let written = name.clone() + &read(&memory, &name);
    assert!(!written.to_lowercase().contains("a1b2c3"), "{written}");
}

#[test]
fn a_saved_note_is_superseded_edited_and_deleted_like_the_others() {
    let (mut server, memory) = project();
    let first = remember(&mut server, json!({"body": "Pelican exports use commas."}));
    let (text, error) = server.call(
        "remember",
        json!({"body": "Pelican exports use tabs.", "supersedes": first}),
    );
    assert!(!error && !text.contains("nothing was replaced"), "{text}");
    let second = saved(&text);
    assert!(read(&memory, &second).contains(&format!("supersedes: {first}")));
    let found = server.search("pelican exports");
    assert!(found.contains("(superseded)"), "{found}");
    let told = chat_start(&server);
    assert!(told.contains(&second) && !told.contains(&first), "{told}");

    let (found, _) = server.call("search", json!({"query": "tabs", "kinds": ["note"]}));
    let id = Server::first_id(&found).to_string();
    let output = run(&server, &["edit", &id], "git --version");
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    // The editor changed nothing, which means it got as far as being run.
    assert!(said.contains("returned at once"), "{said}");

    let output = run(&server, &["delete", &id, "--yes"], "");
    assert!(output.status.success(), "{output:?}");
    assert!(!memory.join(format!("{second}.md")).exists());
}

#[test]
fn a_hand_written_note_of_that_name_is_not_ours() {
    let (mut server, memory) = project();
    fs::create_dir_all(&memory).unwrap();
    let text = "---\ndescription: Mine\n---\nThe pelican is mine.\n";
    fs::write(memory.join("note-mine.md"), text).unwrap();
    let id = Server::first_id(&server.search("pelican")).to_string();
    for args in [&["edit", &id][..], &["delete", &id, "--yes"]] {
        let output = run(&server, args, "git --version");
        assert!(!output.status.success(), "{output:?}");
    }
    let (text_, _) = server.call(
        "remember",
        json!({"body": "Replacing.", "supersedes": "note-mine"}),
    );
    assert!(text_.contains("nothing was replaced"), "{text_}");
    assert_eq!(
        fs::read_to_string(memory.join("note-mine.md")).unwrap(),
        text
    );
    assert!(!chat_start(&server).contains("note-mine"));
}

#[test]
fn list_markers_and_abbreviations_do_not_name_a_note() {
    let (mut server, memory) = project();
    for (body, description) in [
        (
            "1. Always run the pelican tests first.",
            "Always run the pelican tests first.",
        ),
        (
            "2) Check the tide tables. Then sail.",
            "Check the tide tables.",
        ),
        ("- [ ] Book the ferry. Then pay.", "Book the ferry."),
        ("* [x] 3. Paint the buoys red", "Paint the buoys red"),
        (
            "## e.g. use the blue folder for exports.",
            "e.g. use the blue folder for exports.",
        ),
        (
            "Always ring Dr. Smith about the survey.",
            "Always ring Dr. Smith about the survey.",
        ),
        (
            "ring Dr. Smith about the survey. He knows.",
            "ring Dr. Smith about the survey.",
        ),
        (
            "The totals, i.e. the sums, are rounded down.",
            "The totals, i.e. the sums, are rounded down.",
        ),
        (
            "Use version 1.5 of the chart. it is newer",
            "Use version 1.5 of the chart. it is newer",
        ),
        (
            "Note. Exports use semicolons",
            "Note. Exports use semicolons",
        ),
        ("1.5 metres is the limit", "1.5 metres is the limit"),
    ] {
        let name = remember(&mut server, json!({"body": body}));
        let note = read(&memory, &name);
        let line = format!("description: \"{description}\"");
        assert!(note.lines().any(|l| l == line), "{body}: {note}");
    }
}

#[test]
fn many_quick_notes_do_not_push_out_decisions() {
    let (mut server, memory) = project();
    let decision = remember(
        &mut server,
        json!({"kind": "decision", "body": "Exports use semicolons."}),
    );
    for n in 0..60 {
        let text = format!(
            "---\ndescription: {} {n}\nmetadata:\n  source: rusty-mem\n---\nx\n",
            "a long quick note about pelicans ".repeat(3)
        );
        let file = memory.join(format!("note-pelicans-{n:02}-abcd.md"));
        fs::write(&file, text).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(later)
            .unwrap();
    }
    let told = chat_start(&server);
    let decided = told.find(&decision).expect(&told);
    assert!(
        decided < told.find("note-pelicans-").expect(&told),
        "{told}"
    );
}
