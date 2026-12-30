// long-file: ok: the usage text and argument reading of every command, kept together.

use std::env;
use std::io::{self, Read, Write};
use std::panic;
use std::path::Path;
use std::process::ExitCode;
use std::slice;

use rusty_mem::search::{self, Query, Sort};
use rusty_mem::store::Store;
use rusty_mem::{
    backup, hook, import, install, log, manage, mcp, notes, paths, scrub, status, summary, todo,
    watch,
};

const USAGE: &str = "usage: rusty-mem hook <event>
       rusty-mem search <words> [--also <words>]... [--project <name>] [--kind <kind>]...
                 [--file <path>] [--sort best|newest|oldest] [--since <date>]
                 [--until <date>] [--limit <n>] [--offset <n>] [--json]
       rusty-mem timeline <id>|<words> [--project <name>] [--kind <kind>]...
                 [--before <n>] [--after <n>] [--json]
       rusty-mem list [--project <name>] [--kind <kind>]... [--file <path>]
                 [--since <date>] [--until <date>] [--limit <n>] [--json]
       rusty-mem show <id>... [--around <n>] [--json]
       rusty-mem edit <id>
       rusty-mem delete <id>... | --chat <session or record id> | --project <name>
                 [--yes] [--dry-run] [--backups]
                 | --excluded [--yes] [--dry-run] [--backups]
       rusty-mem todo [list|add|done|reopen|edit|park|unpark|drop] [<words>]...
       rusty-mem backup [--list]
       rusty-mem restore <backup file> [--yes]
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
        Some("timeline") => return run_timeline(&args[1..]),
        Some("list") => return run_list(&args[1..]),
        Some("show") => return run_show(&args[1..]),
        Some("edit") => return run_edit(&args[1..]),
        Some("delete") => return run_delete(&args[1..]),
        Some("backup") => return managed(|dir| backup::command(dir, &args[1..])),
        Some("restore") => return managed(|dir| backup::restore_command(dir, &args[1..])),
        Some("mcp") => return run_mcp(),
        Some("todo") => return managed(|dir| todo::cli::command(dir, &args[1..])),
        Some("summarise") => return run_summarise(&args[1..]),
        // Started by the MCP helper as it closes; not for people.
        Some("check") => return run_check(&args[1..]),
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
    // Not in the chats Rusty-Mem runs itself.
    let projects = paths::projects_dir().filter(|_| env::var_os("RUSTY_MEM_CHILD").is_none());
    if let Some(projects) = &projects {
        watch::start(dir.clone(), projects.clone());
    }
    match mcp::serve(&dir, io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => {
            if let Some(projects) = &projects {
                watch::last_look(&dir, projects);
            }
            ExitCode::SUCCESS
        }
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

/// Captures what has lately changed and starts a summary if one is due.
fn run_check(args: &[String]) -> ExitCode {
    let [flag, projects] = args else {
        return usage();
    };
    if flag != "--projects" {
        return usage();
    }
    if let Some(dir) = paths::data_dir() {
        watch::check(&dir, Path::new(projects));
    }
    ExitCode::SUCCESS
}

/// Summarises the chats that are due. Hooks start this on its own, with no window.
fn run_summarise(args: &[String]) -> ExitCode {
    let retry = args.first().is_some_and(|arg| arg == "--retry");
    // By hand, everything is looked through; hooks name the folder, and do so often.
    let full = args[usize::from(retry)..].is_empty();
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
        .and_then(|()| summary::run(&dir, &projects, full))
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
        Ok((search::search_page(&store, &query)?, unknown))
    });
    match found {
        Ok((page, Some(unknown))) if json => {
            eprintln!("rusty-mem: {unknown}");
            println!("{:#}", search::to_json(&page.hits));
        }
        Ok((_, Some(unknown))) => println!("{unknown}"),
        Ok((page, _)) if json => println!("{:#}", search::to_json(&page.hits)),
        Ok((page, _)) => {
            print!("{}", search::list(&page.hits));
            let next = query.offset + query.limit.clamp(1, 50);
            if page.more && next < search::MAX_PAGE {
                println!("There may be more: --offset {next}.");
            }
        }
        Err(e) => {
            eprintln!("rusty-mem: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// Prints what happened around an item, given by its ID or by words that find it.
fn run_timeline(args: &[String]) -> ExitCode {
    let (mut before, mut after, mut rest) = (5, 5, Vec::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let span = match arg.as_str() {
            "--before" => &mut before,
            "--after" => &mut after,
            // A timeline is bounded by the two above.
            "--limit" => return usage(),
            "--" => {
                rest.push(arg.clone());
                rest.extend(args.by_ref().cloned());
                continue;
            }
            _ => {
                rest.push(arg.clone());
                continue;
            }
        };
        match args.next().and_then(|n| n.parse::<usize>().ok()) {
            Some(n) => *span = n.min(20),
            None => return usage(),
        }
    }
    let (query, json) = match parse_search(&rest) {
        // The options of `search` that mean nothing here are refused.
        Ok((query, json))
            if query.rewordings.is_empty()
                && query.file.is_none()
                && query.since.is_none()
                && query.until.is_none()
                && query.sort == Sort::Best
                && query.offset == 0 =>
        {
            (query, json)
        }
        Ok(_) => return usage(),
        Err(problem) => {
            eprintln!("rusty-mem: {problem}");
            return usage();
        }
    };
    managed(|dir| manage::timeline(dir, &query, (before, after), json))
}

fn run_list(args: &[String]) -> ExitCode {
    let (query, json) = match parse_query(args) {
        // `list` is always newest first, from the start.
        Ok((query, json))
            if query.text.is_empty()
                && query.rewordings.is_empty()
                && query.sort == Sort::Best
                && query.offset == 0 =>
        {
            (query, json)
        }
        Ok(_) => return usage(),
        Err(problem) => {
            eprintln!("rusty-mem: {problem}");
            return usage();
        }
    };
    managed(|dir| manage::list(dir, &query, json))
}

fn run_show(args: &[String]) -> ExitCode {
    let (mut ids, mut around, mut json) = (Vec::new(), 0, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--around" => match args.next().and_then(|n| n.parse().ok()) {
                Some(n) => around = n,
                None => return usage(),
            },
            id => match id.parse() {
                Ok(id) => ids.push(id),
                Err(_) => return usage(),
            },
        }
    }
    if ids.is_empty() {
        return usage();
    }
    managed(|dir| manage::show(dir, &ids, around, json))
}

fn run_edit(args: &[String]) -> ExitCode {
    match args {
        [id] => match id.parse() {
            Ok(id) => managed(|dir| manage::edit(dir, id)),
            Err(_) => usage(),
        },
        _ => usage(),
    }
}

fn run_delete(args: &[String]) -> ExitCode {
    let (mut ids, mut named, mut yes, mut dry_run) = (Vec::new(), Vec::new(), false, false);
    let mut backups = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--yes" => yes = true,
            "--dry-run" => dry_run = true,
            "--backups" => backups = true,
            "--excluded" => named.push(manage::Target::Excluded),
            "--chat" => match args.next() {
                Some(chat) => named.push(manage::Target::Chat(chat.clone())),
                None => return usage(),
            },
            "--project" => match args.next() {
                Some(name) => named.push(manage::Target::Project(name.clone())),
                None => return usage(),
            },
            id => match id.parse() {
                Ok(id) => ids.push(id),
                Err(_) => return usage(),
            },
        }
    }
    if !ids.is_empty() {
        named.push(manage::Target::Ids(ids));
    }
    // One kind of thing at a time.
    match &named[..] {
        [target] => managed(|dir| manage::delete(dir, target, yes, dry_run, backups)),
        _ => usage(),
    }
}

