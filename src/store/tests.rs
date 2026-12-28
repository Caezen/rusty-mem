use super::*;
use crate::project::{folder_name, identify, norm, tests::link_dir};

fn record(uid: &str, at: &str) -> Record {
    Record {
        uid: uid.to_string(),
        agent_id: None,
        kind: Kind::Prompt,
        text: "hello".to_string(),
        tool: None,
        path: None,
        at: at.to_string(),
    }
}

fn project(key: &str, root: &str) -> ProjectRef {
    ProjectRef {
        key: key.to_string(),
        name: "demo".to_string(),
        root: root.into(),
        own_root: true,
    }
}

fn add(store: &mut Store, r: &Record) -> bool {
    store
        .write(|tx| {
            let id = project_id(tx, &project("/k/memory", "/work/demo"))?;
            let session = session_row(tx, "s1", id, "/work/demo")?;
            insert(tx, session, r)
        })
        .unwrap()
}

fn one<T: rusqlite::types::FromSql>(store: &mut Store, sql: &str) -> T {
    store
        .write(|tx| tx.query_row(sql, [], |row| row.get(0)))
        .unwrap()
}

fn matching(store: &mut Store, word: &str) -> i64 {
    let sql = "SELECT count(*) FROM docs_fts WHERE docs_fts MATCH ?1";
    store
        .write(|tx| tx.query_row(sql, [word], |row| row.get(0)))
        .unwrap()
}

#[test]
fn migrates_a_version_1_database() {
    let dir = tempfile::tempdir().unwrap();
    let old = Connection::open(dir.path().join("rusty-mem.db")).unwrap();
    old.execute_batch(SCHEMA).unwrap();
    old.execute_batch(
        "INSERT INTO projects(id, key, name) VALUES (1, '/k', 'demo');
         INSERT INTO sessions(id, session_id, project_id, cwd) VALUES (1, 's', 1, '/w');
         INSERT INTO records(session_id, uid, kind, text, at)
             VALUES (1, 'a:0', 'prompt', 'paint the lighthouse', '2026-01-02');
         INSERT INTO records(session_id, uid, kind, text, at)
             VALUES (1, 'a:1', 'tool', 'Lighthouse', '2026-01-02');",
    )
    .unwrap();
    drop(old);
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(one::<i64>(&mut store, "PRAGMA user_version"), 4);
    assert_eq!(matching(&mut store, "lighthouse"), 1);
    let vectors = "SELECT count(*) FROM doc_vectors WHERE length(vec) = 256";
    assert_eq!(one::<i64>(&mut store, vectors), 1);
    let model = "SELECT value FROM meta WHERE key = 'model'";
    assert_eq!(one::<String>(&mut store, model), crate::embed::MODEL_ID);
}

#[test]
fn captured_text_is_searchable() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut reply = record("u:0", "2026-01-02");
    reply.kind = Kind::Reply;
    reply.text = "The harbour timetable is cached".to_string();
    assert!(add(&mut store, &reply));
    assert!(!add(&mut store, &reply));
    let mut command = record("u:1", "2026-01-02");
    command.kind = Kind::Command;
    command.tool = Some("Bash".to_string());
    command.text = "cargo run --example tides".to_string();
    assert!(add(&mut store, &command));
    // The porter tokeniser matches other forms of a word.
    assert_eq!(matching(&mut store, "timetables"), 1);
    assert_eq!(matching(&mut store, "title:bash AND body:tides"), 1);
    let row = "SELECT group_concat(kind || ':' || EXISTS(
             SELECT 1 FROM doc_vectors WHERE doc_id = docs.id), ' ' ORDER BY id) FROM docs";
    assert_eq!(one::<String>(&mut store, row), "reply:1 command:0");
}

#[test]
fn tool_records_are_not_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut tool = record("u:0", "2026-01-02");
    tool.kind = Kind::Tool;
    tool.text = "Glob".to_string();
    assert!(add(&mut store, &tool));
    assert_eq!(one::<i64>(&mut store, "SELECT count(*) FROM docs"), 0);
    assert_eq!(matching(&mut store, "glob"), 0);
}

#[test]
fn a_project_first_seen_through_its_notes_takes_its_real_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut from_notes = project("/k/memory", "");
    from_notes.name = "-work-demo".to_string();
    from_notes.own_root = false;
    let first = store.write(|tx| project_id(tx, &from_notes)).unwrap();
    let chat = project("/k/memory", "/work/demo");
    assert_eq!(store.write(|tx| project_id(tx, &chat)).unwrap(), first);
    assert_eq!(
        one::<String>(&mut store, "SELECT name FROM projects"),
        "demo"
    );
}

#[test]
fn reopening_keeps_data() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    assert!(add(&mut store, &record("u:0", "t1")));
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(one::<i64>(&mut store, "SELECT count(*) FROM records"), 1);
    assert_eq!(one::<String>(&mut store, "PRAGMA journal_mode"), "wal");
}

