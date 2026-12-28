use std::fs;
use std::path::{Path, PathBuf};

use super::*;
use crate::project::{folder_name, tests::link_dir};

/// A temporary database and Claude Code projects folder.
struct Home {
    dir: tempfile::TempDir,
    store: Store,
}

impl Home {
    fn new() -> Home {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("data")).unwrap();
        Home { dir, store }
    }

    fn projects(&self) -> PathBuf {
        self.dir.path().join("projects")
    }

    fn memory(&self) -> PathBuf {
        let memory = self.projects().join("-work-demo/memory");
        fs::create_dir_all(&memory).unwrap();
        memory
    }

    fn write(&self, name: &str, text: impl AsRef<[u8]>) {
        fs::write(self.memory().join(name), text).unwrap();
    }

    fn refresh(&mut self, extra: &[PathBuf]) {
        let projects = self.projects();
        refresh(&mut self.store, &projects, extra).unwrap();
    }

    fn value<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
        self.store.conn().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn matching(&self, word: &str) -> i64 {
        let sql = "SELECT count(*) FROM docs_fts WHERE docs_fts MATCH ?1";
        self.store
            .conn()
            .query_row(sql, [word], |r| r.get(0))
            .unwrap()
    }

    fn count(&self) -> i64 {
        self.value("SELECT count(*) FROM notes")
    }

    /// The names of the notes marked as superseded.
    fn superseded(&self) -> String {
        self.value(
            "SELECT coalesce(group_concat(n.name, ' ' ORDER BY n.name), '')
             FROM notes n JOIN docs d ON d.src = 'note' AND d.src_id = n.id
             WHERE d.superseded = 1",
        )
    }
}

#[test]
fn a_note_header_is_read() {
    let mut home = Home::new();
    let text = "\u{feff}---\r\nname: \"ferry times\"\r\ndescription: When boats leave\r\n\
                source: rusty-mem\r\nmetadata:\r\n  type: project\r\n---\r\n\r\nEvery hour.\r\n";
    home.write("decision-ferry-1a2b.md", text);
    home.write("chats-2026-01-desk.md", "Talked about buoys.");
    home.write("lesson-unsigned.md", "Not one of ours.");
    home.write("MEMORY.md", "- index of notes");
    home.write("readme.txt", "not a note");
    home.refresh(&[]);
    assert_eq!(home.count(), 3);
    let row = "SELECT name || '|' || description || '|' || kind || '|' || body
               FROM notes WHERE name = 'ferry times'";
    assert_eq!(
        home.value::<String>(row),
        "ferry times|When boats leave|decision|Every hour."
    );
    let kinds = "SELECT group_concat(name || ':' || kind, ' ' ORDER BY name) FROM notes";
    assert_eq!(
        home.value::<String>(kinds),
        "chats-2026-01-desk:chats ferry times:decision lesson-unsigned:note"
    );
    assert_eq!(home.matching("boats"), 1);
    let dated = "SELECT count(*) FROM docs d JOIN doc_vectors v ON v.doc_id = d.id
                 WHERE d.src = 'note' AND length(v.vec) = 256 AND d.at LIKE '20__-__-__T%'";
    assert_eq!(home.value::<i64>(dated), 3);
}

#[test]
fn edited_note_is_reindexed() {
    let mut home = Home::new();
    home.write("tides.md", "The pelican nests here.");
    home.refresh(&[]);
    let id: i64 = home.value("SELECT id FROM docs");
    home.write("tides.md", "The cormorant moved in instead.");
    home.refresh(&[]);
    assert_eq!(
        (home.matching("pelican"), home.matching("cormorant")),
        (0, 1)
    );
    assert_eq!(home.value::<i64>("SELECT id FROM docs"), id);
    assert_eq!(home.count(), 1);
}

