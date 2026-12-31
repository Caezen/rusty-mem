//! Whether Rusty-Mem is switched on and working. Nothing is changed, beyond bringing an
//! older database up to date.

use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use crate::backup;
use crate::config;
use crate::install::settings::Settings;
use crate::install::{self, server, settings};
use crate::paths;
use crate::project::folder_key;
use crate::store::Store;
use crate::summary::{self, MAX_ATTEMPTS};

/// How many lines of the log are shown.
const LOG_LINES: usize = 5;

pub struct Report {
    pub value: Value,
}

pub fn report() -> Report {
    let mut attention: Vec<String> = Vec::new();
    let data = paths::data_dir();
    let projects = paths::projects_dir();
    let program = paths::bin_dir().map(|dir| dir.join(format!("rusty-mem{EXE_SUFFIX}")));
    let installed = program.as_deref().is_some_and(Path::is_file);

    if let (false, Some(program)) = (installed, &program) {
        attention.push(format!(
            "The program is missing at {}; run `rusty-mem install`.",
            program.display()
        ));
    }
    // What cannot be read is reported as that, not as missing hooks.
    let (settings, unread) = match paths::claude_dir().map(|dir| Settings::read(&dir)) {
        Some(Err(why)) => {
            attention.push(why);
            (None, true)
        }
        found => (found.and_then(Result::ok), false),
    };
    let hooks = settings.as_ref().map(Settings::ours).unwrap_or_default();
    let mut commands = hooks.iter().filter_map(|hook| hook["command"].as_str());
    if let Some(gone) = commands.find(|command| !Path::new(command).is_file()) {
        attention.push(format!(
            "The hooks name a program that is not there: {gone}"
        ));
    }
    let file_history = data
        .as_deref()
        .is_none_or(|data| !config::load_for(data, None).file_history_off);
    let events = settings::events(file_history);
    let missing = match unread {
        true => Vec::new(),
        false => missing_hooks(&hooks, &events),
    };
    let without = events_without(&hooks, &events);
    if !unread && !without.is_empty() {
        let what = match &without[..] {
            _ if hooks.is_empty() => "Hooks are".to_string(),
            [one] => format!("The {one} hook is"),
            several => format!("The {} hooks are", several.join(", ")),
        };
        attention.push(format!("{what} not installed; run `rusty-mem install`."));
    }
    if settings.as_ref().is_some_and(Settings::hooks_disabled) {
        attention.push(
            "disableAllHooks is true in settings.json, so no hook runs and nothing is captured."
                .to_string(),
        );
    }
    let entry = server::entry().flatten();
    let named = entry.as_ref().and_then(|entry| entry["command"].as_str());
    if let Some(gone) = named.filter(|command| !Path::new(command).is_file()) {
        attention.push(format!(
            "The MCP server names a program that is not there: {gone}"
        ));
    }
    let mcp = entry
        .as_ref()
        .zip(program.as_deref())
        .is_some_and(|(entry, program)| server::runs(entry, program));
    if !mcp {
        attention.push("The MCP server is not registered; run `rusty-mem install`.".to_string());
    }
    let mut value = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "program": {"path": program, "installed": installed},
        // Null where the settings cannot be read.
        "hooks": {"installed": (!unread).then_some(missing.is_empty()), "missing": missing},
        "mcp": mcp,
        "database": Value::Null,
        "backups": Value::Null,
        "waiting": 0,
        "paused": false,
        "last_summary": Value::Null,
        "failed": [],
        "log": [],
        "memory": [],
        "api_key": install::billing().is_some(),
    });

    if let (Some(data), Some(projects)) = (&data, &projects) {
        let config = config::load_for(data, Some(projects));
        attention.extend(config.problems.iter().cloned());
        if config.exclude.unknown {
            attention.push(
                "Nothing is captured, summarised or shown at the start of a chat until \
                 config.json is put right: what it excludes is not known."
                    .to_string(),
            );
        }
        value["model"] = json!(config.model());
        value["command_output"] = json!(!config.exclude.output_off);
        let exclude = &config.exclude;
        value["excluded"] = json!({"folders": exclude.listed_folders,
            "tools": exclude.listed_tools, "commands": exclude.listed_commands});
        for folder in exclude.missing() {
            attention.push(format!(
                "The excluded folder {folder} does not exist, so it leaves nothing out."
            ));
        }
        value["log"] = json!(tail(data));
        let copies = backup::list(data);
        value["backups"] = json!({"count": copies.len(),
            "newest": copies.first().map(|backup| &backup.at), "keep": config.backups()});
        let file = data.join("rusty-mem.db");
        if file.is_file() {
            let read = Store::open(data).and_then(|store| {
                if !hooks.is_empty() && summary::uninstalled(store.conn(), projects)? {
                    attention.push(
                        "Rusty-Mem is marked as uninstalled, so its hooks do nothing; run \
                         `rusty-mem install`."
                            .to_string(),
                    );
                }
                database(store.conn(), &file, projects, &mut value, &mut attention)
            });
            if let Err(e) = read {
                attention.push(format!("The database cannot be read: {e}"));
            }
        }
    } else {
        attention.push("There is no data folder.".to_string());
    }
    value["attention"] = json!(attention);
    Report { value }
}

