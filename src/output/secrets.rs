//! Commands whose output is not to be kept at all, because it is likely to be secret: they
//! read a secret file or print secrets by design. It goes by the words of the command, so
//! it cannot catch everything, and where it is unsure it says secret.

use std::sync::LazyLock;

use regex::Regex;

use crate::scrub::is_secret_path;

mod code;

/// Programs that run what follows them.
const SHELLS: [&str; 26] = [
    "sudo",
    "doas",
    "su",
    "env",
    "nice",
    "ionice",
    "timeout",
    "stdbuf",
    "setsid",
    "nohup",
    "time",
    "command",
    "exec",
    "bash",
    "sh",
    "zsh",
    "pwsh",
    "powershell",
    "cmd",
    "ssh",
    "wsl",
    "xargs",
    "eval",
    "iex",
    "invoke-expression",
    "watch",
];

/// Words before a program that do not change what it prints.
const BEFORE: [&str; 9] = [
    "builtin", "if", "then", "else", "elif", "while", "until", "do", "!",
];

/// Options of the tools that run a program by name which take no value.
const ALONE: [&str; 17] = [
    "--",
    "-y",
    "--yes",
    "--no",
    "--no-install",
    "-q",
    "--quiet",
    "-v",
    "--verbose",
    "--frozen",
    "--locked",
    "--isolated",
    "--no-project",
    "--no-sync",
    "--all-extras",
    "--dev",
    "--no-dev",
];

/// What has `find` run the words after it, and what ends them.
const EXEC: [&str; 4] = ["-exec", "-execdir", "-ok", "-okdir"];
const EXEC_END: [&str; 3] = [";", "\\", "+"];

/// What ends one command and starts another, outside quotes.
const SEPARATORS: [char; 8] = [';', '|', '&', '(', ')', '{', '}', '`'];

/// How far into a shell's arguments the command is looked for, so that a long script cannot
/// hold the write lock.
const ARGUMENTS: usize = 16;
/// How many commands quoted within commands are looked into.
const NESTED: usize = 3;

/// A program, and words that together make it print a secret.
const PRINTING: [(&str, &[&str]); 50] = [
    ("gh", &["auth", "token"]),
    ("gh", &["auth", "--show-token"]),
    ("gh", &["auth", "-t"]),
    ("gcloud", &["print-access-token"]),
    ("gcloud", &["print-identity-token"]),
    ("gcloud", &["secrets", "access"]),
    ("az", &["get-access-token"]),
    ("az", &["keyvault", "secret", "show"]),
    ("az", &["keyvault", "secret", "set"]),
    ("az", &["keyvault", "secret", "download"]),
    ("az", &["keys", "list"]),
    ("az", &["keys", "renew"]),
    ("az", &["appsettings", "list"]),
    ("az", &["appsettings", "set"]),
    ("az", &["connection-string", "list"]),
    ("az", &["show-connection-string"]),
    ("az", &["credential", "show"]),
    ("az", &["credential", "reset"]),
    ("az", &["create-for-rbac"]),
    ("aws", &["get-secret-value"]),
    ("aws", &["batch-get-secret-value"]),
    ("aws", &["--with-decryption"]),
    ("aws", &["get-session-token"]),
    ("aws", &["assume-role"]),
    ("aws", &["assume-role-with-web-identity"]),
    ("aws", &["assume-role-with-saml"]),
    ("aws", &["create-access-key"]),
    ("aws", &["get-login-password"]),
    ("aws", &["get-authorization-token"]),
    ("aws", &["generate-db-auth-token"]),
    ("aws", &["export-credentials"]),
    ("aws", &["configure", "get"]),
    ("op", &["read"]),
    ("op", &["item", "get"]),
    ("pass", &["show"]),
    ("bw", &["get"]),
    ("vault", &["read"]),
    ("vault", &["kv", "get"]),
    ("vercel", &["env", "pull"]),
    ("doppler", &["secrets"]),
    ("security", &["find-generic-password"]),
    ("security", &["find-internet-password"]),
    ("secret-tool", &["lookup"]),
    ("git", &["credential"]),
    ("gpg", &["--decrypt"]),
    ("gpg", &["-d"]),
    ("compgen", &["-e"]),
    ("compgen", &["-v"]),
    ("get-secret", &[]),
    ("get-credential", &[]),
];

