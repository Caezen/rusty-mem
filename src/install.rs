//! Switches Rusty-Mem on and off in Claude Code: a copy of the program in a fixed place,
//! hooks in `settings.json` and the MCP server, registered through the `claude` command.

use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::capture::{baseline, skip_existing};
use crate::config::{self, NO_MODEL};
use crate::store::Store;
use crate::{backup, paths, summary};

mod program;
mod record;
pub mod server;
pub mod settings;
use record::Record;
use settings::Settings;

/// What `uninstall --delete-data` removes from the data folder. Nothing else is touched:
/// the folder may have been put anywhere.
const DATA: [&str; 9] = [
    "rusty-mem.db",
    "rusty-mem.db-wal",
    "rusty-mem.db-shm",
    "rusty-mem.log",
    "config.json",
    "summarise.lock",
    "todo.lock",
    backup::LOCK,
    record::FILE,
];

#[derive(Default)]
pub struct Options {
    /// The model that writes summaries, or `none`.
    pub model: Option<String>,
    pub dry_run: bool,
}

/// Whether this can be given to `--model`.
pub fn is_model(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('-') && !name.chars().any(char::is_whitespace)
}

/// Where everything is.
struct Places {
    data: PathBuf,
    claude: PathBuf,
    projects: PathBuf,
    program: PathBuf,
}

fn places() -> Result<Places, String> {
    if let Some(name) = paths::relative_folder() {
        return Err(format!("{name} is not a full path; nothing was changed"));
    }
    let found = |folder: Option<PathBuf>, what: &str| folder.ok_or(format!("no {what} folder"));
    Ok(Places {
        data: found(paths::data_dir(), "data")?,
        claude: found(paths::claude_dir(), "Claude Code")?,
        projects: found(paths::projects_dir(), "projects")?,
        program: found(paths::bin_dir(), "program")?.join(program::name()),
    })
}

/// False if the MCP server could not be registered; everything else is then in place.
pub fn install(options: &Options) -> Result<bool, String> {
    let places = places()?;
    let command = places.program.to_string_lossy().into_owned();
    // Everything that could refuse is checked before anything is changed.
    server::check_version(&places.data)?;
    let found = Settings::read(&places.claude)?;
    let was_on = !found.ours().is_empty();
    let file_history = !config::load_for(&places.data, None).file_history_off;
    let mut wanted = found.clone();
    wanted.add_hooks(&command, file_history);
    let model = match &options.model {
        Some(name) => set_model(&places.data, name)?,
        None => None,
    };
    let mut record = Record::read(&places.data)?;
    let source = env::current_exe().map_err(|e| format!("this program cannot be found: {e}"))?;
    let copy = !program::same(&source, &places.program);
    let register = !server::entry()
        .flatten()
        .is_some_and(|entry| server::runs(&entry, &places.program));

    let mut changes = Vec::new();
    if copy {
        changes.push(format!("Copy the program to {command}"));
    }
    if let Some((file, _)) = &model {
        let name = options.model.as_deref().unwrap_or_default();
        changes.push(format!("Set the model to {name} in {}", file.display()));
    }
    if wanted.changed() {
        changes.push(format!(
            "Add the hooks {} to {}",
            settings::events(file_history).join(", "),
            wanted.path.display()
        ));
    }
    if options.dry_run {
        if register {
            changes.push("Register the MCP server rusty-mem for your user".to_string());
        }
        list("Would change", &changes);
        return Ok(true);
    }

    // The slow work first, so that `settings.json` is read and written close together.
    let folder = places.program.parent().unwrap_or(Path::new(""));
    if !folder.exists() {
        record.made_folder = Some(folder.to_path_buf());
    }
    if copy {
        program::copy(&source, &places.program)?;
    } else {
        program::clean(&places.program);
    }
    if let Some((file, text)) = &model {
        settings::replace(file, text.as_bytes())?;
    }
    // Before the hooks are there, so that the first chat afterwards is captured in full.
    let marked = |e: rusqlite::Error| format!("the database cannot be set up: {e}");
    fs::create_dir_all(&places.projects)
        .map_err(|e| format!("{}: {e}", places.projects.display()))?;
    let mut store = Store::open(&places.data).map_err(marked)?;
    // Hooks put back by hand after an uninstall are not on: the record of it still stands.
    let uninstalled = summary::uninstalled(store.conn(), &places.projects).map_err(marked)?;
    if was_on && !uninstalled {
        baseline(&mut store, &places.projects).map_err(marked)?;
    } else {
        // Nothing said while it was off is captured, or sent to a model.
        skip_existing(&mut store, &places.projects).map_err(marked)?;
        summary::turned_on(&mut store, &places.projects).map_err(marked)?;
    }
    record.add(&places.claude);
    record.save(&places.data)?;
    let written = settings::edit(&places.claude, |settings| {
        settings.add_hooks(&command, file_history)
    })?;
    if let Some(backup) = written.backup {
        changes.push(format!("Keep the old settings as {}", backup.display()));
    }

    let mut done = true;
    if register {
        match server::register(&places.data, &command) {
            Ok(()) => changes.push("Register the MCP server rusty-mem for your user".to_string()),
            Err(why) => {
                eprintln!("rusty-mem: the MCP server was not registered: {why}");
                eprintln!("Run this yourself:");
                eprintln!("  claude mcp add --scope user rusty-mem -- \"{command}\" mcp");
                done = false;
            }
        }
    }
    list("Changed", &changes);
    report(&places, &command);
    if Settings::read(&places.claude).is_ok_and(|settings| settings.hooks_disabled()) {
        println!(
            "Warning: disableAllHooks is true in settings.json, so Claude Code runs no hooks \
             and nothing will be captured until you remove it."
        );
    }
    Ok(done)
}

