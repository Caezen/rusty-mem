//! The project's to-do list, `todo.md` in its memory folder. It is written by hand and by
//! other tools and synced between PCs, so only the lines concerned are changed, and every
//! other byte is kept.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::config;
use crate::note_writer::{create, one_line, temporary};
use crate::paths::{self, create_private_dir, lock};
use crate::private;
use crate::project::{identify_in, memory_dir, notes_dir};
use crate::scrub::scrub;

pub mod cli;
mod items;

use items::{Item, bare, items, only_changed};
pub(crate) use items::{fences, parked_reason};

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
    /// What of the caller's own words the action writes into the list.
    fn written(&self) -> Option<&str> {
        match self {
            Action::Add(text) | Action::Edit { text, .. } => Some(text),
            Action::Park { reason, .. } => Some(reason),
            _ => None,
        }
    }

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
        let unread = projects
            .parent()
            .is_some_and(|claude| config::claude_only(claude).settings_unread);
        if unread {
            return Err(
                "Claude Code's settings.json cannot be read, so it is not known where the \
                 list is."
                    .to_string(),
            );
        }
        let file = memory_dir(&projects, &project).map(|dir| dir.join("todo.md"));
        let text = match &file {
            Some(file) => read(file)?,
            None => None,
        };
        return Ok(listing(text.as_deref()));
    }
    let config = config::load_for(data_dir, Some(&projects));
    if config.exclude.unknown {
        return Err(format!(
            "Not changed: what config.json excludes is not known, so nothing is written. {}",
            config.problems.join("; ")
        ));
    }
    if config.exclude.folder(cwd) {
        return Err("Not changed: this project's folder is excluded in config.json.".to_string());
    }
    let dir = notes_dir(&projects, &project)
        .map_err(|e| format!("not changed: {e}"))?
        .ok_or("Not changed: there is no memory folder for this project.")?;
    let failed = |e: io::Error| format!("not changed: {e}");
    // One of our own at a time; others are noticed by reading again before writing.
    create_private_dir(data_dir).map_err(failed)?;
    let _lock = lock(&data_dir.join("todo.lock")).map_err(failed)?;
    let mut said = change(&dir.join("todo.md"), &project.name, action, &mut || {})?;
    if action
        .written()
        .is_some_and(|text| private::hide(text) != text)
    {
        said += " Private text was left out.";
    }
    Ok(said)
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

