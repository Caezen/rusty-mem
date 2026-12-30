//! Two Claude Code profiles working in the same repo: one project to search, but each
//! chat's notes and context stay in its own profile.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;

use rusty_mem::store::Store;
use rusty_mem::summary;
use serde_json::{Value, json};

mod common;
use common::*;

struct Profile {
    projects: PathBuf,
}

impl Profile {
    /// Claude Code names a project's folder after the repo.
    fn folder(&self, home: &Home) -> PathBuf {
        let name: String = home
            .work()
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        self.projects.join(name)
    }

    fn memory(&self, home: &Home) -> PathBuf {
        self.folder(home).join("memory")
    }

    fn transcript(&self, home: &Home, session: &str) -> PathBuf {
        self.folder(home).join(format!("{session}.jsonl"))
    }

    fn hook(&self, home: &Home, event: &str, session: &str) -> String {
        let input = json!({"session_id": session,
            "transcript_path": self.transcript(home, session), "cwd": home.work()});
        let mut child = home
            .command(&["hook", event])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    }

    /// A whole chat, captured as its hooks would.
    fn chat(&self, home: &Home, session: &str, asked: &str) {
        let mut lines = chat_lines();
        lines[0] = prompt(asked);
        let text: String = lines
            .into_iter()
            .enumerate()
            .map(|(n, mut line)| {
                line["uuid"] = json!(format!("{session}-{n}"));
                line["timestamp"] = json!(home.time(&["-1 day", &format!("+{n} seconds")]));
                line["cwd"] = json!(home.work());
                format!("{line}\n")
            })
            .collect();
        fs::write(self.transcript(home, session), text).unwrap();
        self.hook(home, "Stop", session);
    }

    fn queue(&self, home: &Home, session: &str) {
        let mut store = Store::open(&home.data()).unwrap();
        store
            .write(|tx| {
                let found = tx.query_row(
                    "SELECT id FROM sessions WHERE session_id = ?1",
                    [session],
                    |r| r.get(0),
                )?;
                summary::queue(tx, found)
            })
            .unwrap();
    }

    fn summarise(&self, home: &Home, title: &str) {
        let reply = json!({"title": title, "summary": ["Done."], "notes": [
            {"kind": "decision", "title": title, "description": format!("{title} decided"),
                "body": "b", "why": "w", "how_to_apply": "h"}]});
        let output = home
            .command(&["summarise", "--projects"])
            .arg(&self.projects)
            .env("FAKE_CLAUDE_REPLY", reply.to_string())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert_eq!(said.trim(), "Summarised 1.", "{output:?}");
    }

    fn context(&self, home: &Home, session: &str) -> String {
        let printed = self.hook(home, "SessionStart", session);
        let reply: Value = serde_json::from_str(&printed).unwrap_or_default();
        let text = reply["hookSpecificOutput"]["additionalContext"].as_str();
        text.unwrap_or_default().to_string()
    }

    /// The text of every note in the memory folder.
    fn notes(&self, home: &Home) -> String {
        fs::read_dir(self.memory(home))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| fs::read_to_string(entry.path()).unwrap())
            .collect()
    }
}

/// Two profiles, each with its folder for the one repo.
fn two_profiles() -> (Home, Profile, Profile) {
    let home = Home::new();
    // These are about whole chats, summarised when the test says.
    home.config(json!({"as_it_goes": false}));
    fs::create_dir_all(home.work().join(".git")).unwrap();
    let work = Profile {
        projects: home.projects(),
    };
    let own = Profile {
        projects: home.dir.path().join("own-profile/projects"),
    };
    for profile in [&work, &own] {
        fs::create_dir_all(profile.folder(&home)).unwrap();
        // Marks what each already has as seen.
        profile.hook(&home, "Stop", "first");
    }
    (home, work, own)
}

