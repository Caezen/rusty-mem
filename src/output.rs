//! A short extract of what `Bash`, `PowerShell`, `WebFetch` and `WebSearch` printed, made
//! from the result's line in the transcript. It is kept only where the call itself is.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use crate::capture::BATCH;
use crate::exclude::Exclusions;
use crate::private;
use crate::scrub::scrub;
use crate::transcript::{Kind, Record, SCRUB_LIMIT, clean};

mod secrets;

const TOOLS: [&str; 4] = ["Bash", "PowerShell", "WebFetch", "WebSearch"];
/// The most characters of the command, address or question in the first line.
const HEAD_LINE: usize = 120;
/// The most characters kept from the start of long output, and from its end.
const START: usize = 1200;
const END: usize = 800;
const LEFT_OUT: &str = "\n[… middle left out …]\n";

/// How Claude Code's own notes start where a call has printed nothing of its own.
const PLACEHOLDERS: [&str; 5] = [
    "Command running in background with ID:",
    "The user doesn't want to proceed with this tool use",
    "[Request interrupted by user",
    "Permission to use ",
    "Permission for this action",
];

/// Terminal colour, cursor and title codes.
static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)?|[@-_])")
        .expect("built-in pattern")
});

/// What the uid of a call's output adds to the uid of the call.
const SUFFIX: &str = ":out";

/// The uid of what a call printed.
pub(crate) fn uid_for(call: &str) -> String {
    format!("{call}{SUFFIX}")
}

/// Whether the output of this tool is ever kept.
pub(crate) fn may_print(tool: &str) -> bool {
    TOOLS.contains(&tool)
}

/// The chat of the stored call that this output is of.
pub(crate) fn call_session(conn: &Connection, uid: &str) -> rusqlite::Result<Option<i64>> {
    let call = uid.strip_suffix(SUFFIX).unwrap_or(uid);
    conn.prepare_cached("SELECT session_id FROM records WHERE uid = ?1")?
        .query_row([call], |r| r.get(0))
        .optional()
}

struct Call {
    uid: String,
    tool: String,
    /// The first line of what is stored.
    head: String,
}

/// The calls of one stretch of a transcript, to match results with.
#[derive(Default)]
pub(crate) struct Outputs {
    /// Every call seen, by its ID; `None` where its output is not to be kept.
    calls: HashMap<String, Option<Call>>,
    /// The file and where this stretch starts in it, until that has been looked back from.
    earlier: Option<(PathBuf, u64)>,
}

impl Outputs {
    pub(crate) fn new(file: &Path, start: u64) -> Outputs {
        Outputs {
            calls: HashMap::new(),
            earlier: Some((file.to_path_buf(), start)),
        }
    }

