//! What the model is given: the new part of a chat, condensed, and the notes there are.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use rusqlite::Connection;

use crate::note_writer::is_fact_name;
use crate::notes::parse::parse;
use crate::private::{Hider, hide};
use crate::scrub::scrub;

/// The most one summary is given, in bytes.
const LIMIT: usize = 100 * 1024;
/// How much of the start of a long chat is kept.
const HEAD: usize = 20 * 1024;
/// The most that what earlier parts of the chat said takes; the newest parts are kept.
const EARLIER: usize = 8 * 1024;
/// The most the list of existing notes takes.
const NOTES: usize = 20 * 1024;
const MAX_NOTES: usize = 100;
/// Room kept for the list of files, however long the conversation is.
const FILES: usize = 4 * 1024;
/// Room for the headings and the line about what was left out.
const HEADINGS: usize = 512;

#[derive(Default)]
struct Chat {
    main: String,
    files: Vec<String>,
    commands: Vec<String>,
    subagents: Vec<String>,
}

/// What earlier parts of the chat said, the records of it after `from` and up to `to`, then
/// `notes`.
pub(super) fn build(
    conn: &Connection,
    session: i64,
    (from, to): (i64, i64),
    notes: &[(String, String)],
) -> rusqlite::Result<String> {
    let chat = read(conn, session, (from, to))?;
    let earlier = earlier(conn, session, from)?;
    let mut listed = String::new();
    for (name, description) in notes {
        let line = format!("- {name}: {}\n", scrub(&hide(description)));
        if listed.len() + line.len() > NOTES {
            break;
        }
        listed += &line;
    }
    let files: usize = chat.files.iter().map(|file| file.len() + 3).sum();
    let room = LIMIT - HEADINGS - earlier.len() - listed.len() - files.min(FILES);
    let mut input = format!("{earlier}Conversation:\n{}", middle_out(chat.main, room));
    let end = LIMIT - HEADINGS / 2 - listed.len();
    for (heading, lines) in [
        ("Files changed", chat.files),
        ("Commands run", chat.commands),
        ("Replies from subagents", chat.subagents),
    ] {
        if lines.is_empty() || input.len() + heading.len() + 3 > end {
            continue;
        }
        input += &format!("\n{heading}:\n");
        for line in lines {
            let line = format!("- {line}\n");
            if input.len() + line.len() > end {
                break;
            }
            input += &line;
        }
    }
    if !listed.is_empty() {
        input += &format!("\nExisting notes:\n{listed}");
    }
    Ok(input)
}

/// The titles and lines of the parts already summarised, oldest first, under a heading.
fn earlier(conn: &Connection, session: i64, from: i64) -> rusqlite::Result<String> {
    let mut statement = conn.prepare(
        "SELECT title, body FROM summaries WHERE session_id = ?1 AND to_record <= ?2
         ORDER BY id DESC",
    )?;
    let mut rows = statement.query([session, from])?;
    let mut parts: Vec<String> = Vec::new();
    let mut used = 0;
    while let Some(row) = rows.next()? {
        let (title, body): (String, String) = (row.get(0)?, row.get(1)?);
        let mut part = format!("- {title}\n");
        for line in body.lines() {
            part += &format!("  - {line}\n");
        }
        let part = scrub(&hide(&part));
        used += part.len();
        if used > EARLIER {
            break;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Ok(String::new());
    }
    parts.reverse();
    Ok(format!(
        "Earlier in this chat (already recorded):\n{}\n",
        parts.concat()
    ))
}

fn read(conn: &Connection, session: i64, (from, to): (i64, i64)) -> rusqlite::Result<Chat> {
    let mut statement = conn.prepare(
        "SELECT agent_id IS NOT NULL, kind, text, uid FROM records
         WHERE session_id = ?1 AND id > ?2 AND id <= ?3 ORDER BY at, id",
    )?;
    let mut rows = statement.query((session, from, to))?;
    let mut chat = Chat::default();
    // For records stored before tags were known. A message's records share the start of
    // their IDs, and a tag left open in one is open in the next.
    let mut messages: HashMap<String, Hider> = HashMap::new();
    while let Some(row) = rows.next()? {
        let subagent: bool = row.get(0)?;
        let uid: String = row.get(3)?;
        let message = uid.rsplit_once(':').map_or(&*uid, |(message, _)| message);
        let hider = messages.entry(message.to_string()).or_default();
        let text = scrub(&hider.hide(&row.get::<_, String>(2)?));
        match row.get::<_, String>(1)?.as_str() {
            "prompt" if !subagent => chat.main += &format!("User: {text}\n"),
            "reply" if !subagent => chat.main += &format!("Claude: {text}\n"),
            "reply" => chat.subagents.push(text),
            "file_change" if !chat.files.contains(&text) => chat.files.push(text),
            "command" => chat.commands.push(text),
            _ => {}
        }
    }
    Ok(chat)
}

/// `text`, or its start and its most recent part with a line saying what is missing.
fn middle_out(text: String, room: usize) -> String {
    if text.len() <= room {
        return text;
    }
    let mut head = HEAD.min(room / 2);
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - (room - head);
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{}\n[{} bytes from the middle of the chat are left out here]\n{}",
        &text[..head],
        tail - head,
        &text[tail..]
    )
}