/// Parts of a variable's name that say its value is secret.
const NAMES: [&str; 7] = [
    "key", "token", "secret", "password", "passwd", "pwd", "cred",
];

/// A `.key` that is a property in code and no file: `$_.Key`, or `(o.key` in a call.
static PROPERTY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\$_(?:\.\w+)*\.key\b|\(\s*\w+(?:\.\w+)*\.key\b").expect("built-in pattern")
});

/// An index, whose own variables are not what is printed: `$h[$key]`.
static INDEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]*\]").expect("built-in pattern"));

/// Whether a command names a secret file or prints secrets.
pub(super) fn command(command: &str) -> bool {
    let lower = command.to_lowercase().replace("${", "$");
    let anywhere = [
        "getenvironmentvariable",
        "convertfrom-securestring",
        "getnetworkcredential",
        "secretvaluetext",
    ];
    // Given back as it is, however it is then used.
    let vault = lower.contains("get-azkeyvaultsecret") && lower.contains("-asp");
    let environment = |word: &str| {
        let word = word.trim_matches(['"', '\'']);
        let variables = word
            .strip_prefix("variable:")
            .is_some_and(|rest| rest.trim_matches(['\\', '/', '*']).is_empty());
        variables || word.starts_with("env:") || word.ends_with("/environ")
    };
    path(command)
        || vault
        || anywhere.iter().any(|part| lower.contains(part))
        || lower.split_whitespace().any(environment)
        || runs(&lower, NESTED)
        || code::input(&lower)
}

/// Whether any word of the text names a secret file, quoted or not.
pub(super) fn path(text: &str) -> bool {
    let text = PROPERTY.replace_all(text, " ");
    let between = |c: char| c.is_whitespace() || "\"'`()<>|;&=,:{}".contains(c);
    text.split(between).any(|word| {
        let word = word.trim_end_matches(['*', '?']).replace('\\', "/");
        let word = word.to_lowercase();
        let name = word.rsplit('/').next().unwrap_or_default();
        let ends = [".aws/credentials", ".kube/config", ".docker/config.json"];
        is_secret_path(&word)
            || ends.iter().any(|end| word.ends_with(end))
            || [".envrc", ".npmrc", ".pypirc", "id_dsa"].contains(&name)
            || name.ends_with(".key") && !name.starts_with('.')
    })
}

/// Whether any command in the text, in lower case, prints secrets.
fn runs(text: &str, nested: usize) -> bool {
    text.lines()
        .flat_map(split)
        .any(|words| simple(&words, nested))
}

/// The commands of one line, each as its words with the quotes taken off and without its
/// redirections. A line with a quote left open is split at every separator, so that nothing
/// hides behind it. A backslash before a quote escapes it in a shell and not in PowerShell, so
/// such a line is read both ways. One with `<<<` is also read with the word after it gone, as
/// a redirection's would be.
fn split(line: &str) -> Vec<Vec<String>> {
    let read = |backslash, here| {
        words(line, true, backslash, here).unwrap_or_else(|| {
            words(line, false, backslash, here).expect("no quote is left open where none opens")
        })
    };
    let escaped = line.contains("\\\"") || line.contains("\\'");
    let mut commands = read(true, true);
    if escaped {
        commands.extend(read(false, true));
    }
    if line.contains("<<<") {
        commands.extend(read(true, false));
        if escaped {
            commands.extend(read(false, false));
        }
    }
    commands
}

