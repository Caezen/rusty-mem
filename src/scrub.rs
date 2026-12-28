//! Removes secrets from text before it is stored. Pattern-based, so it cannot catch everything.

use std::sync::LazyLock;

use regex::{Captures, Regex};

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("built-in pattern")
}

/// Secrets recognised by their own shape, in the order they are removed.
/// `lead` also matches a written-out `\n`, which would otherwise hide the start of a key.
static SHAPES: LazyLock<[(Regex, &str); 5]> = LazyLock::new(|| {
    [
        (
            re(
                r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----(?s:.)*?(?:-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|\z)",
            ),
            "[removed: private key]",
        ),
        (
            re(r"(?P<lead>\b|\\[nrt])eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+"),
            "${lead}[removed: jwt]",
        ),
        (
            re(concat!(
                r"(?P<lead>\b|\\[nrt])(?:sk-ant-[A-Za-z0-9_-]{10,}|sk-[A-Za-z0-9_-]{20,}",
                r"|[sr]k_(?:live|test)_[A-Za-z0-9]{10,}|whsec_[A-Za-z0-9+/=]{16,}",
                r"|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}",
                r"|xox[abprs]-[A-Za-z0-9-]{10,}|xapp-[A-Za-z0-9-]{10,}|(?:AKIA|ASIA)[0-9A-Z]{16}",
                r"|AIza[0-9A-Za-z_-]{30,}|GOCSPX-[A-Za-z0-9_-]{20,}|ya29\.[A-Za-z0-9_-]{20,}",
                r"|glpat-[A-Za-z0-9_-]{16,}|npm_[A-Za-z0-9]{30,}|hf_[A-Za-z0-9]{20,}",
                r"|SG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,})",
            )),
            "${lead}[removed: api key]",
        ),
        (
            re(r#"\b([A-Za-z][A-Za-z0-9+.-]*://[^\s/:@"']*:)[^\s/"']+@"#),
            "${1}[removed: password]@",
        ),
        // A token given as the whole user name. `$`, `{` and the like start placeholders.
        (
            re(r#"(?i)\b((?:git\+)?https?://)[^\s/:@"'?#$%<{\[][^\s/:@"'?#]{7,}@"#),
            "${1}[removed: secret]@",
        ),
    ]
});

/// `curl -u user:password`.
static USER_FLAG: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"(?m)(?P<pre>(?:^|\s)(?:-u[ \t]*|--user(?:[ \t]+|=)))(?:(?P<du>"[^":\n]+:)(?P<dp>[^"\n]+)|(?P<su>'[^':\n]+:)(?P<sp>[^'\n]+)|(?P<bu>[^\s:"'$]+:)(?P<bp>[^\s"']+))"#,
    )
});

static AUTHORIZATION: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"(?i)(?P<pre>authorization(?:\\?["'])?[ \t]*[:=][ \t]*(?:\\?["'])?(?:(?:bearer|basic|token|apikey|api-key|digest)[ \t]+)?)(?P<value>[A-Za-z0-9._~+/=-]{6,})"#,
    )
});

const SCHEMES: [&str; 6] = ["bearer", "basic", "token", "apikey", "api-key", "digest"];

/// Words that follow a secret's name as its type, not its value.
const TYPES: [&str; 9] = [
    "string",
    "String",
    "&String",
    "SecureString",
    "SecretStr",
    "SecretString",
    "boolean",
    "number",
    "undefined",
];

const NAMES: &str = "(?:password|passwd|pwd|secret|token|api[_-]?key|access[_-]?key|account[_-]?key|private[_-]?key)";

/// What may follow the name itself, as in `SECRET_KEY_BASE` or `tokens2`.
const SUFFIX: &str = r"(?:[_-]?(?:key|value|base))*s?\d*";

/// A value in escaped quotes or in quotes (closed or cut off), with any string prefix.
const QUOTED: &str = r#"(?P<eo>\\")(?P<ev>(?:\\\\\\"|\\[^"\n]|[^"\\\n])+)(?P<ec>\\")|(?P<qo>(?:[rRbBuUfF]{1,2}|@)?")(?P<qv>(?:\\.|[^"\\\n])+)(?P<qc>"?)|(?P<so>(?:[rRbBuUfF]{1,2}|@)?')(?P<sv>(?:\\.|[^'\\\n])+)(?P<sc>'?)"#;

const BARE: &str = r#"(?P<bv>[^\s"';]+)"#;
/// After a flag, a word starting with `-` is the next flag.
const BARE_AFTER_FLAG: &str = r#"(?P<bv>[^\s"';-][^\s"';]*)"#;

