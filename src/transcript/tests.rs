use super::*;
use serde_json::{Value, json};

fn line(kind: &str, content: Value) -> Value {
    json!({"type": kind, "uuid": "u1", "timestamp": "2026-01-02T03:04:05Z",
           "message": {"content": content}})
}

fn parse(v: &Value) -> Vec<Record> {
    parse_line(v.to_string().as_bytes(), &Default::default()).0
}

fn texts(v: &Value) -> Vec<String> {
    parse(v).into_iter().map(|r| r.text).collect()
}

fn tool(name: &str, input: Value) -> Record {
    let v = line(
        "assistant",
        json!([{"type": "tool_use", "name": name, "input": input}]),
    );
    parse(&v).pop().expect("one record")
}

#[test]
fn prompt_from_a_string_or_blocks() {
    let r = parse(&line("user", json!("add a button"))).pop().unwrap();
    assert_eq!((r.uid.as_str(), r.kind), ("u1:0", Kind::Prompt));
    assert_eq!(r.text, "add a button");
    assert_eq!(r.at, "2026-01-02T03:04:05Z");
    assert_eq!(r.agent_id, None);

    let blocks = json!([{"type": "image"}, {"type": "text", "text": "what is this"}]);
    let r = parse(&line("user", blocks)).pop().unwrap();
    assert_eq!((r.uid.as_str(), r.text.as_str()), ("u1:1", "what is this"));
}

#[test]
fn meta_sidechain_and_summary_lines_are_not_prompts() {
    for flag in ["isMeta", "isSidechain", "isCompactSummary"] {
        let mut v = line("user", json!("hello"));
        v[flag] = json!(true);
        assert!(parse(&v).is_empty(), "{flag}");
    }
}

#[test]
fn only_human_origin_is_a_prompt() {
    let mut v = line("user", json!("hello"));
    v["origin"] = json!({"kind": "human"});
    assert_eq!(texts(&v), ["hello"]);
    v["origin"] = json!({"kind": "peer"});
    assert!(parse(&v).is_empty());
}

#[test]
fn system_reminders_are_removed_from_prompts() {
    let v = line(
        "user",
        json!(
            "<system-reminder>\nnoise\n</system-reminder>\nfix it<system-reminder>x</system-reminder>"
        ),
    );
    assert_eq!(texts(&v), ["fix it"]);
    let only = line("user", json!("<system-reminder>x</system-reminder>"));
    assert!(parse(&only).is_empty());
}

#[test]
fn harness_text_is_not_a_prompt() {
    for text in [
        "<command-name>/x</command-name>",
        "<command-message>x</command-message>",
        "<local-command-stdout>x</local-command-stdout>",
        "<task-notification>x</task-notification>",
        "<bash-input>x</bash-input>",
        "   ",
    ] {
        assert!(parse(&line("user", json!(text))).is_empty(), "{text}");
    }
    let pasted = "<pasted_content id=\"1\">log</pasted_content>";
    assert_eq!(texts(&line("user", json!(pasted))), [pasted]);
}

#[test]
fn replies_keep_text_but_not_thinking() {
    let mut v = line(
        "assistant",
        json!([{"type": "thinking", "thinking": "hmm"}, {"type": "text", "text": "Done."}]),
    );
    v["agentId"] = json!("a1");
    v["isSidechain"] = json!(true);
    let records = parse(&v);
    assert_eq!(records.len(), 1);
    assert_eq!(
        (records[0].uid.as_str(), records[0].kind),
        ("u1:1", Kind::Reply)
    );
    assert_eq!(records[0].text, "Done.");
    assert_eq!(records[0].agent_id.as_deref(), Some("a1"));
}

#[test]
fn file_changes_keep_the_path_and_not_the_content() {
    for (name, key) in [
        ("Edit", "file_path"),
        ("Write", "file_path"),
        ("MultiEdit", "file_path"),
        ("NotebookEdit", "notebook_path"),
    ] {
        let r = tool(
            name,
            json!({key: "src/a.rs", "content": "body", "new_string": "body"}),
        );
        assert_eq!(r.kind, Kind::FileChange, "{name}");
        assert_eq!(r.text, "src/a.rs");
        assert_eq!(r.path.as_deref(), Some("src/a.rs"));
        assert_eq!(r.tool.as_deref(), Some(name));
    }
}

#[test]
fn commands_keep_the_command() {
    for name in ["Bash", "PowerShell"] {
        let r = tool(name, json!({"command": "cargo test", "description": "x"}));
        assert_eq!((r.kind, r.text.as_str()), (Kind::Command, "cargo test"));
        assert_eq!(r.tool.as_deref(), Some(name));
    }
}

#[test]
fn other_tools_keep_their_name_and_path() {
    let r = tool("Read", json!({"file_path": "a.md"}));
    assert_eq!((r.kind, r.text.as_str()), (Kind::Tool, "Read"));
    assert_eq!(r.path.as_deref(), Some("a.md"));
    let r = tool("Grep", json!({"pattern": "x", "path": "src"}));
    assert_eq!(r.path.as_deref(), Some("src"));
    let r = tool("WebSearch", json!({"query": "x"}));
    assert_eq!((r.text.as_str(), r.path), ("WebSearch", None));
}

#[test]
fn a_result_with_no_known_call_is_not_stored() {
    let v = line(
        "user",
        json!([{"type": "tool_result", "tool_use_id": "t", "content": "output"}]),
    );
    assert!(parse(&v).is_empty());
}

