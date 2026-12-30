//! Text between `<private>` and `</private>` is never stored or sent for summary.

use std::fs;
use std::path::PathBuf;

use rusqlite::Connection;
use serde_json::{Value, json};

mod common;
mod deleting;
use common::*;
use deleting::{WORD, held, ok, records};

/// A home that has seen one hook, so that what is written next is captured.
fn started() -> Home {
    let home = Home::new();
    home.hook("Stop", "first");
    home
}

fn texts(home: &Home) -> Vec<String> {
    home.database()
        .prepare("SELECT text FROM records ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn nowhere(home: &Home) {
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
}

fn tool(name: &str, input: Value) -> Value {
    json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": name, "input": input}]}})
}

fn blocks(kind: &str, texts: &[&str]) -> Value {
    let content: Vec<Value> = texts
        .iter()
        .map(|text| json!({"type": "text", "text": text}))
        .collect();
    json!({"type": kind, "message": {"content": content}})
}

#[test]
fn private_text_is_neither_stored_nor_summarised() {
    let home = started();
    let queued = json!({"type": "attachment", "attachment": {"type": "queued_command",
        "commandMode": "prompt", "origin": {"kind": "human"},
        "prompt": format!("also <private>{WORD}</private> this")}});
    home.chat(
        "s1",
        &[
            prompt(&format!(
                "Use <PRIVATE why=\"x\">\n{WORD}\n</Private > here"
            )),
            queued,
            reply(&format!(
                "Done, <private>a <private>b</private> {WORD}</private> and on."
            )),
            tool(
                "Bash",
                json!({"command": format!("echo <private>{WORD}</private>")}),
            ),
            tool(
                "Edit",
                json!({"file_path": format!("/work/<private>{WORD}</private>.rs")}),
            ),
            prompt(&format!(
                "Two: <private>{WORD}</private>, <private>{WORD}</private>."
            )),
            prompt(&format!("Never closed: <private> {WORD}\nand more {WORD}")),
        ],
    );
    assert_eq!(
        texts(&home),
        [
            "Use [private] here",
            "also [private] this",
            "Done, [private] and on.",
            "echo [private]",
            "/work/[private].rs",
            "Two: [private], [private].",
            "Never closed: [private]",
        ]
    );
    home.good();
    assert!(!home.calls().is_empty());
    assert!(!home.input(0).contains(WORD), "{}", home.input(0));
    nowhere(&home);
}

#[test]
fn a_prompt_that_is_only_private_is_not_stored() {
    let home = started();
    home.say(
        "s1",
        "-1 minute",
        &[
            prompt(&format!(
                "  <private>{WORD}</private>\n<private>x</private> "
            )),
            prompt(&format!(
                "<system-reminder>r</system-reminder><private>{WORD}</private>"
            )),
            blocks("user", &["<private>one", &format!("{WORD}</private>")]),
        ],
    );
    home.hook("Stop", "s1");
    assert_eq!(records(&home), 0);
    nowhere(&home);
}

#[test]
fn a_tag_open_across_text_blocks_stays_open() {
    let home = started();
    let second = format!("{WORD}</private> public again");
    home.say(
        "s1",
        "-1 minute",
        &[blocks("user", &["Before <private> one", &second])],
    );
    home.hook("Stop", "s1");
    assert_eq!(texts(&home), ["Before [private]", "[private] public again"]);
    nowhere(&home);
}

#[test]
fn a_reminder_that_names_the_tag_hides_nothing_else() {
    let home = started();
    let text = "<system-reminder>Use `<private>` to hide.</system-reminder>\nFix the tide table";
    home.say("s1", "-1 minute", &[prompt(text)]);
    home.hook("Stop", "s1");
    assert_eq!(texts(&home), ["Fix the tide table"]);
}

#[test]
fn a_tag_that_spans_a_size_limit_leaks_nothing() {
    let home = started();
    let long = "w ".repeat(40_000);
    let padding = "p".repeat(290);
    home.say(
        "s1",
        "-1 minute",
        &[
            prompt(&format!("Start <private>{long}{WORD}</private> end")),
            reply(&format!("{long}<private>{WORD}</private>")),
            prompt(&format!("{}<private>{long}{WORD}", "a ".repeat(3998))),
            tool(
                "Bash",
                json!({"command": format!("{padding}<private>{long}{WORD}")}),
            ),
            tool(
                "Bash",
                json!({"command": format!("a <private>{long}</private> {WORD}ish")}),
            ),
        ],
    );
    home.hook("Stop", "s1");
    assert_eq!(texts(&home)[0], "Start [private] end");
    // What follows a closed tag is kept, however much was hidden before it.
    assert_eq!(texts(&home)[4], format!("a [private] {WORD}ish"));
    home.database()
        .execute("DELETE FROM records WHERE text LIKE 'a [private]%'", [])
        .unwrap();
    let stored = texts(&home).join("\n");
    assert!(!stored.contains(WORD), "{stored}");
}

#[test]
fn what_was_stored_earlier_is_hidden_from_the_summary() {
    let home = started();
    home.chat("s1", &chat_lines());
    home.database()
        .execute(
            "UPDATE records SET text = text || ' <private>' || ?1 || '</private>'",
            [WORD],
        )
        .unwrap();
    home.good();
    assert!(!home.input(0).contains(WORD), "{}", home.input(0));
}

#[test]
fn imported_items_hide_private_text() {
    let home = Home::new();
    let file = home.dir.path().join("claude-mem.db");
    let db = Connection::open(&file).unwrap();
    db.execute_batch(
        "CREATE TABLE observations(id INTEGER PRIMARY KEY, project TEXT, type TEXT, title TEXT,
             facts TEXT, narrative TEXT, created_at TEXT);
         CREATE TABLE session_summaries(id INTEGER PRIMARY KEY, project TEXT, request TEXT,
             learned TEXT, created_at TEXT);
         CREATE TABLE sdk_sessions(content_session_id TEXT, project TEXT);
         CREATE TABLE user_prompts(id INTEGER PRIMARY KEY, content_session_id TEXT,
             prompt_text TEXT, created_at TEXT);",
    )
    .unwrap();
    let hidden = format!("<private>{WORD}</private>");
    db.execute(
        "INSERT INTO observations(project, type, title, facts, narrative, created_at)
         VALUES ('harbour', 'discovery', ?1, ?2, ?3, '2026-03-04T10:00:00Z')",
        (
            format!("Tides {hidden}"),
            json!([format!("fact <private>{WORD}")]).to_string(),
            format!("Seen {hidden} here"),
        ),
    )
    .unwrap();
    db.execute(
        "INSERT INTO session_summaries(project, request, learned, created_at)
         VALUES ('harbour', ?1, ?1, '2026-03-04T10:00:00Z')",
        [&hidden],
    )
    .unwrap();
    db.execute(
        "INSERT INTO user_prompts(content_session_id, prompt_text, created_at)
         VALUES ('c1', ?1, '2026-03-04T10:00:00Z')",
        [&hidden],
    )
    .unwrap();
    drop(db);
    let said = ok(&home, &["import", "claude-mem", &file.to_string_lossy()]);
    assert!(said.contains("observations: 1 read, 1 imported"), "{said}");
    for skipped in ["session summaries", "prompts"] {
        let line = format!("{skipped}: 1 read, 0 imported, 0 already there, 1 skipped");
        assert!(said.contains(&line), "{said}");
    }
    nowhere(&home);
}

