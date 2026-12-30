//! Private text and excluded folders, as the to-do list, file history, backups and restore
//! honour them.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{Value, json};

mod common;
mod deleting;
mod mcp_server;
use common::*;
use deleting::*;
use mcp_server::Server;

/// A to-do list in a project's memory folder, and the server started for that project.
fn listed(text: &str) -> (Server, PathBuf) {
    let server = Server::start();
    let memory = server.open_project();
    fs::create_dir_all(&memory).unwrap();
    fs::write(memory.join("todo.md"), text).unwrap();
    (server, memory.join("todo.md"))
}

fn config(server: &Server, text: &str) {
    let data = server.home.path().join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("config.json"), text).unwrap();
}

fn read_list(file: &Path) -> String {
    fs::read_to_string(file).unwrap()
}

#[test]
fn what_is_private_never_reaches_the_to_do_list() {
    let (mut server, file) = listed("- [ ] Ring the yard\n");
    let added = json!({"action": "add", "text": "Pay <private>Mr Gull</private> today"});
    let (said, error) = server.call("todo", added);
    assert!(
        !error && said.contains("Private text was left out"),
        "{said}"
    );
    assert!(!said.contains("Gull"), "{said}");
    let edit = json!({"action": "edit", "item": "Ring", "text": "Ring <private>07700"});
    let park = json!({"action": "park", "item": "Pay", "reason": "ask <private>Gull</private>"});
    for change in [edit, park] {
        let (said, error) = server.call("todo", change);
        assert!(!error && !said.contains("07700"), "{said}");
    }
    assert_eq!(
        read_list(&file),
        "- [ ] Ring [private]\n- [ ] Pay [private] today\n  parked: ask [private]\n"
    );
    let all = json!({"action": "add", "text": "<private>all of it</private>"});
    let (said, error) = server.call("todo", all);
    assert!(error && said.contains("private"), "{said}");
    assert!(!read_list(&file).contains("all of it"));
}

