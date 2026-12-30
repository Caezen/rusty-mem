//! Writes decisions, lessons, notes and chat summaries as Claude Code memory notes.

use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::notes::parse::parse;
use crate::scrub::scrub;
use crate::search::is_date;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteKind {
    Decision,
    Lesson,
    /// Something to remember that is neither.
    Note,
}

#[derive(Debug, Clone)]
pub struct NewNote {
    pub kind: NoteKind,
    pub title: String,
    pub description: String,
    pub body: String,
    pub why: String,
    pub how_to_apply: String,
    pub supersedes: Option<String>,
}

impl NoteKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NoteKind::Decision => "decision",
            NoteKind::Lesson => "lesson",
            NoteKind::Note => "note",
        }
    }
}

/// True if a file of this name may be a note of ours that says one fact; its header's
/// `source` says whether it is.
pub(crate) fn is_fact_name(name: &str) -> bool {
    ["decision-", "lesson-", "note-"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// A new chat file part is started when the last one is over this size.
const CHAT_LIMIT: u64 = 200 * 1024;
const MAX_SLUG: usize = 50;
const MAX_DESCRIPTION: usize = 300;
/// The most characters of a note's body, reason or advice.
const MAX_TEXT: usize = 4000;
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const ID_CHARS: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// Four random characters for a note's file name, so that two PCs do not choose the same.
pub fn new_id() -> String {
    // The standard library seeds this from the system's random numbers.
    let mut random = RandomState::new().build_hasher().finish();
    (0..4)
        .map(|_| {
            let c = ID_CHARS[(random % 36) as usize];
            random /= 36;
            char::from(c)
        })
        .collect()
}

/// The name of a note's file, without `.md`.
pub(crate) fn note_name(n: &NewNote, id: &str) -> String {
    let title = slug(&scrub(&n.title), "note");
    format!("{}-{title}-{id}", n.kind.as_str())
}

/// Writes one decision, lesson or note. A file that is already there is left as it is, and
/// reported as `AlreadyExists`.
pub fn write_note(
    dir: &Path,
    project: &str,
    n: &NewNote,
    at: &str,
    id: &str,
) -> io::Result<PathBuf> {
    if id.len() != 4 || !id.bytes().all(|b| ID_CHARS.contains(&b)) {
        return Err(invalid("a note ID is four letters or digits"));
    }
    let name = note_name(n, id);
    let mut description = one_line(&n.description, MAX_DESCRIPTION);
    if description.is_empty() {
        description = one_line(&n.title, MAX_DESCRIPTION);
    }
    let kind = match n.kind {
        NoteKind::Decision | NoteKind::Note => "project",
        NoteKind::Lesson => "feedback",
    };
    let mut text = header(&name, &description, kind, project, at);
    if let Some(old) = n.supersedes.as_deref().and_then(|old| ours(dir, old)) {
        text += &format!("  supersedes: {old}\n");
    }
    text += &format!("---\n\n{}\n", block(&n.body));
    let mut advice = String::new();
    for (label, value) in [("Why", &n.why), ("How to apply", &n.how_to_apply)] {
        let value = block(value);
        if !value.is_empty() {
            advice += &format!("**{label}:** {value}\n");
        }
    }
    if !advice.is_empty() {
        text += &format!("\n{advice}");
    }
    let path = dir.join(format!("{name}.md"));
    create(&path, text.as_bytes())?;
    Ok(path)
}

/// Adds a chat's summary to this PC's file for the month, unless `key` is already there.
pub fn append_chat(
    dir: &Path,
    project: &str,
    machine: &str,
    at: &str,
    title: &str,
    lines: &[String],
    key: &str,
) -> io::Result<PathBuf> {
    let date = at.get(..10).filter(|date| is_date(date));
    let (Some(date), Some(time)) = (date, at.get(11..16)) else {
        return Err(invalid("not a date and time"));
    };
    let (year, month) = (&date[..4], &date[5..7]);
    let machine = slug(machine, "pc");
    let key = chat_key(key);
    let marker = format!("<!-- rusty-mem:{key} -->");
    // Stored text must not pass for a marker.
    let safe = |text: &str| one_line(text, MAX_TEXT).replace("<!--", "<! --");
    let mut entry = format!("\n## {date} {time} {}\n", safe(title));
    for line in lines {
        entry += &format!("- {}\n", safe(line));
    }
    // Which project the entry is about, for a memory folder that several share.
    entry += &format!("<!-- project: {} -->\n{marker}\n", safe(project));

    let stem = format!("chats-{year}-{month}-{machine}");
    let part = |n: u32| match n {
        1 => (stem.clone(), dir.join(format!("{stem}.md"))),
        n => (format!("{stem}-{n}"), dir.join(format!("{stem}-{n}.md"))),
    };
    // The last part that is ours and has room, and where a new one would go.
    let mut open = None;
    let mut n = 1;
    loop {
        let (_, path) = part(n);
        let found = match fs::read(&path) {
            Ok(found) => found,
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        };
        let text = String::from_utf8_lossy(&found);
        if parse(&stem, &text).source == "rusty-mem" {
            if text.lines().any(|line| line.trim_end() == marker) {
                return Ok(path);
            }
            let room = found.len() as u64 <= CHAT_LIMIT;
            open = room.then_some((path, found));
        }
        n += 1;
    }
    let path = match open {
        Some((path, mut text)) => {
            // Line endings stay as they are, so that git sees only what was added.
            let end = if text.windows(2).any(|pair| pair == b"\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            if !text.ends_with(b"\n") {
                text.extend_from_slice(end.as_bytes());
            }
            text.extend_from_slice(entry.replace('\n', end).as_bytes());
            replace(&path, &text)?;
            path
        }
        None => {
            let (name, path) = part(n);
            let month = MONTHS[month.parse::<usize>().unwrap_or(1) - 1];
            let description = format!("Chat summaries, {month} {year}, from {machine}");
            let mut text = header(&name, &description, "project", project, at);
            text += "---\n";
            text += &entry;
            create(&path, text.as_bytes())?;
            path
        }
    };
    Ok(path)
}

/// A chat entry's key as its marker has it.
pub(crate) fn chat_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric() || ":_-".contains(*c))
        .collect()
}