/// Secrets recognised by what they are given to. Typed declarations come first, so that the
/// value is removed and the type is left.
static NAMED: LazyLock<[Regex; 5]> = LazyLock::new(|| {
    [
        re(&format!(
            r#"(?i)(?P<pre>ConvertTo-SecureString(?:[ \t]+-(?:AsPlainText|Force|String))*[ \t]+)(?:{QUOTED}|{BARE_AFTER_FLAG})"#
        )),
        re(&format!(
            r#"(?i)(?:{QUOTED})(?P<post>[ \t]*\|[ \t]*ConvertTo-SecureString)"#
        )),
        re(&format!(
            r#"(?i)(?P<pre>{NAMES}{SUFFIX}\??:[ \t]*&?(?:'[a-z_]+[ \t]+)?[a-z_][\w.]*(?:<[^=\n"]*>|\[[^\]\n]*\])?(?:[ \t]*\|[ \t]*[\w.]+)*\??[ \t]*=[ \t]*)(?:{QUOTED})"#
        )),
        re(&format!(
            r#"(?i)(?P<pre>{NAMES}{SUFFIX}(?:\\?["'])?[ \t]*(?::=|=>|==|=|:)[ \t]*)(?:{QUOTED}|{BARE})"#
        )),
        // `--client-secret x` and PowerShell's `-ClientSecret x`.
        re(&format!(
            r#"(?im)(?P<pre>(?:^|[\s("'\[,])--?[a-z0-9-]*{NAMES}{SUFFIX}[ \t]+)(?:{QUOTED}|{BARE_AFTER_FLAG})"#
        )),
    ]
});

/// Replaces anything that looks like a secret with `[removed: <kind>]`.
pub fn scrub(text: &str) -> String {
    let mut out = text.to_string();
    for (pattern, marker) in SHAPES.iter() {
        out = pattern.replace_all(&out, *marker).into_owned();
    }
    out = USER_FLAG.replace_all(&out, redact_user_flag).into_owned();
    out = AUTHORIZATION
        .replace_all(&out, redact_authorization)
        .into_owned();
    for pattern in NAMED.iter() {
        out = pattern.replace_all(&out, redact_value).into_owned();
    }
    out
}

fn is_placeholder(value: &str) -> bool {
    ["$", "%", "<", "{{", "[removed", "--"]
        .iter()
        .any(|p| value.starts_with(p))
}

fn redact_user_flag(found: &Captures) -> String {
    let either = |a, b, c| {
        let part = found
            .name(a)
            .or_else(|| found.name(b))
            .or_else(|| found.name(c));
        part.map_or("", |m| m.as_str())
    };
    let password = either("dp", "sp", "bp");
    if is_placeholder(password) || password.chars().all(|c| c.is_ascii_digit()) {
        return found[0].to_string();
    }
    let user = either("du", "su", "bu");
    format!("{}{user}[removed: password]", &found["pre"])
}

fn redact_authorization(found: &Captures) -> String {
    let value = &found["value"];
    if SCHEMES.iter().any(|s| value.eq_ignore_ascii_case(s)) || TYPES.contains(&value) {
        return found[0].to_string();
    }
    format!("{}[removed: authorization]", &found["pre"])
}

/// True for a bare value that is code: a call, a parenthesised expression or a type.
fn is_code(value: &str) -> bool {
    let call = value.split_once('(').is_some_and(|(name, rest)| {
        let identifier = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || "_.:-".contains(c));
        identifier && (rest.is_empty() || rest.contains(')') || rest.ends_with(','))
    });
    let trimmed = value.trim_end_matches([',', '.', ')', ']', '}']);
    call || value.starts_with('(')
        || TYPES.contains(&trimmed)
        || ["Option<", "Vec<"].iter().any(|t| value.starts_with(t))
}

fn redact_value(found: &Captures) -> String {
    let group = |name| found.name(name).map_or("", |m| m.as_str());
    let (open, mut value, mut close) = [("eo", "ev", "ec"), ("qo", "qv", "qc"), ("so", "sv", "sc")]
        .into_iter()
        .find(|(_, v, _)| found.name(v).is_some())
        .map_or(("", group("bv"), ""), |(o, v, c)| {
            (group(o), group(v), group(c))
        });
    let mut code = false;
    if open.is_empty() {
        code = is_code(value);
        // Punctuation after a bare value belongs to the sentence or code around it.
        let trimmed = value.trim_end_matches([',', '.', ')', ']', '}']);
        close = &value[trimmed.len()..];
        value = trimmed;
    }
    if code
        || is_placeholder(value)
        || value.chars().count() < 6
        || value.chars().all(|c| c.is_ascii_digit())
    {
        return found[0].to_string();
    }
    format!(
        "{}{open}[removed: secret]{close}{}",
        group("pre"),
        group("post")
    )
}

/// True for files whose contents are secret, such as `.env` and private keys.
pub fn is_secret_path(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let name = name.to_ascii_lowercase();
    if let Some(suffix) = name.strip_prefix(".env.") {
        return !["example", "sample", "template", "dist", "defaults"].contains(&suffix);
    }
    matches!(
        name.as_str(),
        ".env"
            | ".netrc"
            | ".credentials.json"
            | ".git-credentials"
            | "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
    ) || [".pem", ".pfx", ".p12"].iter().any(|e| name.ends_with(e))
}

#[cfg(test)]
mod tests;
