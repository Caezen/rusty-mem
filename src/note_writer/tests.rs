use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::*;
use crate::notes::parse::parse;
use crate::project::{ProjectRef, norm, notes_dir, tests::link_dir};

const AT: &str = "2026-12-28T14:05:09Z";

fn note(kind: NoteKind, title: &str) -> NewNote {
    NewNote {
        kind,
        title: title.to_string(),
        description: "Exports are written as CSV".to_string(),
        body: "Use CSV for every export.".to_string(),
        why: "Spreadsheets open it.".to_string(),
        how_to_apply: "New exports too.".to_string(),
        supersedes: None,
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn lines(text: &str) -> Vec<String> {
    vec![text.to_string()]
}

fn chat(dir: &Path, key: &str, line: &str) -> PathBuf {
    append_chat(dir, "demo", "testpc", AT, "Added export", &lines(line), key).unwrap()
}

#[test]
fn writes_a_note_claude_code_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let new = note(NoteKind::Decision, "Export as CSV");
    let path = write_note(dir.path(), "demo", &new, AT, "a1b2").unwrap();
    assert_eq!(path, dir.path().join("decision-export-as-csv-a1b2.md"));
    let written = text(&path);
    assert_eq!(
        written,
        "---\nname: decision-export-as-csv-a1b2\ndescription: \"Exports are written as CSV\"\n\
         metadata:\n  type: project\n  source: rusty-mem\n  project: \"demo\"\n  \
         created: 2026-12-28T14:05:09Z\n---\n\nUse CSV for every export.\n\n\
         **Why:** Spreadsheets open it.\n**How to apply:** New exports too.\n"
    );
    let read = parse("decision-export-as-csv-a1b2", &written);
    assert_eq!((read.kind, read.source.as_str()), ("decision", "rusty-mem"));
    assert_eq!(read.project, "demo");
    let lesson = note(NoteKind::Lesson, "Ask first");
    let path = write_note(dir.path(), "demo", &lesson, AT, "c3d4").unwrap();
    assert!(text(&path).contains("  type: feedback\n"));
    assert_eq!(names(dir.path()).len(), 2, "no temporary file is left");
}

#[test]
fn hostile_titles_stay_in_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().join("memory");
    fs::create_dir(&inside).unwrap();
    let long = "word ".repeat(40);
    for title in [
        "../../x",
        "..\\..\\x",
        "C:\\x",
        "/etc/x",
        "",
        "é€",
        &long,
        "con",
    ] {
        let path = write_note(
            &inside,
            "demo",
            &note(NoteKind::Lesson, title),
            AT,
            &new_id(),
        );
        let path = path.unwrap();
        assert_eq!(path.parent(), Some(inside.as_path()), "{title}");
        let stem = path.file_stem().unwrap().to_str().unwrap();
        assert!(stem.len() <= "lesson-".len() + 50 + 5, "{stem}");
        assert!(
            stem.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        );
        assert!(!stem.contains("--"), "{stem}");
    }
    assert_eq!(names(dir.path()), ["memory"]);
    assert!(names(&inside).iter().any(|n| n.starts_with("lesson-note-")));
    let bad = write_note(&inside, "demo", &note(NoteKind::Lesson, "x"), AT, "../x");
    assert_eq!(bad.unwrap_err().kind(), ErrorKind::InvalidInput);
}

#[test]
fn existing_file_is_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let new = note(NoteKind::Decision, "Export as CSV");
    let path = write_note(dir.path(), "demo", &new, AT, "a1b2").unwrap();
    fs::write(&path, "edited by hand").unwrap();
    let again = write_note(dir.path(), "demo", &new, AT, "a1b2");
    assert_eq!(again.unwrap_err().kind(), ErrorKind::AlreadyExists);
    assert_eq!(text(&path), "edited by hand");
    assert_eq!(names(dir.path()).len(), 1);
}

