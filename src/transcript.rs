//! Reads lines of a Claude Code transcript (JSON Lines) into records worth keeping.
//! Fields are looked up one by one, so new or missing fields never fail a line.

use std::path::Path;

use serde_json::Value;

use crate::exclude::Exclusions;
use crate::output::Outputs;
use crate::private::{self, Hider};
use crate::scrub::{is_secret_path, scrub};

const MESSAGE_LIMIT: usize = 8000;
const COMMAND_LIMIT: usize = 300;
/// Longer text is cut before scrubbing, so that no line can hold the write lock for long.
pub(crate) const SCRUB_LIMIT: usize = 64 * 1024;

/// Text Claude Code writes into user lines that the person did not type.
const HARNESS_PREFIXES: [&str; 5] = [
    "<command-name>",
    "<command-message>",
    "<local-command-",
    "<task-notification>",
    "<bash-",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Prompt,
    Reply,
    FileChange,
    Command,
    Tool,
    /// What a command or web call printed.
    Output,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Prompt => "prompt",
            Kind::Reply => "reply",
            Kind::FileChange => "file_change",
            Kind::Command => "command",
            Kind::Tool => "tool",
            Kind::Output => "output",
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

/// The records in one transcript line, none if it is not worth keeping or cannot be read,
/// and whether it was said in an excluded folder.
pub fn parse_line(line: &[u8], exclude: &Exclusions) -> (Vec<Record>, bool) {
    parse_with(line, exclude, &mut Outputs::default())
}

/// `parse_line`, with what the lines before it say of the calls that results answer.
pub(crate) fn parse_with(
    line: &[u8],
    exclude: &Exclusions,
    outputs: &mut Outputs,
) -> (Vec<Record>, bool) {
    let Ok(value) = serde_json::from_slice::<Value>(line) else {
        return (Vec::new(), false);
    };
    let mut records = records(&value, exclude);
    records.extend(outputs.read(&value, exclude));
    let folder = value["cwd"].as_str().map(Path::new);
    let excluded = !records.is_empty() && folder.is_some_and(|cwd| exclude.folder(cwd));
    (records, excluded)
}

fn records(value: &Value, exclude: &Exclusions) -> Vec<Record> {
    let user = match value["type"].as_str() {
        Some("attachment") => return queued_prompt(value),
        Some("user") => true,
        Some("assistant") => false,
        _ => return Vec::new(),
    };
    let Some(uuid) = value["uuid"].as_str() else {
        return Vec::new();
    };
    if user && !is_typed_by_the_person(value) {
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
    let mut hider = Hider::default();
    if let Some(text) = content.as_str() {
        let (kind, text) = if user {
            (Kind::Prompt, prompt_text(text, &mut hider))
        } else {
            (Kind::Reply, reply_text(text, &mut hider))
        };
        let mut records = text
            .map(|t| record(0, kind, t, None, None))
            .into_iter()
            .collect();
        keep_prompts(&mut records, &hider);
        return records;
    }
    let blocks = content.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut records = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, block)| match (block["type"].as_str()?, user) {
            ("text", true) => {
                let text = prompt_text(block["text"].as_str()?, &mut hider)?;
                Some(record(i, Kind::Prompt, text, None, None))
            }
            ("text", false) => {
                let text = reply_text(block["text"].as_str()?, &mut hider)?;
                Some(record(i, Kind::Reply, text, None, None))
            }
            ("tool_use", false) => {
                let name = block["name"].as_str()?;
                let (kind, text, path) = tool_use(name, &block["input"], exclude)?;
                Some(record(i, kind, text, Some(name.to_string()), path))
            }
            _ => None,
        })
        .collect();
    keep_prompts(&mut records, &hider);
    records
}

