//! The fuller summary and the findings, from the reply to the commands that look after them.

use std::fs;

use rusty_mem::note_writer::{NewNote, NoteKind, append_chat, write_note};
use serde_json::{Value, json};

mod common;
use common::*;

/// The transcript's one changed file.
const FILE: &str = "/work/demo/export.rs";

fn rich_reply() -> Value {
    json!({
        "title": "Added a CSV export",
        "asked": "Export the report as CSV.",
        "done": ["Added the export."],
        "learned": ["The report builder streams rows."],
        "next": ["Write tests for the export."],
        "findings": [
            {"kind": "bugfix", "title": "Totals row was doubled",
             "text": "The footer was added once per page.",
             "facts": ["The footer belongs to the last page"],
             "tags": ["problem-solution", "nonsense"],
             "files": ["export.rs", "/work/demo/unseen.rs"]},
            {"kind": "discovery", "title": "Rows are streamed", "text": "Nothing is held."},
        ],
        "notes": [],
    })
}

fn summarised(reply: &Value) -> Home {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    assert_eq!(
        home.summarise(&[("FAKE_CLAUDE_REPLY", &reply.to_string())]),
        1
    );
    home
}

fn run(home: &Home, args: &[&str]) -> String {
    let output = home.command(args).output().unwrap();
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text += &String::from_utf8_lossy(&output.stderr);
    text
}

