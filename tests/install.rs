//! `install`, `uninstall` and `status`, run against temporary folders only.
//! long-file: ok, the three commands share one setup.

use std::env::consts::EXE_SUFFIX;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

mod common;
use common::*;

const EVENTS: [&str; 4] = ["SessionStart", "Stop", "PreCompact", "SessionEnd"];

fn bin(home: &Home) -> PathBuf {
    home.dir.path().join("bin")
}

fn program(home: &Home) -> PathBuf {
    bin(home).join(format!("rusty-mem{EXE_SUFFIX}"))
}

fn claude(home: &Home) -> PathBuf {
    home.dir.path().join("claude")
}

fn settings(home: &Home) -> PathBuf {
    claude(home).join("settings.json")
}

/// The program as a person would run it, with every folder it could touch a temporary one.
fn command(home: &Home, args: &[&str]) -> Command {
    let user = home.dir.path().join("user");
    let mut command = home.command(args);
    command
        .env("RUSTY_MEM_BIN_DIR", bin(home))
        .env("HOME", &user)
        .env("USERPROFILE", &user)
        .env("LOCALAPPDATA", user.join("local"))
        // So that no real `claude` can be found.
        .env("PATH", home.dir.path())
        .env_remove("ANTHROPIC_API_KEY");
    command
}

fn run(home: &Home, args: &[&str]) -> Output {
    command(home, args).output().unwrap()
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn ok(home: &Home, args: &[&str]) -> String {
    let output = run(home, args);
    assert!(output.status.success(), "{output:?}");
    said(&output)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// Every hook in the settings that runs the installed program, with its event.
fn ours(home: &Home) -> Vec<(String, Value)> {
    let settings = read_json(&settings(home));
    let mut found = Vec::new();
    for (event, groups) in settings["hooks"].as_object().into_iter().flatten() {
        for group in groups.as_array().into_iter().flatten() {
            for hook in group["hooks"].as_array().into_iter().flatten() {
                if hook["command"] == json!(program(home)) {
                    found.push((event.clone(), hook.clone()));
                }
            }
        }
    }
    found
}

fn server(home: &Home) -> Value {
    let file = claude(home).join(".claude.json");
    match file.exists() {
        true => read_json(&file)["mcpServers"]["rusty-mem"].clone(),
        false => Value::Null,
    }
}

fn mcp_calls(home: &Home) -> usize {
    let calls = home.calls();
    calls.iter().filter(|call| call["args"][0] == "mcp").count()
}

fn backups(home: &Home) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(claude(home))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("settings.json.rusty-mem-backup-")
        })
        .collect();
    found.sort();
    found
}

/// Settings of someone who has their own, as Claude Code writes them.
fn theirs() -> String {
    let other =
        |command: &str| json!({"type": "command", "command": command, "args": ["hook", "Stop"]});
    let settings = json!({
        "model": "opus",
        "zeta": {"b": 1, "a": [2.5, null]},
        "permissions": {"allow": ["Bash(ls:*)"]},
        "hooks": {
            "Stop": [{"matcher": "", "hooks": [other("/opt/other-tool")]}],
            "PostToolUse": [{"matcher": "Edit", "hooks": [other("/opt/rusty-mem-helper")]}],
        },
        "alpha": true,
    });
    format!("{settings:#}\n")
}

/// Every file under the temporary home, with its bytes.
fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => {
                files.push((path.clone(), Vec::new()));
                files.extend(tree(&path));
            }
            false => files.push((path.clone(), fs::read(&path).unwrap())),
        }
    }
    files.sort();
    files
}

/// Linux may refuse to run a file just written while another test's child holds it open.
fn start(command: &mut Command) -> Child {
    loop {
        match command.spawn() {
            Err(e) if e.kind() == ErrorKind::ExecutableFileBusy => {
                thread::sleep(Duration::from_millis(20));
            }
            started => return started.unwrap(),
        }
    }
}