fn list(heading: &str, changes: &[String]) {
    if changes.is_empty() {
        println!("Nothing to change.");
        return;
    }
    println!("{heading}:");
    for change in changes {
        println!("  {change}");
    }
}

/// Where things are, where chats go and how to undo it all.
fn report(places: &Places, command: &str) {
    let config = config::load_for(&places.data, Some(&places.projects));
    for problem in &config.problems {
        println!("{problem}");
    }
    println!("Your data is in {}.", places.data.display());
    match config.model() {
        _ if config.exclude.unknown => {
            println!("Nothing is captured or summarised while config.json cannot be understood.");
        }
        NO_MODEL => println!("Summaries are off, so no chat is sent to a model."),
        model => {
            println!(
                "What is said in a chat, with secrets removed, is sent to the {model} model \
                 through `claude` to be summarised when the chat ends or compacts."
            );
            if !config.as_it_goes_off {
                println!(
                    "Any chat open for over about 15 minutes with work in it is also sent, in \
                     parts, while it is open. \"as_it_goes\": false in config.json stops that."
                );
            }
            println!("`install --model none` stops all of it.");
        }
    }
    if let Some(warning) = billing() {
        println!("{warning}");
    }
    if cfg!(windows) {
        // PowerShell runs a quoted path only after `&`, which cmd does not take.
        let quoted = command.replace('\'', "''");
        println!("To undo, in PowerShell: & '{quoted}' uninstall");
        println!("                in cmd: \"{command}\" uninstall");
    } else {
        println!("To undo: \"{command}\" uninstall");
    }
}

/// What to say if summaries may be paid for by an API key.
pub fn billing() -> Option<&'static str> {
    env::var_os("ANTHROPIC_API_KEY")
        .filter(|key| !key.is_empty())
        .map(|_| "ANTHROPIC_API_KEY is set, so summaries may be billed to that key.")
}