/// A chat file without the entries whose keys are wanted gone, and how many went. An entry
/// runs from the blank line before its dated heading to its marker; every other byte is
/// kept.
pub(crate) fn without_entries(text: &str, wanted: impl Fn(&str) -> bool) -> (String, usize) {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut kept = vec![true; lines.len()];
    let (mut heading, mut count) = (None, 0);
    for (at, line) in lines.iter().enumerate() {
        let dated = line.strip_prefix("## ").and_then(|rest| rest.get(..10));
        if dated.is_some_and(is_date) {
            heading = Some(at);
        }
        let marked = line
            .trim_end()
            .strip_prefix("<!-- rusty-mem:")
            .and_then(|rest| rest.strip_suffix(" -->"));
        let Some(key) = marked else {
            continue;
        };
        if let Some(start) = heading.take()
            && wanted(key)
        {
            let blank = start > 0 && lines[start - 1].trim().is_empty();
            kept[start - usize::from(blank)..=at].fill(false);
            count += 1;
        }
    }
    let text = lines.iter().zip(kept).filter(|(_, kept)| *kept);
    (text.map(|(line, _)| *line).collect(), count)
}

/// This PC's name as it appears in chat file names.
pub fn machine(config: &Config) -> String {
    let name = config.machine_name.clone().or_else(computer_name);
    // A full host name ends in its network.
    let name = name.unwrap_or_default();
    slug(name.split('.').next().unwrap_or_default(), "pc")
}

#[cfg(windows)]
fn computer_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

#[cfg(unix)]
fn computer_name() -> Option<String> {
    unsafe extern "C" {
        fn gethostname(name: *mut u8, len: usize) -> i32;
    }
    let mut name = [0u8; 256];
    // SAFETY: the buffer is as long as it is said to be.
    if unsafe { gethostname(name.as_mut_ptr(), name.len()) } != 0 {
        return None;
    }
    let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
    Some(String::from_utf8_lossy(&name[..end]).into_owned())
}

/// Lower-case ASCII letters and digits joined by single hyphens.
fn slug(text: &str, empty: &str) -> String {
    let mut slug = String::new();
    for word in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        if word.is_empty() {
            continue;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug += &word.to_ascii_lowercase();
        if slug.len() >= MAX_SLUG {
            break;
        }
    }
    slug.truncate(MAX_SLUG);
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() { empty } else { slug }.to_string()
}

/// Scrubbed, on one line, and at most `limit` characters.
pub(crate) fn one_line(text: &str, limit: usize) -> String {
    let flat: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    shorten(scrub(&flat.join(" ")), limit)
}

/// Scrubbed text of several lines.
fn block(text: &str) -> String {
    shorten(scrub(&text.replace("\r\n", "\n")), MAX_TEXT)
        .trim()
        .to_string()
}

fn shorten(mut text: String, limit: usize) -> String {
    if let Some((end, _)) = text.char_indices().nth(limit) {
        text.truncate(end);
    }
    text
}

/// The header up to the last line of `metadata`. A JSON string is a quoted YAML one.
fn header(name: &str, description: &str, kind: &str, project: &str, at: &str) -> String {
    let quoted = |text: &str| serde_json::Value::from(text).to_string();
    format!(
        "---\nname: {name}\ndescription: {}\nmetadata:\n  type: {kind}\n  source: rusty-mem\n  \
         project: {}\n  created: {at}\n",
        quoted(description),
        quoted(&one_line(project, MAX_DESCRIPTION)),
    )
}

/// The name of the decision, lesson or note of ours that `written` means, if there is one.
pub(crate) fn ours(dir: &Path, written: &str) -> Option<String> {
    let name = written.trim().trim_end_matches(".md");
    let plain = name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !plain || !is_fact_name(name) {
        return None;
    }
    let text = fs::read_to_string(dir.join(format!("{name}.md"))).ok()?;
    (parse(name, &text).source == "rusty-mem").then(|| name.to_string())
}

/// A file beside `path`, holding `bytes`, that is not yet a note.
pub(crate) fn temporary(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let temp = path.with_file_name(format!(".rusty-mem-{}.tmp", new_id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    Ok(temp)
}

/// Puts a new file in place whole, never over another.
pub(crate) fn create(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = temporary(path, bytes)?;
    // Unlike a rename, a hard link cannot replace a file.
    let done = fs::hard_link(&temp, path).or_else(|e| {
        if e.kind() == ErrorKind::AlreadyExists {
            Err(e)
        // Not every file system has hard links.
        } else if path.symlink_metadata().is_ok() {
            Err(ErrorKind::AlreadyExists.into())
        } else {
            fs::rename(&temp, path)
        }
    });
    let _ = fs::remove_file(&temp);
    done
}

/// Puts a new version of one of our own files in place whole.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // A linked file stays a link.
    let path = fs::canonicalize(path)?;
    let temp = temporary(&path, bytes)?;
    #[cfg(unix)]
    let _ = fs::metadata(&path).and_then(|old| fs::set_permissions(&temp, old.permissions()));
    let done = fs::rename(&temp, &path);
    if done.is_err() {
        let _ = fs::remove_file(&temp);
    }
    done
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, why)
}

#[cfg(test)]
mod tests;