#[test]
fn install_into_empty_home() {
    let home = Home::new();
    fs::remove_dir_all(claude(&home)).unwrap();
    let text = ok(&home, &["install"]);
    assert!(program(&home).is_file(), "{text}");
    let found = ours(&home);
    assert_eq!(found.len(), 4, "{found:?}");
    for (event, timeout) in EVENTS.into_iter().zip([10, 30, 30, 10]) {
        let (_, hook) = found.iter().find(|(at, _)| at == event).unwrap();
        let mut wanted = json!({"type": "command", "command": program(&home),
            "args": ["hook", event], "timeout": timeout});
        if event == "Stop" {
            wanted["async"] = json!(true);
        }
        assert_eq!(*hook, wanted);
    }
    assert_eq!(server(&home)["command"], json!(program(&home)), "{text}");
    assert_eq!(server(&home)["args"], json!(["mcp"]));
    assert!(backups(&home).is_empty());
    // It says what was done, where the data is, where chats go and how to undo it.
    let data = home.data().display().to_string();
    for part in ["settings.json", &data, "sonnet", "uninstall"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("ANTHROPIC_API_KEY"), "{text}");
    let output = command(&home, &["install"])
        .env("ANTHROPIC_API_KEY", "test-value")
        .output()
        .unwrap();
    assert!(said(&output).contains("ANTHROPIC_API_KEY"), "{output:?}");
}

#[test]
fn install_keeps_existing_settings_and_order() {
    let home = Home::new();
    fs::write(settings(&home), theirs()).unwrap();
    ok(&home, &["install"]);
    let before: Value = serde_json::from_str(&theirs()).unwrap();
    let mut after = read_json(&settings(&home));
    let keys =
        |value: &Value| -> Vec<String> { value.as_object().unwrap().keys().cloned().collect() };
    assert_eq!(keys(&after), keys(&before));
    assert_eq!(keys(&after["hooks"])[..2], keys(&before["hooks"])[..]);
    assert_eq!(after["hooks"]["Stop"][0], before["hooks"]["Stop"][0]);
    assert_eq!(
        after["hooks"]["PostToolUse"],
        before["hooks"]["PostToolUse"]
    );
    after["hooks"] = before["hooks"].clone();
    assert_eq!(after, before);
}

#[test]
fn install_twice_changes_nothing() {
    let home = Home::new();
    fs::write(settings(&home), theirs()).unwrap();
    ok(&home, &["install"]);
    let first = fs::read(settings(&home)).unwrap();
    let text = ok(&home, &["install"]);
    assert_eq!(fs::read(settings(&home)).unwrap(), first, "{text}");
    assert_eq!(ours(&home).len(), 4);
    assert_eq!(backups(&home).len(), 1);
    // The server is registered as wanted, so `claude` is not asked again.
    assert_eq!(mcp_calls(&home), 2);

    // A hook that points at an older copy is brought up to date where it is.
    let mut settings_now = read_json(&settings(&home));
    settings_now["hooks"]["Stop"][1]["hooks"][0]["command"] =
        json!(home.dir.path().join("old/rusty-mem"));
    settings_now["hooks"]["Stop"][1]["matcher"] = json!("kept");
    fs::write(settings(&home), settings_now.to_string()).unwrap();
    ok(&home, &["install"]);
    assert_eq!(ours(&home).len(), 4);
    assert_eq!(
        read_json(&settings(&home))["hooks"]["Stop"][1]["matcher"],
        "kept"
    );
}

