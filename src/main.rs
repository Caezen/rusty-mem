use std::env;
use std::io::{self, Read, Write};
use std::panic;
use std::process::ExitCode;
use std::slice;

use rusty_mem::search::{self, Query};
use rusty_mem::store::Store;
use rusty_mem::{hook, import, install, log, mcp, notes, paths, scrub, status, summary};

const USAGE: &str = "usage: rusty-mem hook <event>
       rusty-mem search <words> [--also <words>]... [--project <name>] [--kind <kind>]
                 [--since <date>] [--until <date>] [--limit <n>] [--json]
       rusty-mem mcp
       rusty-mem summarise [--retry] [--projects <folder>]
       rusty-mem install [--model <name|none>] [--dry-run]
       rusty-mem uninstall [--delete-data]
       rusty-mem status [--json]
       rusty-mem import claude-mem [<file>]
       rusty-mem --version";

fn main() -> ExitCode {
    let args: Vec<String> = env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match args.first().map(String::as_str) {
        Some("--version") => println!("rusty-mem {}", env!("CARGO_PKG_VERSION")),
        Some("hook") => run_hook(args.get(1).map_or("", String::as_str)),
        Some("search") => return run_search(&args[1..]),
        Some("mcp") => return run_mcp(),
        Some("summarise") => return run_summarise(&args[1..]),
        Some("install") => return run_install(&args[1..]),
        Some("uninstall") => return run_uninstall(&args[1..]),
        Some("status") => return run_status(&args[1..]),
        Some("import") => return run_import(&args[1..]),
        _ => return usage(),
    }
    ExitCode::SUCCESS
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    // Not 2, which Claude Code takes from a hook as "block": a version that ignored a
    // hook's `args` would block compaction.
    ExitCode::FAILURE
}

/// Serves Claude Code until it closes stdin.
fn run_mcp() -> ExitCode {
    let Some(dir) = paths::data_dir() else {
        eprintln!("rusty-mem: no data folder");
        return ExitCode::FAILURE;
    };
    match mcp::serve(&dir, io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rusty-mem: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_install(args: &[String]) -> ExitCode {
    let mut options = install::Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dry-run" => options.dry_run = true,
            "--model" => match args.next().filter(|name| install::is_model(name)) {
                Some(name) => options.model = Some(name.clone()),
                None => return usage(),
            },
            _ => return usage(),
        }
    }
    finish(install::install(&options))
}

fn run_uninstall(args: &[String]) -> ExitCode {
    match args {
        [] => finish(install::uninstall(false)),
        [flag] if flag == "--delete-data" => finish(install::uninstall(true)),
        _ => usage(),
    }
}

/// Prints what an `install` or `uninstall` did, and what it could not do.
fn finish(outcome: Result<bool, String>) -> ExitCode {
    match outcome {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(problem) => {
            eprintln!("rusty-mem: {problem}");
            ExitCode::FAILURE
        }
    }
}

