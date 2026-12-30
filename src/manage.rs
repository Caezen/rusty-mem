//! The commands that look after what is remembered: `list`, `show`, `edit` and `delete`.
//! Only the user runs them; none is offered to Claude.

use std::env;
use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use crate::note_writer::{create, is_fact_name, new_id, replace};
use crate::notes;
use crate::notes::parse::parse;
use crate::paths::{create_private_dir, private_file};
use crate::scrub::scrub;
use crate::search::{self, Query};
use crate::store::Store;

mod delete;
mod files;
mod plan;
pub use delete::{Target, delete};
pub(crate) use delete::{apply_deleted, same_database};
use files::{memory_folders, own_note};

/// An editor gone sooner than this, with nothing changed, has most likely only handed the
/// file to a window of its own.
const MOMENT: Duration = Duration::from_secs(3);
/// The most items `show` puts on either side of one.
const MAX_AROUND: usize = 50;

/// `false` for a command that has said why it did not do all it was asked.
pub type Outcome = Result<bool, Box<dyn Error>>;

/// The database, with the index of notes brought up to date.
fn open(data_dir: &Path) -> rusqlite::Result<Store> {
    let mut store = Store::open(data_dir)?;
    for problem in notes::refresh_configured(&mut store, data_dir) {
        eprintln!("rusty-mem: {problem}");
    }
    Ok(store)
}

/// The newest items, shown as search results are.
pub fn list(data_dir: &Path, query: &Query, json: bool) -> Outcome {
    let store = open(data_dir)?;
    let unknown = match &query.project {
        Some(name) => search::unknown_project(&store, name)?,
        None => None,
    };
    let hits = search::recent(&store, query)?;
    if json {
        if let Some(unknown) = unknown {
            eprintln!("rusty-mem: {unknown}");
        }
        println!("{:#}", search::to_json(&hits));
    } else {
        match unknown {
            Some(unknown) => println!("{unknown}"),
            None => print!("{}", search::list(&hits)),
        }
    }
    Ok(true)
}

/// What happened around an item: the ID in the query's words, or their best match.
pub fn timeline(
    data_dir: &Path,
    query: &Query,
    (before, after): (usize, usize),
    json: bool,
) -> Outcome {
    let store = open(data_dir)?;
    if let Some(name) = &query.project
        && let Some(unknown) = search::unknown_project(&store, name)?
    {
        eprintln!("rusty-mem: {unknown}");
        return Ok(false);
    }
    let id = match query.text.parse() {
        Ok(id) => Some(id),
        Err(_) => search::anchor_for(&store, query)?,
    };
    let found = match id {
        Some(id) => search::timeline(&store, id, &query.kinds, before, after)?,
        None => None,
    };
    let Some(found) = found else {
        eprintln!("rusty-mem: Nothing found.");
        return Ok(false);
    };
    if let Some(name) = &query.project
        && !search::project_holds(&store, name, found.anchor.id)?
    {
        let (id, project) = (found.anchor.id, &found.anchor.project);
        eprintln!("rusty-mem: {id} is in the project {project}, not {name}.");
        return Ok(false);
    }
    if json {
        let all = found
            .before
            .iter()
            .chain([&found.anchor])
            .chain(&found.after);
        let hits = all.map(|hit| {
            let mut value = search::to_json(std::slice::from_ref(hit))[0].take();
            value["anchor"] = json!(hit.id == found.anchor.id);
            value
        });
        println!("{:#}", hits.collect::<Value>());
    } else {
        print!("{}", search::timeline_text(&found));
    }
    Ok(true)
}

/// Items in full.
pub fn show(data_dir: &Path, ids: &[i64], around: usize, json: bool) -> Outcome {
    let store = open(data_dir)?;
    let items = search::get(&store, ids, around.min(MAX_AROUND))?;
    let mut shown = Vec::new();
    for item in &items {
        let file = note_path(store.conn(), item.hit.id)?.map(|path| real_name(&path));
        if json {
            let mut value = search::to_json(std::slice::from_ref(&item.hit))[0].take();
            value["text"] = json!(item.text);
            value["file"] = json!(file);
            value["before"] = search::to_json(&item.before);
            value["after"] = search::to_json(&item.after);
            shown.push(value);
        } else {
            println!("{}", search::full(item, file.as_deref()));
        }
    }
    if json {
        println!("{:#}", Value::from(shown));
    }
    let mut all = true;
    for id in ids {
        if items.iter().all(|item| item.hit.id != *id) {
            eprintln!("rusty-mem: No item has the ID {id}.");
            all = false;
        }
    }
    Ok(all)
}

/// The file of the note with this ID, as the index has it.
fn note_path(conn: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT n.path FROM docs d JOIN notes n ON n.id = d.src_id
         WHERE d.id = ?1 AND d.src = 'note'",
        [id],
        |r| r.get(0),
    )
    .optional()
}