#[test]
fn deleted_note_disappears() {
    let mut home = Home::new();
    home.write("tides.md", "The pelican nests here.");
    home.refresh(&[]);
    fs::rename(
        home.memory().join("tides.md"),
        home.memory().join("birds.md"),
    )
    .unwrap();
    home.refresh(&[]);
    assert_eq!(home.value::<String>("SELECT name FROM notes"), "birds");
    assert_eq!(home.matching("pelican"), 1);
    fs::remove_file(home.memory().join("birds.md")).unwrap();
    home.refresh(&[]);
    assert_eq!((home.count(), home.matching("pelican")), (0, 0));
    assert_eq!(home.value::<i64>("SELECT count(*) FROM docs"), 0);
}

#[test]
fn linked_folders_are_read_once() {
    let mut home = Home::new();
    let shared = home.dir.path().join("shared");
    fs::create_dir_all(&shared).unwrap();
    fs::write(shared.join("tides.md"), "The pelican nests here.").unwrap();
    for name in ["-work-a", "-work-b"] {
        let folder = home.projects().join(name);
        fs::create_dir_all(&folder).unwrap();
        link_dir(&shared, &folder.join("memory"));
    }
    home.refresh(std::slice::from_ref(&shared));
    assert_eq!(home.count(), 1);
    assert_eq!(home.value::<i64>("SELECT count(*) FROM projects"), 1);
}

#[test]
fn unreadable_note_is_skipped() {
    let mut home = Home::new();
    home.write("good.md", "The pelican nests here.");
    home.write("bad.md", b"cormorant \xff\xfe");
    fs::create_dir_all(home.memory().join("folder.md")).unwrap();
    home.refresh(&[]);
    assert_eq!(home.count(), 1);
    // A readable note replaced by an unreadable or oversized one is dropped.
    home.write("good.md", b"pelican \xff\xfe");
    home.refresh(&[]);
    assert_eq!((home.count(), home.matching("pelican")), (0, 0));
    home.write("good.md", "pelican ".repeat(200_000));
    home.refresh(&[]);
    assert_eq!(home.count(), 0);
}

#[test]
fn secret_in_a_note_is_not_stored() {
    let mut home = Home::new();
    let key = format!("sk-{}", "a1B2".repeat(8));
    let text = format!("---\ndescription: uses {key}\n---\nThe key is {key} today.");
    home.write("keys.md", text);
    home.refresh(&[]);
    assert_eq!(home.count(), 1);
    let stored: String = home.value("SELECT name || description || body FROM notes");
    assert!(!stored.contains(&key), "{stored}");
    assert!(stored.contains("[removed: api key]"), "{stored}");
    assert_eq!(home.matching(&format!("\"{}\"", "a1B2".repeat(8))), 0);
}

#[test]
fn superseded_mark_is_set_and_cleared() {
    let mut home = Home::new();
    home.write("old-way.md", "Deploy on Fridays.");
    home.write("other.md", "Unrelated.");
    home.refresh(&[]);
    home.write(
        "new-way.md",
        "---\nsupersedes: old-way\n---\nDeploy on Mondays.",
    );
    home.refresh(&[]);
    assert_eq!(home.superseded(), "old-way");
    // Editing the older note keeps the mark.
    home.write("old-way.md", "Deploy on Fridays, as before.");
    home.refresh(&[]);
    assert_eq!(home.superseded(), "old-way");
    fs::remove_file(home.memory().join("new-way.md")).unwrap();
    home.refresh(&[]);
    assert_eq!(home.superseded(), "");
}

#[test]
fn model_change_rebuilds_vectors() {
    let mut home = Home::new();
    home.write("tides.md", "The pelican nests here.");
    home.refresh(&[]);
    let before: Vec<u8> = home.value("SELECT vec FROM doc_vectors");
    home.store
        .write(|tx| {
            tx.execute("UPDATE meta SET value = 'older' WHERE key = 'model'", [])?;
            tx.execute("UPDATE doc_vectors SET vec = zeroblob(256)", [])
        })
        .unwrap();
    home.refresh(&[]);
    assert_eq!(home.value::<Vec<u8>>("SELECT vec FROM doc_vectors"), before);
    let model = "SELECT value FROM meta WHERE key = 'model'";
    assert_eq!(home.value::<String>(model), crate::embed::MODEL_ID);
}