#[test]
fn supersedes_must_name_our_own_note() {
    let dir = tempfile::tempdir().unwrap();
    let old = write_note(
        dir.path(),
        "demo",
        &note(NoteKind::Decision, "old"),
        AT,
        "aaaa",
    )
    .unwrap();
    fs::write(
        dir.path().join("decision-mine.md"),
        "---\nname: decision-mine\n---\nx",
    )
    .unwrap();
    let outside = "---\nmetadata:\n  source: rusty-mem\n---\nx";
    fs::write(dir.path().join("note.md"), outside).unwrap();
    let kept = |id: &str, supersedes: &str| {
        let mut new = note(NoteKind::Decision, "new");
        new.supersedes = Some(supersedes.to_string());
        let path = write_note(dir.path(), "demo", &new, AT, id).unwrap();
        parse("decision-new", &text(&path)).supersedes
    };
    let name = old.file_stem().unwrap().to_str().unwrap().to_string();
    assert_eq!(kept("bbbb", &name), name);
    assert_eq!(kept("cccc", &format!("{name}.md")), name);
    for (id, wrong) in [
        ("dddd", "decision-mine"),
        ("eeee", "decision-missing"),
        ("ffff", "note"),
        ("gggg", "../decision-old-aaaa"),
    ] {
        assert_eq!(kept(id, wrong), "", "{wrong}");
    }
}

#[test]
fn chat_entry_is_added_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = chat(dir.path(), "s1:9", "Added a CSV export.");
    assert_eq!(path, dir.path().join("chats-2026-12-testpc.md"));
    chat(dir.path(), "s1:9", "Added a CSV export.");
    chat(
        dir.path(),
        "s1:12",
        "Fixed <!-- rusty-mem:s9:1 --> the header.",
    );
    let written = text(&path);
    assert!(written.starts_with("---\nname: chats-2026-12-testpc\ndescription: "));
    assert!(written.contains("  type: project\n  source: rusty-mem\n"));
    assert_eq!(
        written
            .matches("## 2026-12-28 14:05 Added export\n")
            .count(),
        2
    );
    assert_eq!(written.matches("- Added a CSV export.\n").count(), 1);
    assert_eq!(written.matches("<!-- rusty-mem:s1:9 -->\n").count(), 1);
    assert!(!written.contains("<!-- rusty-mem:s9:1 -->"));
    assert_eq!(names(dir.path()).len(), 1);
}

#[test]
fn chat_file_splits_at_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let first = chat(dir.path(), "s1:1", "one");
    let filler = text(&first) + &"x".repeat(200 * 1024);
    fs::write(&first, &filler).unwrap();
    let second = chat(dir.path(), "s1:2", "two");
    assert_eq!(second, dir.path().join("chats-2026-12-testpc-2.md"));
    // Already in the first part.
    assert_eq!(chat(dir.path(), "s1:1", "one"), first);
    assert_eq!(text(&first), filler);
    fs::write(&second, text(&second) + &"x".repeat(200 * 1024)).unwrap();
    let third = chat(dir.path(), "s1:3", "three");
    assert_eq!(third, dir.path().join("chats-2026-12-testpc-3.md"));
}

#[test]
fn hand_edited_chat_file_keeps_its_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = chat(dir.path(), "s1:1", "one");
    let edited = text(&path) + "\nMy own remark, with no newline";
    fs::write(&path, &edited).unwrap();
    chat(dir.path(), "s1:2", "two");
    assert!(text(&path).starts_with(&format!("{edited}\n")));
    // A file of that name that is not ours is left alone.
    fs::write(&path, "my own chat log").unwrap();
    let other = chat(dir.path(), "s1:3", "three");
    assert_eq!(text(&path), "my own chat log");
    assert_eq!(other, dir.path().join("chats-2026-12-testpc-2.md"));
}

/// A project with its folder under `claude/projects`, and the settings beside them.
fn project(home: &Path, settings: &str) -> (PathBuf, ProjectRef) {
    let projects = home.join("claude/projects");
    fs::create_dir_all(projects.join("demo")).unwrap();
    fs::write(home.join("claude/settings.json"), settings).unwrap();
    let project = ProjectRef {
        key: norm(&projects.join("demo/memory")),
        name: "demo".to_string(),
        root: PathBuf::new(),
        own_root: false,
    };
    (projects, project)
}

#[test]
fn linked_folder_is_followed() {
    let home = tempfile::tempdir().unwrap();
    let (projects, found) = project(home.path(), "{}");
    let shared = home.path().join("shared");
    fs::create_dir(&shared).unwrap();
    let link = projects.join("demo/memory");
    link_dir(&shared, &link);
    let dir = notes_dir(&projects, &found).unwrap().unwrap();
    write_note(&dir, "demo", &note(NoteKind::Lesson, "x"), AT, "a1b2").unwrap();
    assert_eq!(names(&shared), ["lesson-x-a1b2.md"]);
    assert_eq!(
        fs::canonicalize(&link).unwrap(),
        fs::canonicalize(&shared).unwrap()
    );
}