fn listed(home: &Home, args: &[&str]) -> Vec<Value> {
    let mut all = vec!["list", "--json"];
    all.extend(args);
    let output = home.command(&all).output().unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

/// The ID of the item of a kind with this title.
fn id(home: &Home, kind: &str, title: &str) -> String {
    let found = listed(home, &["--kind", kind]);
    let hit = found.iter().find(|hit| hit["title"] == title);
    hit.unwrap_or_else(|| panic!("{title}: {found:?}"))["id"].to_string()
}

#[test]
fn the_summary_is_written_with_its_labels() {
    let home = summarised(&rich_reply());
    let notes = home.notes();
    // Findings are never files in the memory folder.
    assert_eq!(notes.len(), 1, "{notes:?}");
    let lines = "Added a CSV export\n- Asked: Export the report as CSV.\n- Added the export.\n\
         - Learned: The report builder streams rows.\n- Next: Write tests for the export.\n<!--";
    assert!(notes[0].1.contains(lines), "{}", notes[0].1);
    assert!(!notes[0].1.contains("doubled"), "{}", notes[0].1);
    let body: String = home
        .database()
        .query_row("SELECT body FROM summaries", [], |r| r.get(0))
        .unwrap();
    assert!(
        body.starts_with("Asked: ") && body.contains("\nNext: "),
        "{body}"
    );
}

#[test]
fn findings_are_stored_and_can_be_looked_up() {
    let home = summarised(&rich_reply());
    assert_eq!(home.number("SELECT count(*) FROM findings"), 2);
    assert_eq!(
        home.number(
            "SELECT count(*) FROM docs d JOIN doc_vectors v ON v.doc_id = d.id
             WHERE d.src = 'finding'"
        ),
        2
    );
    let bug = id(&home, "bugfix", "Totals row was doubled");
    let shown = run(&home, &["show", &bug]);
    for part in [
        "The footer was added once per page.",
        "The footer belongs to the last page",
        "Tags: problem-solution\n",
        "Modified: /work/demo/export.rs",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    assert!(
        !shown.contains("unseen.rs") && !shown.contains("nonsense"),
        "{shown}"
    );
    let found = run(&home, &["search", "footer page", "--kind", "bugfix"]);
    assert!(found.contains("Totals row was doubled"), "{found}");
    // A tag is found as a word.
    let found = run(&home, &["search", "problem solution", "--kind", "bugfix"]);
    assert!(found.contains("Totals row was doubled"), "{found}");
    let found = run(&home, &["search", "footer", "--file", "export.rs"]);
    assert!(found.contains("Totals row was doubled"), "{found}");
    let found = run(&home, &["list", "--file", "demo/export.rs"]);
    assert!(found.contains("Totals row was doubled"), "{found}");
    assert!(!found.contains("Rows are streamed"), "{found}");
    let around = run(&home, &["timeline", &bug]);
    assert!(around.contains("Rows are streamed"), "{around}");
    assert!(run(&home, &["edit", &bug]).contains("can be edited"));
}

#[test]
fn an_old_saved_reply_is_still_written() {
    let home = summarised(&rich_reply());
    let old = json!({"at": "2026-12-28T10:00:00Z", "title": "Old shape",
        "summary": ["Did the old thing."], "notes": []});
    let chats = home.memory().join(&home.notes()[0].0);
    fs::remove_file(chats).unwrap();
    let db = home.database();
    db.execute(
        "UPDATE summaries SET written = 0, reply = ?1",
        [old.to_string()],
    )
    .unwrap();
    db.execute_batch(
        "INSERT INTO jobs(session_id, queued_at, not_before, seen_to) VALUES (1, 0, 0, 5)",
    )
    .unwrap();
    assert_eq!(home.summarise(&[("FAKE_CLAUDE_MODE", "exit1")]), 1);
    let text = &home.notes()[0].1;
    assert!(
        text.contains("Old shape\n- Did the old thing.\n<!--"),
        "{text}"
    );
}

#[test]
fn a_run_cut_short_adds_no_finding_twice() {
    let home = summarised(&rich_reply());
    // As if the PC had gone off after the reply was saved, before any note was written.
    let file = home.memory().join(&home.notes()[0].0);
    fs::remove_file(file).unwrap();
    home.database()
        .execute_batch(
            "UPDATE summaries SET written = 0;
             INSERT INTO jobs(session_id, queued_at, not_before, seen_to) VALUES (1, 0, 0, 5)",
        )
        .unwrap();
    assert_eq!(home.summarise(&[("FAKE_CLAUDE_MODE", "exit1")]), 1);
    assert_eq!(home.calls().len(), 1);
    assert_eq!(home.number("SELECT count(*) FROM findings"), 2);
}

#[test]
fn a_summary_and_its_findings_are_saved_together_or_not_at_all() {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    home.database()
        .execute_batch(
            "CREATE TRIGGER stop BEFORE INSERT ON findings WHEN NEW.title = 'Rows are streamed'
             BEGIN SELECT RAISE(ABORT, 'stopped'); END",
        )
        .unwrap();
    let envs = [("FAKE_CLAUDE_REPLY", &*rich_reply().to_string())];
    assert_eq!(home.summarise(&envs), 0);
    for table in ["summaries", "findings", "finding_files"] {
        assert_eq!(
            home.number(&format!("SELECT count(*) FROM {table}")),
            0,
            "{table}"
        );
    }
    assert_eq!(home.number("SELECT count(summarised_to) FROM sessions"), 0);
}

#[test]
fn a_later_part_is_told_what_was_found() {
    let home = summarised(&rich_reply());
    home.chat(
        "s1",
        &[edit("/work/demo/import.rs"), prompt("Now an import")],
    );
    assert_eq!(home.summarise(&[]), 1);
    let input = home.input(1);
    assert!(input.contains("Totals row was doubled"), "{input}");
    assert!(
        input.contains("Asked: Export the report as CSV."),
        "{input}"
    );
}

#[test]
fn findings_are_scrubbed() {
    let mut reply = rich_reply();
    reply["asked"] = json!(format!("Set {}", secret("asked")));
    reply["learned"] = json!([format!("Is {}", secret("learned"))]);
    reply["next"] = json!([format!("Use {}", secret("next"))]);
    for field in ["title", "text"] {
        reply["findings"][0][field] = json!(format!("value {}", secret(field)));
    }
    reply["findings"][0]["facts"] = json!([format!("value {}", secret("fact"))]);
    let home = summarised(&reply);
    let mut everything: String = home
        .database()
        .query_row(
            "SELECT group_concat(title || body) FROM findings",
            [],
            |r| r.get(0),
        )
        .unwrap();
    everything += &home.notes()[0].1;
    let saved: String = home
        .database()
        .query_row("SELECT title || body || reply FROM summaries", [], |r| {
            r.get(0)
        })
        .unwrap();
    everything += &saved;
    assert!(
        !everything.to_lowercase().contains("a1b2c3d4e5"),
        "{everything}"
    );
}

#[test]
fn deleting_the_chat_deletes_its_findings() {
    let home = summarised(&rich_reply());
    let bug = id(&home, "bugfix", "Totals row was doubled");
    let said = run(&home, &["delete", "--chat", "s1", "--yes"]);
    assert!(said.contains("2 findings"), "{said}");
    for table in ["findings", "finding_files"] {
        assert_eq!(
            home.number(&format!("SELECT count(*) FROM {table}")),
            0,
            "{table}"
        );
    }
    assert_eq!(
        home.number("SELECT count(*) FROM docs WHERE src = 'finding'"),
        0
    );
    // Asking again is not an error, and the chat can still be named by it.
    assert!(run(&home, &["delete", &bug, "--yes"]).contains("already deleted"));
    assert!(run(&home, &["delete", "--chat", &bug, "--yes"]).contains("already deleted"));
}

#[test]
fn a_deleted_finding_stays_deleted() {
    let home = summarised(&rich_reply());
    let bug = id(&home, "bugfix", "Totals row was doubled");
    let said = run(&home, &["delete", &bug, "--yes"]);
    assert!(said.contains("Deleted."), "{said}");
    assert_eq!(home.number("SELECT count(*) FROM findings"), 1);
    assert_eq!(home.number("SELECT count(*) FROM finding_files"), 0);
    assert_eq!(home.number("SELECT count(*) FROM summaries"), 1);
    // A later part that says it again does not bring it back.
    home.chat("s1", &[edit(FILE), prompt("Once more")]);
    let envs = [("FAKE_CLAUDE_REPLY", &*rich_reply().to_string())];
    assert_eq!(home.summarise(&envs), 1);
    let titles = listed(&home, &["--kind", "bugfix"]);
    assert!(titles.is_empty(), "{titles:?}");
}

#[test]
fn deleting_the_project_deletes_its_findings() {
    let home = summarised(&rich_reply());
    let said = run(&home, &["delete", "--project", "demo", "--yes"]);
    assert!(said.contains("findings: 2"), "{said}");
    assert_eq!(home.number("SELECT count(*) FROM findings"), 0);
}

/// What a new chat is given.
fn context(home: &Home) -> String {
    home.config(json!({"model": "none"}));
    let printed = home.hook("SessionStart", "new");
    let reply: Value = serde_json::from_str(&printed).unwrap();
    reply["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn context_lists_the_newest_findings_with_their_ids() {
    let findings: Vec<Value> = (1..=7)
        .map(|n| json!({"kind": "change", "title": format!("Finding {n}"), "text": "t"}))
        .collect();
    let mut reply = rich_reply();
    reply["findings"] = json!(findings);
    let home = summarised(&reply);
    let text = context(&home);
    let newest = id(&home, "change", "Finding 7");
    assert!(
        text.contains(&format!("\n- [{newest}] change: Finding 7\n")),
        "{text}"
    );
    assert!(
        text.contains("Finding 3") && !text.contains("Finding 2"),
        "{text}"
    );
    for part in ["  - Asked: ", "  - Learned: ", "  - Next: "] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn what_was_learned_goes_first_when_room_is_short() {
    let home = summarised(&rich_reply());
    fs::remove_file(home.memory().join(&home.notes()[0].0)).unwrap();
    for n in 0..5 {
        let long = |label: &str| format!("{label}{}", "word ".repeat(55));
        let lines = [long("Asked: "), long(""), long("Learned: "), long("Next: ")];
        let at = format!("2026-03-0{}T05:06:00Z", n + 1);
        let title = format!("Chat {n}");
        append_chat(
            &home.memory(),
            "demo",
            "testpc",
            &at,
            &title,
            &lines,
            &title,
        )
        .unwrap();
    }
    let text = context(&home);
    assert!(text.chars().count() <= 6000, "{}", text.chars().count());
    assert!(!text.contains("Learned: "), "{text}");
    assert!(text.contains("Next: ") && text.contains("Chat 0"), "{text}");
    // The findings keep their place however long the chats are.
    assert!(text.contains("bugfix: Totals row was doubled"), "{text}");
}

#[test]
fn a_findings_vector_is_rebuilt_for_another_model() {
    let home = summarised(&rich_reply());
    let vectors = "SELECT group_concat(hex(v.vec)) FROM doc_vectors v
        JOIN docs d ON d.id = v.doc_id WHERE d.src = 'finding' ORDER BY d.id";
    let stored = || -> String {
        home.database()
            .query_row(vectors, [], |r| r.get(0))
            .unwrap()
    };
    let before = stored();
    home.database()
        .execute_batch(
            "UPDATE doc_vectors SET vec = zeroblob(256);
             UPDATE meta SET value = 'another' WHERE key = 'model'",
        )
        .unwrap();
    run(&home, &["list"]);
    assert_eq!(stored(), before);
}

#[test]
fn deleting_a_record_drops_the_findings_of_a_reply_still_to_be_written() {
    let home = summarised(&rich_reply());
    home.database()
        .execute("UPDATE summaries SET written = 0", [])
        .unwrap();
    let prompt = listed(&home, &["--kind", "prompt"])[0]["id"].to_string();
    run(&home, &["delete", &prompt, "--yes"]);
    // The chat is asked about again, without it, so nothing is kept twice.
    for table in ["summaries", "findings", "finding_files"] {
        assert_eq!(
            home.number(&format!("SELECT count(*) FROM {table}")),
            0,
            "{table}"
        );
    }
}

#[test]
fn deleting_a_summary_deletes_its_findings_and_says_how_many() {
    let home = summarised(&rich_reply());
    let summary = id(&home, "summary", "Added a CSV export");
    let shown = run(&home, &["delete", &summary, "--dry-run"]);
    assert!(shown.contains("and 2 findings made with it"), "{shown}");
    assert_eq!(home.number("SELECT count(*) FROM findings"), 2);
    let said = run(&home, &["delete", &summary, "--yes"]);
    assert!(said.contains("summary, finding or note"), "{said}");
    for table in ["summaries", "findings", "finding_files"] {
        assert_eq!(
            home.number(&format!("SELECT count(*) FROM {table}")),
            0,
            "{table}"
        );
    }
    assert_eq!(
        home.number("SELECT count(*) FROM docs WHERE src = 'finding'"),
        0
    );
}

#[test]
fn a_finding_is_not_stored_twice_for_a_chat() {
    let mut reply = rich_reply();
    let finding = |title: &str| json!({"kind": "change", "title": title, "text": "t"});
    reply["findings"] = json!([
        finding("Rows are streamed"),
        finding("  rows are STREAMED. "),
        finding("Totals are cached"),
    ]);
    let home = summarised(&reply);
    assert_eq!(home.number("SELECT count(*) FROM findings"), 2);
    // Nor by a later part.
    home.chat("s1", &[edit(FILE), prompt("Once more")]);
    reply["findings"] = json!([finding("Totals are cached!"), finding("Something new")]);
    let envs = [("FAKE_CLAUDE_REPLY", &*reply.to_string())];
    assert_eq!(home.summarise(&envs), 1);
    assert_eq!(home.number("SELECT count(*) FROM findings"), 3);
    // Another chat has its own.
    home.chat("s2", &chat_lines());
    assert_eq!(home.summarise(&envs), 1);
    assert_eq!(home.number("SELECT count(*) FROM findings"), 5);
}

#[test]
fn a_deleted_finding_is_known_however_its_title_is_written() {
    let home = summarised(&rich_reply());
    let bug = id(&home, "bugfix", "Totals row was doubled");
    run(&home, &["delete", &bug, "--yes"]);
    home.chat("s1", &[edit(FILE), prompt("Once more")]);
    let mut reply = rich_reply();
    reply["findings"][0]["title"] = json!(" totals row was doubled.");
    let envs = [("FAKE_CLAUDE_REPLY", &*reply.to_string())];
    assert_eq!(home.summarise(&envs), 1);
    assert_eq!(
        home.number("SELECT count(*) FROM findings WHERE kind = 'bugfix'"),
        0
    );
}

#[test]
fn another_projects_or_profiles_findings_are_not_shown_at_the_start() {
    let home = summarised(&rich_reply());
    let text = context(&home);
    assert!(text.contains("Totals row was doubled"), "{text}");
    // Of another project, then of the same one in another Claude Code profile.
    for change in [
        "UPDATE findings SET project_id = project_id + 1",
        "UPDATE findings SET project_id = project_id - 1;
         UPDATE sessions SET projects = 'another profile' WHERE session_id = 's1'",
    ] {
        home.database().execute_batch(change).unwrap();
        let text = context(&home);
        assert!(
            !text.contains("Totals row") && !text.contains("findings"),
            "{change}: {text}"
        );
    }
}

/// Five chats whose lines are long: `done` of them done and `next` of them next.
fn long_chats(home: &Home, done: usize, next: usize) {
    for n in 0..5 {
        let long = |label: String| format!("{label} {}", "word ".repeat(55));
        let mut lines = vec![long("Asked: ask".to_string())];
        lines.extend((0..done).map(|i| long(format!("done{n}-{i}"))));
        lines.push(long("Learned: it".to_string()));
        lines.extend((0..next).map(|i| long(format!("Next: next{n}-{i}"))));
        let at = format!("2026-03-0{}T05:06:00Z", n + 1);
        let title = format!("Chat {n}");
        append_chat(
            &home.memory(),
            "demo",
            "testpc",
            &at,
            &title,
            &lines,
            &title,
        )
        .unwrap();
    }
}

#[test]
fn what_is_next_survives_when_room_is_short() {
    let home = summarised(&rich_reply());
    fs::remove_file(home.memory().join(&home.notes()[0].0)).unwrap();
    long_chats(&home, 6, 1);
    let text = context(&home);
    assert!(text.chars().count() <= 6000, "{}", text.chars().count());
    assert!(!text.contains("Learned: "), "{text}");
    for n in 0..5 {
        assert!(text.contains(&format!("Next: next{n}-0 ")), "{n}: {text}");
    }
    // Done lines went from the oldest chat first.
    assert!(
        text.contains("done4-0 ") && !text.contains("done0-5 "),
        "{text}"
    );
    assert!(text.contains("bugfix: Totals row was doubled"), "{text}");
}

#[test]
fn findings_give_way_to_what_the_newest_chat_asked_and_has_next() {
    let findings: Vec<Value> = (1..=5)
        .map(|n| {
            json!({"kind": "change", "title": format!("Finding {n} {}", "x".repeat(60)),
                "text": "t"})
        })
        .collect();
    let mut reply = rich_reply();
    reply["findings"] = json!(findings);
    let home = summarised(&reply);
    fs::remove_file(home.memory().join(&home.notes()[0].0)).unwrap();
    // Notes and to-dos that leave little room.
    for n in 0..30 {
        let note = NewNote {
            kind: NoteKind::Decision,
            title: format!("rule {n}"),
            description: "d".repeat(200),
            body: "Body.".to_string(),
            why: String::new(),
            how_to_apply: String::new(),
            supersedes: None,
        };
        let id = format!("a{n:03}");
        write_note(&home.memory(), "demo", &note, "2020-01-01T00:00:00Z", &id).unwrap();
    }
    let todo = format!("- [ ] {}\n", "t".repeat(280)).repeat(5);
    fs::write(home.memory().join("todo.md"), todo).unwrap();
    long_chats(&home, 1, 3);
    let text = context(&home);
    assert!(text.chars().count() <= 6000, "{}", text.chars().count());
    for part in ["Asked: ask", "next4-0 ", "next4-1 ", "next4-2 "] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn private_text_the_model_repeats_is_not_stored() {
    let hidden = "<private>pelicanword</private>";
    let reply = json!({
        "title": format!("Export {hidden}"), "asked": format!("Ask {hidden}"),
        "done": [format!("Done {hidden}"), hidden], "learned": [format!("Seen {hidden}")],
        "next": ["Next <private>pelicanword"],
        "findings": [
            {"kind": "change", "title": format!("Rows {hidden}"), "text": format!("T {hidden}"),
             "facts": [format!("F {hidden}"), hidden]},
            {"kind": "change", "title": hidden, "text": "all private title"},
        ],
        "notes": [
            {"kind": "decision", "title": format!("Sep {hidden}"), "description": hidden,
             "body": format!("B {hidden}"), "why": format!("W {hidden}"),
             "how_to_apply": "<private>pelicanword", "supersedes": hidden},
            {"kind": "lesson", "title": "All private body", "description": "d", "body": hidden,
             "why": "w", "how_to_apply": "h"},
        ],
    });
    let home = summarised(&reply);
    assert_eq!(home.number("SELECT count(*) FROM findings"), 1);
    let text: String = home
        .database()
        .query_row(
            "SELECT (SELECT group_concat(title || body || reply) FROM summaries)
                 || (SELECT group_concat(body) FROM findings)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!text.contains("pelicanword"), "{text}");
    assert!(text.contains("[private]"), "{text}");
    assert!(!text.contains("All private body"), "{text}");
    for (name, note) in home.notes() {
        assert!(!note.contains("pelicanword"), "{name}: {note}");
    }
}

/// The chat `s1` moved to a folder that `config.json` then excludes.
fn excluded_after(extra: Value) -> Home {
    let home = summarised(&rich_reply());
    let secret = home.dir.path().join("secret");
    home.database()
        .execute("UPDATE sessions SET cwd = ?1", [secret.to_str().unwrap()])
        .unwrap();
    let mut config = json!({ "exclude_projects": [secret] });
    for (key, value) in extra.as_object().unwrap() {
        config[key] = value.clone();
    }
    home.config(config);
    home
}

#[test]
fn findings_of_an_excluded_folder_are_not_shown_at_the_start_of_a_chat() {
    let home = excluded_after(json!({"model": "none"}));
    let printed = home.hook("SessionStart", "new");
    assert!(!printed.contains("Totals row was doubled"), "{printed}");
    assert!(!printed.contains("Recent findings"), "{printed}");
}

#[test]
fn delete_excluded_counts_and_removes_findings() {
    let home = excluded_after(json!({}));
    let text = run(&home, &["delete", "--excluded", "--dry-run"]);
    assert!(text.contains("2 findings"), "{text}");
    assert_eq!(home.number("SELECT count(*) FROM findings"), 2);
    run(&home, &["delete", "--excluded", "--yes"]);
    assert_eq!(home.number("SELECT count(*) FROM findings"), 0);
    assert_eq!(home.number("SELECT count(*) FROM finding_files"), 0);
}