/// A prompt typed while Claude was working is an attachment, not a user line. Its `uid`
/// ends in `:q`, which is how the store knows it from a user line saying the same.
fn queued_prompt(value: &Value) -> Vec<Record> {
    let attachment = &value["attachment"];
    let wanted = attachment["type"] == "queued_command"
        && attachment["commandMode"] == "prompt"
        && attachment["origin"]["kind"] == "human"
        && is_typed_by_the_person(value);
    let (true, Some(uuid)) = (wanted, value["uuid"].as_str()) else {
        return Vec::new();
    };
    let id = attachment["source_uuid"].as_str().unwrap_or(uuid);
    let prompt = &attachment["prompt"];
    let texts: Vec<(usize, &str)> = match prompt.as_array() {
        Some(blocks) => blocks
            .iter()
            .enumerate()
            .filter(|(_, block)| block["type"] == "text")
            .filter_map(|(i, block)| Some((i, block["text"].as_str()?)))
            .collect(),
        None => prompt.as_str().map(|text| (0, text)).into_iter().collect(),
    };
    let mut hider = Hider::default();
    let mut records = texts
        .into_iter()
        .filter_map(|(i, text)| {
            Some(Record {
                uid: format!("{id}:{i}:q"),
                agent_id: None,
                kind: Kind::Prompt,
                text: prompt_text(text, &mut hider)?,
                tool: None,
                path: None,
                at: value["timestamp"].as_str().unwrap_or_default().to_string(),
            })
        })
        .collect();
    keep_prompts(&mut records, &hider);
    records
}

fn is_typed_by_the_person(value: &Value) -> bool {
    let flagged = ["isMeta", "isSidechain", "isCompactSummary"]
        .iter()
        .any(|flag| value[flag].as_bool() == Some(true));
    let origin = value["origin"]["kind"].as_str();
    !flagged && origin.is_none_or(|kind| kind == "human")
}

/// What a prompt has to say, with what is private hidden. See `keep_prompts`.
fn prompt_text(raw: &str, hider: &mut Hider) -> Option<String> {
    let text = private::strip(raw);
    // Looked at before hiding, so that a tag in a harness line opens nothing.
    if HARNESS_PREFIXES.iter().any(|p| text.trim().starts_with(p)) {
        return None;
    }
    reply_text(&text, hider)
}

/// Drops the prompts that are only private, once all of a message has been read. Where a
/// tag was never closed they stay, so that what went missing can be noticed.
fn keep_prompts(records: &mut Vec<Record>, hider: &Hider) {
    if !hider.is_open() {
        records.retain(|r| r.kind != Kind::Prompt || !private::nothing_left(&r.text));
    }
}

fn reply_text(raw: &str, hider: &mut Hider) -> Option<String> {
    let hidden = hider.hide(raw);
    let text = hidden.trim();
    (!text.is_empty()).then(|| clean(text, MESSAGE_LIMIT))
}

fn tool_use(
    name: &str,
    input: &Value,
    exclude: &Exclusions,
) -> Option<(Kind, String, Option<String>)> {
    if exclude.tool(name) {
        return None;
    }
    let path = |key: &str| input[key].as_str().map(clean_path);
    Some(match name {
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => {
            let path = path("file_path").or_else(|| path("notebook_path"))?;
            (Kind::FileChange, path.clone(), Some(path))
        }
        "Bash" | "PowerShell" => {
            let command = input["command"].as_str().filter(|c| !exclude.command(c))?;
            (
                Kind::Command,
                clean(&private::hide(command), COMMAND_LIMIT),
                None,
            )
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
    scrub(&private::hide(kept))
}

/// Scrubs, then shortens to `limit` characters: a secret cut in half would escape scrubbing.
pub(crate) fn clean(text: &str, limit: usize) -> String {
    let kept = bounded(text);
    let mut out = scrub(kept);
    if kept.len() < text.len() || out.chars().nth(limit).is_some() {
        if let Some((end, _)) = out.char_indices().nth(limit - 1) {
            out.truncate(end);
        }
        out.push('…');
    }
    out
}

/// At most `SCRUB_LIMIT` bytes, ending at a space where one is near, so that the cut does
/// not leave part of a secret behind.
fn bounded(text: &str) -> &str {
    if text.len() <= SCRUB_LIMIT {
        return text;
    }
    let mut end = SCRUB_LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    match text[..end].rfind(char::is_whitespace) {
        Some(space) if end - space <= 4096 => &text[..space],
        _ => &text[..end],
    }
}

#[cfg(test)]
mod tests;
