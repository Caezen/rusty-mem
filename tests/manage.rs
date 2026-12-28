//! Runs `list`, `show` and `edit` as a person would, with a `fake_editor`.

use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{Value, json};

mod common;
use common::*;

const NOTE: &str = "decision-semicolons-ab12.md";

fn fake_editor() -> PathBuf {
    fake_claude().with_file_name(format!("fake_editor{EXE_SUFFIX}"))
}

fn note_text(name: &str, body: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: \"CSV exports use semicolons\"\nmetadata:\n  \
         type: project\n  source: rusty-mem\n  project: \"demo\"\n---\n\n{body}\n"
    )
}

/// A home with one chat of two records and one decision note.
fn home() -> Home {
    let home = Home::new();
    fs::create_dir_all(home.memory()).unwrap();
    let text = note_text("decision-semicolons-ab12", "Separate with semicolons.");
    fs::write(home.memory().join(NOTE), text).unwrap();
    home.chat(
        "s1",
        &[
            prompt("Paint the lighthouse red"),
            reply("The lighthouse is now red."),
            prompt("Now the harbour wall"),
        ],
    );
    home
}

fn run(home: &Home, args: &[&str]) -> Output {
    home.command(args)
        .env_remove("VISUAL")
        .env_remove("EDITOR")
        .output()
        .unwrap()
}

fn ok(home: &Home, args: &[&str]) -> String {
    let out = run(home, args);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn json_of(home: &Home, args: &[&str]) -> Value {
    let text = ok(home, args);
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("{text}"))
}

/// The ID of the first listed item of a kind.
fn id(home: &Home, kind: &str) -> String {
    let found = json_of(home, &["list", "--kind", kind, "--json"]);
    found[0]["id"].to_string()
}

/// Runs `edit` on the decision note, the editor replacing `from` with `to`.
fn edit_note(home: &Home, from: &str, to: &str, envs: &[(&str, &Path)]) -> Output {
    let id = id(home, "decision");
    let mut command = home.command(&["edit", &id]);
    command
        .env_remove("EDITOR")
        .env("VISUAL", quoted(&fake_editor()))
        .env("FAKE_EDITOR_FROM", from)
        .env("FAKE_EDITOR_TO", to)
        .envs(envs.iter().copied());
    command.output().unwrap()
}

fn quoted(path: &Path) -> String {
    format!("\"{}\"", path.display())
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn note(home: &Home) -> String {
    fs::read_to_string(home.memory().join(NOTE)).unwrap()
}

#[test]
fn lists_newest_first_with_filters() {
    let home = home();
    let all = json_of(&home, &["list", "--json"]);
    let dates: Vec<&str> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["at"].as_str().unwrap())
        .collect();
    assert_eq!(dates.len(), 4, "{all}");
    assert!(dates.windows(2).all(|pair| pair[0] >= pair[1]), "{dates:?}");
    // The note was written just now; the chat is a day old.
    assert_eq!(all[0]["kind"], "decision");
    assert_eq!(all[1]["snippet"], "Now the harbour wall");
    let text = ok(&home, &["list", "--limit", "1"]);
    assert!(
        text.starts_with('[') && text.contains("decision, demo, "),
        "{text}"
    );
    assert_eq!(text.lines().count(), 2, "{text}");
    let prompts = json_of(&home, &["list", "--kind", "prompt", "--json"]);
    assert_eq!(prompts.as_array().unwrap().len(), 2);
    let today = &home.time(&[])[..10];
    let new = json_of(&home, &["list", "--since", today, "--json"]);
    assert_eq!(new.as_array().unwrap().len(), 1, "{new}");
    assert_eq!(
        ok(&home, &["list", "--until", "2000-01-01"]),
        "Nothing found.\n"
    );
    assert!(ok(&home, &["list", "--project", "other"]).starts_with("No project is called"));
    for args in [&["list", "word"][..], &["list", "--also", "x"]] {
        assert_eq!(run(&home, args).status.code(), Some(1), "{args:?}");
    }
}

