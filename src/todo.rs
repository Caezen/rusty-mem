//! The project's to-do list, `todo.md` in its memory folder. It is written by hand and by
//! other tools and synced between PCs, so only the lines concerned are changed, and every
//! other byte is kept.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::note_writer::{create, one_line, temporary};
use crate::paths::{self, create_private_dir, lock};
use crate::project::{identify_in, memory_dir, notes_dir};
use crate::scrub::scrub;

pub mod cli;

/// The most characters of an item or a reason.
pub const MAX_ITEM: usize = 1000;
/// Longer items are shortened in a reply.
const SHOWN: usize = 300;
/// The most done items a listing shows, the last in the file.
const DONE_SHOWN: usize = 10;
/// How often a change is tried again when the file is written by someone else meanwhile.
const TRIES: usize = 10;

const OPEN: &str = "- [ ] ";
const DONE: [&str; 2] = ["- [x] ", "- [X] "];

/// What can be asked. Items are named by their text, or part of it.
#[derive(Debug)]
pub enum Action {
    List,
    Add(String),
    Done(String),
    Reopen(String),
    Edit { item: String, text: String },
    Park { item: String, reason: String },
    Unpark(String),
    Drop(String),
}

impl Action {
    /// `name` with what it needs: the item, the new text and the reason for parking.
    pub fn new(name: &str, item: &str, text: &str, reason: &str) -> Result<Action, String> {
        let need = |value: &str, what: &str| {
            let value = value.trim();
            match value.is_empty() {
                true => Err(format!("{name} needs {what}")),
                false => Ok(value.to_string()),
            }
        };
        let item = || need(item, "item");
        Ok(match name {
            "list" => Action::List,
            "add" => Action::Add(need(text, "text")?),
            "done" => Action::Done(item()?),
            "reopen" => Action::Reopen(item()?),
            "edit" => Action::Edit {
                item: item()?,
                text: need(text, "text")?,
            },
            "park" => Action::Park {
                item: item()?,
                reason: reason.to_string(),
            },
            "unpark" => Action::Unpark(item()?),
            "drop" => Action::Drop(item()?),
            _ => {
                return Err(
                    "action must be list, add, done, reopen, edit, park, unpark or \
                    drop"
                        .to_string(),
                );
            }
        })
    }
}

/// Does what is asked with the list of the project in `cwd`, and says what was done.
pub fn run(data_dir: &Path, cwd: &Path, action: &Action) -> Result<String, String> {
    let projects = paths::projects_dir().ok_or("no home folder")?;
    let project = identify_in(&projects, cwd);
    if matches!(action, Action::List) {
        let file = memory_dir(&projects, &project).map(|dir| dir.join("todo.md"));
        let text = match &file {
            Some(file) => read(file)?,
            None => None,
        };
        return Ok(listing(text.as_deref()));
    }
    let dir = notes_dir(&projects, &project)
        .map_err(|e| format!("not changed: {e}"))?
        .ok_or("Not changed: there is no memory folder for this project.")?;
    let failed = |e: io::Error| format!("not changed: {e}");
    // One of our own at a time; others are noticed by reading again before writing.
    create_private_dir(data_dir).map_err(failed)?;
    let _lock = lock(&data_dir.join("todo.lock")).map_err(failed)?;
    change(&dir.join("todo.md"), &project.name, action, &mut || {})
}

