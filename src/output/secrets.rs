//! Commands whose output is not to be kept at all, because it is likely to be secret: they
//! read a secret file or print secrets by design. It goes by the words of the command, so
//! it cannot catch everything, and where it is unsure it says secret.

use crate::scrub::is_secret_path;

/// Programs that run what follows them.
const SHELLS: [&str; 9] = [
    "bash",
    "sh",
    "zsh",
    "pwsh",
    "powershell",
    "cmd",
    "ssh",
    "wsl",
    "xargs",
];

/// Words before a program that do not change what it prints.
const BEFORE: [&str; 6] = ["sudo", "command", "builtin", "exec", "time", "nohup"];

/// How far into a shell's arguments the command is looked for, so that a long script cannot
/// hold the write lock.
const ARGUMENTS: usize = 16;

/// A program, and words that together make it print a secret.
const PRINTING: [(&str, &[&str]); 33] = [
    ("gh", &["auth", "token"]),
    ("gh", &["auth", "--show-token"]),
    ("gh", &["auth", "-t"]),
    ("gcloud", &["print-access-token"]),
    ("gcloud", &["print-identity-token"]),
    ("gcloud", &["secrets", "access"]),
    ("az", &["get-access-token"]),
    ("az", &["keyvault", "secret"]),
    ("az", &["keys", "list"]),
    ("aws", &["get-secret-value"]),
    ("aws", &["--with-decryption"]),
    ("aws", &["get-session-token"]),
    ("aws", &["get-login-password"]),
    ("aws", &["export-credentials"]),
    ("aws", &["configure", "get"]),
    ("op", &["read"]),
    ("op", &["item", "get"]),
    ("pass", &["show"]),
    ("bw", &["get"]),
    ("vault", &["read"]),
    ("vault", &["kv", "get"]),
    ("kubectl", &["get", "secret"]),
    ("kubectl", &["get", "secrets"]),
    ("kubectl", &["config", "view", "--raw"]),
    ("heroku", &["config"]),
    ("doppler", &["secrets"]),
    ("security", &["find-generic-password"]),
    ("security", &["find-internet-password"]),
    ("secret-tool", &["lookup"]),
    ("git", &["credential"]),
    ("gpg", &["--decrypt"]),
    ("gpg", &["-d"]),
    ("get-secret", &[]),
];

/// Parts of a variable's name that say its value is secret.
const NAMES: [&str; 7] = [
    "key", "token", "secret", "password", "passwd", "pwd", "cred",
];

/// Whether a command names a secret file or prints secrets.
pub(super) fn command(command: &str) -> bool {
    let lower = command.to_lowercase().replace("${", "$");
    let anywhere = ["getenvironmentvariable", "convertfrom-securestring"];
    let environment = |word: &str| {
        let word = word.trim_matches(['"', '\'']);
        word.starts_with("env:") || word.ends_with("/environ")
    };
    path(command)
        || anywhere.iter().any(|part| lower.contains(part))
        || lower.split_whitespace().any(environment)
        || lower
            .split([';', '|', '&', '\n', '\r', '(', ')', '{', '}', '`'])
            .any(segment)
}

/// Whether any word of the text names a secret file, quoted or not.
pub(super) fn path(text: &str) -> bool {
    let between = |c: char| c.is_whitespace() || "\"'`()<>|;&=,:{}".contains(c);
    text.split(between).any(|word| {
        let word = word.trim_end_matches(['*', '?']).replace('\\', "/");
        let word = word.to_lowercase();
        let name = word.rsplit('/').next().unwrap_or_default();
        is_secret_path(&word)
            || [".aws/credentials", ".kube/config"]
                .iter()
                .any(|end| word.ends_with(end))
            || [".npmrc", ".pypirc", "id_dsa"].contains(&name)
            || name.ends_with(".key") && !name.starts_with('.')
    })
}

/// One simple command, in lower case.
fn segment(text: &str) -> bool {
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|word| word.trim_matches(['"', '\'']))
        .filter(|word| !word.is_empty())
        .skip_while(|word| BEFORE.contains(word) || is_assignment(word))
        .collect();
    let Some(first) = words.first() else {
        return false;
    };
    // A shell's own arguments hold the command, so each word could be where it starts.
    let starts = if SHELLS.contains(&program(first)) {
        words.len().min(ARGUMENTS)
    } else {
        1
    };
    (0..starts).any(|at| prints(&words[at..]))
}

fn program(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    name.strip_suffix(".exe").unwrap_or(name)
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
        // With a command after it, it runs that.
        "env" => rest
            .iter()
            .all(|word| word.starts_with('-') || word.contains('=')),
        "printenv" => true,
        "set" => rest.is_empty(),
        "export" | "declare" | "typeset" => flags_only,
        "echo" | "printf" | "write" | "write-output" | "write-host" => {
            rest.iter().any(|word| is_secret_variable(word))
        }
        // PowerShell prints a variable given by itself.
        _ if words.len() == 1 && words[0].starts_with('$') => is_secret_variable(words[0]),
        _ => PRINTING.iter().any(listed),
    }
}

fn is_secret_variable(word: &str) -> bool {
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