#[test]
fn an_unclosed_tag_leaves_a_marker_to_be_noticed() {
    let home = started();
    home.say(
        "s1",
        "-1 minute",
        &[
            prompt(&format!("<private> {WORD}")),
            prompt(&format!("<private>{WORD}</private>")),
        ],
    );
    home.hook("Stop", "s1");
    assert_eq!(texts(&home), ["[private]"]);
    nowhere(&home);
}

#[test]
fn a_tag_in_an_editor_block_hides_nothing_that_was_typed() {
    let home = started();
    let opened = "<ide_opened_file>The user opened notes about <private> tags.</ide_opened_file>";
    let selected = format!("<ide_selection>x = \"<private>\"\n{WORD}</ide_selection>");
    home.say(
        "s1",
        "-1 minute",
        &[
            blocks("user", &[opened, "Fix the tide table"]),
            prompt(&format!("{selected}\nPaint the buoys")),
            blocks(
                "user",
                &["<bash-stdout><private></bash-stdout>", "Ring the bell"],
            ),
        ],
    );
    home.hook("Stop", "s1");
    assert_eq!(
        texts(&home),
        ["Fix the tide table", "Paint the buoys", "Ring the bell"]
    );
    nowhere(&home);
}

#[test]
fn a_reminder_cannot_free_what_is_private() {
    let home = started();
    let lines = [
        format!("<system-reminder> <private> </system-reminder> {WORD} </private> after"),
        format!("<ide_selection><private></ide_selection> {WORD}</private> more"),
    ];
    let lines: Vec<Value> = lines.iter().map(|line| prompt(line)).collect();
    home.say("s1", "-1 minute", &lines);
    home.hook("Stop", "s1");
    assert_eq!(texts(&home).len(), 2);
    nowhere(&home);
}

#[test]
fn notes_and_earlier_summaries_are_hidden_from_the_summary() {
    let home = started();
    fs::create_dir_all(home.memory()).unwrap();
    let note = format!(
        "---\nname: decision-tides-1\ndescription: Tides <private>{WORD}</private>\n\
         metadata:\n  type: project\n  project: work\n  source: rusty-mem\n---\nBody.\n"
    );
    fs::write(home.memory().join("decision-tides-1.md"), note).unwrap();
    home.chat("s1", &chat_lines());
    home.good();
    home.database()
        .execute(
            "UPDATE summaries SET title = 'Seen <private>' || ?1 || '</private>',
                 body = 'and <private>' || ?1",
            [WORD],
        )
        .unwrap();
    home.chat("s1", &chat_lines());
    home.good();
    assert_eq!(home.calls().len(), 2);
    let input = home.input(1);
    assert!(input.contains("Earlier in this chat"), "{input}");
    assert!(
        input.contains("decision-tides-1: Tides [private]"),
        "{input}"
    );
    assert!(!input.contains(WORD), "{input}");
}

#[test]
fn only_whole_blocks_at_the_ends_of_a_prompt_are_taken_out() {
    let home = started();
    let mention = "Explain why <ide_opened_file> breaks the parser and </ide_opened_file> does too";
    let own = "<ide_settings>\n  <theme>dark</theme>\n</ide_settings>";
    let reminder = "Say what <system-reminder>x</system-reminder> means";
    let unmatched = "<ide_selection>y</ide_opened_file> and so on";
    let lines = [
        prompt(mention),
        prompt(own),
        prompt(reminder),
        prompt(unmatched),
        prompt(
            "<ide_opened_file>a</ide_opened_file>\n<system-reminder>b</system-reminder>\n\
             Fix it\n<ide_selection>c</ide_selection>\n<ide_diagnostics>d</ide_diagnostics>",
        ),
    ];
    home.say("s1", "-1 minute", &lines);
    home.hook("Stop", "s1");
    assert_eq!(texts(&home), [mention, own, reminder, unmatched, "Fix it"]);
}