/// The names and descriptions of the decisions, lessons and notes in a folder, newest first. With
/// `project`, only those of that project.
pub(super) fn existing_notes(dir: &Path, project: Option<&str>) -> Vec<(String, String)> {
    let mut found: Vec<(SystemTime, String, String, String)> = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(name) = file.strip_suffix(".md") else {
            continue;
        };
        if !is_fact_name(name) {
            continue;
        }
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let note = parse(name, &scrub(&text));
        let other = project.is_some_and(|p| !note.project.eq_ignore_ascii_case(p));
        if note.source != "rusty-mem" || other {
            continue;
        }
        let modified = entry.metadata().and_then(|meta| meta.modified());
        found.push((
            modified.unwrap_or(SystemTime::UNIX_EPOCH),
            name.to_string(),
            note.description,
            note.supersedes,
        ));
    }
    found.sort_by(|a, b| (b.0, &b.1).cmp(&(a.0, &a.1)));
    let replaced: Vec<String> = found.iter().map(|note| note.3.clone()).collect();
    found
        .into_iter()
        .filter(|note| !replaced.contains(&note.1))
        .take(MAX_NOTES)
        .map(|note| (note.1, note.2.replace('\n', " ")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::ProjectRef;
    use crate::store::{Store, insert, project_id, session_row};
    use crate::transcript::{Kind, Record};

    #[test]
    fn a_tag_left_open_hides_the_rest_of_its_message_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        // As stored before tags were known.
        let session = store
            .write(|tx| -> rusqlite::Result<i64> {
                let project = ProjectRef {
                    key: "k".into(),
                    name: "harbour".into(),
                    root: Default::default(),
                    own_root: false,
                };
                let project = project_id(tx, &project)?;
                let session = session_row(tx, "s1", project, "/work")?;
                for (uid, text) in [
                    ("u1:0", "tide <private>pelican"),
                    ("u1:1", "cormorant"),
                    ("u1:2", "gannet</private> table"),
                    ("u2:0", "ring <private>puffin"),
                    ("u3:0", "the bell"),
                ] {
                    let record = Record {
                        uid: uid.into(),
                        agent_id: None,
                        kind: Kind::Prompt,
                        text: text.into(),
                        tool: None,
                        path: None,
                        at: "2026-03-04T10:00:00Z".into(),
                    };
                    insert(tx, session, &record)?;
                }
                Ok(session)
            })
            .unwrap();
        let input = build(store.conn(), session, (0, i64::MAX), &[]).unwrap();
        for hidden in ["pelican", "cormorant", "gannet", "puffin"] {
            assert!(!input.contains(hidden), "{input}");
        }
        assert!(
            input.contains("table") && input.contains("the bell"),
            "{input}"
        );
    }
}
