//! Removes secrets from text before it is stored. Pattern-based, so it cannot catch everything.

use std::sync::LazyLock;

use regex::{Captures, Regex};

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("built-in pattern")
}

/// Secrets recognised by their own shape, in the order they are removed.
static SHAPES: LazyLock<[(Regex, &str); 5]> = LazyLock::new(|| {
    [
        (
            re(
                r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----(?s:.)*?(?:-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|\z)",
            ),
            "[removed: private key]",
        ),
        (
            re(r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+"),
            "[removed: jwt]",
        ),
        (
            re(concat!(
                r"\b(?:sk-ant-[A-Za-z0-9_-]{10,}|sk-[A-Za-z0-9_-]{20,}",
                r"|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}",
                r"|xox[abprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{30,}",
                r"|glpat-[A-Za-z0-9_-]{16,}|npm_[A-Za-z0-9]{30,})",
            )),
            "[removed: api key]",
        ),
        (
            re(
                r#"(?i)(authorization(?:\\?["'])?[ \t]*[:=][ \t]*(?:\\?["'])?)(?:bearer|basic|token)[ \t]+[A-Za-z0-9._~+/=-]{6,}"#,
            ),
            "${1}[removed: authorization]",
        ),
        (
            re(r#"\b([A-Za-z][A-Za-z0-9+.-]*://[^\s/:@"']*:)[^\s/"']+@"#),
            "${1}[removed: password]@",
        ),
    ]
});

const NAMES: &str = "(?:password|passwd|pwd|secret|token|api[_-]?key|access[_-]?key|account[_-]?key|private[_-]?key)";

/// A value: in escaped quotes, in quotes (closed or cut off), or bare.
const VALUE: &str = r#"(?:(?P<eo>\\")(?P<ev>[^"\\\n]+)(?P<ec>\\")|(?P<qo>")(?P<qv>[^"\n]+)(?P<qc>"?)|(?P<so>')(?P<sv>[^'\n]+)(?P<sc>'?)|(?P<bv>[^\s"';]+))"#;

/// Secrets recognised by the name they are given to: `name = value` and `--name value`.
static NAMED: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        re(&format!(
            r#"(?i)(?P<pre>{NAMES}(?:[_-]?(?:key|value|base))*s?\d*(?:\\?["'])?[ \t]*(?::=|=>|==|=|:)[ \t]*){VALUE}"#
        )),
        re(&format!(r"(?i)(?P<pre>--[a-z0-9-]*{NAMES}[ \t]+){VALUE}")),
    ]
});

/// Replaces anything that looks like a secret with `[removed: <kind>]`.
pub fn scrub(text: &str) -> String {
    let mut out = text.to_string();
    for (pattern, marker) in SHAPES.iter() {
        out = pattern.replace_all(&out, *marker).into_owned();
    }
    for pattern in NAMED.iter() {
        out = pattern.replace_all(&out, redact_value).into_owned();
    }
    out
}

