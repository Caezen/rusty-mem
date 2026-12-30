//! The `todo` tool and command, which change a project's `todo.md` line by line.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

mod mcp_server;
use mcp_server::Server;

/// A hand-written list, as synced between PCs: CRLF, a header, headings and lines that are
/// none of Rusty-Mem's business.
const HAND: &str = "---\r\nname: todo\r\nmetadata:\r\n  type: project\r\n---\r\n\r\n\
    # Jobs\r\n\r\n- [ ] Paint the pelican shed\r\n  - buy blue paint\r\n\r\n  and a brush\r\n\
    - [ ] Paint the ferry rail\r\n  parked: waiting for dry weather\r\n\
    Some words of my own.\t \r\n\r\n## Finished\r\n\r\n- [x] Oil the winch\r\n";

fn project(text: Option<&str>) -> (Server, PathBuf) {
    let server = Server::start();
    let memory = server.open_project();
    if let Some(text) = text {
        fs::create_dir_all(&memory).unwrap();
        fs::write(memory.join("todo.md"), text).unwrap();
    }
    (server, memory.join("todo.md"))
}

fn todo(server: &mut Server, arguments: Value) -> String {
    let (text, error) = server.call("todo", arguments);
    assert!(!error, "{text}");
    text
}

fn refused(server: &mut Server, arguments: Value) -> String {
    let (text, error) = server.call("todo", arguments);
    assert!(error, "{text}");
    text
}

fn read(file: &PathBuf) -> String {
    fs::read_to_string(file).unwrap()
}

/// A project for commands, named as Claude Code would name it for a chat in `work`: unix
/// gives a program its folder with links resolved, and macOS's temporary folder is behind one.
fn run_in(text: Option<&str>) -> (Server, PathBuf) {
    let server = Server::start();
    let work = server.home.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let work = match cfg!(unix) {
        true => fs::canonicalize(&work).unwrap(),
        false => work,
    };
    let memory = server.open_project_of(&work);
    if let Some(text) = text {
        fs::create_dir_all(&memory).unwrap();
        fs::write(memory.join("todo.md"), text).unwrap();
    }
    (server, memory.join("todo.md"))
}