#[test]
fn the_to_do_list_is_not_written_where_nothing_may_be() {
    let list = "- [ ] Ring the yard\n";
    let (mut server, file) = listed(list);
    let work = server.home.path().join("work");
    let excluded = json!({ "exclude_projects": [work] }).to_string();
    for (settings, why) in [
        (excluded.as_str(), "excluded in config.json"),
        ("{ not json", "is not known"),
        (r#"{"exclude_projcts": []}"#, "is not known"),
    ] {
        config(&server, settings);
        for change in [
            json!({"action": "add", "text": "Another"}),
            json!({"action": "done", "item": "Ring"}),
            json!({"action": "drop", "item": "Ring"}),
        ] {
            let (said, error) = server.call("todo", change);
            assert!(error, "{said}");
            assert!(
                said.starts_with("Not changed: ") && said.contains(why),
                "{said}"
            );
        }
        let (said, error) = server.call("todo", json!({"action": "list"}));
        assert!(!error && said.contains("Ring the yard"), "{said}");
        assert_eq!(read_list(&file), list);
    }
}

fn path(home: &Home, name: &str) -> String {
    home.work().join(name).to_string_lossy().into_owned()
}

/// A summarised chat that changed the quay, with this title.
fn mended(home: &Home, session: &str, title: &str) {
    mended_finding(home, session, title, &[]);
}

/// The same, with a finding about the quay under each of `found`.
fn mended_finding(home: &Home, session: &str, title: &str, found: &[&str]) {
    let lines = [
        prompt("Work on the harbour code"),
        prompt("Carry on"),
        edit(&path(home, "quay.rs")),
        prompt("That works"),
    ];
    home.chat(session, &lines);
    let findings: Vec<Value> = found
        .iter()
        .map(|title| {
            json!({"kind": "bugfix", "title": title, "text": "It was so.", "files": ["quay.rs"]})
        })
        .collect();
    let reply = json!({"title": title, "done": ["Did it."], "findings": findings, "notes": []});
    let count = home.summarise(&[("FAKE_CLAUDE_REPLY", &reply.to_string())]);
    assert_eq!(count, 1, "{session}: {}", home.log());
}

/// What the hook on reading the quay prints for a chat in `cwd`.
fn told(home: &Home, session: &str, cwd: &Path) -> String {
    let input: Value = json!({"session_id": session,
        "transcript_path": home.transcript(session), "cwd": cwd, "tool_name": "Read",
        "tool_input": {"file_path": path(home, "quay.rs")}});
    let mut child = home
        .command(&["hook", "PreToolUse"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.to_string().as_bytes()).unwrap();
    drop(stdin);
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

/// `s1` summarised in a folder that can be excluded, `s2` in the usual one.
fn two_chats() -> (Home, PathBuf) {
    let home = Home::new();
    fs::create_dir_all(home.work()).unwrap();
    home.hook("Stop", "none");
    mended(&home, "s1", "Secret work on the quay");
    mended(&home, "s2", "Open work on the quay");
    let secret = home.dir.path().join("secret");
    fs::create_dir_all(&secret).unwrap();
    home.database()
        .execute(
            "UPDATE sessions SET cwd = ?1 WHERE session_id = 's1'",
            [secret.to_str().unwrap()],
        )
        .unwrap();
    (home, secret)
}

fn exclude(home: &Home, folder: &Path) {
    home.config(json!({ "exclude_projects": [folder] }));
}

#[test]
fn file_history_keeps_to_what_is_not_excluded() {
    let (home, secret) = two_chats();
    let both = told(&home, "a", &home.work());
    assert!(
        both.contains("Secret work") && both.contains("Open work"),
        "{both}"
    );
    exclude(&home, &secret);
    let open = told(&home, "b", &home.work());
    assert!(
        open.contains("Open work") && !open.contains("Secret"),
        "{open}"
    );
    // A chat in an excluded folder, or one that started in one and has left it.
    assert_eq!(told(&home, "c", &secret), "");
    assert_eq!(told(&home, "s1", &home.work()), "");
    for broken in ["{ not json", r#"{"exclude_projcts": []}"#] {
        fs::write(home.data().join("config.json"), broken).unwrap();
        assert_eq!(told(&home, "d", &home.work()), "", "{broken}");
    }
}

#[test]
fn nothing_is_pruned_while_what_is_excluded_is_not_known() {
    let home = Home::new();
    home.hook("Stop", "none");
    for _ in 0..3 {
        ok(&home, &["backup"]);
    }
    home.config(json!({"backups": 1, "exclude_projcts": []}));
    ok(&home, &["backup"]);
    let listed = ok(&home, &["backup", "--list"]);
    assert_eq!(listed.matches(".db").count(), 4, "{listed}");
}

fn backup(home: &Home) -> PathBuf {
    let said = ok(home, &["backup"]);
    let saved = said.lines().next().unwrap().strip_prefix("Saved ");
    PathBuf::from(saved.unwrap())
}

fn of(home: &Home, session: &str) -> i64 {
    home.number(&format!(
        "SELECT count(*) FROM records r JOIN sessions s ON s.id = r.session_id
         WHERE s.session_id = '{session}'"
    ))
}

#[test]
fn delete_excluded_counts_backups_and_what_it_removed_stays_removed() {
    let (home, secret) = two_chats();
    let copy = backup(&home);
    exclude(&home, &secret);
    let dry = ok(&home, &["delete", "--excluded", "--dry-run", "--backups"]);
    assert!(dry.contains("1 backup"), "{dry}");
    let text = ok(&home, &["delete", "--excluded", "--yes"]);
    assert!(
        text.contains("1 backup") && text.contains("--backups"),
        "{text}"
    );
    ok(&home, &["restore", copy.to_str().unwrap(), "--yes"]);
    assert_eq!(of(&home, "s1"), 0);
    assert!(of(&home, "s2") > 0);
    let text = ok(&home, &["delete", "--excluded", "--yes", "--backups"]);
    assert!(text.contains("Removed 2 backups"), "{text}");
}

#[test]
fn a_restore_honours_what_has_been_excluded_since() {
    let (home, secret) = two_chats();
    let copy = backup(&home);
    exclude(&home, &secret);
    let asked = home.asked();
    ok(&home, &["restore", copy.to_str().unwrap(), "--yes"]);
    let open = told(&home, "a", &home.work());
    assert!(!open.contains("Secret"), "{open}");
    home.good();
    assert_eq!(home.asked(), asked);
    assert!(of(&home, "s1") > 0);
    ok(&home, &["delete", "--excluded", "--yes"]);
    assert_eq!(of(&home, "s1"), 0);
}

#[test]
fn the_files_beside_a_damaged_database_are_not_counted_as_backups() {
    let home = Home::new();
    home.hook("Stop", "none");
    home.chat("s1", &[prompt("first words")]);
    home.hook("Stop", "s1");
    let folder = home.data().join("backups");
    fs::create_dir_all(&folder).unwrap();
    for end in ["", "-wal", "-shm"] {
        let name = format!("damaged-20260101-000000-000.db{end}");
        fs::write(folder.join(name), "x").unwrap();
    }
    let item = id(&home, "prompt", "first");
    let text = ok(&home, &["delete", &item, "--yes", "--backups"]);
    assert!(text.contains("1 backup of"), "{text}");
    assert!(text.contains("Removed 1 backup."), "{text}");
    assert!(!folder.exists(), "{text}");
}

/// `s1` with two findings about the quay and `s2` with a summary alone.
fn found_and_summarised() -> Home {
    let home = Home::new();
    fs::create_dir_all(home.work()).unwrap();
    home.hook("Stop", "none");
    mended(&home, "s2", "Painted the quay");
    let found = ["The quay wall leaks", "The ladder is loose"];
    mended_finding(&home, "s1", "Survey of the quay", &found);
    home
}

#[test]
fn file_history_offers_findings_before_summaries() {
    let home = found_and_summarised();
    let text = told(&home, "a", &home.work());
    let at = |part: &str| text.find(part).unwrap_or_else(|| panic!("{part}: {text}"));
    assert!(
        at("leaks") < at("Painted") && at("loose") < at("Painted"),
        "{text}"
    );
    // The findings stand for the summary they were made with.
    assert!(!text.contains("Survey"), "{text}");
    assert_eq!(told(&home, "a", &home.work()), "");
    // Nothing of the chat that is reading.
    let own = told(&home, "s1", &home.work());
    assert!(own.contains("Painted") && !own.contains("leaks"), "{own}");

    let secret = home.dir.path().join("secret");
    fs::create_dir_all(&secret).unwrap();
    home.database()
        .execute(
            "UPDATE sessions SET cwd = ?1 WHERE session_id = 's1'",
            [secret.to_str().unwrap()],
        )
        .unwrap();
    exclude(&home, &secret);
    let open = told(&home, "b", &home.work());
    assert!(
        open.contains("Painted") && !open.contains("leaks") && !open.contains("Survey"),
        "{open}"
    );
}

#[test]
fn file_history_stays_short_however_many_findings_there_are() {
    let home = Home::new();
    fs::create_dir_all(home.work()).unwrap();
    home.hook("Stop", "none");
    let titles: Vec<String> = (0..8)
        .map(|n| format!("Crack {n} {}", "in the harbour wall ".repeat(3)))
        .collect();
    let titles: Vec<&str> = titles.iter().map(String::as_str).collect();
    mended_finding(&home, "s1", "Survey of the quay", &titles);
    let printed: Value = serde_json::from_str(&told(&home, "a", &home.work())).unwrap();
    let text = printed["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(text.chars().count() <= 800, "{text}");
    let lines = text.lines().filter(|line| line.starts_with("- ")).count();
    assert!((1..=5).contains(&lines), "{text}");
}

/// Findings, the files they name and their places in the search index.
fn findings(home: &Home) -> [i64; 3] {
    [
        "SELECT count(*) FROM findings",
        "SELECT count(*) FROM finding_files",
        "SELECT count(*) FROM docs d JOIN doc_vectors v ON v.doc_id = d.id
         WHERE d.src = 'finding'",
    ]
    .map(|sql| home.number(sql))
}

#[test]
fn findings_deleted_since_a_backup_stay_deleted() {
    let home = found_and_summarised();
    mended_finding(&home, "s3", "Tides", &["The gauge sticks"]);
    mended_finding(&home, "s4", "Moorings", &["The chain has rusted"]);
    assert_eq!(findings(&home), [4, 4, 4]);
    let copy = backup(&home);
    // By its own ID, with its chat, and with its summary.
    let one = id(&home, "bugfix", "leaks");
    let dry = ok(&home, &["delete", &one, "--dry-run"]);
    assert!(dry.contains("1 backup"), "{dry}");
    ok(&home, &["delete", &one, "--yes"]);
    ok(&home, &["delete", "--chat", "s3", "--yes"]);
    ok(
        &home,
        &["delete", &id(&home, "summary", "Moorings"), "--yes"],
    );
    assert_eq!(findings(&home), [1, 1, 1]);
    ok(&home, &["restore", copy.to_str().unwrap(), "--yes"]);
    assert_eq!(findings(&home), [1, 1, 1]);
    assert_eq!(
        home.number("SELECT count(*) FROM findings WHERE title = 'The ladder is loose'"),
        1
    );
    let text = ok(
        &home,
        &[
            "delete",
            &id(&home, "bugfix", "loose"),
            "--yes",
            "--backups",
        ],
    );
    assert!(text.contains("Removed 2 backups"), "{text}");
}

/// A backup as a build of each earlier version would have left it.
#[test]
fn backups_of_versions_4_to_6_are_restored() {
    const HISTORY: &str = "DROP TABLE history_shown; DELETE FROM meta WHERE key = 'database_id';";
    const FINDINGS: &str = "DELETE FROM docs WHERE src = 'finding'; DROP TABLE findings;
        DROP TABLE finding_files;";
    const FILES: &str = "DROP INDEX records_by_path; DROP INDEX summaries_by_session;";
    for (version, undone) in [
        (6, HISTORY.to_string()),
        (5, format!("{HISTORY} {FINDINGS}")),
        (4, format!("{HISTORY} {FINDINGS} {FILES}")),
    ] {
        let home = found_and_summarised();
        let copy = backup(&home);
        rusqlite::Connection::open(&copy)
            .unwrap()
            .execute_batch(&format!("{undone} PRAGMA user_version = {version};"))
            .unwrap();
        ok(&home, &["restore", copy.to_str().unwrap(), "--yes"]);
        assert_eq!(home.number("PRAGMA user_version"), 7, "{version}");
        let kept = if version == 6 { [2, 2, 2] } else { [0, 0, 0] };
        assert_eq!(findings(&home), kept, "{version}");
        assert!(of(&home, "s1") > 0, "{version}");
        let text = told(&home, "a", &home.work());
        assert!(text.contains("Painted"), "{version}: {text}");
    }
}