fn redact_value(found: &Captures) -> String {
    let group = |name| found.name(name).map_or("", |m| m.as_str());
    let (open, mut value, mut close) = [("eo", "ev", "ec"), ("qo", "qv", "qc"), ("so", "sv", "sc")]
        .into_iter()
        .find(|(_, v, _)| found.name(v).is_some())
        .map_or(("", group("bv"), ""), |(o, v, c)| {
            (group(o), group(v), group(c))
        });
    if open.is_empty() {
        // Punctuation after a bare value belongs to the sentence or code around it.
        let trimmed = value.trim_end_matches([',', '.', ')', ']', '}']);
        close = &value[trimmed.len()..];
        value = trimmed;
    }
    let placeholder = ["$", "%", "<", "{{", "[removed", "--"]
        .iter()
        .any(|p| value.starts_with(p));
    if placeholder
        || value.chars().count() < 6
        || value.contains('(')
        || value.chars().all(|c| c.is_ascii_digit())
    {
        return found[0].to_string();
    }
    format!("{}{open}[removed: secret]{close}", group("pre"))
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
mod tests {
    use super::*;

    /// Asserts `secret` is gone and `marker` is there, and that a second pass changes nothing.
    fn removed(input: &str, secret: &str, marker: &str) {
        let out = scrub(input);
        assert!(!out.contains(secret), "{input:?} gave {out:?}");
        assert!(out.contains(marker), "{input:?} gave {out:?}");
        assert_eq!(scrub(&out), out, "second pass changed {input:?}");
    }

    #[test]
    fn private_key_blocks() {
        let begin = concat!("-----BEGIN RSA PRIVATE", " KEY-----");
        let end = concat!("-----END RSA PRIVATE", " KEY-----");
        let body = "MIIBfakefakefakefake";
        let whole = format!("before\n{begin}\n{body}\n{end}\nafter");
        assert_eq!(scrub(&whole), "before\n[removed: private key]\nafter");
        removed(
            &format!("cut off\n{begin}\n{body}"),
            body,
            "[removed: private key]",
        );
        let openssh = concat!("-----BEGIN OPENSSH PRIVATE", " KEY-----");
        removed(
            &format!("{openssh}\n{body}"),
            body,
            "[removed: private key]",
        );
    }

    #[test]
    fn api_keys() {
        let tail = "Ab1dEf2hIj3lMn4pQr5tUv6xYz7bCd8fGh9j";
        let keys = [
            format!("{}{tail}", concat!("sk-", "ant-")),
            format!("{}{tail}", concat!("s", "k-")),
            format!("{}{tail}", concat!("gh", "p_")),
            format!("{}{tail}", concat!("github_", "pat_")),
            format!("{}{tail}", concat!("xox", "b-")),
            format!("{}{}", concat!("AK", "IA"), "ABCDEFGHIJ234567"),
            format!("{}{tail}", concat!("AI", "za")),
            format!("{}{tail}", concat!("gl", "pat-")),
            format!("{}{tail}", concat!("np", "m_")),
        ];
        for key in &keys {
            removed(&format!("use {key} here"), key, "[removed: api key]");
        }
    }

    #[test]
    fn jwt() {
        let token = format!(
            "{}.{}.{}",
            concat!("ey", "JhbGciOiJ9"),
            "eyJzdWIiOiJ4In0",
            "c2lnbmF0dXJl"
        );
        removed(&format!("got {token} back"), &token, "[removed: jwt]");
    }

    #[test]
    fn authorization_headers() {
        for scheme in ["Bearer", "Basic"] {
            let value = format!("x{}", "Q7wE9rT2yU4i");
            removed(
                &format!("curl -H \"Authorization: {scheme} {value}\" host"),
                &value,
                "[removed: authorization]",
            );
        }
    }

    #[test]
    fn url_password() {
        let url = format!("postgres://user:{}@host/db", "pa55w0rd");
        assert_eq!(scrub(&url), "postgres://user:[removed: password]@host/db");
        removed(&url, "pa55w0rd", "[removed: password]");
    }

    #[test]
    fn connection_strings() {
        for name in ["Password", "AccountKey"] {
            let text = format!("Server=host;{name}={};Timeout=30", "Zm9vYmFy+/8x==");
            assert_eq!(
                scrub(&text),
                format!("Server=host;{name}=[removed: secret];Timeout=30")
            );
        }
    }

    #[test]
    fn assigned_values() {
        let v = format!("hunter{}", "2-horse");
        let cases = [
            (
                format!("password: \"{v}\""),
                "password: \"[removed: secret]\"",
            ),
            (
                format!("\"client_secret\":\"{v}\""),
                "\"client_secret\":\"[removed: secret]\"",
            ),
            (format!("DB_PASSWORD={v}"), "DB_PASSWORD=[removed: secret]"),
            (format!("api_key = '{v}'"), "api_key = '[removed: secret]'"),
            (
                format!("login --token {v} now"),
                "login --token [removed: secret] now",
            ),
            (
                format!("--client-secret={v}"),
                "--client-secret=[removed: secret]",
            ),
            (
                format!("$env:API_TOKEN = \"{v}\""),
                "$env:API_TOKEN = \"[removed: secret]\"",
            ),
            (
                format!("SECRET_KEY_BASE={v}"),
                "SECRET_KEY_BASE=[removed: secret]",
            ),
            (
                format!("{{\\\"password\\\":\\\"{v}\\\"}}"),
                "{\\\"password\\\":\\\"[removed: secret]\\\"}",
            ),
        ];
        for (input, expected) in &cases {
            assert_eq!(scrub(input), *expected);
            assert_eq!(scrub(expected), *expected);
        }
    }

    #[test]
    fn ordinary_text_is_unchanged() {
        for text in [
            "the password field is required",
            "max_tokens = 4096",
            "token count: 12",
            "password = get_password()",
            "API_KEY=$KEY",
            "secret: %SECRET%",
            "--token <token>",
            "password: {{ vault }}",
            "commit 4f9c2a7b1d3e5f60718293a4b5c6d7e8f9012345",
            "see https://example.com:8080/docs/page?q=1#top",
            "the task-list and risk-register-for-the-next-quarter",
        ] {
            assert_eq!(scrub(text), text);
        }
    }

    #[test]
    fn secret_paths() {
        for path in [
            ".env",
            "/app/.ENV",
            "C:\\app\\.env.local",
            ".env.production",
            "~/.netrc",
            ".claude/.credentials.json",
            ".git-credentials",
            "/h/.ssh/id_rsa",
            "id_ed25519",
            "id_ecdsa",
            "certs/server.PEM",
            "a.pfx",
            "b.p12",
        ] {
            assert!(is_secret_path(path), "{path}");
        }
        for path in [
            ".env.example",
            ".env.sample",
            ".env.template",
            ".env.dist",
            ".env.defaults",
            "environment.rs",
            "id_rsa.pub",
            "src/pem.rs",
            "/app/.env/readme.md",
        ] {
            assert!(!is_secret_path(path), "{path}");
        }
    }
}