#[test]
fn extra_folders_are_read() {
    let mut home = Home::new();
    let extra = home.dir.path().join("my notes");
    fs::create_dir_all(&extra).unwrap();
    fs::write(extra.join("tides.md"), "The pelican nests here.").unwrap();
    home.refresh(&[extra, home.dir.path().join("missing")]);
    assert_eq!(
        home.value::<String>("SELECT name FROM projects"),
        "my notes"
    );
}

#[test]
fn notes_join_the_project_their_chats_are_in() {
    let mut home = Home::new();
    let memory = home.memory();
    // A chat seen before the memory folder existed was given the plain path as its key.
    let plain = norm(Path::new(&memory));
    home.store
        .write(|tx| {
            tx.execute(
                "INSERT INTO projects(key, name) VALUES (?1, 'demo')",
                [&plain],
            )
        })
        .unwrap();
    home.write("tides.md", "The pelican nests here.");
    home.refresh(&[]);
    assert_eq!(home.value::<i64>("SELECT count(*) FROM projects"), 1);
    assert_eq!(home.value::<String>("SELECT name FROM projects"), "demo");
}

#[test]
fn nothing_changed_needs_no_write_lock() {
    let mut home = Home::new();
    home.write("tides.md", "The pelican nests here.");
    home.refresh(&[]);
    let other = rusqlite::Connection::open(home.dir.path().join("data/rusty-mem.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    home.refresh(&[]);
}

#[test]
fn a_project_takes_its_name_from_its_transcript() {
    let mut home = Home::new();
    // Claude Code names a project's folder after where its chats are.
    let cwd = home.dir.path().join("code/Ferry-Tool");
    let chats = home.projects().join(folder_name(&cwd));
    fs::create_dir_all(chats.join("memory")).unwrap();
    let file = chats.join("s1.jsonl");
    let line = serde_json::json!({"type": "user", "cwd": cwd});
    fs::write(&file, format!("not json\n{line}\n")).unwrap();
    let note = chats.join("memory/tides.md");
    fs::write(&note, "The pelican nests here.").unwrap();
    home.refresh(&[]);
    let name = "SELECT name FROM projects";
    assert_eq!(home.value::<String>(name), "Ferry-Tool");
    // Settled once: a later change to the notes does not read the transcript again.
    fs::remove_file(file).unwrap();
    fs::write(note, "The cormorant moved in instead.").unwrap();
    home.refresh(&[]);
    assert_eq!(home.value::<String>(name), "Ferry-Tool");
    assert_eq!(home.value::<i64>("SELECT count(*) FROM projects"), 1);
}

#[test]
fn a_project_with_no_folder_on_record_keeps_the_folder_name() {
    let mut home = Home::new();
    home.memory();
    // Only the start of a transcript is read.
    let late = format!(
        "{}\n{}\n",
        "x".repeat(2 * 1024 * 1024),
        serde_json::json!({"cwd": home.dir.path().join("code/late")})
    );
    fs::write(home.projects().join("-work-demo/s1.jsonl"), late).unwrap();
    home.write("tides.md", "The pelican nests here.");
    home.refresh(&[]);
    assert_eq!(
        home.value::<String>("SELECT name FROM projects"),
        "-work-demo"
    );
}

#[test]
fn folded_and_literal_descriptions_are_gathered() {
    let mut home = Home::new();
    for (name, marker, joined) in [
        ("folded", ">", "When the boats leave and return"),
        ("folded-strip", ">-", "When the boats leave and return"),
        ("literal", "|", "When the boats leave\nand return"),
        ("literal-strip", "|-", "When the boats leave\nand return"),
    ] {
        let text = format!(
            "---\nname: {name}\ndescription: {marker}\n  When the boats leave\n  and return\n\
             metadata:\n  type: project\n  source: >-\n    rusty-mem\n---\nEvery hour.\n"
        );
        home.write(&format!("decision-{name}.md"), text);
        home.refresh(&[]);
        let row = format!(
            "SELECT description || '/' || kind || '/' || body FROM notes WHERE name = '{name}'"
        );
        assert_eq!(
            home.value::<String>(&row),
            format!("{joined}/decision/Every hour.")
        );
    }
}

#[test]
fn a_secret_in_a_file_name_is_not_shown() {
    let mut home = Home::new();
    let key = format!("sk-{}", "a1B2".repeat(8));
    home.write(&format!("{key}.md"), "The pelican nests here.");
    home.refresh(&[]);
    let title: String = home.value("SELECT name FROM notes");
    assert_eq!(title, "[removed: api key]");
    assert_eq!(home.matching(&format!("\"{}\"", "a1B2".repeat(8))), 0);
}

#[test]
fn only_markdown_that_is_not_secret_is_followed() {
    assert!(may_follow(Path::new("/shared/notes/tides.MD")));
    for target in [
        "/home/a/.env",
        "/home/a/key.pem",
        "/home/a/notes.txt",
        "/home/a/.env.md",
    ] {
        assert!(!may_follow(Path::new(target)), "{target}");
    }
}

#[test]
fn a_linked_note_must_point_at_a_note() {
    let mut home = Home::new();
    let outside = home.dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    for (target, link) in [("tides.md", "good.md"), ("credentials.txt", "bad.md")] {
        fs::write(outside.join(target), "The pelican nests here.").unwrap();
        let link = home.memory().join(link);
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join(target), link).unwrap();
        // Windows only allows this with developer mode or as an administrator.
        #[cfg(windows)]
        if std::os::windows::fs::symlink_file(outside.join(target), link).is_err() {
            return;
        }
    }
    home.refresh(&[]);
    assert_eq!(
        home.value::<String>("SELECT group_concat(name) FROM notes"),
        "good"
    );
}

fn settings(extra: &[PathBuf], auto: Option<PathBuf>, unread: bool) -> Config {
    Config {
        extra_note_folders: extra.to_vec(),
        auto_memory: auto,
        unread,
        ..Config::default()
    }
}

#[test]
fn an_unreadable_config_keeps_the_extra_notes() {
    let mut home = Home::new();
    let extra = home.dir.path().join("my notes");
    fs::create_dir_all(&extra).unwrap();
    fs::write(extra.join("tides.md"), "The pelican nests here.").unwrap();
    home.write("birds.md", "A cormorant too.");
    home.refresh(std::slice::from_ref(&extra));
    let projects = home.projects();
    fs::remove_file(home.memory().join("birds.md")).unwrap();
    refresh_with(&mut home.store, &projects, &settings(&[], None, true)).unwrap();
    // A memory folder's notes are still known to have gone.
    assert_eq!(
        home.value::<String>("SELECT group_concat(name) FROM notes"),
        "tides"
    );
    refresh_with(&mut home.store, &projects, &settings(&[], None, false)).unwrap();
    assert_eq!(home.count(), 0);
}

#[test]
fn auto_memory_notes_take_their_project_from_the_header() {
    let mut home = Home::new();
    let auto = home.dir.path().join("auto");
    fs::create_dir_all(&auto).unwrap();
    home.store
        .write(|tx| tx.execute("INSERT INTO projects(key, name) VALUES ('/k', 'Ferry')", []))
        .unwrap();
    let note = |project: &str| format!("---\nmetadata:\n  project: {project}\n---\nPelican.");
    fs::write(auto.join("a.md"), note("ferry")).unwrap();
    fs::write(auto.join("b.md"), note("Harbour")).unwrap();
    fs::write(auto.join("c.md"), "No project named.").unwrap();
    let projects = home.projects();
    refresh_with(
        &mut home.store,
        &projects,
        &settings(&[], Some(auto), false),
    )
    .unwrap();
    let named = "SELECT group_concat(n.name || ':' || p.name, ' ' ORDER BY n.name)
                 FROM notes n JOIN projects p ON p.id = n.project_id";
    assert_eq!(home.value::<String>(named), "a:Ferry b:Harbour c:auto");
}
