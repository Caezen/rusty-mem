//! Switches Rusty-Mem on and off in Claude Code: a copy of the program in a fixed place,
//! hooks in `settings.json` and the MCP server, registered through the `claude` command.

use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::capture::baseline;
use crate::config::{self, NO_MODEL};
use crate::store::Store;
use crate::{claude, paths};

mod program;
pub mod settings;
use settings::Settings;

/// The name of the MCP server.
const SERVER: &str = "rusty-mem";

/// What `uninstall --delete-data` removes from the data folder. Nothing else is touched:
/// the folder may have been put anywhere.
const DATA: [&str; 6] = [
    "rusty-mem.db",
    "rusty-mem.db-wal",
    "rusty-mem.db-shm",
    "rusty-mem.log",
    "config.json",
    "summarise.lock",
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
    // Both files are read and checked before anything is changed.
    let mut settings = Settings::read(&places.claude)?;
    settings.add_hooks(&command);
    let model = match &options.model {
        Some(name) => set_model(&places.data, name)?,
        None => None,
    };
    let source = env::current_exe().map_err(|e| format!("this program cannot be found: {e}"))?;
    let copy = !program::same(&source, &places.program);
    let register = registered(&places.program) != Some(true);

    let mut changes = Vec::new();
    if copy {
        changes.push(format!("Copy the program to {command}"));
    }
    if let Some((file, _)) = &model {
        let name = options.model.as_deref().unwrap_or_default();
        changes.push(format!("Set the model to {name} in {}", file.display()));
    }
    if settings.changed() {
        changes.push(format!(
            "Add the hooks {} to {}",
            settings::events().join(", "),
            settings.path.display()
        ));
    }
    if register {
        changes.push("Register the MCP server rusty-mem for your user".to_string());
    }
    if options.dry_run {
        list("Would change", &changes);
        return Ok(true);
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
    baseline(&mut store, &places.projects).map_err(marked)?;
    if let Some(backup) = settings.save()? {
        changes.push(format!("Keep the old settings as {}", backup.display()));
    }

    let add = [
        "mcp", "add", "--scope", "user", SERVER, "--", &command, "mcp",
    ];
    let mut done = true;
    if register {
        // Fails if there is none, which is as good.
        let _ = run_claude(&places.data, &["mcp", "remove", "--scope", "user", SERVER]);
        if let Err(why) = run_claude(&places.data, &add) {
            changes.retain(|change| !change.starts_with("Register"));
            eprintln!("rusty-mem: the MCP server was not registered: {why}");
            eprintln!("Run this yourself:");
            eprintln!("  claude mcp add --scope user rusty-mem -- \"{command}\" mcp");
            done = false;
        }
    }
    list("Changed", &changes);
    report(&places, &command);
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
        _ if config.config_unread => {
            println!("Summaries are off while config.json cannot be read.");
        }
        NO_MODEL => println!("Summaries are off, so no chat is sent to a model."),
        model => println!(
            "When a chat ends, what was said in it, with secrets removed, is sent to the \
             {model} model through `claude` to be summarised. `install --model none` stops that."
        ),
    }
    if let Some(warning) = billing() {
        println!("{warning}");
    }
    println!("To undo: \"{command}\" uninstall");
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

/// Whether the MCP server is registered to run this program; `None` if that cannot be told.
pub fn registered(program: &Path) -> Option<bool> {
    let server = server()?;
    Some(server.is_some_and(|server| {
        server["command"] == *program.to_string_lossy() && server["args"] == json!(["mcp"])
    }))
}

/// The MCP server's entry, if there is one; `None` if Claude Code's file cannot be read.
fn server() -> Option<Option<Value>> {
    let bytes = match fs::read(paths::claude_json()?) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
    };
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    Some(value["mcpServers"].get(SERVER).cloned())
}

fn run_claude(data: &Path, args: &[&str]) -> Result<(), String> {
    let program = claude::find(&config::load(data)).ok_or("claude was not found on the PATH")?;
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("claude could not be run: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(format!("claude failed ({}) {}", output.status, said.trim()))
}

/// False if something is left for the user to do.
pub fn uninstall(delete_data: bool) -> Result<bool, String> {
    let places = places()?;
    // Read first: hooks that cannot be removed must not be left without their program.
    let mut settings = Settings::read(&places.claude)?;
    settings.remove_hooks();
    let mut changes = Vec::new();
    let changed = settings.changed();
    if let Some(backup) = settings.save()? {
        changes.push(format!("Keep the old settings as {}", backup.display()));
    }
    if changed {
        changes.push(format!("Remove the hooks from {}", settings.path.display()));
    }
    let mut done = true;
    if server() != Some(None) {
        let remove = ["mcp", "remove", "--scope", "user", SERVER];
        match run_claude(&places.data, &remove) {
            Ok(()) => changes.push("Remove the MCP server rusty-mem".to_string()),
            Err(why) if server().is_some() => {
                eprintln!("rusty-mem: the MCP server was not removed: {why}");
                eprintln!("Run this yourself:");
                eprintln!("  claude mcp remove --scope user rusty-mem");
                done = false;
            }
            // Whether there was one to remove is not known.
            Err(_) => {}
        }
    }
    match program::remove(&places.program) {
        Ok(true) => changes.push(format!("Delete {}", places.program.display())),
        Ok(false) => {}
        Err(left) => println!("{left}"),
    }
    if delete_data && delete(&places.data)? {
        changes.push(format!("Delete the data in {}", places.data.display()));
    }
    list("Changed", &changes);
    if !delete_data && places.data.exists() {
        println!("Your data is kept in {}.", places.data.display());
    }
    println!("Notes in Claude Code's memory folders are kept.");
    Ok(done)
}

/// Deletes Rusty-Mem's own files, and the folder if that empties it; true if any went.
fn delete(data: &Path) -> Result<bool, String> {
    let mut any = false;
    let failed = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    let run = data.join("claude-run");
    if run.is_dir() {
        fs::remove_dir_all(&run).map_err(|e| failed(&run, e))?;
    }
    for name in DATA {
        let file = data.join(name);
        match fs::remove_file(&file) {
            Ok(()) => any = true,
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(failed(&file, e)),
        }
    }
    // Only if empty.
    let _ = fs::remove_dir(data);
    Ok(any)
}