#[test]
fn shows_text_and_neighbours() {
    let home = home();
    let found = json_of(&home, &["list", "--kind", "reply", "--json"]);
    let reply = found[0]["id"].to_string();
    let text = ok(&home, &["show", &reply, "--around", "1"]);
    for part in [
        "    The lighthouse is now red.",
        "Before, in the same chat:",
        "Paint the lighthouse red",
        "After, in the same chat:",
        "Now the harbour wall",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let note = id(&home, "decision");
    let shown = json_of(&home, &["show", &note, &reply, "--json"]);
    assert!(
        shown[0]["text"].as_str().unwrap().contains("Separate with"),
        "{shown}"
    );
    let file = shown[0]["file"].as_str().unwrap();
    assert!(file.ends_with(NOTE) && Path::new(file).is_file(), "{file}");
    assert_eq!(shown[1]["file"], Value::Null);
    assert!(ok(&home, &["show", &note]).contains(NOTE));
    let missing = run(&home, &["show", "9999"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(said(&missing).contains("No item has the ID 9999."));
}

#[test]
fn edit_reindexes() {
    let home = home();
    let key = secret("edit");
    let to = format!("pelicans, api_key={key}");
    let out = edit_note(&home, "semicolons.", &to, &[]);
    assert!(out.status.success(), "{out:?}");
    let text = note(&home);
    assert!(
        text.contains("Separate with pelicans, api_key=[removed:"),
        "{text}"
    );
    assert!(!text.contains(&key), "{text}");
    let found = json_of(&home, &["search", "pelicans", "--json"]);
    assert_eq!(found[0]["kind"], "decision", "{found}");
    // Nothing of the edit is left in the data folder.
    let leftovers = fs::read_dir(home.data())
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().path().is_dir())
        .count();
    assert_eq!(leftovers, 0);
    let stayed: (&str, &Path) = ("FAKE_EDITOR_SLEEP_MS", Path::new("3500"));
    let out = edit_note(&home, "pelicans", "pelicans", &[stayed]);
    assert!(said(&out).contains("Nothing was changed"), "{out:?}");
    let out = edit_note(
        &home,
        "pelicans",
        "gulls",
        &[("FAKE_EDITOR_FAIL", Path::new("1"))],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(note(&home).contains("pelicans"));
}

#[test]
fn edit_refuses_other_notes() {
    let home = home();
    let hand = "---\nname: decision-mine-cd34\ndescription: mine\n---\nKeep the gulls.\n";
    fs::write(home.memory().join("decision-mine-cd34.md"), hand).unwrap();
    fs::write(home.memory().join("todo.md"), "- [ ] feed the gulls\n").unwrap();
    // One of ours, but in a folder that is not a memory folder.
    let extra = home.dir.path().join("extra");
    fs::create_dir_all(&extra).unwrap();
    let elsewhere = note_text("decision-away-ef56", "Keep the terns.");
    fs::write(extra.join("decision-away-ef56.md"), &elsewhere).unwrap();
    home.config(json!({"extra_note_folders": [extra]}));
    let listed = json_of(&home, &["list", "--limit", "50", "--json"]);
    let mut refused = 0;
    for hit in listed.as_array().unwrap() {
        let title = hit["title"].as_str().unwrap();
        let text = hit["snippet"].as_str().unwrap();
        if ["gulls", "terns", "lighthouse"]
            .iter()
            .any(|w| text.contains(w))
        {
            let out = home
                .command(&["edit", &hit["id"].to_string()])
                .env("VISUAL", quoted(&fake_editor()))
                .env("FAKE_EDITOR_LOG", home.dir.path().join("edited.json"))
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(1), "{title}: {out:?}");
            refused += 1;
        }
    }
    assert_eq!(refused, 5, "{listed}");
    assert!(!home.dir.path().join("edited.json").exists());
    assert_eq!(
        fs::read_to_string(extra.join("decision-away-ef56.md")).unwrap(),
        elsewhere
    );
}

/// A note that is a link could put the edit anywhere.
#[cfg(unix)]
#[test]
fn edit_does_not_follow_a_link() {
    let home = home();
    let outside = home.dir.path().join("decision-semicolons-ab12.md");
    fs::rename(home.memory().join(NOTE), &outside).unwrap();
    std::os::unix::fs::symlink(&outside, home.memory().join(NOTE)).unwrap();
    let before = fs::read_to_string(&outside).unwrap();
    let out = edit_note(&home, "semicolons.", "gulls.", &[]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(fs::read_to_string(&outside).unwrap(), before);
}

#[test]
fn edit_detects_a_change() {
    let home = home();
    let file = home.memory().join(NOTE);
    let key = secret("kept");
    let to = format!("gulls. api_key={key}");
    let envs: [(&str, &Path); 1] = [("FAKE_EDITOR_ALSO", &file)];
    let out = edit_note(&home, "semicolons.", &to, &envs);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let now = note(&home);
    assert!(now.ends_with("synced\n") && !now.contains("gulls"), "{now}");
    // What was typed is kept, and where is said.
    let message = said(&out);
    let kept = message.split("kept in ").nth(1).expect("where it is kept");
    let kept = fs::read_to_string(kept.trim()).unwrap();
    assert!(kept.contains("gulls.") && !kept.contains(&key), "{kept}");
}

#[test]
fn editor_with_arguments_and_spaces() {
    let home = home();
    let folder = home.dir.path().join("my editors");
    fs::create_dir_all(&folder).unwrap();
    let editor = folder.join(format!("fake editor{EXE_SUFFIX}"));
    // A link where there are links: a copy just written may be "busy" to run.
    #[cfg(unix)]
    std::os::unix::fs::symlink(fake_editor(), &editor).unwrap();
    #[cfg(not(unix))]
    fs::copy(fake_editor(), &editor).unwrap();
    let log = home.dir.path().join("edited.json");
    let id = id(&home, "decision");
    let run = |variable: &str, value: &str| {
        let out = home
            .command(&["edit", &id])
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .env(variable, value)
            .env("FAKE_EDITOR_LOG", &log)
            .env("FAKE_EDITOR_FROM", "with")
            .env("FAKE_EDITOR_TO", "with ")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let args: Vec<String> = serde_json::from_str(&fs::read_to_string(&log).unwrap()).unwrap();
        assert!(args.last().unwrap().ends_with(NOTE), "{args:?}");
        args[..args.len() - 1].to_vec()
    };
    let with = format!("{} --wait 'two words'", quoted(&editor));
    assert_eq!(run("VISUAL", &with), ["--wait", "two words"]);
    // A path with spaces and nothing else needs no quotes.
    assert!(run("EDITOR", &editor.to_string_lossy()).is_empty());
}

#[test]
fn broken_header_keeps_the_original() {
    let home = home();
    let before = note(&home);
    let out = edit_note(&home, "---\n\n", "\n", &[]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let original = home.memory().join(format!("{NOTE}.original"));
    assert_eq!(fs::read_to_string(&original).unwrap(), before);
    assert!(note(&home).contains("Separate with semicolons."));
    let message = said(&out);
    assert!(
        message.contains("header") && message.contains(".original"),
        "{message}"
    );
}

/// The path after "kept in ", which is where the edited copy is.
fn kept(out: &Output) -> PathBuf {
    let message = said(out);
    let after = message.split("kept in ").nth(1);
    let after = after.unwrap_or_else(|| panic!("{message}"));
    after.lines().next().unwrap().trim().into()
}

#[test]
fn an_editor_that_returns_at_once_loses_nothing() {
    let home = home();
    // `code` without `--wait`: it is gone before anything is typed.
    let out = edit_note(&home, "semicolons.", "semicolons.", &[]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(said(&out).contains("--wait"), "{out:?}");
    assert!(kept(&out).is_file(), "{out:?}");
}

#[test]
fn a_failed_save_says_where_the_copy_is() {
    let home = home();
    let file = home.memory().join(NOTE);
    let before = note(&home);
    for (from, to) in [("semicolons.", "gulls."), ("---\n\n", "gulls.\n")] {
        let out = edit_note(&home, from, to, &[("FAKE_EDITOR_LOCK", &file)]);
        unlock(&file);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(fs::read_to_string(kept(&out)).unwrap().contains("gulls."));
        assert_eq!(note(&home), before);
    }
}

// Only reached on Windows, where this clears the one attribute.
#[allow(clippy::permissions_set_readonly_false)]
fn unlock(file: &Path) {
    for path in [file, file.parent().unwrap()] {
        let mut permissions = fs::metadata(path).unwrap().permissions();
        #[cfg(unix)]
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        #[cfg(not(unix))]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions).unwrap();
    }
}