#[test]
fn long_text_is_shortened() {
    let long = "a".repeat(9000);
    for kind in ["user", "assistant"] {
        let v = line(kind, json!([{"type": "text", "text": long}]));
        let text = texts(&v).pop().unwrap();
        assert_eq!(text.chars().count(), 8000);
        assert!(text.ends_with('…'));
    }
    let r = tool("Bash", json!({"command": long}));
    assert_eq!(r.text.chars().count(), 300);
    assert!(r.text.ends_with('…'));
}

#[test]
fn multibyte_text_is_cut_on_a_character() {
    let r = tool("Bash", json!({"command": "é€😀".repeat(200)}));
    assert_eq!(r.text.chars().count(), 300);
}

#[test]
fn secrets_are_removed_from_every_kind() {
    let key = format!("{}{}", concat!("gh", "p_"), "Ab1dEf2hIj3lMn4pQr5tUv6x");
    let text = format!("use {key}");
    for v in [
        line("user", json!(text)),
        line("assistant", json!([{"type": "text", "text": text}])),
    ] {
        assert_eq!(texts(&v), ["use [removed: api key]"]);
    }
    assert_eq!(
        tool("Bash", json!({"command": text})).text,
        "use [removed: api key]"
    );
}

#[test]
fn secret_across_the_cut_is_removed() {
    let key = format!("{}{}", concat!("gh", "p_"), "Ab1dEf2hIj3lMn4pQr5tUv6x");
    let command = format!("{} {key} tail", "x".repeat(290));
    let r = tool("Bash", json!({"command": command}));
    assert!(!r.text.contains("ghp"), "{}", r.text);
}

#[test]
fn secret_paths_keep_only_the_file_name() {
    for name in ["Write", "Read"] {
        let r = tool(name, json!({"file_path": "/work/app/.env"}));
        assert_eq!(r.path.as_deref(), Some(".env"));
        assert!(!r.text.contains("work"));
    }
    let r = tool("Edit", json!({"file_path": "C:\\work\\key.pem"}));
    assert_eq!(
        (r.text.as_str(), r.path.as_deref()),
        ("key.pem", Some("key.pem"))
    );
}

#[test]
fn unknown_type_is_ignored() {
    assert!(parse(&line("progress", json!("x"))).is_empty());
    assert!(parse(&json!({"type": "user"})).is_empty());
    assert!(parse(&json!([1, 2])).is_empty());
}

#[test]
fn bad_json_and_invalid_utf8_give_nothing() {
    assert!(parse_line(b"{not json", &Default::default()).0.is_empty());
    assert!(parse_line(b"", &Default::default()).0.is_empty());
    let mut bytes = line("user", json!("hi there")).to_string().into_bytes();
    let at = bytes.windows(2).position(|w| w == b"hi").unwrap();
    bytes[at] = 0xff;
    assert!(parse_line(&bytes, &Default::default()).0.is_empty());
}

#[test]
fn missing_uuid_is_ignored() {
    let mut v = line("user", json!("hello"));
    v.as_object_mut().unwrap().remove("uuid");
    assert!(parse(&v).is_empty());
}

fn queued(origin: &str, prompt: Value) -> Value {
    json!({"type": "attachment", "uuid": "line-id", "timestamp": "2026-01-02T03:04:05Z",
           "attachment": {"type": "queued_command", "origin": {"kind": origin},
                          "commandMode": "prompt", "source_uuid": "src", "prompt": prompt}})
}

#[test]
fn prompts_typed_while_claude_works_are_kept() {
    let r = parse(&queued("human", json!("also this"))).pop().unwrap();
    assert_eq!((r.uid.as_str(), r.kind), ("src:0:q", Kind::Prompt));
    assert_eq!(
        (r.text.as_str(), r.at.as_str()),
        ("also this", "2026-01-02T03:04:05Z")
    );
    let blocks = json!([{"type": "image"}, {"type": "text", "text": "and that"}]);
    let r = parse(&queued("human", blocks)).pop().unwrap();
    assert_eq!((r.uid.as_str(), r.text.as_str()), ("src:1:q", "and that"));
}

#[test]
fn other_queued_commands_are_ignored() {
    for origin in ["peer", "task-notification", ""] {
        assert!(
            parse(&queued(origin, json!("x y z"))).is_empty(),
            "{origin}"
        );
    }
    let mut v = queued("human", json!("x"));
    v["isSidechain"] = json!(true);
    assert!(parse(&v).is_empty());
    v = queued("human", json!("x"));
    v["attachment"]["type"] = json!("todo");
    assert!(parse(&v).is_empty());
}

#[test]
fn very_long_text_is_cut_before_scrubbing_without_leaking() {
    let begin = concat!("-----BEGIN RSA PRIVATE", " KEY-----");
    let end = concat!("-----END RSA PRIVATE", " KEY-----");
    let key = format!("{}{}", concat!("gh", "p_"), "Ab1dEf2hIj3lMn4pQr5tUv6x");
    // The key straddles the 64 KB cut, and the block before it scrubs down to almost nothing.
    let block = format!("{begin}\n{}\n{end}", "A".repeat(65_400));
    let filler = " ".repeat(64 * 1024 - block.len() - 10);
    let text = format!("{block}{filler}{key} and the rest");
    let text = texts(&line("user", json!(text))).pop().unwrap();
    assert!(!text.contains("ghp"), "{text:?}");
    assert!(text.ends_with('…'));
}
