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
/// As in Markdown, a block indented under a list item ends with the item, closed or not.
pub(crate) struct Fences {
    /// For each line of a block, the line that opens it.
    pub block: Vec<Option<usize>>,
    /// The line of a block that runs to the end of the file, unclosed and under no item.
    pub open: Option<usize>,
}

/// A block not yet closed.
#[derive(Clone, Copy)]
struct Open {
    from: usize,
    mark: char,
    length: usize,
    /// It is indented under a list item.
    in_item: bool,
}

pub(crate) fn fences<'a>(lines: impl Iterator<Item = &'a str>) -> Fences {
    let mut open: Option<Open> = None;
    // The last line that was not indented was a list item, or under one.
    let mut list = false;
    // The fence of a block its item ended: a later line that would have closed it opens none.
    let mut stray: Option<(char, usize)> = None;
    let fence = |line: &str| {
        let line = bare(line).trim();
        let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let length = line.chars().take_while(|c| *c == mark).count();
        (length >= 3).then(|| (mark, length, line[length..].to_string()))
    };
    let block = lines
        .enumerate()
        .map(|(at, line)| {
            let indented = line.starts_with([' ', '\t']);
            let blank = line.trim().is_empty();
            let found = fence(line);
            if let Some(o) = open {
                let closes = found.as_ref().is_some_and(|(mark, length, rest)| {
                    *mark == o.mark && *length >= o.length && rest.is_empty()
                });
                if closes {
                    open = None;
                    return Some(o.from);
                }
                if !o.in_item || indented || blank {
                    return Some(o.from);
                }
                // The item has ended, and its block with it.
                stray = Some((o.mark, o.length));
                open = None;
            }
            if !indented && !blank {
                list = is_list(bare(line));
            }
            if DONE
                .iter()
                .chain([&OPEN])
                .any(|item| bare(line).starts_with(item))
            {
                stray = None;
            }
            if indented
                && let Some((mark, length, rest)) = &found
                && rest.is_empty()
                && stray.is_some_and(|(of, least)| of == *mark && *length >= least)
            {
                stray = None;
                return None;
            }
            match found {
                // Text in backticks, such as ```a```, opens nothing.
                Some((mark, length, rest)) if mark == '~' || !rest.contains('`') => {
                    open = Some(Open {
                        from: at,
                        mark,
                        length,
                        in_item: indented && list,
                    });
                    Some(at)
                }
                _ => None,
            }
        })
        .collect();
    Fences {
        block,
        open: open.filter(|o| !o.in_item).map(|o| o.from),
    }
}

/// Whether a line that is not indented starts a list item.
fn is_list(line: &str) -> bool {
    let after = line.trim_start_matches(|c: char| c.is_ascii_digit());
    match after.len() == line.len() {
        true => ["- ", "* ", "+ "].iter().any(|mark| line.starts_with(mark)),
        false => after.starts_with(". ") || after.starts_with(") "),
    }
}

/// Whether a line ends any item before it: a heading, or an item of the list.
fn starts_anew(line: &str) -> bool {
    let line = bare(line);
    line.starts_with('#') || line.starts_with(OPEN) || DONE.iter().any(|d| line.starts_with(d))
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
            // Whatever a block says, it never takes a heading or another item with it.
            if starts_anew(line) || !ours && !line.starts_with([' ', '\t']) {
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

/// Whether `lines` read as the items `before` did, but for `gone` of them in one place having
/// given way to `new`.
pub(super) fn only_changed(before: &[Item], lines: &[String], gone: usize, new: usize) -> bool {
    let after = items(lines);
    let same =
        |(a, b): &(&Item, &Item)| (a.done, &a.text, &a.parked) == (b.done, &b.text, &b.parked);
    let start = before.iter().zip(&after).take_while(same).count();
    let left = before.len().min(after.len()) - start;
    let ends = before.iter().rev().zip(after.iter().rev());
    let end = ends.take(left).take_while(same).count();
    before.len() - start - end <= gone
        && after.len() - start - end <= new
        && before.len() + new == after.len() + gone
}