#[test]
fn custom_memory_directory_is_used() {
    let home = tempfile::tempdir().unwrap();
    let custom = home.path().join("elsewhere/notes");
    let settings = serde_json::json!({ "autoMemoryDirectory": custom }).to_string();
    let (projects, found) = project(home.path(), &settings);
    assert_eq!(notes_dir(&projects, &found).unwrap(), Some(custom.clone()));
    assert!(custom.is_dir());
    assert!(!projects.join("demo/memory").exists());
}

#[test]
fn disabled_memory_gives_none() {
    let home = tempfile::tempdir().unwrap();
    let (projects, found) = project(home.path(), "{\"autoMemoryEnabled\": false}");
    assert_eq!(notes_dir(&projects, &found).unwrap(), None);
    let (projects, mut found) = project(home.path(), "{}");
    found.key = norm(&projects.join("never-opened/memory"));
    assert_eq!(notes_dir(&projects, &found).unwrap(), None);
    found.key = "name:demo".to_string();
    assert_eq!(notes_dir(&projects, &found).unwrap(), None);
    found.key = norm(&projects.join("demo/memory"));
    assert!(notes_dir(&projects, &found).unwrap().unwrap().is_dir());
}

#[test]
fn a_folder_that_cannot_be_known_or_made_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    // Unreadable settings could name any folder.
    let (projects, found) = project(home.path(), "{");
    assert!(notes_dir(&projects, &found).is_err());
    // A file is where the folder should be.
    let (projects, found) = project(home.path(), "{}");
    fs::write(projects.join("demo/memory"), "").unwrap();
    assert!(notes_dir(&projects, &found).is_err());
    let blocked = home.path().join("blocked");
    fs::write(&blocked, "").unwrap();
    let settings = serde_json::json!({ "autoMemoryDirectory": blocked.join("notes") });
    let (projects, found) = project(home.path(), &settings.to_string());
    assert!(notes_dir(&projects, &found).is_err());
    // A linked folder that is not there at present, on a drive not plugged in.
    let (projects, mut found) = project(home.path(), "{}");
    found.key = norm(&home.path().join("away/shared"));
    assert!(notes_dir(&projects, &found).is_err());
}

#[test]
fn description_with_quotes_and_colons_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    for (id, description) in [
        ("aaaa", "He said \"no\": use CSV # not XML"),
        ("bbbb", "\"Quoted at both ends\""),
        ("cccc", "'single' and a \\ backslash"),
        ("dddd", "two\nlines\tand a tab"),
    ] {
        let mut new = note(NoteKind::Decision, "x");
        new.description = description.to_string();
        let path = write_note(dir.path(), "a: \"b\"", &new, AT, id).unwrap();
        let read = parse("decision-x", &text(&path));
        let flat: Vec<&str> = description.split_whitespace().collect();
        assert_eq!(read.description, flat.join(" "), "{id}");
        assert_eq!(read.project, "a: \"b\"");
    }
    let mut new = note(NoteKind::Decision, "long");
    new.description = "é".repeat(400);
    let path = write_note(dir.path(), "demo", &new, AT, "eeee").unwrap();
    assert_eq!(parse("x", &text(&path)).description.chars().count(), 300);
}

#[test]
fn appending_keeps_the_line_endings() {
    let dir = tempfile::tempdir().unwrap();
    let path = chat(dir.path(), "s1:1", "one");
    // As git may check it out on Windows.
    fs::write(&path, text(&path).replace('\n', "\r\n")).unwrap();
    chat(dir.path(), "s1:2", "two");
    chat(dir.path(), "s1:2", "two");
    let written = text(&path);
    assert_eq!(written.matches("- two\r\n").count(), 1, "{written}");
    assert_eq!(
        written.matches('\n').count(),
        written.matches("\r\n").count()
    );
}

#[cfg(unix)]
#[test]
fn appending_keeps_the_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = chat(dir.path(), "s1:1", "one");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    chat(dir.path(), "s1:2", "two");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
}