/// The file's text, or `None` if there is no file.
fn read(file: &Path) -> Result<Option<String>, String> {
    match fs::read(file) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| format!("{} is not UTF-8, so it was left as it is", file.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

/// Reads the list, applies the action and writes it, calling `meanwhile` between. If the
/// file is written by someone else meanwhile, the action is applied to what they wrote.
fn change(
    file: &Path,
    project: &str,
    action: &Action,
    meanwhile: &mut dyn FnMut(),
) -> Result<String, String> {
    let failed = |e: io::Error| format!("{}: {e}", file.display());
    for _ in 0..TRIES {
        let was = read(file)?;
        let text = was.clone().unwrap_or_else(|| header(project));
        let (new, said) = apply(&text, action)?;
        meanwhile();
        let Some(was) = was else {
            match create(file, new.as_bytes()) {
                Ok(()) => return Ok(said),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(failed(e)),
            }
        };
        // A linked file stays a link.
        let target = fs::canonicalize(file).map_err(failed)?;
        let temp = temporary(&target, new.as_bytes()).map_err(failed)?;
        #[cfg(unix)]
        let _ = fs::metadata(&target).and_then(|old| fs::set_permissions(&temp, old.permissions()));
        let done = put(&temp, &target, &was);
        // Still there unless it was renamed.
        let _ = fs::remove_file(&temp);
        if done.map_err(failed)? {
            return Ok(said);
        }
    }
    Err(format!(
        "{} keeps changing, so it was not written. Try again.",
        file.display()
    ))
}

/// Renames `temp` over `target` if that still holds `was`; false if it does not.
fn put(temp: &Path, target: &Path, was: &str) -> io::Result<bool> {
    let mut tries = 0;
    loop {
        if fs::read(target)? != was.as_bytes() {
            return Ok(false);
        }
        match fs::rename(temp, target) {
            Ok(()) => return Ok(true),
            // Windows refuses while another program has the file open for a moment.
            Err(e) if e.kind() == ErrorKind::PermissionDenied && tries < 50 => {
                tries += 1;
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
}

/// A new list, with the header Claude Code gives a note.
fn header(project: &str) -> String {
    let description = format!("To-do list for {}", one_line(project, SHOWN));
    format!(
        "---\nname: todo\ndescription: {}\nmetadata:\n  type: project\n---\n\n",
        Value::from(description)
    )
}

/// One top-level item and the indented lines under it.
struct Item {
    line: usize,
    /// The line after the last that belongs to it.
    end: usize,
    done: bool,
    /// The reason, if it is parked.
    parked: Option<String>,
    text: String,
}

/// A line without the byte order mark the first may have.
fn bare(line: &str) -> &str {
    line.strip_prefix('\u{feff}').unwrap_or(line)
}

fn items(lines: &[String]) -> Vec<Item> {
    let mut found = Vec::new();
    for (at, line) in lines.iter().enumerate() {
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
            text: text.trim().to_string(),
        };
        for (next, line) in lines.iter().enumerate().skip(at + 1) {
            if line.trim().is_empty() {
                continue;
            }
            if !line.starts_with([' ', '\t']) {
                break;
            }
            item.end = next + 1;
            if let Some(reason) = line.trim().strip_prefix("parked:") {
                item.parked = Some(reason.trim().to_string());
            }
        }
        found.push(item);
    }
    found
}

/// An item as a reply shows it: hand-written files can hold anything.
fn shown(text: &str) -> String {
    let mut text = scrub(text);
    if let Some((end, _)) = text.char_indices().nth(SHOWN) {
        text.truncate(end);
        text.push('…');
    }
    text
}

fn line_of(item: &Item) -> String {
    let mark = if item.done { "[x] " } else { "" };
    let reason = match item.parked.as_deref() {
        Some("") | None => String::new(),
        Some(reason) => format!(" ({})", shown(reason)),
    };
    format!("- {mark}{}{reason}\n", shown(&item.text))
}

/// Open, parked and the last done items.
fn listing(text: Option<&str>) -> String {
    let Some(text) = text else {
        return "There is no to-do list for this project yet.".to_string();
    };
    let lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let items = items(&lines);
    if items.is_empty() {
        return "The to-do list is empty.".to_string();
    }
    let mut out = String::new();
    let mut section = |heading: &str, wanted: &dyn Fn(&Item) -> bool, limit: usize| {
        let found: Vec<&Item> = items.iter().filter(|item| wanted(item)).collect();
        if found.is_empty() {
            return;
        }
        out += &format!("{heading} ({}):\n", found.len());
        for item in &found[found.len().saturating_sub(limit)..] {
            out += &line_of(item);
        }
    };
    section("Open", &|i| !i.done && i.parked.is_none(), usize::MAX);
    section("Parked", &|i| !i.done && i.parked.is_some(), usize::MAX);
    section("Done", &|i| i.done, DONE_SHOWN);
    out.trim_end().to_string()
}

/// The one item meant, of those the action can be done to.
fn choose<'a>(
    items: &'a [Item],
    wanted: &str,
    fits: impl Fn(&Item) -> bool,
    unfit: &str,
) -> Result<&'a Item, String> {
    let wanted = wanted.trim().to_lowercase();
    let matching = |fitting: bool| -> Vec<&'a Item> {
        let pool = items.iter().filter(|item| !fitting || fits(item));
        let exact: Vec<&Item> = pool
            .clone()
            .filter(|item| item.text.to_lowercase() == wanted)
            .collect();
        match exact.is_empty() {
            true => pool
                .filter(|item| item.text.to_lowercase().contains(&wanted))
                .collect(),
            false => exact,
        }
    };
    let list = |items: &mut dyn Iterator<Item = &Item>| items.map(line_of).collect::<String>();
    match matching(true)[..] {
        [one] => Ok(one),
        [] => match matching(false)[..] {
            [] => Err(format!(
                "Nothing changed: no to-do item matches. The items are:\n{}",
                list(&mut items.iter())
            )),
            ref found => Err(format!(
                "Nothing changed: {unfit}:\n{}",
                list(&mut found.iter().copied())
            )),
        },
        ref several => Err(format!(
            "Nothing changed: several items match, so give more of the text:\n{}",
            list(&mut several.iter().copied())
        )),
    }
}

/// Puts a line in at `at`, ending as the file's lines do. A file that did not end with a
/// line end still does not.
fn insert(lines: &mut Vec<String>, at: usize, line: &str, end: &str) {
    let mut line = format!("{line}{end}");
    if let Some(before) = at.checked_sub(1).map(|n| &mut lines[n])
        && !before.ends_with('\n')
    {
        *before += end;
        line.truncate(line.len() - end.len());
    }
    lines.insert(at, line);
}

/// The text with the action done, and what to say of it.
fn apply(text: &str, action: &Action) -> Result<(String, String), String> {
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let items = items(&lines);
    let clean = |text: &str| {
        let text = one_line(text, MAX_ITEM);
        match text.is_empty() {
            true => Err("Nothing changed: there is no text.".to_string()),
            false => Ok(text),
        }
    };
    let open = |item: &Item| !item.done;
    let said = match action {
        Action::List => return Err("list changes nothing".to_string()),
        Action::Add(new) => {
            let new = clean(new)?;
            // With the other open items, or else at the end.
            let after = items.iter().rfind(|item| !item.done).map(|item| item.end);
            let at = after.unwrap_or(lines.len());
            // Not run into what is there when it is the first item.
            if items.is_empty() && lines.last().is_some_and(|l| !bare(l).trim().is_empty()) {
                // After a blank line, and ending as the file did.
                let ended = text.ends_with('\n');
                if !ended && let Some(last) = lines.last_mut() {
                    *last += end;
                }
                let last_end = if ended { end } else { "" };
                lines.extend([end.to_string(), format!("{OPEN}{new}{last_end}")]);
            } else {
                insert(&mut lines, at, &format!("{OPEN}{new}"), end);
            }
            format!("Added: {new}")
        }
        Action::Done(wanted) => {
            let item = choose(&items, wanted, open, "it is already done")?;
            lines[item.line] = lines[item.line].replacen(OPEN, DONE[0], 1);
            format!("Done: {}", shown(&item.text))
        }
        Action::Reopen(wanted) => {
            let item = choose(&items, wanted, |i| i.done, "it is not done")?;
            let line = &lines[item.line];
            let mark = DONE.iter().find(|mark| bare(line).starts_with(**mark));
            lines[item.line] = line.replacen(mark.unwrap_or(&DONE[0]), OPEN, 1);
            let parked = match item.parked {
                Some(_) => " (it is parked)",
                None => "",
            };
            format!("Reopened: {}{parked}", shown(&item.text))
        }
        Action::Edit { item: wanted, text } => {
            let item = choose(&items, wanted, |_| true, "nothing matches")?;
            let new = clean(text)?;
            let line = &lines[item.line];
            let start = line.len() - bare(line).len() + OPEN.len();
            let finish = line.trim_end_matches(['\r', '\n']).len();
            lines[item.line].replace_range(start..finish, &new);
            format!("Changed: {} -> {new}", shown(&item.text))
        }
        Action::Park {
            item: wanted,
            reason,
        } => {
            let fits = |i: &Item| !i.done && i.parked.is_none();
            let item = choose(&items, wanted, fits, "it is already parked, or done")?;
            let reason = one_line(reason, MAX_ITEM);
            let line = format!("  parked: {reason}");
            insert(&mut lines, item.line + 1, line.trim_end(), end);
            format!("Parked: {}", shown(&item.text))
        }
        Action::Unpark(wanted) => {
            let fits = |i: &Item| i.parked.is_some();
            let item = choose(&items, wanted, fits, "it is not parked")?;
            for at in (item.line + 1..item.end).rev() {
                if lines[at].trim_start().starts_with("parked:") {
                    lines.remove(at);
                }
            }
            format!("Unparked: {}", shown(&item.text))
        }
        Action::Drop(wanted) => {
            let item = choose(&items, wanted, |_| true, "nothing matches")?;
            let gone: String = lines.drain(item.line..item.end).collect();
            let gone = scrub(bare(&gone).replace("\r\n", "\n").trim_end());
            format!("Removed:\n{gone}")
        }
    };
    Ok((lines.concat(), said))
}

/// Where the project's folder is for Claude Code's own helpers and commands.
pub fn project_dir() -> Result<PathBuf, String> {
    paths::project_dir().map_err(|e| format!("the project folder is not known: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_made_meanwhile_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("todo.md");
        for start in [None, Some("- [ ] first\n")] {
            if let Some(start) = start {
                fs::write(&file, start).unwrap();
            }
            let mut theirs = Some("- [ ] theirs\n");
            let add = Action::Add("mine".to_string());
            change(&file, "demo", &add, &mut || {
                if let Some(text) = theirs.take() {
                    fs::write(&file, text).unwrap();
                }
            })
            .unwrap();
            assert_eq!(
                fs::read_to_string(&file).unwrap(),
                "- [ ] theirs\n- [ ] mine\n"
            );
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
            fs::remove_file(&file).unwrap();
        }
    }

    #[test]
    fn a_file_that_keeps_changing_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("todo.md");
        fs::write(&file, "").unwrap();
        let mut n = 0;
        let add = Action::Add("mine".to_string());
        let refused = change(&file, "demo", &add, &mut || {
            n += 1;
            fs::write(&file, "x".repeat(n)).unwrap();
        });
        assert!(refused.unwrap_err().contains("keeps changing"));
        assert!(!fs::read_to_string(&file).unwrap().contains("mine"));
    }
}
