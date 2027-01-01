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
    assert_eq!(one::<i64>(&mut store, "PRAGMA user_version"), 7);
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
        .execute_batch("PRAGMA user_version = 8; CREATE TABLE later(x);")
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

/// 0.1.0 stored the unresolved path while there was no memory folder, and a folder that is
/// not named for the root has no other way to be known again.
#[test]
fn a_project_stored_through_a_link_before_it_had_notes_is_found() {
    let home = tempfile::tempdir().unwrap();
    let (real, linked) = (home.path().join("real"), home.path().join("linked"));
    std::fs::create_dir_all(real.join("shortened-abc123")).unwrap();
    link_dir(&real, &linked);
    let folder = linked.join("shortened-abc123");
    let found = identify(&folder.join("s1.jsonl"), &home.path().join("work"));
    assert!(!found.own_root);
    let old = norm(&folder.join("memory"));
    assert_ne!(old, found.key);
    let mut store = Store::open(&home.path().join("data")).unwrap();
    let first = store
        .write(|tx| project_id(tx, &project(&old, "/elsewhere")))
        .unwrap();
    assert_eq!(store.write(|tx| project_id(tx, &found)).unwrap(), first);
    assert_eq!(one::<i64>(&mut store, "SELECT count(*) FROM projects"), 1);
    assert_eq!(
        one::<String>(&mut store, "SELECT key FROM projects"),
        found.key
    );
}

/// Resolving a path on a share that cannot be reached takes half a minute, under the write
/// lock.
#[test]
fn only_a_key_that_could_be_the_same_folder_is_resolved() {
    let here = std::env::temp_dir();
    let at = |path: &str| norm(&here.join(path));
    let new = at("real/shortened-abc123/memory");
    assert!(may_be(&at("linked/shortened-abc123/memory"), &new));
    assert!(!may_be(&at("linked/another/memory"), &new));
    assert!(!may_be(&at("linked/shortened-abc123/notes"), &new));
    assert!(!may_be(&new, &new));
    assert!(!may_be("shortened-abc123/memory", &new));
    #[cfg(windows)]
    {
        let share = "//rusty-mem-test.invalid/share/shortened-abc123/memory";
        assert!(!may_be(share, &new), "a stored key on a share");
        assert!(!may_be(&new, share), "the new chat on a share");
    }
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

/// A database as version 3 left it, with a chat, its summary, a waiting job and the search
/// rows of all three kinds of item.
fn version_3(dir: &Path) -> Connection {
    let mut old = Connection::open(dir.join("rusty-mem.db")).unwrap();
    old.execute_batch(SCHEMA).unwrap();
    let tx = old.transaction().unwrap();
    tx.execute_batch(SEARCH_SCHEMA).unwrap();
    tx.execute_batch(SUMMARY_SCHEMA).unwrap();
    tx.execute_batch(
        "INSERT INTO projects(id, key, name) VALUES (1, '/k', 'demo');
         INSERT INTO sessions VALUES
             (3, 's', 1, '/w', '2026-01-02', '2026-01-03', 7, '/p', '/p/demo/memory');
         INSERT INTO records VALUES
             (5, 3, 'a:0', NULL, 'prompt', 'paint the lighthouse', NULL, NULL, '2026-01-02'),
             (7, 3, 'a:1', 'x', 'file_change', '/w/pier.rs', 'Edit', '/w/pier.rs', '2026-01-03');
         INSERT INTO summaries VALUES
             (2, 3, 0, 7, 'Harbour', 'Painted the buoy.', '2026-01-03', '{}', 1);
         INSERT INTO jobs VALUES (3, 1, 2, 3, 'why', 7, 4);",
    )
    .unwrap();
    index::record(&tx, 5).unwrap();
    index::record(&tx, 7).unwrap();
    let (title, body) = ("Harbour", "Painted the buoy.");
    index::add(
        &tx,
        "summary",
        2,
        1,
        None,
        "summary",
        "2026-01-03",
        title,
        body,
        Some(body),
    )
    .unwrap();
    index::save_model(&tx).unwrap();
    tx.commit().unwrap();
    old
}

/// Every row of the tables version 4 rebuilds, and of the ones beside them, as text.
fn contents(conn: &Connection) -> Vec<String> {
    let mut all = Vec::new();
    for table in [
        "sessions",
        "records",
        "summaries",
        "jobs",
        "docs",
        "doc_vectors",
    ] {
        let mut statement = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
            .unwrap();
        let columns = statement.column_count();
        let mut rows = statement.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let values: Vec<_> = (0..columns)
                .map(|i| format!("{:?}", row.get_ref(i).unwrap()))
                .collect();
            all.push(format!("{table}: {}", values.join(" | ")));
        }
    }
    all
}

/// The source and row of each item a word finds.
fn finds(conn: &Connection, word: &str) -> Vec<(String, i64)> {
    conn.prepare(
        "SELECT d.src, d.src_id FROM docs_fts JOIN docs d ON d.id = docs_fts.rowid
         WHERE docs_fts MATCH ?1",
    )
    .unwrap()
    .query_map([word], |r| Ok((r.get(0)?, r.get(1)?)))
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

#[test]
fn migrating_version_3_loses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let old = version_3(dir.path());
    let before = contents(&old);
    drop(old);
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(one::<i64>(&mut store, "PRAGMA user_version"), 7);
    let conn = store.conn();
    assert_eq!(contents(conn), before);
    for (word, src, id) in [
        ("lighthouse", "record", 5),
        ("pier", "record", 7),
        ("buoy", "summary", 2),
    ] {
        assert_eq!(finds(conn, word), [(src.to_string(), id)], "{word}");
    }
    let broken: i64 = conn
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(broken, 0);
    assert_eq!(
        one::<String>(
            &mut store,
            "SELECT group_concat(integrity_check) FROM pragma_integrity_check"
        ),
        "ok"
    );
    assert!(add(&mut store, &record("b:0", "2026-01-04")));
    assert_eq!(one::<i64>(&mut store, "SELECT max(id) FROM records"), 8);
}

