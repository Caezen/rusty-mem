//! `import claude-mem`, from databases built here with an invented layout like claude-mem's.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use rusqlite::Connection;
use rusty_mem::store::Store;
use serde_json::{Value, json};

mod common;
use common::*;

const LAYOUT: &str = "
CREATE TABLE observations(id INTEGER PRIMARY KEY, project TEXT NOT NULL, text TEXT,
    type TEXT NOT NULL, title TEXT, subtitle TEXT, facts TEXT, narrative TEXT,
    files_modified TEXT, created_at TEXT NOT NULL, merged_into_project TEXT,
    origin_device_id TEXT, origin_local_id TEXT);
CREATE TABLE session_summaries(id INTEGER PRIMARY KEY, project TEXT NOT NULL, request TEXT,
    investigated TEXT, learned TEXT, completed TEXT, next_steps TEXT, notes TEXT,
    created_at TEXT NOT NULL, merged_into_project TEXT, origin_device_id TEXT,
    origin_local_id TEXT);
CREATE TABLE sdk_sessions(id INTEGER PRIMARY KEY, content_session_id TEXT NOT NULL,
    project TEXT NOT NULL);
CREATE TABLE user_prompts(id INTEGER PRIMARY KEY, content_session_id TEXT NOT NULL,
    prompt_text TEXT NOT NULL, created_at TEXT NOT NULL, origin_device_id TEXT,
    origin_local_id TEXT);
INSERT INTO sdk_sessions(content_session_id, project) VALUES ('c1', 'harbour');
";

const AT: &str = "2026-03-04T10:00:00.000Z";

/// A claude-mem database in its own folder, in WAL mode as claude-mem's is.
fn source(home: &Home, folder: &str) -> PathBuf {
    let dir = home.dir.path().join(folder);
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("claude-mem.db");
    let db = Connection::open(&file).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    db.execute_batch(LAYOUT).unwrap();
    file
}

fn sql(file: &Path, sql: &str) {
    Connection::open(file).unwrap().execute_batch(sql).unwrap();
}

fn observation(file: &Path, title: &str, narrative: &str) {
    Connection::open(file)
        .unwrap()
        .execute(
            "INSERT INTO observations(project, type, title, narrative, created_at)
             VALUES ('harbour', 'discovery', ?1, ?2, ?3)",
            (title, narrative, AT),
        )
        .unwrap();
}

/// One of each type.
fn one_of_each(file: &Path) {
    let db = Connection::open(file).unwrap();
    db.execute(
        "INSERT INTO observations(project, type, title, subtitle, narrative, facts,
             files_modified, text, created_at)
         VALUES ('harbour', 'bugfix', 'Tide table fixed', 'Off by one hour',
             'The pelican report used local time.', ?1, ?2, 'unused text', ?3)",
        (
            json!(["Times are stored in UTC", "The report converts them"]).to_string(),
            json!(["/work/harbour/tides.rs"]).to_string(),
            AT,
        ),
    )
    .unwrap();
    db.execute(
        "INSERT INTO session_summaries(project, request, investigated, learned, completed,
             next_steps, notes, created_at)
         VALUES ('harbour', 'Add the lighthouse rota', 'The old rota', 'Keepers swap weekly',
             'Rota added', 'Print it', '', ?1)",
        [AT],
    )
    .unwrap();
    db.execute(
        "INSERT INTO user_prompts(content_session_id, prompt_text, created_at)
         VALUES ('c1', ?1, ?2)",
        (
            "<system-reminder>hidden words</system-reminder>\nShow the buoy colours\nplease",
            AT,
        ),
    )
    .unwrap();
}

fn import(home: &Home, file: &Path) -> Output {
    home.command(&["import", "claude-mem"])
        .arg(file)
        .output()
        .unwrap()
}