fn rule(profile: &Profile, home: &Home, name: &str, description: &str) {
    fs::create_dir_all(profile.memory(home)).unwrap();
    let text = format!(
        "---\nname: {name}\ndescription: {description}\nmetadata:\n  source: rusty-mem\n  \
         project: work\n---\nBody.\n"
    );
    fs::write(profile.memory(home).join(format!("{name}.md")), text).unwrap();
}

#[test]
fn a_chat_stays_in_its_own_profile() {
    let (home, work, own) = two_profiles();
    rule(&work, &home, "lesson-office-aaaa", "Office rule");
    rule(&own, &home, "lesson-garden-aaaa", "Garden rule");
    // The work chat is still open when one of the other profile starts in the same repo.
    work.chat(&home, "w1", "Add the office export");
    own.chat(&home, "h1", "Add the garden export");
    assert_eq!(
        home.number("SELECT count(DISTINCT project_id) FROM sessions"),
        1
    );

    work.queue(&home, "w1");
    work.summarise(&home, "Office summary");
    assert!(work.notes(&home).contains("Office summary decided"));
    assert!(
        !own.notes(&home).contains("Office summary"),
        "{}",
        own.notes(&home)
    );
    let input = home.input(0);
    assert!(input.contains("Office rule"), "{input}");
    assert!(!input.contains("Garden rule"), "{input}");

    own.queue(&home, "h1");
    own.summarise(&home, "Garden summary");
    assert!(own.notes(&home).contains("Garden summary decided"));
    assert!(!work.notes(&home).contains("Garden summary"));

    // A new chat in each, and the old work chat resumed after the other.
    for (profile, session, shown, hidden) in [
        (&work, "w2", "Office", "Garden"),
        (&own, "h2", "Garden", "Office"),
        (&work, "w1", "Office", "Garden"),
    ] {
        let text = profile.context(&home, session);
        for part in ["rule", "summary decided", "summary"] {
            assert!(
                text.contains(&format!("{shown} {part}")),
                "{session}: {text}"
            );
        }
        assert!(!text.contains(hidden), "{session}: {text}");
    }
    assert_eq!(home.number("SELECT count(*) FROM projects"), 1);
    // A chat stored before its memory folder was: the one it is resumed from counts.
    let mut store = Store::open(&home.data()).unwrap();
    store
        .write(|tx| tx.execute("UPDATE sessions SET memory = NULL", []))
        .unwrap();
    let text = work.context(&home, "w1");
    assert!(
        text.contains("Office rule") && !text.contains("Garden"),
        "{text}"
    );
}

#[test]
fn without_memory_folders_each_profile_is_told_only_of_its_own_chats() {
    let (home, work, own) = two_profiles();
    for profile in [&work, &own] {
        let settings = profile.projects.parent().unwrap().join("settings.json");
        fs::write(settings, "{\"autoMemoryEnabled\": false}").unwrap();
    }
    work.chat(&home, "w1", "Add the office export");
    work.queue(&home, "w1");
    work.summarise(&home, "Office summary");
    own.chat(&home, "h1", "Add the garden export");
    own.queue(&home, "h1");
    own.summarise(&home, "Garden summary");
    let text = work.context(&home, "w2");
    assert!(
        text.contains("Office") && !text.contains("Garden"),
        "{text}"
    );
    let text = own.context(&home, "h2");
    assert!(
        text.contains("Garden") && !text.contains("Office"),
        "{text}"
    );
}

#[test]
fn a_memory_folder_linked_after_capture_is_written_to() {
    let (home, work, _) = two_profiles();
    work.chat(&home, "w1", "Add the office export");
    let shared = home.dir.path().join("synced");
    fs::create_dir_all(&shared).unwrap();
    link(&shared, &work.memory(&home));
    work.queue(&home, "w1");
    work.summarise(&home, "Office summary");
    assert_eq!(fs::read_dir(&shared).unwrap().count(), 2);
}

fn link(target: &std::path::Path, at: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    #[cfg(windows)]
    {
        let native = |path: &std::path::Path| path.to_string_lossy().replace('/', "\\");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", &native(at), &native(target)])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}
