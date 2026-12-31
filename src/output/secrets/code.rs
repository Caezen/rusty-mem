//! Code that prints the whole environment, given on a command line or as input to the
//! program that runs it.

use std::sync::LazyLock;

use regex::Regex;

use super::{program, split};

/// The whole environment as Python or Node code names it, not one variable of it.
static ENVIRONMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:os\.environ|process\.env)(?:\z|[^\w\[.]|\.(?:items|copy|values)\b)")
        .expect("built-in pattern")
});

/// The same for Ruby's `ENV`, in lower case.
static RUBY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?:\A|[^\w.$'":-])env(?:\z|[^\w\[.'":=/-]"#,
        r"|\.(?:to_h|to_hash|to_a|inspect|each|each_pair|map|sort|select|filter|reject)\b)",
    ))
    .expect("built-in pattern")
});

/// A heredoc, and the word that ends it.
static HEREDOC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:\A|[^<])<<[-~]?[ \t]*\\?["']?([^\s"'<>|;&()\\]+)"#).expect("built-in pattern")
});

/// What to look for in the code of a program, if it is one that runs code.
pub(super) fn interpreter(name: &str) -> Option<&'static Regex> {
    match name {
        "py" | "node" | "bun" | "deno" => Some(&ENVIRONMENT),
        "ruby" => Some(&RUBY),
        // Not a quoted phrase that only starts with the word.
        _ if name.starts_with("python") && !name.contains(' ') => Some(&ENVIRONMENT),
        _ => None,
    }
}

/// Whether a heredoc gives a program code that prints the environment. One written to a
/// file is not looked at. A shell's heredoc needs nothing here: each of its lines is read as
/// a command.
pub(super) fn heredoc(command: &str) -> bool {
    // What to look for, and the word that ends the input.
    let mut open: Option<(&Regex, &str)> = None;
    for line in command.lines() {
        match open {
            Some((_, end)) if line.trim() == end => open = None,
            Some((dumps, _)) if dumps.is_match(line) => return true,
            Some(_) => {}
            None => open = opening(line),
        }
    }
    false
}

/// The heredoc a line opens with a program that runs code, or pipes into one.
fn opening(line: &str) -> Option<(&'static Regex, &str)> {
    let end = HEREDOC.captures(line)?.get(1)?.as_str();
    let dumps = split(line)
        .iter()
        .flatten()
        .find_map(|word| interpreter(program(word)))?;
    Some((dumps, end))
}