#[test]
fn invalid_settings_are_left_alone() {
    for bad in [
        "{ \"model\": ",
        "[1]",
        "{\"hooks\": 3}",
        "{\"hooks\": {\"Stop\": {}}}",
    ] {
        let home = Home::new();
        fs::write(settings(&home), bad).unwrap();
        let output = run(&home, &["install"]);
        assert!(!output.status.success(), "{bad}: {output:?}");
        assert!(said(&output).contains("settings.json"), "{output:?}");
        assert_eq!(fs::read_to_string(settings(&home)).unwrap(), bad);
        assert!(!program(&home).exists() && backups(&home).is_empty());
        assert_eq!(mcp_calls(&home), 0);
        // Nor does uninstall take the program away from hooks it cannot see.
        assert!(!run(&home, &["uninstall"]).status.success());
        assert_eq!(fs::read_to_string(settings(&home)).unwrap(), bad);
    }

    // An empty file is as good as none.
    let home = Home::new();
    fs::write(settings(&home), "").unwrap();
    ok(&home, &["install"]);
    assert_eq!(ours(&home).len(), 4);

    let home = Home::new();
    fs::write(settings(&home), theirs()).unwrap();
    let mut permissions = fs::metadata(settings(&home)).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(settings(&home), permissions.clone()).unwrap();
    let output = run(&home, &["install"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(said(&output).contains("read-only"), "{output:?}");
    assert_eq!(fs::read_to_string(settings(&home)).unwrap(), theirs());
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(settings(&home), permissions).unwrap();
}

#[test]
fn backup_is_made_once_per_change() {
    let home = Home::new();
    fs::write(settings(&home), theirs()).unwrap();
    ok(&home, &["install"]);
    let made = backups(&home);
    assert_eq!(made.len(), 1);
    assert_eq!(fs::read_to_string(&made[0]).unwrap(), theirs());
    ok(&home, &["install"]);
    assert_eq!(backups(&home).len(), 1);
    let installed = fs::read(settings(&home)).unwrap();
    ok(&home, &["uninstall"]);
    let made = backups(&home);
    assert_eq!(made.len(), 2, "{made:?}");
    assert!(made.iter().any(|file| fs::read(file).unwrap() == installed));
    ok(&home, &["uninstall"]);
    assert_eq!(backups(&home).len(), 2);
}

#[cfg(unix)]
#[test]
fn a_linked_settings_file_is_followed() {
    let home = Home::new();
    let real = home.dir.path().join("dotfiles.json");
    fs::write(&real, theirs()).unwrap();
    std::os::unix::fs::symlink(&real, settings(&home)).unwrap();
    ok(&home, &["install"]);
    assert!(settings(&home).is_symlink());
    assert_eq!(ours(&home).len(), 4);
    ok(&home, &["uninstall"]);
    assert_eq!(fs::read_to_string(&real).unwrap(), theirs());
}

#[test]
fn uninstall_restores_the_original_content() {
    let home = Home::new();
    fs::write(settings(&home), theirs()).unwrap();
    ok(&home, &["install"]);
    let text = ok(&home, &["uninstall"]);
    assert_eq!(
        fs::read_to_string(settings(&home)).unwrap(),
        theirs(),
        "{text}"
    );
    assert_eq!(server(&home), Value::Null);
    assert!(!program(&home).exists(), "{text}");
    // The data is kept unless asked.
    assert!(home.data().join("rusty-mem.db").exists());

    let home = Home::new();
    fs::write(settings(&home), "{\n  \"model\": \"opus\"\n}").unwrap();
    ok(&home, &["install"]);
    ok(&home, &["uninstall"]);
    assert_eq!(
        fs::read_to_string(settings(&home)).unwrap(),
        "{\n  \"model\": \"opus\"\n}"
    );
}

#[test]
fn uninstall_keeps_other_peoples_hooks() {
    let home = Home::new();
    fs::write(settings(&home), theirs()).unwrap();
    ok(&home, &["install"]);
    // Ours moved into their group, and to another event.
    let mut moved = read_json(&settings(&home));
    let mine = moved["hooks"]["Stop"][1]["hooks"][0].clone();
    let group = moved["hooks"]["Stop"][0]["hooks"].as_array_mut().unwrap();
    group.push(mine.clone());
    moved["hooks"]["SubagentStop"] = json!([{"hooks": [mine]}]);
    fs::write(settings(&home), moved.to_string()).unwrap();
    ok(&home, &["uninstall"]);
    let before: Value = serde_json::from_str(&theirs()).unwrap();
    assert_eq!(read_json(&settings(&home)), before);
}

#[test]
fn uninstall_keeps_notes_even_with_delete_data() {
    let home = Home::new();
    ok(&home, &["install"]);
    home.chat("s1", &chat_lines());
    assert_eq!(home.good(), 1);
    let notes = home.notes();
    assert!(!notes.is_empty());
    let kept = home.data().join("something-of-theirs.txt");
    fs::write(&kept, "kept").unwrap();
    let text = ok(&home, &["uninstall", "--delete-data"]);
    assert_eq!(home.notes(), notes, "{text}");
    for file in ["rusty-mem.db", "config.json", "summarise.lock"] {
        assert!(!home.data().join(file).exists(), "{file}: {text}");
    }
    // Only Rusty-Mem's own files go, wherever the data folder was put.
    assert!(kept.exists());
}

#[test]
fn running_program_can_be_replaced() {
    let home = Home::new();
    ok(&home, &["install"]);
    let new = fs::read(env!("CARGO_BIN_EXE_rusty-mem")).unwrap();
    // An older version: the same program with something more on the end.
    let mut file = OpenOptions::new()
        .append(true)
        .open(program(&home))
        .unwrap();
    file.write_all(b"older").unwrap();
    drop(file);
    let mut helper = start(
        Command::new(program(&home))
            .arg("mcp")
            .env("RUSTY_MEM_DATA_DIR", home.data())
            .stdin(Stdio::piped())
            .stdout(Stdio::null()),
    );
    let text = ok(&home, &["install"]);
    assert!(fs::read(program(&home)).unwrap() == new, "{text}");
    assert!(helper.try_wait().unwrap().is_none());
    drop(helper.stdin.take());
    helper.wait().unwrap();
    // What was moved aside goes once it can.
    ok(&home, &["install"]);
    let left: Vec<_> = fs::read_dir(bin(&home)).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
}

#[test]
fn uninstall_says_when_the_program_is_running() {
    let home = Home::new();
    ok(&home, &["install"]);
    let mut helper = start(
        Command::new(program(&home))
            .arg("mcp")
            .env("RUSTY_MEM_DATA_DIR", home.data())
            .stdin(Stdio::piped())
            .stdout(Stdio::null()),
    );
    let text = ok(&home, &["uninstall"]);
    // Only Windows keeps a running program's file.
    assert_eq!(program(&home).exists(), cfg!(windows), "{text}");
    assert_eq!(text.contains("in use"), cfg!(windows), "{text}");
    assert_eq!(ours(&home).len(), 0);
    drop(helper.stdin.take());
    helper.wait().unwrap();
}

#[test]
fn a_relative_folder_changes_nothing() {
    let home = Home::new();
    for name in ["CLAUDE_CONFIG_DIR", "RUSTY_MEM_BIN_DIR"] {
        for action in ["install", "uninstall"] {
            let output = command(&home, &[action])
                .env(name, "relative/folder")
                .output()
                .unwrap();
            assert!(!output.status.success(), "{output:?}");
            assert!(said(&output).contains(name), "{output:?}");
        }
    }
    assert!(!program(&home).exists() && !settings(&home).exists());
    assert!(!home.dir.path().join("user").exists());
}

#[test]
fn dry_run_changes_nothing() {
    let home = Home::new();
    fs::write(settings(&home), theirs()).unwrap();
    let before = tree(home.dir.path());
    let text = ok(&home, &["install", "--dry-run", "--model", "haiku"]);
    assert!(tree(home.dir.path()) == before, "{text}");
    for part in ["settings.json", "SessionStart", "haiku", "rusty-mem"] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn the_model_is_set_and_other_settings_kept() {
    let home = Home::new();
    let text = ok(&home, &["install", "--model", "none"]);
    let config = read_json(&home.data().join("config.json"));
    assert_eq!(config["model"], "none");
    assert_eq!(config["machine_name"], "testpc");
    assert!(text.contains("off"), "{text}");
    assert!(
        !run(&home, &["install", "--model", "--dry-run"])
            .status
            .success()
    );
    assert!(!run(&home, &["install", "--model", ""]).status.success());
}

#[test]
fn missing_claude_is_reported() {
    let home = Home::new();
    home.config(json!({"claude_path": home.dir.path().join("no-such-claude")}));
    let output = run(&home, &["install"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let wanted = format!(
        "claude mcp add --scope user rusty-mem -- \"{}\" mcp",
        program(&home).display()
    );
    assert!(said(&output).contains(&wanted), "{output:?}");
    // The hooks are in place all the same.
    assert_eq!(ours(&home).len(), 4);
}

#[test]
fn installed_hook_captures_a_chat() {
    let home = Home::new();
    home.write("before", None, &chat_lines());
    ok(&home, &["install"]);
    home.write("after", None, &chat_lines());
    for (event, hook) in ours(&home) {
        if event != "Stop" {
            continue;
        }
        for session in ["before", "after"] {
            let input = json!({"session_id": session,
                "transcript_path": home.transcript(session), "cwd": home.work()});
            let mut child = start(
                Command::new(hook["command"].as_str().unwrap())
                    .args(
                        hook["args"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|a| a.as_str().unwrap()),
                    )
                    .env("RUSTY_MEM_DATA_DIR", home.data())
                    .env("CLAUDE_CONFIG_DIR", claude(&home))
                    .env_remove("RUSTY_MEM_CHILD")
                    .env_remove("RUSTY_MEM_PROJECTS_DIR")
                    .stdin(Stdio::piped()),
            );
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(input.to_string().as_bytes()).unwrap();
            drop(stdin);
            assert!(child.wait().unwrap().success());
        }
    }
    let of = |session: &str| {
        home.number(&format!(
            "SELECT count(*) FROM records r JOIN sessions s ON s.id = r.session_id
             WHERE s.session_id = '{session}'"
        ))
    };
    assert_eq!((of("before"), of("after")), (0, 5));
}

fn status(home: &Home) -> (i32, Value) {
    let output = run(home, &["status", "--json"]);
    let value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    (output.status.code().unwrap(), value)
}

#[test]
fn status_reports_a_failed_job() {
    let home = Home::new();
    let (code, before) = status(&home);
    assert_eq!(code, 1, "{before}");
    assert_eq!(before["hooks"]["installed"], false);
    assert_eq!(before["mcp"], false);
    assert!(!home.data().join("rusty-mem.db").exists());

    ok(&home, &["install"]);
    let (code, fine) = status(&home);
    assert_eq!(code, 0, "{fine}");
    assert_eq!(fine["hooks"]["installed"], true);
    assert_eq!(fine["mcp"], true);
    assert_eq!(fine["version"], env!("CARGO_PKG_VERSION"));

    home.chat("s1", &chat_lines());
    home.summarise(&[("FAKE_CLAUDE_MODE", "badjson")]);
    let (code, failed) = status(&home);
    assert_eq!(code, 1, "{failed}");
    assert_eq!(failed["waiting"], 1);
    assert_eq!(failed["database"]["chats"], 1);
    assert_eq!(failed["database"]["records"], 5);
    assert!(failed["database"]["bytes"].as_u64().unwrap() > 0);
    let job = &failed["failed"][0];
    assert_eq!(job["chat"], "s1");
    assert!(
        job["error"].as_str().unwrap().contains("structured"),
        "{job}"
    );
    assert!(failed["log"].as_array().unwrap().len() <= 5);
    let text = said(&run(&home, &["status"]));
    assert!(text.contains("structured"), "{text}");
    assert!(!text.contains("--retry"), "{text}");

    home.database()
        .execute("UPDATE jobs SET attempts = 5", [])
        .unwrap();
    let output = run(&home, &["status"]);
    assert!(said(&output).contains("summarise --retry"), "{output:?}");
    assert_eq!(home.good(), 0);
    let text = ok(&home, &["summarise", "--retry"]);
    assert!(text.contains("Summarised 1."), "{text}");
    let (code, after) = status(&home);
    assert_eq!(code, 0, "{after}");
    assert!(after["last_summary"].is_string(), "{after}");
}

#[test]
fn retry_clears_a_pause() {
    let home = Home::new();
    home.chat("s1", &chat_lines());
    home.summarise(&[("FAKE_CLAUDE_MODE", "exit1")]);
    assert!(said(&run(&home, &["status"])).contains("summarise --retry"));
    assert_eq!(home.good(), 0);
    let output = command(&home, &["summarise", "--retry"])
        .env("FAKE_CLAUDE_REPLY", good_reply().to_string())
        .output()
        .unwrap();
    assert!(said(&output).contains("Summarised 1."), "{output:?}");
}