fn command(server: &Server, args: &[&str]) -> Command {
    let home = server.home.path();
    fs::create_dir_all(home.join("work")).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_rusty-mem"));
    command
        .args(args)
        .env("RUSTY_MEM_DATA_DIR", home.join("data"))
        .env("CLAUDE_CONFIG_DIR", home.join("claude"))
        .env("RUSTY_MEM_PROJECTS_DIR", home.join("claude/projects"))
        .env("RUSTY_MEM_BIN_DIR", home.join("bin"))
        .env_remove("CLAUDE_PROJECT_DIR")
        .current_dir(home.join("work"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn run(server: &Server, args: &[&str]) -> Output {
    command(server, args).output().unwrap()
}

#[test]
fn a_missing_list_is_made_with_a_note_header() {
    let (mut server, file) = project(None);
    let text = todo(&mut server, json!({"action": "list"}));
    assert!(text.contains("no to-do"), "{text}");
    assert!(!file.exists());
    todo(
        &mut server,
        json!({"action": "add", "text": "Caulk the hull"}),
    );
    let written = read(&file);
    assert!(
        written.starts_with("---\nname: todo\ndescription: "),
        "{written}"
    );
    assert!(written.contains("\n  type: project\n"), "{written}");
    assert!(
        written.ends_with("---\n\n- [ ] Caulk the hull\n"),
        "{written}"
    );
    assert!(!written.contains("source:"), "{written}");
}

#[test]
fn each_action_changes_only_its_own_lines() {
    let (mut server, file) = project(Some(HAND));
    let mut expected = HAND.to_string();
    let mut step = |server: &mut Server, arguments: Value, from: &str, to: &str| {
        todo(server, arguments);
        assert!(expected.contains(from), "{from:?}");
        expected = expected.replacen(from, to, 1);
        assert_eq!(read(&file), expected);
    };
    // After the last open item and what belongs to it.
    step(
        &mut server,
        json!({"action": "add", "text": "Tar the jetty"}),
        "dry weather\r\n",
        "dry weather\r\n- [ ] Tar the jetty\r\n",
    );
    step(
        &mut server,
        json!({"action": "done", "item": "shed"}),
        "- [ ] Paint the pelican shed",
        "- [x] Paint the pelican shed",
    );
    step(
        &mut server,
        json!({"action": "reopen", "item": "Paint the pelican shed"}),
        "- [x] Paint the pelican shed",
        "- [ ] Paint the pelican shed",
    );
    step(
        &mut server,
        json!({"action": "edit", "item": "jetty", "text": "Tar the slipway"}),
        "Tar the jetty",
        "Tar the slipway",
    );
    step(
        &mut server,
        json!({"action": "park", "item": "slipway", "reason": "no tar yet"}),
        "Tar the slipway\r\n",
        "Tar the slipway\r\n  parked: no tar yet\r\n",
    );
    step(
        &mut server,
        json!({"action": "unpark", "item": "ferry"}),
        "  parked: waiting for dry weather\r\n",
        "",
    );
    step(
        &mut server,
        json!({"action": "park", "item": "ferry"}),
        "Paint the ferry rail\r\n",
        "Paint the ferry rail\r\n  parked:\r\n",
    );
    let text = todo(&mut server, json!({"action": "drop", "item": "shed"}));
    let gone = "- [ ] Paint the pelican shed\r\n  - buy blue paint\r\n\r\n  and a brush\r\n";
    assert_eq!(read(&file), expected.replacen(gone, "", 1));
    for part in ["pelican shed", "buy blue paint", "and a brush"] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn a_file_without_a_last_line_end_keeps_its_bytes() {
    let (mut server, file) = project(Some("\u{feff}- [ ] one\n\nafter"));
    todo(&mut server, json!({"action": "add", "text": "two"}));
    assert_eq!(read(&file), "\u{feff}- [ ] one\n- [ ] two\n\nafter");
    todo(&mut server, json!({"action": "done", "item": "one"}));
    assert_eq!(read(&file), "\u{feff}- [x] one\n- [ ] two\n\nafter");

    fs::write(&file, "notes of mine").unwrap();
    todo(&mut server, json!({"action": "add", "text": "three"}));
    assert_eq!(read(&file), "notes of mine\n\n- [ ] three");
}

#[test]
fn an_item_must_be_named_without_doubt() {
    let (mut server, file) = project(Some(HAND));
    let several = refused(&mut server, json!({"action": "done", "item": "paint"}));
    assert!(several.contains("pelican shed"), "{several}");
    assert!(several.contains("ferry rail"), "{several}");
    assert!(!several.contains("winch"), "{several}");
    let none = refused(&mut server, json!({"action": "drop", "item": "lighthouse"}));
    for part in ["pelican shed", "ferry rail", "winch"] {
        assert!(none.contains(part), "{part}: {none}");
    }
    let done = refused(&mut server, json!({"action": "done", "item": "winch"}));
    assert!(done.contains("already done"), "{done}");
    let open = refused(&mut server, json!({"action": "unpark", "item": "shed"}));
    assert!(open.contains("not parked"), "{open}");
    for arguments in [
        json!({}),
        json!({"action": "erase"}),
        json!({"action": "add"}),
        json!({"action": "add", "text": " \n "}),
        json!({"action": "done"}),
        json!({"action": "edit", "item": "winch"}),
    ] {
        refused(&mut server, arguments);
    }
    assert_eq!(read(&file), HAND);
    // The exact text of one item wins over being part of another.
    todo(&mut server, json!({"action": "add", "text": "Paint"}));
    todo(&mut server, json!({"action": "done", "item": "paint"}));
    assert!(read(&file).contains("- [x] Paint\r\n"));
}

#[test]
fn text_is_scrubbed_and_kept_to_one_line() {
    let (mut server, file) = project(None);
    let key = format!("sk-{}", "a1B2c3D4e5".repeat(3));
    todo(
        &mut server,
        json!({"action": "add", "text": format!("Rotate {key}\n- [ ] not an item")}),
    );
    todo(
        &mut server,
        json!({"action": "park", "item": "Rotate", "reason": format!("until\r\n{key}")}),
    );
    let written = read(&file);
    assert!(!written.contains(&key), "{written}");
    let items = written.lines().filter(|l| l.starts_with("- [")).count();
    assert_eq!(items, 1, "{written}");
    assert!(written.contains("\n  parked: until [removed"), "{written}");
}

#[test]
fn a_parked_item_is_not_told_to_a_new_chat() {
    let (mut server, _) = project(None);
    todo(
        &mut server,
        json!({"action": "add", "text": "Caulk the hull"}),
    );
    todo(
        &mut server,
        json!({"action": "add", "text": "Mend the net"}),
    );
    todo(&mut server, json!({"action": "park", "item": "net"}));
    let listed = todo(&mut server, json!({"action": "list"}));
    assert!(listed.contains("Parked"), "{listed}");
    let home = server.home.path();
    fs::create_dir_all(home.join("work")).unwrap();
    let folder = server.open_project().parent().unwrap().to_path_buf();
    let hook = json!({"session_id": "s1", "cwd": home.join("work"),
        "transcript_path": folder.join("s1.jsonl")});
    let mut child = command(&server, &["hook", "SessionStart"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    std::io::Write::write_all(&mut stdin, hook.to_string().as_bytes()).unwrap();
    drop(stdin);
    let told = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    assert!(told.contains("Caulk the hull"), "{told}");
    assert!(!told.contains("Mend the net"), "{told}");
}

#[test]
fn the_command_does_the_same() {
    let (server, file) = run_in(None);
    let ok = |args: &[&str]| {
        let output = run(&server, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    ok(&["todo", "add", "Caulk", "the", "hull"]);
    ok(&["todo", "add", "Mend the net"]);
    ok(&["todo", "park", "net", "--reason", "no twine"]);
    ok(&["todo", "edit", "hull", "--to", "Caulk the keel"]);
    ok(&["todo", "done", "keel"]);
    let listed = ok(&["todo"]);
    assert!(listed.contains("Mend the net (no twine)"), "{listed}");
    ok(&["todo", "reopen", "keel"]);
    ok(&["todo", "unpark", "net"]);
    ok(&["todo", "drop", "net"]);
    assert!(ok(&["todo", "list"]).contains("Caulk the keel"));
    assert!(read(&file).ends_with("- [ ] Caulk the keel\n"));
    for args in [
        &["todo", "done", "lighthouse"][..],
        &["todo", "nonsense"],
        &["todo", "add"],
    ] {
        assert!(!run(&server, args).status.success(), "{args:?}");
    }
}

#[test]
fn programs_adding_at_once_lose_nothing() {
    let (server, file) = run_in(Some("# Jobs\r\n"));
    let children: Vec<_> = (0..12)
        .map(|n| {
            let item = format!("job number {n}.");
            command(&server, &["todo", "add", &item]).spawn().unwrap()
        })
        .collect();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let written = read(&file);
    for n in 0..12 {
        let line = format!("- [ ] job number {n}.\r\n");
        assert_eq!(written.matches(&line).count(), 1, "{written}");
    }
    assert!(written.starts_with("# Jobs\r\n"), "{written}");
}

/// Code blocks in a list hold lines that only look like items.
const FENCED: &str = "How to add one:\n\n```\n- [ ] Not an item\n```\n\n~~~~ text\n\
    ```\n- [x] Nor this\n~~~\n~~~~\n\n- [ ] Real item\n  ```\n  parked: only code\n  ```\n";

#[test]
fn lines_in_code_blocks_are_not_items() {
    let (mut server, file) = project(Some(FENCED));
    let listed = todo(&mut server, json!({"action": "list"}));
    assert!(listed.contains("Open (1):\n- Real item"), "{listed}");
    assert!(
        !listed.contains("Not an") && !listed.contains("Parked"),
        "{listed}"
    );
    for action in ["done", "reopen", "drop"] {
        for item in ["Not an item", "Nor this"] {
            refused(&mut server, json!({"action": action, "item": item}));
        }
    }
    refused(
        &mut server,
        json!({"action": "unpark", "item": "Real item"}),
    );
    assert_eq!(read(&file), FENCED);
}

#[test]
fn nothing_is_added_inside_a_code_block_left_open() {
    let open = "Notes\n\n```\n- [ ] Not an item\n";
    let (mut server, file) = project(Some(open));
    todo(&mut server, json!({"action": "add", "text": "Mine"}));
    assert_eq!(
        read(&file),
        "Notes\n\n- [ ] Mine\n\n```\n- [ ] Not an item\n"
    );
}

#[test]
fn unpark_takes_only_the_items_own_line() {
    let list = "- [ ] Outer\n  parked: mine\n  - inner\n    parked: the child's\n\
        \x20 settings:\n    parked: false\n";
    let (mut server, file) = project(Some(list));
    todo(&mut server, json!({"action": "unpark", "item": "Outer"}));
    assert_eq!(read(&file), list.replace("  parked: mine\n", ""));
    // What is left is not the item's, so the item is not parked.
    refused(&mut server, json!({"action": "unpark", "item": "Outer"}));
}

#[test]
fn dropping_the_first_line_keeps_the_byte_order_mark() {
    let (mut server, file) = project(Some("\u{feff}- [ ] First\n- [ ] Second\n"));
    todo(&mut server, json!({"action": "drop", "item": "First"}));
    assert_eq!(read(&file), "\u{feff}- [ ] Second\n");
}

#[test]
fn an_exact_match_that_does_not_fit_is_not_swapped_for_a_partial_one() {
    let list = "- [x] Paint\n- [ ] Paint the shed\n";
    let (mut server, file) = project(Some(list));
    let said = refused(&mut server, json!({"action": "done", "item": "paint"}));
    assert!(said.contains("already done"), "{said}");
    assert_eq!(read(&file), list);
}

#[test]
fn of_two_identical_items_the_first_is_used() {
    let (mut server, file) = project(Some("- [ ] Paint\n- [ ] Paint\n"));
    let said = todo(&mut server, json!({"action": "done", "item": "Paint"}));
    assert!(said.contains("first"), "{said}");
    assert_eq!(read(&file), "- [x] Paint\n- [ ] Paint\n");
}

#[test]
fn unreadable_settings_are_said_and_not_taken_for_no_list() {
    let (mut server, _) = project(Some("- [ ] Paint\n"));
    let settings = server.home.path().join("claude/settings.json");
    fs::write(settings, "{ not json").unwrap();
    let said = refused(&mut server, json!({"action": "list"}));
    assert!(said.contains("settings.json"), "{said}");
}

/// An item whose code block was never closed, as when a log is pasted under it.
const PASTED: &str =
    "- [ ] one\n  ```\n  a pasted log\n- [ ] two\n- [ ] three\n## Notes\nkeep me\n";

#[test]
fn a_block_left_open_under_an_item_ends_with_the_item() {
    for later in ["", "```\n- [ ] only code\n```\n"] {
        let list = format!("{PASTED}{later}");
        let rest = &list[list.find("- [ ] two").unwrap()..];

        let (mut server, file) = project(Some(&list));
        let listed = todo(&mut server, json!({"action": "list"}));
        assert!(listed.contains("Open (3):"), "{listed}");
        assert!(!listed.contains("only code"), "{listed}");
        todo(&mut server, json!({"action": "drop", "item": "one"}));
        assert_eq!(read(&file), rest);

        let (mut server, file) = project(Some(&list));
        todo(&mut server, json!({"action": "done", "item": "two"}));
        assert_eq!(read(&file), list.replace("- [ ] two", "- [x] two"));

        let (mut server, file) = project(Some(&list));
        todo(&mut server, json!({"action": "add", "text": "four"}));
        assert_eq!(
            read(&file),
            list.replace("- [ ] three\n", "- [ ] three\n- [ ] four\n")
        );
    }
}

#[test]
fn the_last_item_keeps_its_open_block_when_another_is_added() {
    let list = "- [ ] one\n  ```\n  a pasted log\n";
    let (mut server, file) = project(Some(list));
    todo(&mut server, json!({"action": "add", "text": "two"}));
    assert_eq!(read(&file), format!("{list}- [ ] two\n"));
}

#[test]
fn nothing_after_a_block_left_open_at_the_margin_is_touched() {
    let after = "```\n- [ ] in code\n## Notes\nkeep me\n";
    let (mut server, file) = project(Some(&format!("- [ ] one\n{after}")));
    todo(&mut server, json!({"action": "drop", "item": "one"}));
    assert_eq!(read(&file), after);
}

#[test]
fn a_stray_unindented_line_in_a_closed_block_hides_nothing_after_it() {
    for stray in ["a stray line", "# a comment in the code"] {
        let list = format!("- [ ] one\n  ```\n{stray}\n  more\n  ```\n- [ ] two\n- [ ] three\n");
        let (mut server, file) = project(Some(&list));
        let listed = todo(&mut server, json!({"action": "list"}));
        assert!(listed.contains("Open (3):"), "{stray}: {listed}");
        // Taking the item out would leave the block's end to open another over the rest.
        let said = refused(&mut server, json!({"action": "drop", "item": "one"}));
        assert!(said.contains("by hand"), "{said}");
        assert_eq!(read(&file), list);
    }
}

#[test]
fn a_change_that_would_hide_other_items_is_not_made() {
    let list = "- [ ] c\n  ```\ntext\n  ```\n- [x] b\n";
    let (mut server, file) = project(Some(list));
    let said = refused(&mut server, json!({"action": "drop", "item": "c"}));
    assert!(
        said.starts_with("Nothing changed: ") && said.contains("by hand"),
        "{said}"
    );
    assert_eq!(read(&file), list);
    // A new item goes to the end of the file instead, where it hides nothing.
    todo(&mut server, json!({"action": "add", "text": "d"}));
    assert_eq!(read(&file), format!("{list}- [ ] d\n"));
    let listed = todo(&mut server, json!({"action": "list"}));
    for part in ["Open (2):\n- c\n- d", "Done (1):\n- [x] b"] {
        assert!(listed.contains(part), "{listed}");
    }
    todo(&mut server, json!({"action": "done", "item": "c"}));
}
