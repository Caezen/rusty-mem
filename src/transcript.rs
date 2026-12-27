//! Reads lines of a Claude Code transcript (JSON Lines) into records worth keeping.
//! Fields are looked up one by one, so new or missing fields never fail a line.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::scrub::{is_secret_path, scrub};

const MESSAGE_LIMIT: usize = 8000;
const COMMAND_LIMIT: usize = 300;

/// Text Claude Code writes into user lines that the person did not type.
const HARNESS_PREFIXES: [&str; 5] = [
    "<command-name>",
    "<command-message>",
    "<local-command-",
    "<task-notification>",
    "<bash-",
];

static REMINDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<system-reminder>(?s:.)*?</system-reminder>").expect("built-in pattern")
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Prompt,
    Reply,
    FileChange,
    Command,
    Tool,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Prompt => "prompt",
            Kind::Reply => "reply",
            Kind::FileChange => "file_change",
            Kind::Command => "command",
            Kind::Tool => "tool",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Record {
    /// `<message uuid>:<content block index>`
    pub uid: String,
    pub agent_id: Option<String>,
    pub kind: Kind,
    pub text: String,
    pub tool: Option<String>,
    pub path: Option<String>,
    pub at: String,
}

/// The records in one transcript line; none if it is not worth keeping or cannot be read.
pub fn parse_line(line: &[u8]) -> Vec<Record> {
    let Ok(value) = serde_json::from_slice::<Value>(line) else {
        return Vec::new();
    };
    let user = match value["type"].as_str() {
        Some("user") => true,
        Some("assistant") => false,
        _ => return Vec::new(),
    };
    let Some(uuid) = value["uuid"].as_str() else {
        return Vec::new();
    };
    if user && !is_typed_by_the_person(&value) {
        return Vec::new();
    }
    let record = |index: usize, kind, text, tool, path| Record {
        uid: format!("{uuid}:{index}"),
        agent_id: value["agentId"].as_str().map(str::to_string),
        kind,
        text,
        tool,
        path,
        at: value["timestamp"].as_str().unwrap_or_default().to_string(),
    };
    let content = &value["message"]["content"];
    if let Some(text) = content.as_str() {
        let (kind, text) = if user {
            (Kind::Prompt, prompt_text(text))
        } else {
            (Kind::Reply, reply_text(text))
        };
        return text
            .map(|t| record(0, kind, t, None, None))
            .into_iter()
            .collect();
    }
    let blocks = content.as_array().map(Vec::as_slice).unwrap_or_default();
    blocks
        .iter()
        .enumerate()
        .filter_map(|(i, block)| match (block["type"].as_str()?, user) {
            ("text", true) => {
                let text = prompt_text(block["text"].as_str()?)?;
                Some(record(i, Kind::Prompt, text, None, None))
            }
            ("text", false) => {
                let text = reply_text(block["text"].as_str()?)?;
                Some(record(i, Kind::Reply, text, None, None))
            }
            ("tool_use", false) => {
                let name = block["name"].as_str()?;
                let (kind, text, path) = tool_use(name, &block["input"])?;
                Some(record(i, kind, text, Some(name.to_string()), path))
            }
            _ => None,
        })
        .collect()
}

fn is_typed_by_the_person(value: &Value) -> bool {
    let flagged = ["isMeta", "isSidechain", "isCompactSummary"]
        .iter()
        .any(|flag| value[flag].as_bool() == Some(true));
    let origin = value["origin"]["kind"].as_str();
    !flagged && origin.is_none_or(|kind| kind == "human")
}

fn prompt_text(raw: &str) -> Option<String> {
    let text = REMINDER.replace_all(raw, "");
    let text = text.trim();
    if HARNESS_PREFIXES.iter().any(|p| text.starts_with(p)) {
        return None;
    }
    reply_text(text)
}

fn reply_text(raw: &str) -> Option<String> {
    let text = raw.trim();
    (!text.is_empty()).then(|| clean(text, MESSAGE_LIMIT))
}

fn tool_use(name: &str, input: &Value) -> Option<(Kind, String, Option<String>)> {
    let path = |key: &str| input[key].as_str().map(clean_path);
    Some(match name {
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => {
            let path = path("file_path").or_else(|| path("notebook_path"))?;
            (Kind::FileChange, path.clone(), Some(path))
        }
        "Bash" | "PowerShell" => {
            let command = input["command"].as_str()?;
            (Kind::Command, clean(command, COMMAND_LIMIT), None)
        }
        _ => {
            let path = path("file_path").or_else(|| path("path"));
            (Kind::Tool, name.to_string(), path)
        }
    })
}

fn clean_path(path: &str) -> String {
    let kept = if is_secret_path(path) {
        path.rsplit(['/', '\\']).next().unwrap_or(path)
    } else {
        path
    };
    scrub(kept)
}

/// Scrubs, then shortens to `limit` characters: a secret cut in half would escape scrubbing.
fn clean(text: &str, limit: usize) -> String {
    let mut text = scrub(text);
    if text.chars().nth(limit).is_some() {
        let end = text.char_indices().nth(limit - 1).map_or(0, |(i, _)| i);
        text.truncate(end);
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn line(kind: &str, content: Value) -> Value {
        json!({"type": kind, "uuid": "u1", "timestamp": "2026-01-02T03:04:05Z",
               "message": {"content": content}})
    }

    fn parse(v: &Value) -> Vec<Record> {
        parse_line(v.to_string().as_bytes())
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
    fn tool_results_are_never_stored() {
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
        assert!(parse_line(b"{not json").is_empty());
        assert!(parse_line(b"").is_empty());
        let mut bytes = line("user", json!("hi there")).to_string().into_bytes();
        let at = bytes.windows(2).position(|w| w == b"hi").unwrap();
        bytes[at] = 0xff;
        assert!(parse_line(&bytes).is_empty());
    }

    #[test]
    fn missing_uuid_is_ignored() {
        let mut v = line("user", json!("hello"));
        v.as_object_mut().unwrap().remove("uuid");
        assert!(parse(&v).is_empty());
    }
}