fn ok(home: &Home, file: &Path) -> String {
    let output = import(home, file);
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// (source, kind, title, body) of what was imported.
fn imported(home: &Home) -> Vec<(String, String, String, String)> {
    home.database()
        .prepare("SELECT source, kind, title, body FROM imports ORDER BY source, id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn count(home: &Home) -> i64 {
    home.number("SELECT count(*) FROM imports")
}

fn found(home: &Home, words: &str) -> Value {
    let output = home.command(&["search", words, "--json"]).output().unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

#[test]
fn imports_each_type() {
    let home = Home::new();
    let file = source(&home, "mem");
    one_of_each(&file);
    let text = ok(&home, &file);
    for part in [
        "observations: 1 read, 1 imported",
        "summaries: 1 read",
        "prompts: 1 read",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(text.contains("Nothing in claude-mem was changed"), "{text}");
    let all = imported(&home);
    let (_, kind, title, body) = &all[0];
    assert_eq!(
        (kind.as_str(), title.as_str()),
        ("bugfix", "Tide table fixed")
    );
    assert_eq!(
        body,
        "Off by one hour\n\nThe pelican report used local time.\n\nTimes are stored in UTC\n\
         The report converts them\n\nModified: /work/harbour/tides.rs"
    );
    let (_, kind, title, body) = &all[1];
    assert_eq!(
        (kind.as_str(), title.as_str()),
        ("prompt", "Show the buoy colours")
    );
    assert_eq!(body, "Show the buoy colours\nplease");
    let (_, kind, title, body) = &all[2];
    assert_eq!(
        (kind.as_str(), title.as_str()),
        ("summary", "Add the lighthouse rota")
    );
    assert_eq!(
        body,
        "Investigated: The old rota\nLearned: Keepers swap weekly\nCompleted: Rota added\n\
         Next steps: Print it"
    );
    let hit = &found(&home, "pelican tide")[0];
    assert_eq!(hit["title"], "Tide table fixed", "{hit}");
    assert_eq!(hit["project"], "harbour");
    assert_eq!(hit["kind"], "bugfix");
    // By meaning as well as by word.
    assert_eq!(home.number("SELECT count(*) FROM doc_vectors"), 3);
}

#[test]
fn running_twice_adds_nothing() {
    let home = Home::new();
    let file = source(&home, "mem");
    one_of_each(&file);
    ok(&home, &file);
    let text = ok(&home, &file);
    assert!(
        text.contains("observations: 1 read, 0 imported, 1 already there"),
        "{text}"
    );
    assert_eq!(count(&home), 3);
    assert_eq!(
        home.number("SELECT count(*) FROM docs WHERE src = 'import'"),
        3
    );
}

#[test]
fn interrupted_import_continues() {
    let home = Home::new();
    let file = source(&home, "mem");
    sql(
        &file,
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5200)
         INSERT INTO observations(id, project, type, title, created_at)
         SELECT i, 'harbour', 'change', 'Entry ' || i, '2026-03-04T10:00:00Z' FROM n",
    );
    drop(Store::open(&home.data()).unwrap());
    home.database()
        .execute_batch(
            "CREATE TRIGGER stop BEFORE INSERT ON imports WHEN NEW.source_id = 700
             BEGIN SELECT RAISE(ABORT, 'stopped'); END",
        )
        .unwrap();
    let output = import(&home, &file);
    assert!(!output.status.success(), "{output:?}");
    // The first batch stayed.
    assert_eq!(count(&home), 500);
    home.database().execute_batch("DROP TRIGGER stop").unwrap();
    let text = ok(&home, &file);
    assert!(text.contains("5000"), "no progress: {text}");
    assert!(
        text.contains("5200 read, 4700 imported, 500 already there"),
        "{text}"
    );
    assert_eq!(count(&home), 5200);
}

/// The names and bytes of the files in a folder.
fn files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files: Vec<(PathBuf, Vec<u8>)> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| (path.clone(), fs::read(path).unwrap()))
        .collect();
    files.sort();
    files
}

#[test]
fn source_is_unchanged() {
    let home = Home::new();
    let file = source(&home, "mem");
    one_of_each(&file);
    let dir = file.parent().unwrap();
    let before = files(dir);
    ok(&home, &file);
    let after = files(dir);
    assert_eq!(fs::read(&file).unwrap(), before[0].1);
    // SQLite may leave the two files that any reader of a WAL database uses, holding
    // nothing of its own.
    for (path, bytes) in &after {
        let name = path.file_name().unwrap().to_string_lossy();
        match name.as_ref() {
            "claude-mem.db" | "claude-mem.db-shm" => {}
            "claude-mem.db-wal" => assert!(bytes.is_empty()),
            other => panic!("new file {other}"),
        }
    }
}

#[test]
fn reads_while_claude_mem_writes() {
    let home = Home::new();
    let file = source(&home, "mem");
    for n in 0..600 {
        observation(&file, &format!("Committed {n}"), "Before the import.");
    }
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            let db = Connection::open(&file).unwrap();
            db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
            while !stop.load(Ordering::Relaxed) {
                db.execute(
                    "INSERT INTO observations(project, type, title, created_at)
                     VALUES ('harbour', 'change', 'Written during', ?1)",
                    [AT],
                )
                .unwrap();
                thread::sleep(std::time::Duration::from_millis(2));
            }
        });
        let output = import(&home, &file);
        stop.store(true, Ordering::Relaxed);
        assert!(output.status.success(), "{output:?}");
    });
    let committed = home.number("SELECT count(*) FROM imports WHERE title LIKE 'Committed %'");
    assert_eq!(committed, 600);
}

