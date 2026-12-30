//! The `remember` tool: saves a memory note straight away.

use std::env;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::open;
use crate::config;
use crate::note_writer::{self, NewNote, NoteKind, new_id, write_note};
use crate::paths;
use crate::private::{Hider, nothing_left};
use crate::project::{identify_in, notes_dir};
use crate::scrub::scrub;

/// The most characters `remember` takes for each part of a note.
pub(super) const MAX_TITLE: usize = 80;
pub(super) const MAX_DESCRIPTION: usize = 300;
pub(super) const MAX_PART: usize = 4000;
/// Short forms whose full stop does not end a sentence.
const SHORT: [&str; 17] = [
    "e.g", "i.e", "etc", "vs", "cf", "approx", "fig", "dr", "mr", "mrs", "ms", "prof", "st", "jr",
    "sr", "inc", "ltd",
];
/// The fewest characters before a full stop that ends a sentence.
const LEAST: usize = 8;

/// The arguments of `remember`, checked, and whether private text was taken out of them.
/// Only `body` must be there.
fn new_note(arguments: &Map<String, Value>) -> Result<(NewNote, bool), String> {
    let part = |name: &str, limit: usize| match arguments.get(name) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(value) => match value.as_str() {
            Some(text) if text.trim().is_empty() => Ok(String::new()),
            Some(text) if text.chars().count() <= limit => Ok(text.to_string()),
            Some(_) => Err(format!("{name} is over {limit} characters")),
            None => Err(format!("{name} must be text")),
        },
    };
    let kind = match arguments.get("kind") {
        None | Some(Value::Null) => NoteKind::Note,
        Some(value) => match value.as_str() {
            Some("decision") => NoteKind::Decision,
            Some("lesson") => NoteKind::Lesson,
            _ => return Err("kind must be decision or lesson, or left out".to_string()),
        },
    };
    let supersedes = match arguments.get("supersedes") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let name = value.as_str().ok_or("supersedes must be a note's name")?;
            Some(name.to_string()).filter(|name| !name.is_empty())
        }
    };
    // Hidden before a title is made of the body. A tag left open in one part is still open
    // in the next.
    let mut hider = Hider::default();
    let mut left_out = false;
    // The part with the tag that is still open.
    let mut open_in = None;
    let mut shown = |name: &'static str, limit: usize| {
        let written = part(name, limit)?;
        let text = hider.hide(&written);
        left_out |= text != written;
        open_in = hider.is_open().then(|| open_in.unwrap_or(name));
        Ok::<_, String>(match nothing_left(&text) {
            true => String::new(),
            false => text,
        })
    };
    let title = shown("title", MAX_TITLE)?;
    let description = shown("description", MAX_DESCRIPTION)?;
    let body = shown("body", MAX_PART)?;
    if body.is_empty() {
        return Err(match open_in {
            _ if part("body", MAX_PART)?.is_empty() => "body is required, as text".to_string(),
            Some(name) if name != "body" => format!(
                "Not saved: a <private> tag in the {name} is never closed, so it hides all \
                 that follows. Close it, or write the word without the angle brackets."
            ),
            _ => "Not saved: nothing is left of the body once private text is out.".into(),
        });
    }
    let mut note = NewNote {
        kind,
        title,
        description,
        why: shown("why", MAX_PART)?,
        how_to_apply: shown("how_to_apply", MAX_PART)?,
        body,
        supersedes,
    };
    if note.title.is_empty() || note.description.is_empty() {
        let first = first_sentence(&note.body);
        if note.title.is_empty() {
            note.title = shortened(&first, MAX_TITLE);
        }
        if note.description.is_empty() {
            note.description = shortened(&first, MAX_DESCRIPTION);
        }
    }
    Ok((note, left_out))
}