/// The one item meant, of those the action can be done to, and whether others have the same
/// text. Items with exactly what is wanted are the only ones looked at, if there are any.
fn choose<'a>(
    items: &'a [Item],
    wanted: &str,
    fits: impl Fn(&Item) -> bool,
    unfit: &str,
) -> Result<(&'a Item, &'static str), String> {
    let wanted = wanted.trim().to_lowercase();
    let text = |item: &Item| item.text.to_lowercase();
    let mut pool: Vec<&Item> = items.iter().filter(|item| text(item) == wanted).collect();
    if pool.is_empty() {
        pool = items
            .iter()
            .filter(|item| text(item).contains(&wanted))
            .collect();
    }
    let list = |items: &[&Item]| items.iter().map(|item| line_of(item)).collect::<String>();
    let fitting: Vec<&Item> = pool.iter().copied().filter(|item| fits(item)).collect();
    match fitting[..] {
        [] if pool.is_empty() => Err(format!(
            "Nothing changed: no to-do item matches. The items are:\n{}",
            list(&items.iter().collect::<Vec<_>>())
        )),
        [] => Err(format!("Nothing changed: {unfit}:\n{}", list(&pool))),
        [one] => Ok((one, "")),
        [first, ref rest @ ..] if rest.iter().all(|item| text(item) == text(first)) => Ok((
            first,
            " (more than one item has this text; the first was used)",
        )),
        _ => Err(format!(
            "Nothing changed: several items match, so give more of the text:\n{}",
            list(&fitting)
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
    // Kept at the very start, whatever is put in or taken out there.
    let (mark, text) = match text.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", text),
    };
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let original = lines.clone();
    let items = items(&lines);
    // Hidden before anything is cut, so that no cut can leave the inside behind.
    let clean = |text: &str| {
        let shown = private::hide(text);
        if !text.is_empty() && private::nothing_left(&shown) {
            return Err("Nothing changed: nothing is left once private text is out.".to_string());
        }
        let text = one_line(&shown, MAX_ITEM);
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
            let unclosed = fences(lines.iter().map(String::as_str)).open;
            if let Some(fence) = unclosed.filter(|fence| at > *fence) {
                // Before a code block that is left open, not in it.
                let mut put = vec![format!("{OPEN}{new}{end}"), end.to_string()];
                if fence > 0 && !lines[fence - 1].trim().is_empty() {
                    put.insert(0, end.to_string());
                }
                lines.splice(fence..fence, put);
            } else if items.is_empty() && lines.last().is_some_and(|l| !l.trim().is_empty()) {
                // Not run into what is there when it is the first item.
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
            let (item, same) = choose(&items, wanted, open, "it is already done")?;
            lines[item.line] = lines[item.line].replacen(OPEN, DONE[0], 1);
            format!("Done: {}{same}", shown(&item.text))
        }
        Action::Reopen(wanted) => {
            let (item, same) = choose(&items, wanted, |i| i.done, "it is not done")?;
            let line = &lines[item.line];
            let mark = DONE.iter().find(|mark| bare(line).starts_with(**mark));
            lines[item.line] = line.replacen(mark.unwrap_or(&DONE[0]), OPEN, 1);
            let parked = match item.parked {
                Some(_) => " (it is parked)",
                None => "",
            };
            format!("Reopened: {}{parked}{same}", shown(&item.text))
        }
        Action::Edit { item: wanted, text } => {
            let (item, same) = choose(&items, wanted, |_| true, "nothing matches")?;
            let new = clean(text)?;
            let line = &lines[item.line];
            let start = line.len() - bare(line).len() + OPEN.len();
            let finish = line.trim_end_matches(['\r', '\n']).len();
            lines[item.line].replace_range(start..finish, &new);
            format!("Changed: {} -> {new}{same}", shown(&item.text))
        }
        Action::Park {
            item: wanted,
            reason,
        } => {
            let fits = |i: &Item| !i.done && i.parked.is_none();
            let (item, same) = choose(&items, wanted, fits, "it is already parked, or done")?;
            // A reason that is all private is left empty.
            let reason = clean(reason).unwrap_or_default();
            let line = format!("  parked: {reason}");
            insert(&mut lines, item.line + 1, line.trim_end(), end);
            format!("Parked: {}{same}", shown(&item.text))
        }
        Action::Unpark(wanted) => {
            let fits = |i: &Item| i.parked.is_some();
            let (item, same) = choose(&items, wanted, fits, "it is not parked")?;
            for &at in item.parked_at.iter().rev() {
                lines.remove(at);
            }
            format!("Unparked: {}{same}", shown(&item.text))
        }
        Action::Drop(wanted) => {
            let (item, same) = choose(&items, wanted, |_| true, "nothing matches")?;
            let gone: String = lines.drain(item.line..item.end).collect();
            let gone = scrub(gone.replace("\r\n", "\n").trim_end());
            format!("Removed{same}:\n{gone}")
        }
    };
    // A change to one item must leave the others as they read, or the file is left alone.
    let (gone, new) = match action {
        Action::Add(_) => (0, 1),
        Action::Drop(_) => (1, 0),
        _ => (1, 1),
    };
    let mut kept = only_changed(&items, &lines, gone, new);
    if let Action::Add(text) = action
        && !kept
    {
        // At the very end it may still hide nothing.
        lines = original;
        let at = lines.len();
        insert(&mut lines, at, &format!("{OPEN}{}", clean(text)?), end);
        kept = only_changed(&items, &lines, gone, new);
    }
    if !kept {
        return Err(
            "Nothing changed: a code block in the list is not laid out cleanly, so this would \
             change how other items are read. Edit todo.md by hand."
                .to_string(),
        );
    }
    Ok((format!("{mark}{}", lines.concat()), said))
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