#[test]
fn a_migration_that_fails_leaves_version_3() {
    let dir = tempfile::tempdir().unwrap();
    let old = version_3(dir.path());
    // In the way of a table made partway through.
    old.execute_batch("CREATE TABLE summaries_4(x)").unwrap();
    let before = contents(&old);
    let tables = |conn: &Connection| -> String {
        let sql = "SELECT group_concat(sql, ';') FROM sqlite_master ORDER BY name";
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    let schema = tables(&old);
    drop(old);
    assert!(Store::open(dir.path()).is_err());
    let after = Connection::open(dir.path().join("rusty-mem.db")).unwrap();
    let version: i64 = after
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 3);
    assert_eq!(tables(&after), schema);
    assert_eq!(contents(&after), before);
}

/// From 0.1.0's version 4, and from version 5, which had the file indexes and no findings.
#[test]
fn migrating_versions_4_and_5_adds_findings_and_loses_nothing() {
    for version in [4, 5] {
        let dir = tempfile::tempdir().unwrap();
        let old = version_3(dir.path());
        old.execute_batch(IMPORT_SCHEMA).unwrap();
        if version == 5 {
            old.execute_batch(FILES_SCHEMA).unwrap();
        }
        let before = contents(&old);
        drop(old);
        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(
            one::<i64>(&mut store, "PRAGMA user_version"),
            7,
            "{version}"
        );
        assert_eq!(contents(store.conn()), before, "{version}");
        check_findings_tables(&mut store);
    }
}

fn check_findings_tables(store: &mut Store) {
    let indexes = "SELECT count(*) FROM sqlite_schema WHERE type = 'index'
        AND name IN ('records_by_path', 'summaries_by_session', 'findings_by_session',
            'findings_by_project', 'finding_files_by_path', 'finding_files_by_finding')";
    assert_eq!(one::<i64>(store, indexes), 6);
    // A finding reads as one text, and its files go with it.
    store
        .conn()
        .execute_batch(
            "INSERT INTO findings(session_id, summary_id, project_id, kind, title, text, facts,
                 tags, files, at)
             VALUES (1, 2, 1, 'bugfix', 't', 'Text.', 'One', 'gotcha', 'a.rs\nb.rs', '');
             INSERT INTO finding_files VALUES (1, 'a.rs');",
        )
        .unwrap();
    assert_eq!(
        one::<String>(store, "SELECT body FROM findings"),
        "Text.\n\nOne\n\nTags: gotcha\n\nModified: a.rs, b.rs"
    );
    store.conn().execute_batch("DELETE FROM findings").unwrap();
    let files = "SELECT count(*) FROM finding_files";
    assert_eq!(one::<i64>(store, files), 0);
}

/// From 4, and from 5 and 6 as builds of main leave it.
#[test]
fn migrating_versions_4_to_6_adds_what_files_and_restore_need() {
    let mut ids = Vec::new();
    for steps in [
        &[IMPORT_SCHEMA][..],
        &[IMPORT_SCHEMA, FILES_SCHEMA],
        &[IMPORT_SCHEMA, FILES_SCHEMA, FINDINGS_SCHEMA],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let old = version_3(dir.path());
        steps
            .iter()
            .for_each(|step| old.execute_batch(step).unwrap());
        let before = contents(&old);
        drop(old);
        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(one::<i64>(&mut store, "PRAGMA user_version"), 7);
        assert_eq!(contents(store.conn()), before);
        let added = "SELECT count(*) FROM sqlite_schema
            WHERE name IN ('records_by_path', 'summaries_by_session', 'history_shown')";
        assert_eq!(one::<i64>(&mut store, added), 3);
        let id = "SELECT value FROM meta WHERE key = 'database_id'";
        ids.push(one::<String>(&mut store, id));
    }
    assert_eq!(ids[0].len(), 32);
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn limited_writes_share_one_wait_in_real_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let other = Connection::open(store.file()).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let total = std::time::Duration::from_millis(300);
    store.limit_writes(total).unwrap();
    let waited = |store: &Store| store.limit.as_ref().unwrap().waited.clone();
    let write = |store: &mut Store| store.write(|_| Ok::<_, rusqlite::Error>(()));

    let began = std::time::Instant::now();
    assert!(write(&mut store).is_err());
    assert!(began.elapsed() >= total);
    let spent = waited(&store).load(std::sync::atomic::Ordering::Relaxed);
    // All of it is used up, so the next write does not wait.
    assert!(write(&mut store).is_err());
    let after = waited(&store).load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(after, spent);
    // Reads are not held up by the write, nor by what is used up.
    let count = "SELECT count(*) FROM records";
    let read: i64 = store.conn().query_row(count, [], |r| r.get(0)).unwrap();
    assert_eq!(read, 0);

    other.execute_batch("ROLLBACK").unwrap();
    write(&mut store).unwrap();
}