/// The first sentence, or line, of the first line that says anything, without the marks
/// Markdown puts before it. Scrubbed first: a secret cut short would not be recognised.
fn first_sentence(body: &str) -> String {
    let body = scrub(body);
    let line = body
        .lines()
        .find(|line| line.chars().any(char::is_alphanumeric))
        .unwrap_or(&body)
        .trim();
    let text = unmarked(line);
    let text = if text.is_empty() { line } else { text };
    let end = text
        .match_indices(['.', '!', '?'])
        .find(|&(at, mark)| ends_sentence(text, at, mark));
    end.map_or(text, |(at, _)| &text[..=at]).to_string()
}

/// A line without the heading, quote, list and task marks before its words.
fn unmarked(mut line: &str) -> &str {
    loop {
        let mut rest = line.trim_start_matches(['#', '>', '-', '*', ' ', '\t']);
        for task in ["[ ]", "[x]", "[X]"] {
            rest = rest.strip_prefix(task).unwrap_or(rest);
        }
        // `1.` or `1)`, but not the start of `1.5`.
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if (1..=3).contains(&digits) {
            let after = rest[digits..].strip_prefix(['.', ')']);
            rest = after
                .filter(|after| after.starts_with(char::is_whitespace))
                .unwrap_or(rest);
        }
        if rest == line {
            return line;
        }
        line = rest;
    }
}

/// Whether the mark at `at` ends a sentence. A full stop may only be part of a short form.
fn ends_sentence(text: &str, at: usize, mark: &str) -> bool {
    let (before, after) = (&text[..at], &text[at + 1..]);
    if !after.starts_with(' ') {
        return false;
    }
    if mark != "." {
        return true;
    }
    let word = before.rsplit([' ', '(']).next().unwrap_or_default();
    let short = word.chars().count() == 1 || SHORT.contains(&word.to_lowercase().as_str());
    !short && before.chars().count() >= LEAST && !after.trim_start().starts_with(char::is_lowercase)
}

/// At most `limit` characters, ending at a word where one is near.
fn shortened(text: &str, limit: usize) -> String {
    let Some((end, _)) = text.char_indices().nth(limit) else {
        return text.to_string();
    };
    let cut = &text[..end];
    let word = cut.rfind(' ').filter(|space| *space > end / 2);
    cut[..word.unwrap_or(end)].to_string()
}

/// Writes a note for the project Claude Code started this server for.
pub(super) fn run_remember(
    data_dir: &Path,
    arguments: &Map<String, Value>,
) -> Result<String, String> {
    let (note, left_out) = new_note(arguments)?;
    let projects = paths::projects_dir().ok_or("no home folder")?;
    let cwd = env::var_os("CLAUDE_PROJECT_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .map_or_else(env::current_dir, Ok)
        .map_err(|e| format!("the project folder is not known: {e}"))?;
    let config = config::load_for(data_dir, Some(&projects));
    if config.exclude.unknown {
        return Err(format!(
            "Not saved: what config.json excludes is not known, so nothing is written. {}",
            config.problems.join("; ")
        ));
    }
    if config.exclude.folder(&cwd) {
        return Err("Not saved: this project's folder is excluded in config.json.".to_string());
    }
    let project = identify_in(&projects, &cwd);
    let dir = notes_dir(&projects, &project)
        .map_err(|e| format!("not saved: {e}"))?
        .ok_or("Not saved: there is no memory folder for this project.")?;
    let replaces = note
        .supersedes
        .as_deref()
        .map(|old| note_writer::ours(&dir, old).is_some());
    let at: String = open(data_dir)?
        .conn()
        .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now')", [], |r| {
            r.get(0)
        })
        .map_err(|e| format!("not saved: {e}"))?;
    let path = write_note(&dir, &project.name, &note, &at, &new_id())
        .map_err(|e| format!("not saved: {e}"))?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut text = format!("Saved as {name}.");
    if left_out {
        text += " Private text was left out.";
    }
    if replaces == Some(false) {
        text += " No note of that name was found, so nothing was replaced.";
    }
    Ok(text)
}
