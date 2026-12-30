//! A finding: one thing worth finding again, kept in the database only. The notes in the
//! memory folder are synced between PCs, which findings would flood.

use std::collections::HashSet;

use rusqlite::{Transaction, params};
use serde_json::Value;

use super::reply::{line, lines};
use crate::index;
use crate::search::wanted_file;
use crate::store::deleted::{FINDING, finding_key, is_deleted, plain_title};

/// The most findings of one reply that are kept, and the most of each one's parts.
const FINDINGS: usize = 8;
const TITLE: usize = 80;
const TEXT: usize = 400;
const FACTS: usize = 4;
const FACT: usize = 200;
const FILES: usize = 6;
const MAX_TAGS: usize = 4;
pub(super) const KINDS: [&str; 6] = [
    "bugfix",
    "feature",
    "refactor",
    "change",
    "discovery",
    "security",
];
pub(super) const TAGS: [&str; 7] = [
    "how-it-works",
    "why-it-exists",
    "what-changed",
    "problem-solution",
    "gotcha",
    "pattern",
    "trade-off",
];

#[derive(Debug)]
pub(super) struct Finding {
    kind: &'static str,
    pub title: String,
    text: String,
    facts: Vec<String>,
    tags: Vec<&'static str>,
    /// As the input listed them.
    files: Vec<String>,
}

/// The findings of a reply, scrubbed and cut to the limits. One with no title or text is
/// dropped by itself, as are unknown tags and files the input did not list. One of no known
/// kind is a discovery.
pub(super) fn check(value: &Value, listed: &[String]) -> Vec<Finding> {
    let all = value.as_array().into_iter().flatten();
    let found = all.filter_map(|value| {
        let kind = KINDS
            .iter()
            .find(|known| Some(**known) == value["kind"].as_str());
        let mut tags = Vec::new();
        for tag in value["tags"].as_array().into_iter().flatten() {
            let known = TAGS.iter().find(|known| Some(**known) == tag.as_str());
            if let Some(&known) = known
                && !tags.contains(&known)
                && tags.len() < MAX_TAGS
            {
                tags.push(known);
            }
        }
        let mut files = Vec::new();
        for file in value["files"].as_array().into_iter().flatten() {
            if let Some(file) = file.as_str().and_then(|file| among(listed, file))
                && !files.contains(file)
                && files.len() < FILES
            {
                files.push(file.clone());
            }
        }
        Some(Finding {
            kind: kind.copied().unwrap_or("discovery"),
            title: line(&value["title"], TITLE)?,
            text: line(&value["text"], TEXT)?,
            facts: lines(&value["facts"], FACTS, FACT),
            tags,
            files,
        })
    });
    found.take(FINDINGS).collect()
}

/// The listed file that is meant: the same path, or the only one that ends with it.
fn among<'a>(listed: &'a [String], written: &str) -> Option<&'a String> {
    let wanted = wanted_file(written)?;
    let paths = || {
        listed
            .iter()
            .filter_map(|file| Some((file, wanted_file(file)?)))
    };
    if let Some((file, _)) = paths().find(|(_, path)| *path == wanted) {
        return Some(file);
    }
    let end = format!("/{wanted}");
    let mut ending = paths().filter(|(_, path)| path.ends_with(&end));
    let (file, _) = ending.next()?;
    ending.next().is_none().then_some(file)
}

/// Stores and indexes the findings of one summary, leaving out any the user deleted from
/// this chat and any it already has under the same title.
pub(super) fn save(
    tx: &Transaction,
    (session, session_id): (i64, &str),
    (summary, project, at): (i64, i64, &str),
    findings: &[Finding],
) -> rusqlite::Result<()> {
    let mut known: HashSet<String> = tx
        .prepare("SELECT title FROM findings WHERE session_id = ?1")?
        .query_map([session], |r| Ok(plain_title(&r.get::<_, String>(0)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for finding in findings {
        if !known.insert(plain_title(&finding.title))
            || is_deleted(tx, FINDING, &finding_key(session_id, &finding.title))?
        {
            continue;
        }
        tx.execute(
            "INSERT INTO findings(session_id, summary_id, project_id, kind, title, text, facts,
                 tags, files, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                session,
                summary,
                project,
                finding.kind,
                finding.title,
                finding.text,
                finding.facts.join("\n"),
                finding.tags.join(", "),
                finding.files.join("\n"),
                at,
            ],
        )?;
        let id = tx.last_insert_rowid();
        for file in &finding.files {
            tx.execute(
                "INSERT INTO finding_files(finding_id, path) VALUES (?1, ?2)",
                (id, file),
            )?;
        }
        index::finding(tx, id)?;
    }
    Ok(())
}