#[test]
fn unknown_layout_is_refused() {
    let home = Home::new();
    let other = home.dir.path().join("other.db");
    sql(&other, "CREATE TABLE things(id INTEGER)");
    let text = home.dir.path().join("text.db");
    fs::write(
        &text,
        "not a database, whatever its name says, and long enough",
    )
    .unwrap();
    let short = source(&home, "short");
    sql(
        &short,
        "ALTER TABLE observations RENAME COLUMN project TO place",
    );
    let missing = home.dir.path().join("missing.db");
    for (file, part) in [
        (&other, "observations"),
        (&text, "claude-mem"),
        (&short, "observations.project"),
        (&missing, "missing.db"),
    ] {
        let output = import(&home, file);
        assert!(!output.status.success(), "{output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!missing.exists());
    assert!(!home.data().join("rusty-mem.db").exists());
}

#[test]
fn missing_columns_that_are_optional_are_ok() {
    let home = Home::new();
    let file = home.dir.path().join("old.db");
    sql(
        &file,
        "CREATE TABLE observations(id INTEGER PRIMARY KEY, project TEXT, text TEXT,
             type TEXT, created_at TEXT);
         CREATE TABLE session_summaries(id INTEGER PRIMARY KEY, project TEXT, request TEXT,
             created_at TEXT);
         CREATE TABLE sdk_sessions(content_session_id TEXT, project TEXT);
         CREATE TABLE user_prompts(id INTEGER PRIMARY KEY, content_session_id TEXT,
             prompt_text TEXT, created_at TEXT);
         INSERT INTO observations VALUES (1, 'harbour', 'The ferry runs hourly.', 'change',
             '2025-01-01T00:00:00Z');
         INSERT INTO observations VALUES (2, 'harbour', NULL, 'change', NULL);
         INSERT INTO session_summaries VALUES (1, 'harbour', NULL, '2025-01-01T00:00:00Z');
         INSERT INTO user_prompts VALUES (1, 'nobody', 'Where is the slipway?',
             '2025-01-01T00:00:00Z');
         INSERT INTO user_prompts VALUES (2, 'nobody',
             '<system-reminder>only this</system-reminder>', '2025-01-01T00:00:00Z')",
    );
    let text = ok(&home, &file);
    assert!(
        text.contains("observations: 2 read, 1 imported, 0 already there, 1 skipped"),
        "{text}"
    );
    assert!(
        text.contains("prompts: 2 read, 1 imported, 0 already there, 1 skipped"),
        "{text}"
    );
    let all = imported(&home);
    assert_eq!(all.len(), 2, "{all:?}");
    assert_eq!(all[0].3, "The ferry runs hourly.");
}

#[test]
fn two_pcs_do_not_clash() {
    let home = Home::new();
    let desk = source(&home, "desk");
    observation(&desk, "Made on the desk", "Same ID as the other.");
    let laptop = source(&home, "laptop");
    observation(&laptop, "Made on the laptop", "Same ID as the other.");
    ok(&home, &desk);
    ok(&home, &laptop);
    assert_eq!(count(&home), 2);
    // A copy gives the same origin wherever it is.
    let copy = home.dir.path().join("carried.db");
    fs::copy(&desk, &copy).unwrap();
    ok(&home, &copy);
    assert_eq!(count(&home), 2);

    // A row that claude-mem itself copied between PCs says where it was made.
    let row = |id: i64| {
        format!(
            "INSERT INTO observations(id, project, type, title, created_at, origin_device_id,
                 origin_local_id)
             VALUES ({id}, 'harbour', 'change', 'Synced', '{AT}', 'device-a', '9')"
        )
    };
    sql(&desk, &row(9));
    sql(&laptop, &row(40));
    ok(&home, &desk);
    ok(&home, &laptop);
    assert_eq!(count(&home), 3);
    // And one that is given its origin after it was imported is not imported again.
    sql(
        &desk,
        "UPDATE observations SET origin_device_id = 'device-a', origin_local_id = '1'
         WHERE id = 1",
    );
    ok(&home, &desk);
    assert_eq!(count(&home), 3);
}

