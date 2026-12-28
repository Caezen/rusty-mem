//! Reads a note's header: the lines between `---` lines.

use std::collections::HashMap;

use crate::scrub::scrub;

pub(crate) struct Note {
    pub name: String,
    pub description: String,
    pub kind: &'static str,
    pub source: String,
    pub supersedes: String,
    /// The project an auto memory note says it belongs to.
    pub project: String,
    pub body: String,
}

/// `text` is already scrubbed. `stem` is the file name, which names a note without a `name`.
pub(crate) fn parse(stem: &str, text: &str) -> Note {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (fields, body) = header(text).unwrap_or_else(|| (HashMap::new(), text));
    let top = |key: &str| fields.get(key).cloned();
    let under = |key: &str| top(&format!("metadata.{key}"));
    let field = |key: &str| top(key).or_else(|| under(key)).unwrap_or_default();
    let source = field("source");
    let ours = |prefix: &str| source == "rusty-mem" && stem.starts_with(prefix);
    let kind = if ours("decision-") {
        "decision"
    } else if ours("lesson-") {
        "lesson"
    } else if stem.starts_with("chats-") {
        "chats"
    } else {
        "note"
    };
    let name = Some(field("name")).filter(|name| !name.is_empty());
    let supersedes = field("supersedes");
    Note {
        // The file name has not been through scrubbing.
        name: name.unwrap_or_else(|| scrub(stem)),
        description: field("description"),
        kind,
        supersedes: supersedes.trim_end_matches(".md").to_string(),
        project: under("project").unwrap_or_default(),
        source,
        body: body.trim().to_string(),
    }
}

/// The header's `key: value` lines, those under `metadata` as `metadata.key`, and the text
/// after it. `None` if there is no complete header.
fn header(text: &str) -> Option<(HashMap<String, String>, &str)> {
    let mut lines = text.split_inclusive('\n').peekable();
    let first = lines.next().filter(|line| line.trim_end() == "---")?;
    let mut read = first.len();
    let mut fields = HashMap::new();
    let mut nested = "";
    while let Some(line) = lines.next() {
        read += line.len();
        let line = line.trim_end();
        if line == "---" {
            return Some((fields, &text[read..]));
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let depth = indent(key);
        if depth == 0 {
            nested = key;
        } else if nested != "metadata" {
            continue;
        }
        let value = value.trim();
        let value = match value {
            // A block: the more deeply indented lines that follow, folded into one line or
            // kept as lines.
            ">" | ">-" | ">+" | "|" | "|-" | "|+" => {
                let mut block = Vec::new();
                while let Some(next) = lines.next_if(|next| {
                    let next = next.trim_end();
                    next.is_empty() || indent(next) > depth
                }) {
                    read += next.len();
                    block.push(next.trim());
                }
                let joint = if value.starts_with('>') {
                    block.retain(|line| !line.is_empty());
                    " "
                } else {
                    "\n"
                };
                block.join(joint).trim().to_string()
            }
            quoted => unquote(quoted),
        };
        if !value.is_empty() {
            let prefix = if depth == 0 { "" } else { "metadata." };
            fields
                .entry(format!("{prefix}{}", key.trim()))
                .or_insert(value);
        }
    }
    None
}

/// A double-quoted value with its escapes read, as far as JSON and YAML agree on them;
/// otherwise the value without its quotes.
fn unquote(value: &str) -> String {
    serde_json::from_str(value).unwrap_or_else(|_| value.trim_matches(['"', '\'']).to_string())
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}
