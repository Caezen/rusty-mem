//! What is kept of a row of claude-mem's: its kind, title, body and the text its meaning is
//! taken from, all scrubbed.

use crate::private::{self, Hider, hide, nothing_left};
use crate::scrub::scrub;

/// The most characters of a body, of a title and of a kind that are kept.
const BODY: usize = 20_000;
const TITLE: usize = 100;
const KIND: usize = 40;

/// What is stored of a row's text, scrubbed.
pub(super) struct Words {
    pub kind: String,
    pub title: String,
    pub body: String,
    /// What the meaning is taken from, where that is not the body.
    pub meaning: Option<String>,
}

/// How many fields are read of an observation.
const OBSERVATION: usize = 9;

/// What is kept of a row, scrubbed; `None` if it says nothing, or all it says is private.
///
/// The meaning comes from the fields that tell what happened: with every field in it, search
/// finds the right item less often. All of them are still found by word.
pub(super) fn words(fields: &[String]) -> Option<Words> {
    // A prompt with a tag that was never closed is kept, to be noticed.
    let mut open = false;
    // A list is read before what is private in it is hidden, which could break it.
    let fields: Vec<String> = fields
        .iter()
        .enumerate()
        .map(|(at, field)| match (fields.len(), at) {
            // An observation's facts, then its concepts, files read and files modified.
            (OBSERVATION, 4) => hide(&list(field.trim(), "\n")),
            (OBSERVATION, 5..=7) => hide(&list(field.trim(), ", ")),
            (1, _) => {
                let mut hider = Hider::default();
                // Hidden before the other reminders go, so that none takes a tag with it.
                let hidden = hider.hide(&private::strip(field));
                open = hider.is_open();
                without_reminders(&hidden)
            }
            _ => hide(field),
        })
        .collect();
    let fields: Vec<&str> = fields.iter().map(|field| field.trim()).collect();
    // An observation's first field is its type, which says nothing by itself.
    let said = &fields[usize::from(fields.len() == OBSERVATION)..];
    if !open && said.iter().all(|field| nothing_left(field)) {
        return None;
    }
    let (kind, title, body, meaning) = match fields[..] {
        [
            kind,
            title,
            subtitle,
            narrative,
            facts,
            concepts,
            read,
            modified,
            text,
        ] => {
            // Labelled as a finding's are.
            let labelled: Vec<String> =
                [("Tags", concepts), ("Read", read), ("Modified", modified)]
                    .into_iter()
                    .filter(|(_, entries)| !entries.is_empty())
                    .map(|(label, entries)| format!("{label}: {entries}"))
                    .collect();
            let mut parts = vec![subtitle, narrative, facts];
            parts.extend(labelled.iter().map(String::as_str));
            if narrative.is_empty() && facts.is_empty() {
                parts.push(text);
            }
            let told = match (narrative, facts) {
                ("", "") => text,
                ("", facts) => facts,
                (narrative, _) => narrative,
            };
            let kind = first_line(&scrub(kind), KIND);
            let kind = if kind.is_empty() {
                "observation".to_string()
            } else {
                kind
            };
            let meaning = joined(&[title, subtitle, told], "\n");
            (
                kind,
                title.to_string(),
                joined(&parts, "\n\n"),
                Some(meaning),
            )
        }
        [request, investigated, learned, completed, next, notes] => {
            let short = first_line(&scrub(request), TITLE);
            let labelled = [
                // Kept in full if the title could not hold it.
                ("Request", if short == request { "" } else { request }),
                ("Investigated", investigated),
                ("Learned", learned),
                ("Completed", completed),
                ("Next steps", next),
                ("Notes", notes),
            ];
            let parts: Vec<String> = labelled
                .iter()
                .filter(|(_, part)| !part.is_empty())
                .map(|(label, part)| format!("{label}: {part}"))
                .collect();
            let meaning = joined(&[request, learned, completed], "\n");
            (
                "summary".to_string(),
                request.to_string(),
                parts.join("\n"),
                Some(meaning),
            )
        }
        [prompt] => (
            "prompt".to_string(),
            prompt.to_string(),
            prompt.to_string(),
            None,
        ),
        _ => return None,
    };
    let title = first_line(&scrub(&title), TITLE);
    let body = cut(scrub(&body), BODY);
    let meaning = meaning
        .map(|meaning| cut(scrub(&meaning), BODY))
        .filter(|meaning| !meaning.is_empty());
    (!title.is_empty() || !body.is_empty()).then_some(Words {
        kind,
        title,
        body,
        meaning,
    })
}

/// The parts that are not empty, joined.
fn joined(parts: &[&str], between: &str) -> String {
    let parts: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(between)
}

/// The entries of a JSON list, joined; anything else as it is.
fn list(written: &str, between: &str) -> String {
    match serde_json::from_str::<Vec<String>>(written) {
        Ok(entries) => entries.join(between),
        Err(_) => written.to_string(),
    }
}

fn without_reminders(text: &str) -> String {
    const OPEN: &str = "<system-reminder";
    const CLOSE: &str = "</system-reminder>";
    let mut kept = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        kept += &rest[..start];
        let inside = &rest[start..];
        // One that was never closed runs to the end.
        rest = inside
            .find(CLOSE)
            .map_or("", |end| &inside[end + CLOSE.len()..]);
    }
    kept + rest
}

fn first_line(text: &str, limit: usize) -> String {
    let line = text.trim().lines().next().unwrap_or_default();
    cut(line.trim_end().to_string(), limit)
}

/// At most `limit` characters.
fn cut(mut text: String, limit: usize) -> String {
    if let Some((end, _)) = text.char_indices().nth(limit) {
        text.truncate(end);
    }
    text
}
