use std::env;
use std::io::{self, Read};
use std::panic;
use std::process::ExitCode;
use std::slice;

use rusty_mem::search::{self, Query};
use rusty_mem::store::Store;
use rusty_mem::{hook, log, mcp, notes, paths, scrub};

const USAGE: &str = "usage: rusty-mem hook <event>
       rusty-mem search <words> [--also <words>]... [--project <name>] [--kind <kind>]
                 [--since <date>] [--until <date>] [--limit <n>] [--json]
       rusty-mem mcp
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
        _ => return usage(),
    }
    ExitCode::SUCCESS
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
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

/// Brings the notes up to date, searches and prints.
fn run_search(args: &[String]) -> ExitCode {
    let Some((query, json)) = parse_search(args) else {
        return usage();
    };
    let Some(dir) = paths::data_dir() else {
        eprintln!("rusty-mem: no data folder");
        return ExitCode::FAILURE;
    };
    let found = Store::open(&dir).and_then(|mut store| {
        // The search is still worth running on what is already indexed.
        if let Err(e) = notes::refresh_configured(&mut store, &dir) {
            eprintln!("rusty-mem: notes not refreshed: {e}");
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

/// The question and whether to print JSON; `None` if the arguments are wrong.
fn parse_search(args: &[String]) -> Option<(Query, bool)> {
    let mut query = Query::default();
    let mut json = false;
    let mut words: Vec<&str> = Vec::new();
    let mut args = args.iter();
    let value = |args: &mut slice::Iter<String>| args.next().cloned();
    let date = |args: &mut slice::Iter<String>| value(args).filter(|v| search::is_date(v));
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--also" => query.rewordings.push(value(&mut args)?),
            "--project" => query.project = Some(value(&mut args)?),
            "--kind" => query.kind = Some(value(&mut args)?),
            "--since" => query.since = Some(date(&mut args)?),
            "--until" => query.until = Some(date(&mut args)?),
            "--limit" => query.limit = value(&mut args)?.parse().ok()?,
            "--json" => json = true,
            "--" => words.extend(args.by_ref().map(String::as_str)),
            // A single dash may well be part of the question.
            flag if flag.starts_with("--") => return None,
            word => words.push(word),
        }
    }
    query.text = words.join(" ");
    (!words.is_empty()).then_some((query, json))
}

/// A hook must never disturb a chat: it prints nothing and failures only reach the log.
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
        Ok(Ok(())) => return,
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