/// Runs a command that looks after the memories: `false` or an error is a failure.
fn managed(run: impl FnOnce(&Path) -> manage::Outcome) -> ExitCode {
    let Some(dir) = paths::data_dir() else {
        eprintln!("rusty-mem: no data folder");
        return ExitCode::FAILURE;
    };
    match run(&dir) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("rusty-mem: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The question and whether to print JSON, or what is wrong with the arguments.
fn parse_search(args: &[String]) -> Result<(Query, bool), String> {
    let (query, json) = parse_query(args)?;
    if query.text.is_empty() {
        return Err("nothing to search for".to_string());
    }
    Ok((query, json))
}

/// The options `search` and `list` share; other words are the question.
fn parse_query(args: &[String]) -> Result<(Query, bool), String> {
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
            "--kind" => {
                let kinds = value(&mut args, arg)?;
                let kinds = kinds.split(',').map(str::trim).filter(|k| !k.is_empty());
                query.kinds.extend(kinds.map(String::from));
            }
            "--file" => {
                let file = value(&mut args, arg)?;
                if search::wanted_file(&file).is_none() {
                    return Err("--file needs a file's name or path".to_string());
                }
                query.file = Some(file);
            }
            "--sort" => {
                let sort = value(&mut args, arg)?;
                query.sort = Sort::parse(&sort).ok_or("--sort needs best, newest or oldest")?;
            }
            "--offset" => {
                let offset = value(&mut args, arg)?;
                query.offset = offset
                    .parse()
                    .ok()
                    .filter(|offset| *offset < search::MAX_PAGE)
                    .ok_or_else(|| format!("--offset needs a number below {}", search::MAX_PAGE))?;
            }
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