/// One reading of a line, with `quotes` or taking every separator as one, and with or without
/// the word after `<<<`. `None` where a quote is left open.
fn words(line: &str, quotes: bool, backslash: bool, input: bool) -> Option<Vec<Vec<String>>> {
    /// Ends the word, unless it is where a redirection goes.
    fn end(word: &mut String, words: &mut Vec<String>, target: &mut bool) {
        if word.is_empty() {
            return;
        }
        let word = std::mem::take(word);
        if !std::mem::take(target) {
            words.push(word);
        }
    }
    let (mut commands, mut found, mut word) = (Vec::new(), Vec::new(), String::new());
    let (mut quote, mut target) = (None, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let escapes = (c == '`' || c == '\\' && backslash) && quote != Some('\'');
        if escapes && let Some(next) = chars.next_if(|n| matches!(n, '"' | '\'')) {
            word.push(next);
        } else if quote == Some(c) {
            quote = None;
        } else if quote.is_some() {
            word.push(c);
        } else if matches!(c, '"' | '\'') {
            quote = quotes.then_some(c);
        } else if matches!(c, '<' | '>') || c == '&' && chars.peek() == Some(&'>') {
            // What follows `<<<` is input, and may be a script.
            let mut after = chars.clone();
            let here = input && c == '<' && after.next() == Some('<') && after.next() == Some('<');
            // The number of a stream is part of the redirection.
            if word.chars().all(|c| c.is_ascii_digit() || c == '*') {
                word.clear();
            }
            end(&mut word, &mut found, &mut target);
            while chars.next_if(|n| "<>&|".contains(*n)).is_some() {}
            while chars.next_if(|n| n.is_whitespace()).is_some() {}
            target = !here;
        } else if SEPARATORS.contains(&c) {
            end(&mut word, &mut found, &mut target);
            target = false;
            commands.push(std::mem::take(&mut found));
        } else if c.is_whitespace() {
            end(&mut word, &mut found, &mut target);
        } else {
            word.push(c);
        }
    }
    end(&mut word, &mut found, &mut target);
    commands.push(found);
    quote.is_none().then_some(commands)
}

/// Whether one command prints secrets, or one quoted within it does.
fn simple(words: &[String], nested: usize) -> bool {
    let mut words: Vec<&str> = words.iter().map(String::as_str).collect();
    // `$x = az …` in PowerShell, with or without the spaces.
    if words.first().is_some_and(|word| word.starts_with('$')) {
        if words.get(1) == Some(&"=") {
            words.drain(..2);
        } else if let Some((_, value)) = words[0].split_once('=') {
            words[0] = value;
        }
    }
    let skipped = words
        .iter()
        .take_while(|word| BEFORE.contains(*word) || is_assignment(word))
        .count();
    let words = &words[skipped..];
    // What `find` runs for each file is a command of its own.
    let found = words.iter().enumerate().any(|(at, word)| {
        EXEC.contains(word) && {
            let after = &words[at + 1..];
            let end = after
                .iter()
                .position(|word| EXEC.contains(word) || EXEC_END.contains(word))
                .unwrap_or(after.len());
            invoked(&after[..end], nested)
        }
    });
    found || invoked(words, nested)
}

/// Whether a program and its arguments print secrets, or the program a tool runs for them.
fn invoked(words: &[&str], nested: usize) -> bool {
    let Some(first) = words.first() else {
        return false;
    };
    let name = program(first);
    let after = match name {
        "npx" => Some(0),
        "uv" | "poetry" | "pipenv" => words.iter().position(|word| *word == "run"),
        "npm" | "pnpm" | "yarn" => words.iter().position(|word| *word == "exec"),
        _ => None,
    };
    after.is_some_and(|at| started(&words[at + 1..], nested)) || direct(words, nested)
}

/// Whether the program a runner starts prints secrets: the first word that is not one of the
/// runner's options, and the next too where the first could be an option's value.
fn started(words: &[&str], nested: usize) -> bool {
    let mut value = false;
    for (at, word) in words.iter().enumerate().take(ARGUMENTS) {
        if word.starts_with('-') {
            value = !ALONE.contains(word) && !word.contains('=');
            continue;
        }
        // A script, as `npx -c` takes one.
        let script = word.contains(|c: char| c.is_whitespace() || SEPARATORS.contains(&c));
        if script && nested > 0 && runs(word, nested - 1) || direct(&words[at..], nested) {
            return true;
        }
        let name = program(word);
        // A shell has had every later word looked at. Another runner has its own program next.
        if SHELLS.contains(&name) {
            break;
        }
        if !value && !["npx", "run", "exec"].contains(&name) {
            break;
        }
        value = false;
    }
    false
}

/// Whether this program prints secrets, without looking for what a runner starts.
fn direct(words: &[&str], nested: usize) -> bool {
    let Some(first) = words.first() else {
        return false;
    };
    let name = program(first);
    // A shell's own arguments hold the command, so each word could be where it starts.
    let shell = SHELLS.contains(&name)
        || ["docker", "podman", "kubectl"].contains(&name) && words.contains(&"exec");
    let starts = if shell { words.len().min(ARGUMENTS) } else { 1 };
    let within = |word: &&str| {
        let substitution = word.contains("$(") || word.contains('`');
        let script = shell && word.contains(|c: char| c.is_whitespace() || SEPARATORS.contains(&c));
        (substitution || script) && nested > 0 && runs(word, nested - 1)
    };
    (0..starts).any(|at| prints(&words[at..])) || words.iter().any(within)
}

