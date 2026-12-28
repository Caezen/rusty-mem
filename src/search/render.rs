//! How results are shown.

use serde_json::{Value, json};

use super::{Hit, Item};

const SNIPPET: usize = 200;

/// At most `SNIPPET` characters on one line, around the first of the words if it is there.
pub(super) fn snippet(text: &str, terms: &[String]) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    if chars.len() <= SNIPPET {
        return flat;
    }
    // A plural also finds the singular.
    let stems: Vec<&str> = terms
        .iter()
        .map(|term| match term.strip_suffix('s') {
            Some(stem) if stem.len() > 2 => stem,
            _ => term,
        })
        .collect();
    let found = flat
        .split(|c: char| !c.is_alphanumeric())
        .find(|word| {
            let word = word.to_lowercase();
            !word.is_empty() && stems.iter().any(|stem| word.starts_with(stem))
        })
        .map_or(0, |word| {
            flat[..word.as_ptr() as usize - flat.as_ptr() as usize]
                .chars()
                .count()
        });
    // Room is left for an ellipsis at each end.
    let room = SNIPPET - 2;
    let mut start = found.saturating_sub(60).min(chars.len() - room);
    if start > 0
        && let Some(space) = chars[start..found.max(start)]
            .iter()
            .position(|c| *c == ' ')
    {
        start += space + 1;
    }
    let end = (start + room).min(chars.len());
    let mark = |cut: bool| if cut { "…" } else { "" };
    let middle: String = chars[start..end].iter().collect();
    format!("{}{middle}{}", mark(start > 0), mark(end < chars.len()))
}

/// One line saying what a hit is.
pub fn label(hit: &Hit) -> String {
    let mut label = format!("[{}] {}, {}", hit.id, hit.kind, hit.project);
    if let Some(date) = hit.at.get(..10) {
        label += &format!(", {date}");
    }
    if !hit.title.is_empty() {
        label += &format!(", {}", hit.title);
    }
    if hit.superseded {
        label += " (superseded)";
    }
    label
}

/// An item in full, with a note's file and the items around it in the same chat.
pub fn full(item: &Item, file: Option<&str>) -> String {
    let mut text = format!("{}\n", label(&item.hit));
    if let Some(file) = file {
        text += &format!("  File: {file}\n");
    }
    // Indented, so that stored text cannot pass for part of what is around it.
    for line in item.text.lines() {
        text += &format!("    {line}\n");
    }
    for (heading, hits) in [("Before", &item.before), ("After", &item.after)] {
        if !hits.is_empty() {
            text += &format!("  {heading}, in the same chat:\n");
        }
        for hit in hits {
            text += &format!("    {}: {}\n", label(hit), hit.snippet);
        }
    }
    text
}

/// The hits as text, one label and snippet each.
pub fn list(hits: &[Hit]) -> String {
    if hits.is_empty() {
        return "Nothing found.\n".to_string();
    }
    hits.iter()
        .map(|hit| format!("{}\n    {}\n", label(hit), hit.snippet))
        .collect()
}

pub fn to_json(hits: &[Hit]) -> Value {
    hits.iter()
        .map(|hit| {
            json!({"id": hit.id, "kind": hit.kind, "project": hit.project, "at": hit.at,
                "title": hit.title, "snippet": hit.snippet, "superseded": hit.superseded})
        })
        .collect()
}
