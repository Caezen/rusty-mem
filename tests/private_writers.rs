//! What writes outside capture (`remember` and `import`) keeps to the same rules.

use std::fs;
use std::path::PathBuf;

use serde_json::json;

mod common;
mod deleting;
mod mcp_server;
use deleting::{WORD, held};
use mcp_server::{Server, saved};

/// A server with a project, and the memory folder of it.
fn project() -> (Server, PathBuf) {
    let server = Server::start();
    let memory = server.open_project();
    fs::create_dir_all(server.home.path().join("data")).unwrap();
    (server, memory)
}

fn config(server: &Server, text: &str) {
    fs::write(server.home.path().join("data/config.json"), text).unwrap();
}

fn notes(memory: &PathBuf) -> usize {
    fs::read_dir(memory).map_or(0, |all| all.count())
}

#[test]
fn remember_hides_private_text_in_every_part() {
    let (mut server, memory) = project();
    let hidden = format!("<private>{WORD}</private>");
    let (text, error) = server.call(
        "remember",
        json!({"kind": "decision", "title": format!("Tides {hidden}"),
            "description": format!("About {hidden}"), "body": format!("Body {hidden} end"),
            "why": format!("Why {hidden}"), "how_to_apply": format!("<private>{WORD}")}),
    );
    assert!(!error, "{text}");
    // Title and description taken from a body are taken from what is left of it.
    let (short, error) = server.call(
        "remember",
        json!({"body": format!("{hidden} The harbour closes at noon.")}),
    );
    assert!(!error, "{short}");
    for name in [saved(&text), saved(&short)] {
        assert!(!name.contains(WORD), "{name}");
        let note = fs::read_to_string(memory.join(format!("{name}.md"))).unwrap();
        assert!(!note.contains(WORD), "{note}");
        assert!(note.contains("[private]"), "{note}");
    }
    server.search("harbour");
    assert_eq!(held(server.home.path(), WORD), Vec::<PathBuf>::new());
}

#[test]
fn remember_refuses_what_is_all_private() {
    let (mut server, memory) = project();
    for body in [
        format!("<private>{WORD}</private>"),
        format!("<private>{WORD}"),
    ] {
        let (text, error) = server.call("remember", json!({"title": "Tides", "body": body}));
        assert!(error && text.contains("private"), "{text}");
    }
    assert_eq!(notes(&memory), 0);
}

#[test]
fn remember_writes_nothing_where_capture_is_off() {
    let (mut server, memory) = project();
    server.note(
        "old",
        "---\nname: old\ndescription: The pelican ledger\n---\nBlue folder.\n",
    );
    let excluded = json!({"exclude_projects": [server.home.path().join("work")]}).to_string();
    for (text, why) in [
        (excluded.as_str(), "excluded"),
        ("{ not json", "config.json"),
        (r#"{"exclude_tools": 1}"#, "config.json"),
    ] {
        config(&server, text);
        let (said, error) = server.call("remember", json!({"body": "Keep this."}));
        assert!(
            error && said.contains("Not saved") && said.contains(why),
            "{said}"
        );
        assert_eq!(notes(&memory), 0, "{text}");
        // Looking things up is still allowed.
        assert!(server.search("pelican").contains("pelican"));
    }
}

#[test]
fn import_writes_nothing_while_the_config_cannot_be_understood() {
    let home = common::Home::new();
    let file = deleting::claude_mem(&home, "harbour");
    fs::write(home.data().join("config.json"), "{ not json").unwrap();
    let out = deleting::run(&home, &["import", "claude-mem", &file.to_string_lossy()]);
    assert!(!out.status.success(), "{out:?}");
    assert!(deleting::said(&out).contains("config.json"), "{out:?}");
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
}

#[test]
fn remember_says_when_something_was_left_out() {
    let (mut server, _) = project();
    let (text, error) = server.call(
        "remember",
        json!({"body": format!("Tides <private>{WORD}</private>")}),
    );
    assert!(
        !error && text.contains("Private text was left out"),
        "{text}"
    );
    let (text, error) = server.call("remember", json!({"body": "Tides turn."}));
    assert!(!error && !text.contains("rivate"), "{text}");
}

#[test]
fn an_open_tag_is_blamed_on_the_part_it_is_in() {
    let (mut server, memory) = project();
    let (text, error) = server.call(
        "remember",
        json!({"title": "<private>", "body": "The harbour closes at noon."}),
    );
    assert!(
        error && text.contains("title") && !text.contains("body"),
        "{text}"
    );
    assert_eq!(notes(&memory), 0);
}
