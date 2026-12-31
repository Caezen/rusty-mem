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

/// Python's whole environment taken by its bare name, and the printing of it.
static IMPORTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bfrom\s+os\s+import\b[^;]*\benviron\b").expect("built-in pattern")
});
static BARE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(?:print|pprint|dict|str|repr|dumps)\s*\(\s*(?:\*\*)?environ\s*(?:[,)]|$)",
        r"|(?:\A|[^\w.])environ\.(?:items|copy|values)\b",
    ))
    .expect("built-in pattern")
});

/// The environment handed on to another program, which prints nothing.
static PASSED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?:\A|[,({])\s*env\s*[=:]\s*(?:(?:os\.environ(?:\.copy\(\))?|process\.env)\s*(?:[,)}]|$)",
        r"|\{\s*(?:\*\*os\.environ|\.\.\.process\.env)\b)",
    ))
    .expect("built-in pattern")
});

/// What has a program take the quoted text after it as code.
static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:\A|\s)(?:-[a-z]*[cep]|--eval|--print|eval|<<<)(?:[ \t]*|=)(["'])"#)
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

/// Whether code given on a command line takes the bare `environ` and prints it.
pub(super) fn bare(code: &str) -> bool {
    IMPORTED.is_match(code) && BARE.is_match(code)
}

/// Where the input being read ends.
enum End<'a> {
    /// At the line holding only this word.
    Word(&'a str),
    /// At this quote.
    Quote(char),
}

/// Whether a heredoc, or quoted code over several lines, gives a program code that prints the environment. One written to a
/// file is not looked at. A shell's heredoc needs nothing here: each of its lines is read as
/// a command.
pub(super) fn input(command: &str) -> bool {
    // What to look for, and where the input ends.
    let mut open: Option<(&Regex, End)> = None;
    let mut imported = false;
    for line in command.lines() {
        // The code on this line, and the text after it where it ends here.
        let (dumps, code, rest) = match open {
            Some((_, End::Word(word))) if line.trim() == word => {
                open = None;
                continue;
            }
            Some((dumps, End::Word(_))) => (dumps, line, None),
            Some((dumps, End::Quote(quote))) => match closes(line, quote) {
                Some(at) => (dumps, &line[..at], Some(&line[at + 1..])),
                None => (dumps, line, None),
            },
            None => {
                open = heredoc(line).map(|(dumps, word)| (dumps, End::Word(word)));
                if open.is_some() {
                    continue;
                }
                let Some((dumps, quote, code)) = quoted(line) else {
                    continue;
                };
                open = Some((dumps, End::Quote(quote)));
                (dumps, code, None)
            }
        };
        imported |= IMPORTED.is_match(code);
        let code = PASSED.replace_all(code, " ");
        if dumps.is_match(&code) || imported && BARE.is_match(&code) {
            return true;
        }
        if let Some(rest) = rest {
            open = quoted(rest).map(|(dumps, quote, _)| (dumps, End::Quote(quote)));
        }
    }
    false
}

/// Where the quote that is open closes.
fn closes(text: &str, quote: char) -> Option<usize> {
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == quote {
            return Some(at);
        }
        if quote == '"' && matches!(c, '\\' | '`') {
            chars.next();
        }
    }
    None
}

/// The quoted code a line leaves open for a program that runs code: what to look for, the
/// quote, and the code so far.
fn quoted(line: &str) -> Option<(&'static Regex, char, &str)> {
    let mut from = 0;
    loop {
        let found = QUOTED.captures_at(line, from)?.get(1)?;
        let quote = found.as_str().chars().next()?;
        if let Some(at) = closes(&line[found.end()..], quote) {
            // Whole on this line, so read with it.
            from = found.end() + at + 1;
            continue;
        }
        // Only the command the quote belongs to: not one that a message merely names.
        let command = split(&line[..found.start()]).pop()?;
        let dumps = command.iter().find_map(|word| interpreter(program(word)))?;
        return Some((dumps, quote, &line[found.end()..]));
    }
}

/// The heredoc a line opens with a program that runs code, or pipes into one.
fn heredoc(line: &str) -> Option<(&'static Regex, &str)> {
    let end = HEREDOC.captures(line)?.get(1)?.as_str();
    let dumps = split(line)
        .iter()
        .flatten()
        .find_map(|word| interpreter(program(word)))?;
    Some((dumps, end))
}
