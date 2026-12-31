//! The short extract of what `Bash`, `PowerShell`, `WebFetch` and `WebSearch` printed.
// long-file: ok: one home and its helpers serve every case of the one feature.

use std::fs;

use serde_json::{Value, json};

mod common;
mod deleting;
use common::*;
use deleting::{WORD, ok, said};

/// A home that has seen one hook, so that what is written next is captured.
fn started() -> Home {
    let home = Home::new();
    home.hook("Stop", "first");
    home
}

/// One assistant line with several calls: ID, tool and input.
fn calls(all: &[(&str, &str, Value)]) -> Value {
    let content: Vec<Value> = all
        .iter()
        .map(
            |(id, name, input)| json!({"type": "tool_use", "id": id, "name": name, "input": input}),
        )
        .collect();
    json!({"type": "assistant", "message": {"content": content}})
}

fn call(id: &str, name: &str, input: Value) -> Value {
    calls(&[(id, name, input)])
}

fn bash(id: &str, command: &str) -> Value {
    call(id, "Bash", json!({"command": command}))
}

/// The user line that carries results back.
fn results(all: &[(&str, Value)]) -> Value {
    let content: Vec<Value> = all
        .iter()
        .map(|(id, content)| json!({"type": "tool_result", "tool_use_id": id, "content": content}))
        .collect();
    json!({"type": "user", "message": {"content": content}})
}

fn result(id: &str, text: &str) -> Value {
    results(&[(id, json!(text))])
}

/// The lines of one command and what it printed.
fn ran(id: &str, command: &str, printed: &str) -> [Value; 2] {
    [bash(id, command), result(id, printed)]
}