/// `config.json` with the model set and its other settings kept; `None` if it says so
/// already.
fn set_model(data: &Path, model: &str) -> Result<Option<(PathBuf, String)>, String> {
    let file = data.join("config.json");
    let mut value = match fs::read(&file) {
        Ok(bytes) => {
            let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
            serde_json::from_slice::<Value>(bytes)
                .ok()
                .filter(Value::is_object)
                .ok_or(format!(
                    "{}: not a JSON object; left as it is",
                    file.display()
                ))?
        }
        Err(e) if e.kind() == ErrorKind::NotFound => json!({}),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    if value["model"] == model {
        return Ok(None);
    }
    value["model"] = json!(model);
    Ok(Some((file, format!("{value:#}\n"))))
}

/// False if something is left for the user to do.
pub fn uninstall(delete_data: bool) -> Result<bool, String> {
    let places = places()?;
    // Read first: hooks that cannot be removed must not be left without their program.
    Settings::read(&places.claude)?;
    let mut record = Record::read(&places.data)?;
    let others = record.others(&places.claude);
    let named: Vec<String> = others.iter().map(|p| p.display().to_string()).collect();
    let named = named.join(", ");
    if delete_data && !others.is_empty() {
        return Err(format!(
            "the data is still used by the Claude Code profile in {named}; nothing was \
             changed. Uninstall there first, or leave out --delete-data."
        ));
    }
    let mut changes = Vec::new();
    let written = settings::edit(&places.claude, Settings::remove_hooks)?;
    if let Some(backup) = written.backup {
        changes.push(format!("Keep the old settings as {}", backup.display()));
    }
    if written.changed {
        let file = places.claude.join("settings.json");
        changes.push(format!("Remove the hooks from {}", file.display()));
    }
    // What chats still open have running is told to capture and send no more, before any
    // data goes.
    if places.data.join("rusty-mem.db").is_file()
        && let Err(e) = Store::open(&places.data)
            .and_then(|mut store| summary::turned_off(&mut store, &places.projects))
    {
        eprintln!("rusty-mem: chats still open may be captured until they close: {e}");
    }
    let mut done = remove_server(&places.data, &mut changes);

    record.remove(&places.claude);
    if others.is_empty() {
        done &= remove_program(&places, &record, &mut changes);
    } else {
        println!("The program is kept: the Claude Code profile in {named} still uses it.");
    }
    if delete_data {
        match delete(&places.data) {
            Ok(true) => changes.push(format!("Delete the data in {}", places.data.display())),
            Ok(false) => {}
            Err(why) => {
                eprintln!("rusty-mem: not all of the data was deleted: {why}");
                done = false;
            }
        }
    } else if places.data.join(record::FILE).exists() {
        record.save(&places.data)?;
    }
    list("Changed", &changes);
    if !delete_data && places.data.exists() {
        println!("Your data is kept in {}.", places.data.display());
    }
    println!("Notes in Claude Code's memory folders are kept.");
    Ok(done)
}

/// Removes the MCP entry if it is ours; false if the user has to.
fn remove_server(data: &Path, changes: &mut Vec<String>) -> bool {
    let by_hand = |why: &str| {
        eprintln!("rusty-mem: the MCP server was not removed: {why}");
        eprintln!("Run this yourself:");
        eprintln!("  claude mcp remove --scope user rusty-mem");
        false
    };
    let entry = match server::entry() {
        None => return by_hand("Claude Code's .claude.json cannot be read"),
        Some(None) => return true,
        Some(Some(entry)) => entry,
    };
    let command = entry["command"].as_str().unwrap_or_default();
    if !settings::is_program(command) {
        println!("The MCP server rusty-mem is left: it runs {command}, which is not this.");
        return true;
    }
    match server::remove(data) {
        Ok(()) => {
            changes.push("Remove the MCP server rusty-mem".to_string());
            true
        }
        Err(why) => by_hand(&why),
    }
}

/// Removes the program, and its folder if `install` made it; false if it is still there.
fn remove_program(places: &Places, record: &Record, changes: &mut Vec<String>) -> bool {
    let removed = program::remove(&places.program);
    if removed.gone {
        changes.push(format!("Delete {}", places.program.display()));
    }
    for moved in &removed.moved {
        println!(
            "The program was running, so it could not be deleted. It was moved to {}, where \
             nothing runs it, and you can delete it.",
            moved.display()
        );
    }
    for why in &removed.left {
        eprintln!("rusty-mem: {why}");
    }
    let folder = places.program.parent().unwrap_or(Path::new(""));
    // Never the folder others put their programs in.
    let shared = paths::home_dir().is_some_and(|home| folder == home.join(".local/bin"));
    if record.made_folder.as_deref() == Some(folder) && !shared {
        // Only if empty.
        let _ = fs::remove_dir(folder);
    }
    removed.left.is_empty()
}

/// Deletes Rusty-Mem's own files, and the folder if that empties it; true if any went.
fn delete(data: &Path) -> Result<bool, String> {
    let mut any = false;
    let mut failed = Vec::new();
    let run = data.join("claude-run");
    if run.is_dir()
        && let Err(e) = fs::remove_dir_all(&run)
    {
        failed.push(format!("{}: {e}", run.display()));
    }
    // A copy being made or restored is waited for, so that none appears afterwards.
    let guard = match data.is_dir() {
        true => Some(backup::guard(data).map_err(|e| format!("{}: {e}", data.display()))?),
        false => None,
    };
    let (copies, kept) = backup::remove_all(data);
    any |= copies > 0;
    failed.extend(kept);
    let lock = data.join(backup::LOCK);
    let others = DATA.iter().filter(|name| **name != backup::LOCK);
    let mut remove = |file: &Path| match fs::remove_file(file) {
        Ok(()) => any = true,
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => failed.push(format!("{}: {e}", file.display())),
    };
    others.for_each(|name| remove(&data.join(name)));
    // Let go of last: Windows keeps a file that is open.
    drop(guard);
    remove(&lock);
    // Only if empty.
    let _ = fs::remove_dir(data);
    if failed.is_empty() {
        Ok(any)
    } else {
        Err(failed.join("; "))
    }
}
