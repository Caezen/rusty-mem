//! `rusty-mem todo`: the same as Claude's `todo` tool.

use std::path::Path;

use super::{Action, project_dir, run};
use crate::manage::Outcome;

const USAGE: &str = "usage: rusty-mem todo [list] | add <text> | done <item> | reopen <item>
                 | edit <item> --to <text> | park <item> [--reason <why>] | unpark <item>
                 | drop <item>";

/// Runs `todo` with the arguments after it, for the project of this folder.
pub fn command(data_dir: &Path, args: &[String]) -> Outcome {
    let action = parse(args)?;
    println!("{}", run(data_dir, &project_dir()?, &action)?);
    Ok(true)
}

fn parse(args: &[String]) -> Result<Action, String> {
    let (name, rest) = match args.split_first() {
        Some((name, rest)) => (name.as_str(), rest),
        None => ("list", args),
    };
    // What follows the flag is its value, and what is before it is the item or the text.
    let flag = match name {
        "edit" => Some("--to"),
        "park" => Some("--reason"),
        _ => None,
    };
    let at = flag.and_then(|flag| rest.iter().position(|arg| arg == flag));
    let (words, value) = match at {
        Some(at) => (&rest[..at], rest[at + 1..].join(" ")),
        None => (rest, String::new()),
    };
    let words = words.join(" ");
    let action = match name {
        "add" => Action::new(name, "", &words, ""),
        "edit" => Action::new(name, &words, &value, ""),
        "park" => Action::new(name, &words, "", &value),
        "list" if !words.is_empty() => return Err(USAGE.to_string()),
        _ => Action::new(name, &words, "", ""),
    };
    action.map_err(|why| format!("{why}\n{USAGE}"))
}
