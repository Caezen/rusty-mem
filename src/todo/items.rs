//! Which lines of a `todo.md` are items and which are parked, for the `todo` tool and for
//! chat start.

use super::{DONE, OPEN};

/// One top-level item and the indented lines under it.
pub(super) struct Item {
    pub line: usize,
    /// The line after the last that belongs to it.
    pub end: usize,
    pub done: bool,
    /// The reason, if it is parked.
    pub parked: Option<String>,
    /// Its own `parked:` lines.
    pub parked_at: Vec<usize>,
    pub text: String,
}

/// A line without the byte order mark the first may have.
pub(super) fn bare(line: &str) -> &str {
    line.strip_prefix('\u{feff}').unwrap_or(line)
}

/// The ``` and ~~~ code blocks of a file, in which nothing is an item or says anything of one.
pub(crate) struct Fences {
    /// For each line of a block, the line that opens it.
    pub block: Vec<Option<usize>>,
    /// The line of a block that is never closed.
    pub open: Option<usize>,
}

pub(crate) fn fences<'a>(lines: impl Iterator<Item = &'a str>) -> Fences {
    let mut open: Option<(usize, char, usize)> = None;
    let mark = |line: &str| {
        let line = bare(line).trim();
        let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let length = line.chars().take_while(|c| *c == mark).count();
        (length >= 3).then(|| (mark, length, line[length..].to_string()))
    };
    let block = lines
        .enumerate()
        .map(|(at, line)| match (open, mark(line)) {
            (Some((from, of, least)), Some((mark, length, rest)))
                if of == mark && length >= least && rest.is_empty() =>
            {
                open = None;
                Some(from)
            }
            (Some((from, ..)), _) => Some(from),
            // Text in backticks, such as ```a```, opens nothing.
            (None, Some((mark, length, rest))) if mark == '~' || !rest.contains('`') => {
                open = Some((at, mark, length));
                Some(at)
            }
            (None, _) => None,
        })
        .collect();
    Fences {
        block,
        open: open.map(|(from, ..)| from),
    }
}

/// The reason on a `parked:` line that is the item's own, given the least indented of the
/// lines of the item before it: one further in belongs to a child or to a block.
pub(crate) fn parked_reason<'a>(line: &'a str, least: &mut usize) -> Option<&'a str> {
    let inner = line.trim_start();
    let indent = line.len() - inner.len();
    let own = indent <= *least;
    *least = indent.min(*least);
    own.then(|| inner.strip_prefix("parked:"))?.map(str::trim)
}

pub(super) fn items(lines: &[String]) -> Vec<Item> {
    let block = fences(lines.iter().map(String::as_str)).block;
    let mut found = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if block[at].is_some() {
            continue;
        }
        let line = bare(line);
        let done = DONE.iter().find_map(|mark| line.strip_prefix(mark));
        let Some(text) = line.strip_prefix(OPEN).or(done) else {
            continue;
        };
        let mut item = Item {
            line: at,
            end: at + 1,
            done: done.is_some(),
            parked: None,
            parked_at: Vec::new(),
            text: text.trim().to_string(),
        };
        let mut least = usize::MAX;
        for (next, line) in lines.iter().enumerate().skip(at + 1) {
            // A code block opened under the item goes with it, whatever its lines look like.
            let ours = block[next].is_some_and(|from| at < from && from < next);
            if !ours && line.trim().is_empty() {
                continue;
            }
            if !ours && !line.starts_with([' ', '\t']) {
                break;
            }
            item.end = next + 1;
            if block[next].is_none()
                && let Some(reason) = parked_reason(line, &mut least)
            {
                item.parked = Some(reason.to_string());
                item.parked_at.push(next);
            }
        }
        found.push(item);
    }
    found
}