fn column(home: &Home, sql: &str) -> Vec<String> {
    home.database()
        .prepare(sql)
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn outputs(home: &Home) -> Vec<String> {
    column(
        home,
        "SELECT text FROM records WHERE kind = 'output' ORDER BY id",
    )
}

/// What is stored of one command's output.
fn one(command: &str, printed: &str) -> Vec<String> {
    let home = started();
    home.chat("s1", &ran("t1", command, printed));
    outputs(&home)
}

#[test]
fn the_output_of_commands_and_web_calls_is_stored() {
    let home = started();
    home.chat(
        "s1",
        &[
            calls(&[
                ("a", "Bash", json!({"command": "cargo  test\n--all"})),
                ("b", "PowerShell", json!({"command": "Get-Date"})),
                (
                    "c",
                    "WebFetch",
                    json!({"url": "https://example.com/x", "prompt": "p"}),
                ),
                ("d", "WebSearch", json!({"query": "rust fts5"})),
                ("e", "Read", json!({"file_path": "/work/a.rs"})),
                ("f", "Grep", json!({"pattern": "x"})),
                ("g", "Glob", json!({"pattern": "*"})),
                ("h", "Agent", json!({"prompt": "x"})),
                ("i", "mcp__mail__read", json!({})),
            ]),
            results(&[
                ("a", json!("3 passed")),
                (
                    "b",
                    json!([{"type": "text", "text": "Thursday"}, {"type": "image"},
                        {"type": "text", "text": "noon"}]),
                ),
                ("c", json!("A page.")),
                ("d", json!("Links.")),
            ]),
            results(&[
                ("e", json!("fn main")),
                ("f", json!("x")),
                ("g", json!("y")),
                ("h", json!("done")),
                ("i", json!("mail")),
                ("unknown", json!("who asked")),
            ]),
        ],
    );
    assert_eq!(
        outputs(&home),
        [
            "cargo test --all\n3 passed",
            "Get-Date\nThursday\nnoon",
            "https://example.com/x\nA page.",
            "rust fts5\nLinks.",
        ]
    );
    let rows = "SELECT tool || ' ' || coalesce(path, '-') || ' ' || uid FROM records
                WHERE kind = 'output' ORDER BY id";
    assert_eq!(
        column(&home, rows),
        [
            "Bash - u1:0:out",
            "PowerShell - u1:1:out",
            "WebFetch - u1:2:out",
            "WebSearch - u1:3:out"
        ]
    );
    // Found by word, not by meaning.
    assert_eq!(
        home.number(
            "SELECT count(*) FROM doc_vectors v JOIN docs d ON d.id = v.doc_id
             WHERE d.kind = 'output'"
        ),
        0
    );
    assert_eq!(home.number("PRAGMA user_version"), 7);
}

#[test]
fn a_result_captured_after_its_call_is_matched() {
    let home = started();
    home.chat("s1", &[bash("a", "make one"), bash("b", "make two")]);
    assert!(outputs(&home).is_empty());
    home.chat("s1", &[result("b", "second"), result("a", "first")]);
    assert_eq!(outputs(&home), ["make two\nsecond", "make one\nfirst"]);
}

#[test]
fn only_the_last_batch_before_is_looked_back_through() {
    let home = started();
    home.chat("s1", &[bash("a", "make"), reply("Running.")]);
    let filler = json!({"type": "progress", "data": "x".repeat(5 * 1024 * 1024)});
    home.chat("s1", &[filler]);
    home.chat("s1", &[result("a", "far off")]);
    assert!(outputs(&home).is_empty());
}

#[test]
fn a_subagents_output_is_stored_as_its_own() {
    let home = started();
    home.chat("s1", &[prompt("Go")]);
    let folder = home.projects().join("demo/s1/subagents");
    fs::create_dir_all(&folder).unwrap();
    let mut lines = String::new();
    for (uuid, mut line) in [("a1", bash("t", "make")), ("a2", result("t", "built"))] {
        line["uuid"] = json!(uuid);
        line["agentId"] = json!("helper");
        line["isSidechain"] = json!(true);
        line["timestamp"] = json!(home.time(&["-1 hour"]));
        line["cwd"] = json!(home.work());
        lines += &format!("{line}\n");
    }
    fs::write(folder.join("agent-helper.jsonl"), lines).unwrap();
    home.chat("s1", &[]);
    let rows = "SELECT agent_id || ' ' || text FROM records WHERE kind = 'output'";
    assert_eq!(column(&home, rows), ["helper make\nbuilt"]);
}

#[test]
fn what_is_excluded_leaves_no_output() {
    let home = started();
    let secret_folder = home.dir.path().join("secret");
    home.config(
        json!({"exclude_tools": ["WebFetch"], "exclude_commands": ["*vault*"],
        "exclude_projects": [secret_folder]}),
    );
    let mut within = bash("c", "make there");
    within["cwd"] = json!(secret_folder);
    let mut answered = result("d", WORD);
    answered["cwd"] = json!(secret_folder);
    home.write(
        "s1",
        None,
        &[
            call("a", "WebFetch", json!({"url": "https://example.com"})),
            bash("b", "vault read x"),
            within,
            bash("d", "make here"),
            result("a", WORD),
            result("b", WORD),
            // Its call was made in the excluded folder.
            result("c", WORD),
            // And this was said there.
            answered,
        ],
    );
    home.hook("Stop", "s1");
    assert_eq!(outputs(&home), Vec::<String>::new());
}

#[test]
fn secret_files_and_printed_secrets_leave_no_output() {
    for command in [
        "cat .env",
        "cat \"C:\\My App\\.env.local\"",
        "Get-Content './id_rsa'",
        "type server.pem",
        "head -n 3 <.env",
        "git show HEAD:.env",
        "cat ~/.aws/credentials",
        "env",
        "env | grep KEY",
        "cd x && printenv HOME",
        "set",
        "export -p",
        "declare -x",
        "sudo env -0",
        "bash -c 'env'",
        "ssh host printenv",
        "Get-ChildItem env:",
        "gci Env:\\ | sort Name",
        "ls env:",
        "dir ENV:*",
        "echo $OPENAI_API_KEY",
        "Write-Output $env:GH_TOKEN",
        "$env:CLIENT_SECRET",
        "[Environment]::GetEnvironmentVariables()",
        "cat /proc/1/environ",
        "gh auth token",
        "gh auth status --show-token",
        "gcloud auth print-access-token",
        "gcloud auth application-default print-identity-token",
        "az account get-access-token --resource x",
        "az keyvault secret show --name x",
        "aws secretsmanager get-secret-value --secret-id x",
        "aws ssm get-parameter --name x --with-decryption",
        "op read op://vault/item/field",
        "pass show mail",
        "vault kv get secret/x",
        "kubectl get secret x -o yaml",
        "echo <private>x</private>",
    ] {
        assert_eq!(one(command, WORD), Vec::<String>::new(), "{command}");
    }
    for command in [
        "cat env.rs",
        "cat .env.example",
        "env RUST_LOG=debug cargo test",
        "set -e && cargo test",
        "ls src",
        "cargo test --features env",
        "echo $HOME",
        "gh auth status",
        "az account show",
    ] {
        assert_eq!(one(command, "fine").len(), 1, "{command}");
    }
}

#[test]
fn secrets_are_removed_before_the_output_is_cut() {
    let key = secret("cut");
    // Across the end of the first part, the start of the last, and where scrubbing stops.
    let first = format!("{} {key} {}", "a ".repeat(595), "b ".repeat(3000));
    let last = format!("{} {key} {}", "a ".repeat(3000), "b ".repeat(385));
    let limit = format!("{} {key} {}", "a ".repeat(32_755), "b ".repeat(3000));
    let unbroken = format!("top line\n{}{key}{}", "a".repeat(65_500), "b".repeat(9000));
    for printed in [first, last, limit, unbroken] {
        let stored = one("make", &printed);
        assert_eq!(stored.len(), 1);
        assert!(!stored[0].contains("sk-"), "{}", stored[0]);
        assert!(!stored[0].contains("a1B2"), "{}", stored[0]);
    }
}

#[test]
fn long_output_keeps_its_start_and_its_end() {
    let printed = format!("START {}{} END", "é€😀".repeat(1000), "z".repeat(10));
    let stored = one(&format!("make {}", "x".repeat(300)), &printed).remove(0);
    let (head, extract) = stored.split_once('\n').unwrap();
    assert_eq!(head.chars().count(), 120);
    assert!(head.ends_with('…'));
    let (start, end) = extract.split_once("\n[… middle left out …]\n").unwrap();
    assert_eq!((start.chars().count(), end.chars().count()), (1200, 800));
    assert!(start.starts_with("START ") && end.ends_with(" END"));
    let short = "é".repeat(2000);
    assert_eq!(one("make", &short), [format!("make\n{short}")]);
}

#[test]
fn private_text_and_colour_codes_are_taken_out() {
    let printed = format!(
        "\u{1b}]0;title\u{7}\u{1b}[32mok\u{1b}[0m <private>{WORD}</private> pass\u{1b}[1mword=hunter2secret\r\n\
         done <private>{WORD}"
    );
    assert_eq!(
        one("make", &printed),
        ["make\nok [private] password=[removed: secret]\ndone [private]"]
    );
}

#[test]
fn failed_calls_are_marked_and_empty_ones_left_out() {
    let home = started();
    let mut failed = result("a", "Exit code 1\nbroke");
    failed["message"]["content"][0]["is_error"] = json!(true);
    home.chat("s1", &[bash("a", "make"), failed]);
    assert_eq!(outputs(&home), ["[failed] make\nExit code 1\nbroke"]);
    for printed in [
        "",
        "  \n\t ",
        "\u{1b}[0m",
        "(Bash completed with no output)",
        "Command running in background with ID: ab12. Output is being written to: /tmp/x",
        "The user doesn't want to proceed with this tool use. The tool use was rejected.",
        "[Request interrupted by user for tool use]",
    ] {
        assert_eq!(one("make", printed), Vec::<String>::new(), "{printed:?}");
    }
}

#[test]
fn a_resumed_chats_copy_is_the_same_output() {
    let home = started();
    home.chat("s1", &ran("a", "make", "built"));
    fs::copy(home.transcript("s1"), home.transcript("s2")).unwrap();
    home.chat("s2", &[]);
    assert_eq!(outputs(&home).len(), 1);
}

fn listed(home: &Home, kind: &str) -> String {
    let text = ok(home, &["list", "--kind", kind, "--limit", "100", "--json"]);
    let found: Value = serde_json::from_str(&text).unwrap();
    found[0]["id"].to_string()
}

#[test]
fn deleting_a_command_deletes_its_output_for_good() {
    let home = started();
    home.chat("s1", &ran("a", "make", WORD));
    let command = listed(&home, "command");
    let dry = ok(&home, &["delete", &command, "--dry-run"]);
    assert!(
        dry.contains("] command,") && dry.contains("] output,"),
        "{dry}"
    );
    assert_eq!(outputs(&home).len(), 1);
    ok(&home, &["delete", &command, "--yes"]);
    assert_eq!(home.number("SELECT count(*) FROM records"), 0);
    let marked = "SELECT key FROM deleted WHERE kind = 'record' ORDER BY key";
    assert_eq!(column(&home, marked), ["u1:0", "u1:0:out"]);
    fs::copy(home.transcript("s1"), home.transcript("s2")).unwrap();
    home.chat("s2", &[]);
    assert_eq!(home.number("SELECT count(*) FROM records"), 0);
}

#[test]
fn a_command_deleted_before_its_result_has_no_output() {
    let home = started();
    home.chat("s1", &[bash("a", "make")]);
    ok(&home, &["delete", &listed(&home, "command"), "--yes"]);
    home.chat("s1", &[result("a", WORD)]);
    assert!(outputs(&home).is_empty());
}

#[test]
fn an_output_can_be_deleted_alone_and_goes_with_its_chat() {
    let home = started();
    home.chat("s1", &ran("a", "make", WORD));
    ok(&home, &["delete", &listed(&home, "output"), "--yes"]);
    fs::copy(home.transcript("s1"), home.transcript("s2")).unwrap();
    home.chat("s2", &[]);
    assert!(outputs(&home).is_empty());
    assert_eq!(home.number("SELECT count(*) FROM records"), 1);

    home.chat("s3", &ran("b", "make again", "built"));
    let dry = said(&deleting::run(
        &home,
        &["delete", "--chat", "s3", "--dry-run"],
    ));
    assert!(dry.contains("2 records"), "{dry}");
    ok(&home, &["delete", "--chat", "s3", "--yes"]);
    assert!(outputs(&home).is_empty());
}

#[test]
fn command_output_can_be_turned_off() {
    for setting in [json!(false), json!("yes")] {
        let home = started();
        home.config(json!({"command_output": setting}));
        home.write("s1", None, &ran("a", "make", "built"));
        home.hook("Stop", "s1");
        assert!(outputs(&home).is_empty(), "{setting}");
        assert_eq!(home.number("SELECT count(*) FROM records"), 1);
        let status = said(&deleting::run(&home, &["status"]));
        assert!(status.contains("Command output: not stored"), "{status}");
        assert_eq!(
            status.contains("command_output is not true or false"),
            setting != json!(false),
            "{status}"
        );
        // Not picked up from a resumed chat's copy once it is on again.
        home.config(json!({}));
        fs::copy(home.transcript("s1"), home.transcript("s2")).unwrap();
        home.hook("Stop", "s2");
        assert!(outputs(&home).is_empty(), "{setting}");
        let status = said(&deleting::run(&home, &["status"]));
        assert!(status.contains("Command output: stored"), "{status}");
    }
}

#[test]
fn nothing_is_stored_while_the_settings_cannot_be_read() {
    let home = started();
    fs::write(home.data().join("config.json"), "{").unwrap();
    home.write("s1", None, &ran("a", "make", "built"));
    home.hook("Stop", "s1");
    assert_eq!(home.number("SELECT count(*) FROM records"), 0);
}

fn found(home: &Home, args: &[&str]) -> Vec<String> {
    let mut all = vec!["search"];
    all.extend(args);
    all.push("--json");
    let hits: Value = serde_json::from_str(&ok(home, &all)).unwrap();
    hits.as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["kind"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn what_was_said_ranks_before_what_was_printed() {
    let home = started();
    // The output is newer, and holds the word more often.
    let mut lines = vec![
        prompt("Why does the flibbertigibbet export fail on the server?"),
        reply("The flibbertigibbet export needs the port set."),
    ];
    lines.extend(ran(
        "a",
        "make flibbertigibbet",
        "flibbertigibbet flibbertigibbet export server",
    ));
    home.chat("s1", &lines);
    let kinds = found(&home, &["flibbertigibbet export server"]);
    let at = |kind: &str| kinds.iter().position(|k| k == kind).unwrap();
    assert!(
        at("prompt") < at("output") && at("reply") < at("output"),
        "{kinds:?}"
    );
    assert_eq!(
        found(&home, &["flibbertigibbet", "--kind", "output"]),
        ["output"]
    );
}

#[test]
fn an_output_is_found_when_it_alone_holds_the_term() {
    let home = started();
    let mut lines: Vec<Value> = (0..80)
        .map(|n| reply(&format!("The server was restarted, round {n}.")))
        .collect();
    lines.extend(ran("a", "make", "the server listens on zylophone"));
    home.chat("s1", &lines);
    let kinds = found(&home, &["server zylophone"]);
    assert!(kinds.contains(&"output".to_string()), "{kinds:?}");
}

#[test]
fn output_is_left_out_of_timelines_and_summaries() {
    let home = Home::new();
    let mut lines = chat_lines();
    lines.extend(ran("a", "make", WORD));
    lines.push(reply("Built."));
    home.chat("s1", &lines);
    let line = ok(
        &home,
        &["timeline", &listed(&home, "reply"), "--before", "20"],
    );
    assert!(!line.contains(WORD), "{line}");
    let line = ok(&home, &["timeline", "Built"]);
    assert!(!line.contains(WORD), "{line}");
    assert_eq!(home.good(), 1, "{}", home.log());
    assert!(!home.input(0).contains(WORD), "{}", home.input(0));
}
