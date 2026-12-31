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
        r"|\{\s*(?:\*\*os\.environ|\.\.\.process\.env)\b",
        r"|dict\(\s*os\.environ\b[^()]*\)\s*[,)])",
    ))
    .expect("built-in pattern")
});

/// Asking whether one name is set, which prints no value.
static TESTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?P<pre>["']\s*|\bnot\s+|\b(?:if|and|or)\s+\w+\s+)in\s+os\.environ"#,
        r"(?P<post>\z|[^\w.\[])",
    ))
    .expect("built-in pattern")
});

/// A copy kept in a variable, which is not followed further.
static COPIED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?P<pre>\A|;)\s*[\w.]+\s*=\s*(?:os\.environ(?:\.copy\(\))?|dict\(\s*os\.environ\b[^()]*\))",
        r"\s*(?P<post>;|\z)",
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

/// Whether a line of code prints the environment, leaving out what only hands it on, copies
/// it or asks after one name. `imported` remembers that `environ` has been taken by itself.
fn prints(dumps: &Regex, code: &str, imported: &mut bool) -> bool {
    *imported |= IMPORTED.is_match(code);
    let code = PASSED.replace_all(code, " ");
    let code = TESTED.replace_all(&code, "${pre}${post}");
    let code = COPIED.replace_all(&code, "${pre}${post}");
    dumps.is_match(&code) || *imported && BARE.is_match(&code)
}

/// Whether code given to a program as input, not as a word of its command line, prints the
/// environment.
pub(super) fn input(command: &str) -> bool {
    // A backslash or backtick before a quote escapes it in one shell and not in another, so
    // the command is read each way.
    here_strings(command)
        || ["\\`", "\\", "`", ""]
            .iter()
            .filter(|escapes| escapes.chars().all(|c| command.contains(c)))
            .any(|escapes| given(command, escapes))
}

/// PowerShell's here-strings, `@'` or `@"` to the same reversed at the start of a line: whether
/// one holds code that prints the environment and the rest of the command runs such code.
fn here_strings(command: &str) -> bool {
    if !command.contains("@'") && !command.contains("@\"") {
        return false;
    }
    let (mut bodies, mut run) = (Vec::new(), Vec::<&Regex>::new());
    let mut end = None;
    for line in command.lines() {
        let rest = match end {
            Some(closing) => match line.trim_start().strip_prefix(closing) {
                Some(rest) => rest,
                None => {
                    bodies.push(line);
                    continue;
                }
            },
            None => line,
        };
        let opened = [("@'", "'@"), ("@\"", "\"@")]
            .iter()
            .find_map(|(open, closing)| Some((rest.trim_end().strip_suffix(open)?, *closing)));
        let outside = opened.map_or(rest, |(before, _)| before);
        end = opened.map(|(_, closing)| closing);
        for word in split(outside).iter().flatten() {
            // Not a file that only starts like an interpreter, such as `python.py`.
            let name = program(word);
            let version = name.strip_prefix("python");
            let file =
                version.is_some_and(|v| v.contains(|c: char| !c.is_ascii_digit() && c != '.'));
            if let Some(dumps) = interpreter(name).filter(|_| !file)
                && !run.iter().any(|seen| std::ptr::eq(*seen, dumps))
            {
                run.push(dumps);
            }
        }
    }
    run.iter().any(|dumps| {
        let mut imported = false;
        bodies.iter().any(|line| prints(dumps, line, &mut imported))
    })
}

/// Whether a heredoc, or quoted code over several lines, gives a program code that prints the environment. One written to a
/// file is not looked at. A shell's heredoc needs nothing here: each of its lines is read as
/// a command.
fn given(command: &str, escapes: &str) -> bool {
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
            Some((dumps, End::Quote(quote))) => match closes(line, quote, escapes) {
                Some(at) => (dumps, &line[..at], Some(&line[at + 1..])),
                None => (dumps, line, None),
            },
            None => {
                open = heredoc(line).map(|(dumps, word)| (dumps, End::Word(word)));
                if open.is_some() {
                    continue;
                }
                let Some((dumps, quote, code)) = quoted(line, escapes) else {
                    continue;
                };
                open = Some((dumps, End::Quote(quote)));
                (dumps, code, None)
            }
        };
        if prints(dumps, code, &mut imported) {
            return true;
        }
        if let Some(rest) = rest {
            open = quoted(rest, escapes).map(|(dumps, quote, _)| (dumps, End::Quote(quote)));
        }
    }
    false
}

/// Where the quote that is open closes.
fn closes(text: &str, quote: char, escapes: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == quote {
            return Some(at);
        }
        if quote == '"' && escapes.contains(c) {
            chars.next();
        }
    }
    None
}

/// The quoted code a line leaves open for a program that runs code: what to look for, the
/// quote, and the code so far.
fn quoted<'a>(line: &'a str, escapes: &str) -> Option<(&'static Regex, char, &'a str)> {
    let mut from = 0;
    loop {
        let found = QUOTED.captures_at(line, from)?.get(1)?;
        let quote = found.as_str().chars().next()?;
        if let Some(at) = closes(&line[found.end()..], quote, escapes) {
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