fn program(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    [".exe", ".cmd", ".bat", ".ps1"]
        .iter()
        .find_map(|end| name.strip_suffix(end))
        .unwrap_or(name)
}

fn is_assignment(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && word.contains('=')
}

fn prints(words: &[&str]) -> bool {
    let (first, rest) = (program(words[0]), &words[1..]);
    let flags_only = rest.iter().all(|word| word.starts_with('-'));
    let listed = |(name, needed): &(&str, &[&str])| {
        first == *name && needed.iter().all(|word| rest.contains(word))
    };
    match first {
        "env" => runs_nothing(rest),
        "printenv" => true,
        "set" => rest.is_empty(),
        "export" | "declare" | "typeset" => flags_only,
        "echo" | "printf" | "write" | "write-output" | "write-host" => {
            rest.iter().any(|word| is_secret_variable(word))
        }
        // All of them, or one whose name says it is secret.
        "get-variable" | "gv" => {
            flags_only
                || rest
                    .iter()
                    .any(|w| w.contains('*') || NAMES.iter().any(|part| w.contains(part)))
        }
        "kubectl" | "oc" => {
            // The settings with their certificates and tokens left in.
            let raw = ["config", "view"].iter().all(|word| rest.contains(word))
                && rest.iter().any(|word| word.starts_with("--raw"));
            raw || rest.contains(&"get") && rest.iter().any(|word| is_secrets(word))
        }
        "docker" | "podman" => {
            rest.contains(&"compose") && rest.contains(&"config") || inspects_settings(rest)
        }
        "docker-compose" => rest.contains(&"config"),
        "heroku" => rest
            .iter()
            .any(|word| word.starts_with("config") || *word == "auth:token"),
        _ if code::interpreter(first).is_some_and(|dumps| {
            rest.iter()
                .any(|word| dumps.is_match(word) || code::bare(word))
        }) =>
        {
            true
        }
        // PowerShell prints a variable given by itself.
        _ if words.len() == 1 && words[0].starts_with('$') => is_secret_variable(words[0]),
        _ => PRINTING.iter().any(listed),
    }
}

/// Whether `env` with these arguments runs no command, and so prints the environment.
fn runs_nothing(rest: &[&str]) -> bool {
    let mut rest = rest.iter();
    while let Some(word) = rest.next() {
        if matches!(*word, "--unset" | "--chdir") {
            rest.next();
        } else if let Some(flags) = word.strip_prefix('-').filter(|f| !f.starts_with('-')) {
            // `-u` and `-C` take the next word where nothing follows them in their own.
            if flags
                .find(['u', 'c'])
                .is_some_and(|at| at + 1 == flags.len())
            {
                rest.next();
            }
        } else if !word.starts_with('-') && !word.contains('=') {
            return false;
        }
    }
    true
}

/// Whether a `kubectl` argument names secrets: `secrets`, `secret/db`, `secret,cm`.
fn is_secrets(word: &str) -> bool {
    !word.starts_with('-')
        && word.split(',').any(|part| {
            let kind = part.split(['/', '.']).next().unwrap_or_default();
            kind == "secret" || kind == "secrets"
        })
}

/// `docker inspect` of a container or image, which shows its environment unless a format
/// picks something else.
fn inspects_settings(rest: &[&str]) -> bool {
    let other = ["volume", "network", "context", "node", "buildx"];
    if !rest.contains(&"inspect") || rest.iter().any(|word| other.contains(word)) {
        return false;
    }
    let format = rest.iter().enumerate().find_map(|(at, word)| match *word {
        "--format" | "-f" => rest.get(at + 1).copied(),
        _ => word.strip_prefix("--format="),
    });
    format.is_none_or(|format| {
        ["env", ".config", "json .", "{{.}}"]
            .iter()
            .any(|part| format.contains(part))
            || format == "json"
    })
}

fn is_secret_variable(word: &str) -> bool {
    let word = INDEX.replace_all(word, "");
    word.split('$').skip(1).any(|after| {
        let after = after.strip_prefix("env:").unwrap_or(after);
        let name = after
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or_default();
        // The working folder, not a password.
        !["pwd", "oldpwd"].contains(&name) && NAMES.iter().any(|part| name.contains(part))
    })
}