/// A path as a person would write it: the index keeps it in lower case on Windows.
fn real_name(stored: &str) -> String {
    match fs::canonicalize(stored) {
        Ok(path) => {
            let path = path.to_string_lossy();
            path.strip_prefix(r"\\?\").unwrap_or(&path).to_string()
        }
        Err(_) => stored.to_string(),
    }
}

/// Opens a decision, lesson or saved note in an editor and saves what comes back.
pub fn edit(data_dir: &Path, id: i64) -> Outcome {
    let mut store = open(data_dir)?;
    let kind: Option<String> = store
        .conn()
        .query_row("SELECT kind FROM docs WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    let kind = kind.ok_or_else(|| format!("No item has the ID {id}."))?;
    let only = "Only decisions, lessons and saved notes can be edited";
    let refused = || format!("{only}; {id} is a {kind}.");
    if !["decision", "lesson", "note"].contains(&kind.as_str()) {
        return Err(refused().into());
    }
    let path = note_path(store.conn(), id)?.ok_or_else(refused)?;
    // Hand-written notes are of the kind `note` too.
    let name = Path::new(&path).file_name().unwrap_or_default();
    if !is_fact_name(&name.to_string_lossy()) {
        return Err(refused().into());
    }
    let path = own_note(&memory_folders(store.conn(), data_dir)?, Path::new(&path))?;
    let original = fs::read(&path)?;
    std::str::from_utf8(&original).map_err(|_| "the note is not UTF-8 text")?;

    // A copy is edited, so that the note changes only once, scrubbed and whole.
    let work = data_dir.join(format!("edit-{}", new_id()));
    create_private_dir(&work)?;
    let copy = work.join(path.file_name().unwrap_or_default());
    io::Write::write_all(
        &mut private_file().create_new(true).write(true).open(&copy)?,
        &original,
    )?;
    let started = Instant::now();
    let ran = run_editor(&copy);
    let quick = started.elapsed() < MOMENT;
    let edited = fs::read_to_string(&copy);
    let kept = |why: String| format!("{why} Your copy is kept in {}", copy.display());
    if edited
        .as_ref()
        .is_ok_and(|text| text.as_bytes() == original)
    {
        // Left as it is if the editor may still have it open.
        if ran.is_ok() && quick {
            let why = "The editor returned at once, so nothing was saved. If it opens a \
                       window of its own, give it its waiting option, as in `code --wait`.";
            return Err(kept(why.to_string()).into());
        }
        let _ = fs::remove_dir_all(&work);
        ran?;
        println!("Nothing was changed.");
        return Ok(true);
    }
    // Scrubbed at once: the copy stays if the note cannot be saved.
    let text = edited.map(|edited| scrub(&edited));
    if let Ok(text) = &text {
        fs::write(&copy, text)?;
    }
    if let Err(e) = ran {
        return Err(kept(format!("{e}; the note is unchanged.")).into());
    }
    let text = text.map_err(|e| kept(format!("The edited copy cannot be read: {e}.")))?;
    if fs::read(&path).ok().as_ref() != Some(&original) {
        let why = "The note changed on disk while it was open, so it was not saved.";
        return Err(kept(why.to_string()).into());
    }
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let note = parse(&stem, &text);
    let broken = note.source != "rusty-mem" || note.description.is_empty();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Not `.md`, so that nothing takes it for a note.
    let mut backup = path.with_file_name(format!("{name}.original"));
    let save = |backup: &mut PathBuf| -> io::Result<()> {
        if broken {
            if backup.exists() {
                *backup = path.with_file_name(format!("{name}.{}.original", new_id()));
            }
            let was = String::from_utf8_lossy(&original);
            create(backup, scrub(&was).as_bytes())?;
        }
        replace(&path, text.as_bytes()).inspect_err(|_| {
            if broken {
                let _ = fs::remove_file(backup);
            }
        })
    };
    save(&mut backup).map_err(|e| kept(format!("The note could not be saved: {e}.")))?;
    let _ = fs::remove_dir_all(&work);
    notes::refresh_configured(&mut store, data_dir);
    if broken {
        println!(
            "Saved, but the header is broken: it needs a closing `---`, a description and \
             `source: rusty-mem`. The note as it was is kept in {}",
            real_name(&backup.to_string_lossy())
        );
        return Ok(false);
    }
    println!("Saved {}", real_name(&path.to_string_lossy()));
    Ok(true)
}

/// Runs `VISUAL`, `EDITOR` or the platform's editor on a file and waits for it.
fn run_editor(file: &Path) -> Result<(), Box<dyn Error>> {
    let set = ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|name| env::var(name).ok().filter(|value| !value.trim().is_empty()));
    let line = set.unwrap_or_else(|| if cfg!(windows) { "notepad" } else { "vi" }.to_string());
    let mut words = if Path::new(&line).is_file() {
        vec![line]
    } else {
        words(&line)
    };
    if words.is_empty() {
        return Err("the editor setting is empty".into());
    }
    let program = words.remove(0);
    let status = Command::new(program_path(&program))
        .args(words)
        .arg(file)
        .status()
        .map_err(|e| format!("the editor {program} could not be run: {e}"))?;
    if !status.success() {
        return Err(format!("the editor {program} failed ({status})").into());
    }
    Ok(())
}

/// A command line's words. Quotes keep spaces together; a backslash is part of a path.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// Windows runs only `.exe` files by their bare names; editors are often batch files.
fn program_path(program: &str) -> PathBuf {
    let bare = Path::new(program).extension().is_none() && !program.contains(['/', '\\']);
    if !(cfg!(windows) && bare) {
        return program.into();
    }
    env::var_os("PATH")
        .iter()
        .flat_map(env::split_paths)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| ["exe", "cmd", "bat"].map(|end| dir.join(format!("{program}.{end}"))))
        .find(|path| path.is_file())
        .unwrap_or_else(|| program.into())
}