#[test]
fn secrets_are_removed() {
    let home = Home::new();
    let file = source(&home, "mem");
    let key = secret("imp");
    observation(&file, &format!("Key {key}"), &format!("The key is {key}."));
    let db = Connection::open(&file).unwrap();
    db.execute(
        "INSERT INTO session_summaries(project, request, learned, created_at)
         VALUES ('harbour', ?1, ?1, ?2)",
        (format!("Use {key}"), AT),
    )
    .unwrap();
    db.execute(
        "INSERT INTO user_prompts(content_session_id, prompt_text, created_at)
         VALUES ('c1', ?1, ?2)",
        (format!("Try {key}"), AT),
    )
    .unwrap();
    // The end of a long body goes, after scrubbing.
    observation(&file, "Long", &format!("{} {key}", "x".repeat(19_990)));
    ok(&home, &file);
    for (_, _, title, body) in imported(&home) {
        assert!(!format!("{title}{body}").contains("a1B2"), "{title}");
        assert!(body.chars().count() <= 20_000);
    }
    assert!(
        found(&home, "key")
            .to_string()
            .contains("[removed: api key]")
    );
}

#[test]
fn projects_match_or_are_created() {
    let home = Home::new();
    drop(Store::open(&home.data()).unwrap());
    home.database()
        .execute_batch(
            "INSERT INTO projects(id, key, name) VALUES (1, 'a', 'Harbour'), (2, 'b', 'twin'),
                 (3, 'c', 'twin'), (4, 'd', 'main-name');
             INSERT INTO project_aliases VALUES (4, 'folder', 'old-name')",
        )
        .unwrap();
    let file = source(&home, "mem");
    for (title, project, merged) in [
        ("one", "harbour", None),
        ("two", "old-name", None),
        ("three", "twin", None),
        ("four", "lighthouse", None),
        ("five", "lighthouse-worktree", Some("harbour")),
    ] {
        Connection::open(&file)
            .unwrap()
            .execute(
                "INSERT INTO observations(project, merged_into_project, type, title, created_at)
                 VALUES (?1, ?2, 'change', ?3, ?4)",
                (project, merged, title, AT),
            )
            .unwrap();
    }
    ok(&home, &file);
    ok(&home, &file);
    let of = |title: &str| -> (i64, String) {
        home.database()
            .query_row(
                "SELECT p.id, p.name FROM imports i JOIN projects p ON p.id = i.project_id
                 WHERE i.title = ?1",
                [title],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    };
    assert_eq!(of("one").0, 1);
    assert_eq!(of("two").0, 4);
    assert_eq!(of("five").0, 1);
    let (twin, name) = of("three");
    assert!(twin > 4 && name == "twin");
    assert_eq!(of("four").1, "lighthouse");
    assert_eq!(home.number("SELECT count(*) FROM projects"), 6);
}

#[test]
fn the_default_file_is_claude_mems() {
    let home = Home::new();
    let user = home.dir.path().join("user");
    let file = source(&home, "user/.claude-mem");
    one_of_each(&file);
    let output = home
        .command(&["import", "claude-mem"])
        .env("HOME", &user)
        .env("USERPROFILE", &user)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(count(&home), 3);
}