#[test]
fn newer_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rusty-mem.db");
    Connection::open(&file)
        .unwrap()
        .execute_batch("PRAGMA user_version = 5; CREATE TABLE later(x);")
        .unwrap();
    let before = std::fs::read(&file).unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

#[test]
fn many_can_create_it_at_once() {
    for _ in 0..5 {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            let opens: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| Store::open(dir.path()).map(drop)))
                .collect();
            for open in opens {
                open.join().unwrap().unwrap();
            }
        });
    }
}

#[test]
fn same_uid_is_stored_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    assert!(add(&mut store, &record("u:0", "2026-01-02")));
    assert!(!add(&mut store, &record("u:0", "2026-01-03")));
    assert!(add(&mut store, &record("u:1", "2026-01-01")));
    let span = "SELECT first_at || ' ' || last_at FROM sessions";
    assert_eq!(one::<String>(&mut store, span), "2026-01-01 2026-01-02");
}

fn prompt(uid: &str, at: &str) -> Record {
    record(uid, &format!("2026-01-02T03:{at}Z"))
}

#[test]
fn a_queued_prompt_and_its_user_line_are_stored_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    assert!(add(&mut store, &prompt("a:0:q", "00:00.000")));
    assert!(!add(&mut store, &prompt("b:0", "00:05.000")));
    assert!(add(&mut store, &prompt("c:0", "09:00.000")));
    assert!(!add(&mut store, &prompt("d:0:q", "09:01.000")));
    // Typing the same words twice is two prompts, either way of typing them.
    assert!(add(&mut store, &prompt("e:0", "09:02.000")));
    assert!(add(&mut store, &prompt("f:0:q", "20:00.000")));
    assert!(add(&mut store, &prompt("g:0:q", "20:01.000")));
}

#[test]
fn a_failed_write_is_rolled_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let outcome: rusqlite::Result<()> = store.write(|tx| {
        tx.execute("INSERT INTO meta(key, value) VALUES ('a', 'b')", [])?;
        Err(rusqlite::Error::QueryReturnedNoRows)
    });
    assert!(outcome.is_err());
    assert_eq!(
        one::<i64>(&mut store, "SELECT count(*) FROM meta WHERE key = 'a'"),
        0
    );
}

#[test]
fn linking_later_keeps_the_id() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("work");
    let folder = home.path().join("projects").join(folder_name(&root));
    let shared = home.path().join("shared");
    for dir in [&root, &folder, &shared] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let transcript = folder.join("s1.jsonl");
    let mut store = Store::open(&home.path().join("data")).unwrap();

    let before = identify(&transcript, &root);
    let first = store.write(|tx| project_id(tx, &before)).unwrap();
    link_dir(&shared, &folder.join("memory"));
    let after = identify(&transcript, &root);
    assert_ne!(before.key, after.key);
    assert_eq!(store.write(|tx| project_id(tx, &after)).unwrap(), first);

    assert_eq!(one::<i64>(&mut store, "SELECT count(*) FROM projects"), 1);
    assert_eq!(
        one::<String>(&mut store, "SELECT key FROM projects"),
        after.key
    );
    let alias = "SELECT value FROM project_aliases WHERE kind = 'path'";
    assert_eq!(one::<String>(&mut store, alias), norm(&after.root));
}

#[test]
fn vectors_follow_their_item_and_ids_are_never_reused() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let add = |store: &mut Store, src_id, body: &str, by_meaning: bool| {
        store
            .write(|tx| {
                index::add(
                    tx,
                    "note",
                    src_id,
                    1,
                    None,
                    "note",
                    "",
                    "",
                    body,
                    by_meaning.then_some(body),
                )
            })
            .unwrap()
    };
    let vectors = "SELECT count(*) FROM doc_vectors";
    let first = add(&mut store, 1, "the pelican", true);
    let second = add(&mut store, 2, "the cormorant", true);
    assert_eq!(one::<i64>(&mut store, vectors), 2);
    // Replaced by text with no meaning to compare: the old vector goes.
    assert_eq!(add(&mut store, 2, "the gannet", false), second);
    assert_eq!(one::<i64>(&mut store, vectors), 1);
    assert_eq!(add(&mut store, 2, "the heron", true), second);
    store.write(|tx| index::remove(tx, "note", 2)).unwrap();
    assert_eq!(one::<i64>(&mut store, vectors), 1);
    let third = add(&mut store, 3, "the puffin", true);
    assert!(third > second && second > first, "{first} {second} {third}");
}

#[test]
fn a_deleted_row_does_not_give_its_id_to_another() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    assert!(add(&mut store, &record("a:0", "2026-01-02")));
    let first: i64 = one(&mut store, "SELECT max(id) FROM records");
    store
        .write(|tx| tx.execute("DELETE FROM records", []))
        .unwrap();
    assert!(add(&mut store, &record("b:0", "2026-01-03")));
    assert!(one::<i64>(&mut store, "SELECT max(id) FROM records") > first);
    assert_eq!(one::<i64>(&mut store, "PRAGMA secure_delete"), 1);
}
