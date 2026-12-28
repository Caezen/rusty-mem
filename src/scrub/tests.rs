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

fn fake() -> String {
    format!("Zq7{}", "mK2vLx9pRt4w")
}

/// Each input holds `{S}` where the made-up secret goes.
fn all_removed(cases: &[&str]) {
    let secret = fake();
    for case in cases {
        let input = case.replace("{S}", &secret);
        removed(&input, &secret, "[removed: ");
    }
}

#[test]
fn powershell_parameters() {
    all_removed(&[
        "Connect-Thing -Password '{S}' -Verbose",
        "New-App -ClientSecret {S}",
        "Invoke-Api -ApiKey \"{S}\"",
        "$s = ConvertTo-SecureString \"{S}\" -AsPlainText -Force",
        "ConvertTo-SecureString -String '{S}' -AsPlainText -Force",
        "'{S}' | ConvertTo-SecureString -AsPlainText -Force",
    ]);
}

#[test]
fn curl_user_and_password() {
    all_removed(&[
        "curl -u admin:{S} https://host",
        "curl --user admin:{S} host",
        "curl -u \"admin:{S}\" host",
        "curl -u 'admin:two words {S}' host",
        "curl --user=admin:{S} host",
    ]);
}

#[test]
fn quoted_values_with_brackets() {
    all_removed(&[
        "password = \"a({S}\"",
        "client_secret: '{S}(x)'",
        "password=ab({S}",
    ]);
}

#[test]
fn typed_and_prefixed_values() {
    let secret = fake();
    for (input, expected) in [
        (
            "const token: string = \"{S}\";",
            "const token: string = \"{R}\";",
        ),
        (
            "const API_KEY: &str = \"{S}\";",
            "const API_KEY: &str = \"{R}\";",
        ),
        (
            "api_key: &'static str = \"{S}\"",
            "api_key: &'static str = \"{R}\"",
        ),
        (
            "password: Option<String> = '{S}'",
            "password: Option<String> = '{R}'",
        ),
        ("password = b\"{S}\"", "password = b\"{R}\""),
        ("secret = rb'{S}'", "secret = rb'{R}'"),
    ] {
        let input = input.replace("{S}", &secret);
        let expected = expected.replace("{R}", "[removed: secret]");
        assert_eq!(scrub(&input), expected);
        assert_eq!(scrub(&expected), expected);
    }
}

#[test]
fn more_key_prefixes() {
    let tail = "Ab1dEf2hIj3lMn4pQr5tUv6xYz7bCd8fGh9j";
    for prefix in [
        concat!("sk_", "live_"),
        concat!("sk_", "test_"),
        concat!("rk_", "live_"),
        concat!("wh", "sec_"),
        concat!("h", "f_"),
        concat!("GOC", "SPX-"),
        concat!("ya", "29."),
        concat!("xa", "pp-"),
    ] {
        let key = format!("{prefix}{tail}");
        removed(&format!("use {key} here"), &key, "[removed: api key]");
    }
    let aws = format!("{}{}", concat!("AS", "IA"), "ABCDEFGHIJ234567");
    removed(&aws, &aws, "[removed: api key]");
    let grid = format!("{}{tail}.{tail}", concat!("S", "G."));
    removed(&grid, &grid, "[removed: api key]");
}

#[test]
fn escapes_headers_and_urls() {
    all_removed(&[
        "password: \"ab\\\"{S}\"",
        "password = 'ab\\'{S}'",
        "{\\\"password\\\":\\\"ab\\\\\\\"{S}\\\"}",
        "Authorization: ApiKey {S}",
        "Authorization: {S}",
        "\"authorization\": \"{S}\"",
        "git clone https://{S}@host/repo.git",
    ]);
    let key = format!("{}{}", concat!("gh", "p_"), "Ab1dEf2hIj3lMn4pQr5tUv6x");
    removed(&format!("one\\n{key}"), &key, "one\\n[removed: api key]");
}

#[test]
fn ordinary_commands_and_code_are_unchanged() {
    for text in [
        "token: string",
        "  token: string;",
        "const password: String,",
        "authorization: string",
        "git push -u origin main",
        "docker run -u 1000:1000 image",
        "Authorization: Bearer $TOKEN",
        "git clone https://$TOKEN@host/repo.git",
        "ssh://git@host/repo.git",
        "Connect-Thing -Password $pw",
        "Connect-Thing -Password (Read-Host -AsSecureString)",
        "ConvertTo-SecureString $plain -AsPlainText -Force",
        "api_key = os.getenv(\"API_KEY\")",
        "secret = load_secret(name)",
        "- password reset is broken",
    ] {
        assert_eq!(scrub(text), text);
    }
}