/// The events with no hook of ours that runs a program that is there.
fn missing_hooks(hooks: &[&Value], events: &[&'static str]) -> Vec<&'static str> {
    let mut missing = events.to_vec();
    missing.retain(|event| {
        !hooks.iter().any(|hook| {
            hook["args"][1] == *event
                && hook["command"]
                    .as_str()
                    .is_some_and(|command| Path::new(command).is_file())
        })
    });
    missing
}

/// The events with no hook of ours at all.
fn events_without(hooks: &[&Value], events: &[&'static str]) -> Vec<&'static str> {
    let mut without = events.to_vec();
    without.retain(|event| !hooks.iter().any(|hook| hook["args"][1] == *event));
    without
}

/// The last lines of the log.
fn tail(data: &Path) -> Vec<String> {
    let text = fs::read(data.join("rusty-mem.log")).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(LOG_LINES);
    lines[from..].iter().map(|line| line.to_string()).collect()
}

/// What the database holds and what is waiting.
fn database(
    conn: &Connection,
    file: &Path,
    projects: &Path,
    value: &mut Value,
    attention: &mut Vec<String>,
) -> rusqlite::Result<()> {
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0));
    let size = |path: &Path| fs::metadata(path).map_or(0, |m| m.len());
    value["database"] = json!({
        "path": file,
        "bytes": size(file) + size(&file.with_extension("db-wal")),
        "projects": count("SELECT count(*) FROM projects")?,
        "chats": count("SELECT count(*) FROM sessions")?,
        "records": count("SELECT count(*) FROM records")?,
        "notes": count("SELECT count(*) FROM notes")?,
        "summaries": count("SELECT count(*) FROM summaries")?,
        "imported": count("SELECT count(*) FROM imports")?,
    });
    value["waiting"] = json!(count(&format!(
        "SELECT count(*) FROM jobs WHERE attempts < {MAX_ATTEMPTS}"
    ))?);
    value["last_summary"] = json!(conn.query_row("SELECT max(at) FROM summaries", [], |r| {
        r.get::<_, Option<String>>(0)
    })?);

    let mut statement = conn.prepare(
        "SELECT s.session_id, j.attempts, coalesce(j.last_error, '')
         FROM jobs j JOIN sessions s ON s.id = j.session_id
         WHERE j.attempts > 0 OR j.last_error IS NOT NULL ORDER BY j.queued_at, j.session_id",
    )?;
    let failed = statement
        .query_map([], |r| {
            let attempts: i64 = r.get(1)?;
            Ok(json!({"chat": r.get::<_, String>(0)?, "attempts": attempts,
                "error": r.get::<_, String>(2)?, "given_up": attempts >= MAX_ATTEMPTS}))
        })?
        .collect::<rusqlite::Result<Vec<Value>>>()?;
    if !failed.is_empty() {
        attention.push(format!("{} chats have a failed summary.", failed.len()));
    }
    let given_up = failed.iter().any(|job| job["given_up"] == true);
    value["failed"] = json!(failed);

    let paused = conn
        .query_row(
            "SELECT 1 FROM meta WHERE key = ?1 AND CAST(value AS INTEGER) > unixepoch()",
            [format!("paused_until:{}", folder_key(projects))],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    value["paused"] = json!(paused);
    if paused {
        attention.push("Summaries are paused because `claude` could not answer.".to_string());
    }
    if paused || given_up {
        attention.push("`rusty-mem summarise --retry` tries again now.".to_string());
    }

    let mut memory = Vec::new();
    let unwritten = count("SELECT count(*) FROM summaries WHERE NOT written")?;
    if unwritten > 0 {
        let problem = format!("{unwritten} summaries are waiting for their notes to be written.");
        attention.push(problem.clone());
        memory.push(problem);
    }
    let mut statement = conn.prepare(
        "SELECT s.memory FROM summaries m JOIN sessions s ON s.id = m.session_id
         WHERE m.written AND s.memory IS NOT NULL",
    )?;
    let folders = statement
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    let homeless = folders
        .iter()
        .filter(|folder| !Path::new(folder).parent().is_some_and(Path::is_dir))
        .count();
    if homeless > 0 {
        memory.push(format!(
            "{homeless} summaries are only in the database: their project folder is not there."
        ));
    }
    value["memory"] = json!(memory);
    Ok(())
}

impl Report {
    pub fn needs_attention(&self) -> bool {
        self.value["attention"]
            .as_array()
            .is_some_and(|all| !all.is_empty())
    }

    /// The report for a person to read.
    pub fn text(&self) -> String {
        let value = &self.value;
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let yes = |value: &Value| {
            if value == true {
                "installed"
            } else {
                "missing"
            }
        };
        let mut out = format!("rusty-mem {}\n", text(&value["version"]));
        out += &format!(
            "Program: {} ({})\n",
            text(&value["program"]["path"]),
            yes(&value["program"]["installed"])
        );
        let hooks = &value["hooks"]["installed"];
        let hooks = if hooks.is_null() {
            "unknown"
        } else {
            yes(hooks)
        };
        out += &format!("Hooks: {hooks}\n");
        out += &format!(
            "MCP server: {}\n",
            if value["mcp"] == true {
                "registered"
            } else {
                "not registered"
            }
        );
        let database = &value["database"];
        if database.is_null() {
            out += "Database: none yet\n";
        } else {
            let megabytes = database["bytes"].as_u64().unwrap_or_default() as f64 / 1_048_576.0;
            out += &format!("Database: {}, {megabytes:.1} MB\n", text(&database["path"]));
            let counts: Vec<String> = [
                "projects",
                "chats",
                "records",
                "notes",
                "summaries",
                "imported",
            ]
            .iter()
            .map(|name| format!("{} {name}", database[name]))
            .collect();
            out += &format!("Stored: {}\n", counts.join(", "));
        }
        let backups = &value["backups"];
        if !backups.is_null() {
            let newest = backups["newest"]
                .as_str()
                .map(|at| format!(", newest {}", at.replace('T', " ").replace('Z', " UTC")));
            let off = match backups["keep"] == 0 {
                true => " (daily backups are off)",
                false => "",
            };
            out += &format!(
                "Backups: {}{}{off}\n",
                backups["count"],
                newest.unwrap_or_default()
            );
        }
        if let Some(model) = value["model"].as_str() {
            out += &format!("Summary model: {model}\n");
        }
        if let Some(on) = value["command_output"].as_bool() {
            let stored = if on { "stored" } else { "not stored" };
            out += &format!("Command output: {stored}\n");
        }
        for (name, what) in [
            ("folders", "folders"),
            ("tools", "tools"),
            ("commands", "commands"),
        ] {
            let listed: Vec<String> = value["excluded"][name]
                .as_array()
                .into_iter()
                .flatten()
                .map(text)
                .collect();
            if !listed.is_empty() {
                out += &format!("Excluded {what}: {}\n", listed.join(", "));
            }
        }
        out += &format!("Chats waiting for a summary: {}\n", value["waiting"]);
        let last = value["last_summary"].as_str().unwrap_or("none yet");
        out += &format!("Last summary: {last}\n");
        for job in value["failed"].as_array().into_iter().flatten() {
            out += &format!(
                "Failed: chat {}, {} attempts: {}\n",
                text(&job["chat"]),
                job["attempts"],
                text(&job["error"])
            );
        }
        for problem in value["memory"].as_array().into_iter().flatten() {
            out += &format!("Memory: {}\n", text(problem));
        }
        let log = value["log"].as_array().into_iter().flatten();
        for (n, line) in log.enumerate() {
            if n == 0 {
                out += "Log, newest last:\n";
            }
            out += &format!("  {}\n", text(line));
        }
        if let Some(warning) = install::billing() {
            out += &format!("{warning}\n");
        }
        if self.needs_attention() {
            out += "Needs attention:\n";
            for problem in value["attention"].as_array().into_iter().flatten() {
                out += &format!("  {}\n", text(problem));
            }
        }
        out
    }
}