    /// Notes the calls in a line, and returns a record for each result in it that is kept.
    pub(crate) fn read(&mut self, line: &Value, exclude: &Exclusions) -> Vec<Record> {
        match line["type"].as_str() {
            Some("assistant") => {
                self.note(line, exclude);
                Vec::new()
            }
            Some("user") => blocks(line)
                .iter()
                .filter(|block| block["type"] == "tool_result")
                .filter_map(|block| self.result(line, block, exclude))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn note(&mut self, line: &Value, exclude: &Exclusions) {
        let Some(uuid) = line["uuid"].as_str() else {
            return;
        };
        for (i, block) in blocks(line).iter().enumerate() {
            let (true, Some(id), Some(tool)) = (
                block["type"] == "tool_use",
                block["id"].as_str(),
                block["name"].as_str(),
            ) else {
                continue;
            };
            let call = head(tool, &block["input"], exclude).map(|head| Call {
                uid: format!("{uuid}:{i}"),
                tool: tool.to_string(),
                head,
            });
            self.calls.insert(id.to_string(), call);
        }
    }

    fn result(&mut self, line: &Value, block: &Value, exclude: &Exclusions) -> Option<Record> {
        let id = block["tool_use_id"].as_str()?;
        if !self.calls.contains_key(id) {
            // Made before this stretch, if capture ran between the two.
            self.look_back(exclude);
        }
        let call = self.calls.get(id)?.as_ref()?;
        let printed = extract(&printed(&block["content"])?)?;
        let failed = match block["is_error"].as_bool() {
            Some(true) => "[failed] ",
            _ => "",
        };
        Some(Record {
            uid: uid_for(&call.uid),
            agent_id: line["agentId"].as_str().map(str::to_string),
            kind: Kind::Output,
            text: format!("{failed}{}\n{printed}", call.head),
            tool: Some(call.tool.clone()),
            path: None,
            at: line["timestamp"].as_str().unwrap_or_default().to_string(),
        })
    }

    /// Notes the calls in the `BATCH` bytes before this stretch, once. What cannot be read
    /// is passed over: its results are then not kept.
    fn look_back(&mut self, exclude: &Exclusions) {
        let Some((path, start)) = self.earlier.take() else {
            return;
        };
        let from = start.saturating_sub(BATCH);
        let Ok(mut file) = File::open(path) else {
            return;
        };
        if file.seek(SeekFrom::Start(from)).is_err() {
            return;
        }
        // A first line that starts part way through is not JSON.
        for line in BufReader::new(file.take(start - from)).split(b'\n') {
            let Ok(line) = line else { return };
            if !line.windows(10).any(|w| w == b"\"tool_use\"") {
                continue;
            }
            if let Ok(value) = serde_json::from_slice::<Value>(&line)
                && value["type"] == "assistant"
            {
                self.note(&value, exclude);
            }
        }
    }
}

fn blocks(line: &Value) -> &[Value] {
    let content = line["message"]["content"].as_array();
    content.map(Vec::as_slice).unwrap_or_default()
}

/// The first line of a call's output, if its output is to be kept.
fn head(tool: &str, input: &Value, exclude: &Exclusions) -> Option<String> {
    if !may_print(tool) || exclude.tool(tool) {
        return None;
    }
    let asked = match tool {
        "Bash" | "PowerShell" => input["command"]
            .as_str()
            .filter(|c| !exclude.command(c) && !secrets::command(c))?,
        "WebFetch" => input["url"].as_str().filter(|url| !secrets::path(url))?,
        _ => input["query"].as_str()?,
    };
    // What is private here may well be printed back without its tags.
    if private::hide(asked) != asked {
        return None;
    }
    // Scrubbed before it is flattened and again as it is cut.
    let line: Vec<String> = clean(asked, 1000)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    Some(clean(&line.join(" "), HEAD_LINE))
}

/// The text of a result, which is a string or blocks of them.
fn printed(content: &Value) -> Option<String> {
    if let Some(text) = content.as_str() {
        return Some(text.to_string());
    }
    let texts: Vec<&str> = content
        .as_array()?
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect();
    Some(texts.join("\n"))
}

/// What is kept of the text: cleaned as a whole, and only then cut.
fn extract(raw: &str) -> Option<String> {
    // Room for the codes that are about to be taken out.
    let mut end = raw.len().min(2 * SCRUB_LIMIT);
    while !raw.is_char_boundary(end) {
        end -= 1;
    }
    let plain = ANSI.replace_all(&raw[..end], "");
    let plain = plain.replace("\r\n", "\n").replace('\r', "\n");
    let mut kept = plain.as_str();
    if end < raw.len() || kept.len() > SCRUB_LIMIT {
        let mut at = kept.len().min(SCRUB_LIMIT);
        while !kept.is_char_boundary(at) {
            at -= 1;
        }
        // The last word may be part of a secret, which would then not be recognised.
        kept = &kept[..kept[..at].rfind(char::is_whitespace).unwrap_or(0)];
    }
    let trimmed = kept.trim();
    let nothing = trimmed.starts_with('(') && trimmed.ends_with("completed with no output)");
    if nothing || PLACEHOLDERS.iter().any(|p| trimmed.starts_with(p)) {
        return None;
    }
    let clean = scrub(&private::hide(&private::strip(kept)));
    let clean = clean.trim();
    if private::nothing_left(clean) {
        return None;
    }
    let count = clean.chars().count();
    if count <= START + END {
        return Some(clean.to_string());
    }
    let at = |n| clean.char_indices().nth(n).map_or(clean.len(), |(i, _)| i);
    Some(format!(
        "{}{LEFT_OUT}{}",
        &clean[..at(START)],
        &clean[at(count - END)..]
    ))
}