fn run_status(args: &[String]) -> ExitCode {
    let json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => return usage(),
    };
    let report = status::report();
    if json {
        println!("{:#}", report.value);
    } else {
        print!("{}", report.text());
    }
    if report.needs_attention() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run_import(args: &[String]) -> ExitCode {
    let file = match args {
        [from] if from == "claude-mem" => {
            paths::home_dir().map(|home| home.join(".claude-mem/claude-mem.db"))
        }
        [from, file] if from == "claude-mem" => Some(file.into()),
        _ => return usage(),
    };
    let (Some(file), Some(dir)) = (file, paths::data_dir()) else {
        eprintln!("rusty-mem: no home folder");
        return ExitCode::FAILURE;
    };
    match import::claude_mem(&file, &dir) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rusty-mem: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Summarises the chats that are due. Hooks start this on its own, with no window.
fn run_summarise(args: &[String]) -> ExitCode {
    let retry = args.first().is_some_and(|arg| arg == "--retry");
    let projects = match &args[usize::from(retry)..] {
        [] => paths::projects_dir(),
        [flag, folder] if flag == "--projects" => Some(folder.into()),
        _ => return usage(),
    };
    let (Some(dir), Some(projects)) = (paths::data_dir(), projects) else {
        eprintln!("rusty-mem: no data folder");
        return ExitCode::FAILURE;
    };
    // So as not to hold open the folder of the chat whose hook started this.
    if projects.is_absolute() {
        let _ = env::set_current_dir(&dir);
    }
    let retried = match retry {
        true => summary::retry(&dir, &projects).map(drop),
        false => Ok(()),
    };
    match retried
        .map_err(Into::into)
        .and_then(|()| summary::run(&dir, &projects))
    {
        Ok(count) => {
            println!("Summarised {count}.");
            ExitCode::SUCCESS
        }
        Err(e) => {
            let problem = scrub::scrub(&format!("summarise: {e}"));
            log::write(&dir, &problem);
            eprintln!("rusty-mem: {problem}");
            ExitCode::FAILURE
        }
    }
}

/// Brings the notes up to date, searches and prints.
fn run_search(args: &[String]) -> ExitCode {
    let (query, json) = match parse_search(args) {
        Ok(parsed) => parsed,
        Err(problem) => {
            eprintln!("rusty-mem: {problem}");
            return usage();
        }
    };
    let Some(dir) = paths::data_dir() else {
        eprintln!("rusty-mem: no data folder");
        return ExitCode::FAILURE;
    };
    let found = Store::open(&dir).and_then(|mut store| {
        for problem in notes::refresh_configured(&mut store, &dir) {
            eprintln!("rusty-mem: {problem}");
        }
        let unknown = match &query.project {
            Some(name) => search::unknown_project(&store, name)?,
            None => None,
        };
        Ok((search::search(&store, &query)?, unknown))
    });
    match found {
        Ok((hits, Some(unknown))) if json => {
            eprintln!("rusty-mem: {unknown}");
            println!("{:#}", search::to_json(&hits));
        }
        Ok((_, Some(unknown))) => println!("{unknown}"),
        Ok((hits, _)) if json => println!("{:#}", search::to_json(&hits)),
        Ok((hits, _)) => print!("{}", search::list(&hits)),
        Err(e) => {
            eprintln!("rusty-mem: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// The question and whether to print JSON, or what is wrong with the arguments.
fn parse_search(args: &[String]) -> Result<(Query, bool), String> {
    let mut query = Query::default();
    let mut json = false;
    let mut words: Vec<&str> = Vec::new();
    let mut args = args.iter();
    let value = |args: &mut slice::Iter<String>, flag: &str| {
        args.next()
            .cloned()
            .ok_or_else(|| format!("{flag} needs a value"))
    };
    let date = |args: &mut slice::Iter<String>, flag: &str| {
        let date = value(args, flag)?;
        match search::is_date(&date) {
            true => Ok(date),
            false => Err(format!("{flag} needs a real date, YYYY-MM-DD, not {date}")),
        }
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--also" => query.rewordings.push(value(&mut args, arg)?),
            "--project" => query.project = Some(value(&mut args, arg)?),
            "--kind" => query.kind = Some(value(&mut args, arg)?),
            "--since" => query.since = Some(date(&mut args, arg)?),
            "--until" => query.until = Some(date(&mut args, arg)?),
            "--limit" => {
                let limit = value(&mut args, arg)?;
                query.limit = limit.parse().map_err(|_| "--limit needs a number")?;
            }
            "--json" => json = true,
            "--" => words.extend(args.by_ref().map(String::as_str)),
            // A single dash may well be part of the question.
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            word => words.push(word),
        }
    }
    query.text = words.join(" ");
    if words.is_empty() {
        return Err("nothing to search for".to_string());
    }
    Ok((query, json))
}

/// A hook must never disturb a chat: it prints only what `SessionStart` has to say, and
/// failures only reach the log.
fn run_hook(event: &str) {
    // Set on the Claude Code runs Rusty-Mem starts itself, so that they cannot loop.
    if env::var_os("RUSTY_MEM_CHILD").is_some() {
        return;
    }
    let Some(dir) = paths::data_dir() else {
        return;
    };
    panic::set_hook(Box::new(|_| {}));
    let outcome = panic::catch_unwind(|| {
        let mut input = Vec::new();
        io::stdin().read_to_end(&mut input)?;
        hook::run(event, &String::from_utf8_lossy(&input), &dir)
    });
    let failure = match outcome {
        Ok(Ok(printed)) => {
            // Claude Code may have stopped listening.
            if let Some(printed) = printed {
                let _ = writeln!(io::stdout(), "{printed}");
            }
            return;
        }
        Ok(Err(e)) => e.to_string(),
        Err(panic) => {
            let message = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied());
            format!("panic: {}", message.unwrap_or("unknown"))
        }
    };
    // A panic message can quote the text being handled.
    log::write(&dir, &scrub::scrub(&format!("{event}: {failure}")));
}
