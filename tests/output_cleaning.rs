//! What is taken out of command output, and what is not kept at all.

use serde_json::json;

mod common;
mod printed;
use printed::*;

/// What is stored of each of these, one command each, in one home.
fn each(commands: &[&str]) -> Vec<(String, usize)> {
    let home = started();
    let mut before = 0;
    commands
        .iter()
        .enumerate()
        .map(|(n, command)| {
            let id = format!("t{n}");
            home.chat("s1", &ran(&id, command, "fine"));
            let now = outputs(&home).len();
            let added = now - before;
            before = now;
            (command.to_string(), added)
        })
        .collect()
}

/// Every command either review named, and those like them: whether its output is kept. A
/// change for one must not lose another.
#[test]
fn which_commands_keep_their_output() {
    let blocked = [
        "Get-AzKeyVaultSecret -VaultName v -Name n -AsPlainText",
        "$s = Get-AzKeyVaultSecret -VaultName v -Name n -AsPlainText; $s",
        "$t = az account get-access-token",
        "$t=gh auth token",
        "(Get-Credential).GetNetworkCredential().Password",
        "kubectl get secret/db -o yaml",
        "kubectl get secret,cm -o yaml",
        "kubectl -n x get secrets/db -o json",
        "az functionapp config appsettings list -g r -n a",
        "az webapp config appsettings set -g r -n a --settings A=1",
        "az webapp config connection-string list -g r -n a",
        "az keyvault secret show --vault-name v -n x",
        "az storage account keys list -n x",
        "az storage account show-connection-string -n x",
        "az ad sp create-for-rbac -n x",
        "az.cmd account get-access-token",
        "gh.exe auth token",
        r#"& "C:\Program Files\GitHub CLI\gh.exe" auth token"#,
        r"& 'C:\Program Files (x86)\Azure CLI\wbin\az.cmd' account get-access-token",
        "aws sts assume-role --role-arn x",
        "heroku config:get DATABASE_URL",
        "vercel env pull .env.check",
        "docker inspect api",
        "docker inspect --format '{{json .Config.Env}}' api",
        "docker compose config",
        "docker exec api printenv",
        "Get-Variable",
        "gv api_token",
        "compgen -e",
        r#"echo "$(printenv)""#,
        r#"bash -c "cd x; env""#,
        r#"echo "say \"hi" ; env"#,
        "echo 'don't ; env",
        "cat server.key",
        r#"cat "$HOME/server.key""#,
        "(cat server.key)",
        "cat .envrc",
        "cat ~/.docker/config.json",
        r"type C:\Users\x\.docker\config.json",
        // The rest of what the first review named.
        "aws secretsmanager get-secret-value --secret-id x",
        "aws ssm get-parameter --name x --with-decryption",
        "vault read secret/db",
        "vault kv get secret/db",
        "heroku config -a app",
        "$p | ConvertFrom-SecureString -AsPlainText",
        "Get-Credential",
        // The second review.
        "kubectl config view --raw",
        "oc config view --raw",
        "kubectl config view --raw=true -o json",
        "env 2>&1",
        "env 2>/dev/null | sort",
        "env 2>&1 | grep -i pass",
        "sudo env > /dev/stdout",
        "env &> /dev/stdout",
        "env>/dev/stdout",
        "set 2>&1",
        "printenv 2>&1 | sort",
        "export 2>&1",
        "declare -x >&2",
        "cat <(env)",
        "bash -c 'env 2>&1'",
        "echo 'don't ; env 2>&1",
        "docker compose -f prod.yml config",
        "docker compose -p app config",
        "docker-compose -f prod.yml config",
        "timeout 30 gh auth token",
        "nice env",
        "nice -n 5 printenv",
        "time -p env",
        "env X=1 gh auth token",
        "if true; then env; fi",
        "for i in 1; do printenv; done",
        "! env",
        "su -c 'env'",
        r#"Test-Path "C:\a\"; gh auth token; Test-Path "C:\b\""#,
        r#"python -c "import os; print(os.environ)""#,
        r#"python3 -c "import os; print(dict(os.environ))""#,
        r#"py -c "import os; [print(k) for k in os.environ.items()]""#,
        r#"node -e "console.log(process.env)""#,
        r#"node -p "JSON.stringify(process.env, null, 2)""#,
        "Get-AzKeyVaultSecret -VaultName v -Name n -AsPlain",
        "Get-AzKeyVaultSecret -VaultName v -Name n -AsPlainT",
        // Run by something else.
        r#"eval "cd x; env""#,
        "eval 'printenv'",
        "watch -n1 env",
        "watch printenv",
        "find . -exec printenv ;",
        r"find . -exec env \;",
        "find . -execdir printenv {} ;",
        r"find . -execdir env \;",
        "find . -name x -exec sh -c 'env' +",
        "xargs env",
        "xargs printenv",
        // Options of env that run nothing.
        "env -u FOO",
        "env --unset=FOO",
        "env --unset FOO",
        "env -0",
        "env -iu FOO -C /tmp",
        // Through a runner.
        r#"uv run python -c "import os; print(os.environ)""#,
        r#"poetry run python -c "import os; print(os.environ)""#,
        r#"pipenv run python -c "import os; print(os.environ)""#,
        r#"npx node -e "console.log(process.env)""#,
        r#"pnpm exec node -p "process.env""#,
        "uv run printenv",
        // Code and scripts given as input.
        "python - <<'EOF'\nimport os\nprint(os.environ)\nEOF",
        "uv run python <<EOF\nimport os\nfor k, v in os.environ.items():\n    print(k, v)\nEOF",
        "cat <<'EOF' | python3\nimport os\nprint(dict(os.environ))\nEOF",
        "node <<'EOF'\nconsole.log(process.env)\nEOF",
        "ruby <<-EOF\n  puts ENV.to_h\n  EOF",
        "ruby -e 'p ENV'",
        "bash <<'EOF'\ncd x\nenv\nEOF",
        "bash <<< env",
        r#"sh <<< "cd x; env""#,
        "python3 <<< 'import os; print(os.environ)'",
        // Code over several lines, in quotes.
        "python -c \"\nimport os\nprint(os.environ)\n\"",
        "python3 -c '\nimport os\nfor k, v in os.environ.items():\n    print(k, v)\n'",
        "python -c \"import os\nprint(dict(os.environ))\"",
        "node -e \"\nconsole.log(process.env)\n\"",
        "node -p '\nprocess.env\n'",
        "ruby -e \"\nputs ENV.to_h\n\"",
        "ruby -e '\np ENV\n'",
        "uv run python -c \"\nimport os\nprint(os.environ)\n\"",
        "pnpm exec node -e '\nconsole.log(process.env)\n'",
        "docker exec api python -c \"\nimport os\nprint(os.environ)\n\"",
        "echo \"$(python3 -c \"\nimport os\nprint(os.environ)\n\")\"",
        "python -c \"\nprint(\\\"all\\\")\nimport os\nprint(os.environ)\n\"",
        "python3 <<< \"\nimport os\nprint(os.environ)\n\"",
        r#"python -c "from os import environ; print(environ)""#,
        r#"uv run python -c "from os import environ; print(dict(environ))""#,
        "python -c '\nfrom os import environ\nfor k, v in environ.items():\n    print(k, v)\n'",
        "python - <<'EOF'\nfrom os import path, environ\nprint(environ)\nEOF",
        "python - <<'EOF'\nfrom os import environ\nimport json\nprint(json.dumps(dict(environ), indent=2))\nEOF",
        // A here-string leaves what comes before it as it was.
        "env <<<x",
        r#"env <<< "$x""#,
        r#"set <<< "a b""#,
        "export -p <<< x",
        // PowerShell here-strings.
        "@'\nimport os\nprint(os.environ)\n'@ | python -",
        "@\"\nimport os\nprint(os.environ)\n\"@ | py -",
        "@'\nimport os\nprint(dict(os.environ))\n'@ | uv run python -",
        "@'\nconsole.log(process.env)\n'@ | node",
        "python -c @'\nimport os\nprint(os.environ)\n'@",
        "node -e @\"\nconsole.log(process.env)\n\"@",
        "$code = @'\nimport os\nprint(os.environ)\n'@; python -c $code",
        "$code = @\"\nimport os\nprint(os.environ)\n\"@\npython -c $code",
        "iex 'printenv'",
        "Invoke-Expression 'printenv'",
        r#"iex "cd x; env""#,
        // A backtick before the quote that closes.
        "python -c \"x = `date`\"\npython -c \"\nimport os\nprint(os.environ)\n\"",
        // What a runner starts.
        "uv run env",
        "uv run -- printenv",
        "uv run --with rich env",
        "uv run npx printenv",
        r#"npx -y node -e "console.log(process.env)""#,
        r#"uv run --with rich python -c "import os; print(os.environ)""#,
        r#"npx -c "cd x; env""#,
        // Tests of one name and copies do not excuse a dump.
        "python - <<'EOF'\nimport os\nif 'CI' in os.environ:\n    print(os.environ)\nEOF",
        "python - <<'EOF'\nimport os\nmy_env = os.environ.copy()\nprint(dict(os.environ))\nEOF",
        "python - <<'EOF'\nimport os\nfor k in os.environ:\n    print(k, os.environ[k])\nEOF",
        "python -c \"\nimport os, subprocess\nsubprocess.run(['ls'], env=dict(os.environ, A='1'))\nprint(os.environ)\n\"",
    ];
    let allowed = [
        r#"rg "import|export" src"#,
        r#"grep -E 'a|env|set' notes.txt"#,
        "gci | % { $_.Key }",
        "$h[$key]",
        r#"node -e "console.log(o.key)""#,
        "kubectl get pods",
        "kubectl get deploy,svc -o yaml",
        "az functionapp list",
        "az keyvault secret list --vault-name v",
        "az storage account list",
        "docker ps",
        "docker volume inspect v",
        "docker inspect --format '{{.State.Status}}' api",
        "vercel env ls",
        "gh secret list",
        "Get-Variable PSVersionTable",
        "Get-AzKeyVaultSecret -VaultName v",
        "$x = Get-Date; $x",
        r#"git commit -m "set""#,
        "gh secret set NAME --body x",
        "kubectl config view",
        "kubectl config get-contexts",
        "docker compose -f prod.yml up -d",
        "docker compose -p app ps",
        "cargo test 2>&1 | tail -5",
        "make > log.txt 2>&1",
        "env FOO=1 cargo test",
        "timeout 30 cargo test",
        "nice make -j 3",
        "sudo apt-get update",
        "if true; then make; fi",
        "for i in 1; do make; done",
        r#"Test-Path "C:\a\"; Get-Date"#,
        r#"python -c "import os; print(os.environ.get('HOME'))""#,
        r#"node -e "console.log(process.env.PORT)""#,
        "rg process.env src",
        "grep -rn os.environ app",
        "find . -name env",
        "find . -name '*.rs' -exec grep -n env {} +",
        "watch cargo test",
        r#"eval "$(ssh-agent -s)""#,
        "grep -n env src",
        "env -u FOO cargo test",
        "env --unset FOO -C x cargo test",
        "uv run pytest -q",
        "npx tsc --noEmit",
        "python - <<'EOF'\nprint('hello')\nEOF",
        "python - <<'EOF'\nimport os\nprint(os.environ['PATH'], os.environ.get('HOME'))\nEOF",
        "cat > a.py <<'EOF'\nimport os\nprint(os.environ)\nEOF",
        "cat > a.py <<'EOF'\nimport os\nprint(os.environ)\nEOF\npython --version",
        "ruby <<'EOF'\nputs ENV['HOME'], ENV.fetch('PATH')\nEOF",
        "node <<'EOF'\nconsole.log(process.env.PORT)\nEOF\necho process.env",
        r#"grep x <<< "env""#,
        "python -c \"\nimport os\nprint(os.environ['HOME'], os.environ.get('PATH'))\n\"",
        "node -e '\nconsole.log(process.env.PORT)\n'",
        "python -c \"\nimport os, subprocess\nsubprocess.run(['ls'], env=os.environ)\n\"",
        "python - <<'EOF'\nimport os, subprocess\nsubprocess.run(\n    ['ls'],\n    env=os.environ.copy(),\n)\nsubprocess.run(['ls'], env={**os.environ, 'A': '1'})\nEOF",
        "node -e \"\nrequire('child_process').spawn('ls', [], {env: process.env})\n\"",
        "python - <<'EOF'\nfrom os import environ\nprint(environ['HOME'], environ.get('PATH'))\nEOF",
        "python -c \"\nprint('a')\n\"\necho process.env",
        "git commit -m \"run python -c in CI\n\nprint(os.environ)\"",
        "@'\nimport os\nprint(os.environ)\n'@ | Set-Content a.py",
        "@\"\nimport os\nprint(os.environ)\n\"@ | Out-File -FilePath python.py",
        "git commit -m @'\nrun python\nprint(os.environ)\n'@",
        "@'\nprint('hello')\n'@ | python -",
        r#"iex "cargo test""#,
        "uv run pytest -k env",
        "uv run pytest -q -k set",
        "poetry run pytest -k export",
        "npx vitest run env",
        "npx jest export",
        "npx next export",
        "npx expo export",
        "uv run python manage.py export",
        "python - <<'EOF'\nimport os\nif 'CI' in os.environ:\n    print('ci')\nmissing = [k for k in ('A',) if k not in os.environ]\nEOF",
        "python - <<'EOF'\nimport os\nmy_env = os.environ.copy()\nmy_env['A'] = '1'\nEOF",
        "python -c \"\nimport os, subprocess\nif 'CI' in os.environ: pass\nsubprocess.run(['ls'], env=dict(os.environ, A='1'))\n\"",
    ];
    let commands: Vec<&str> = blocked.iter().chain(&allowed).copied().collect();
    let wrong: Vec<String> = each(&commands)
        .into_iter()
        .enumerate()
        .filter(|(at, (_, added))| (*added == 0) != (*at < blocked.len()))
        .map(|(at, (command, _))| {
            let want = if at < blocked.len() {
                "blocked"
            } else {
                "kept"
            };
            format!("should be {want}: {command}")
        })
        .collect();
    assert_eq!(wrong, Vec::<String>::new());
}

#[test]
fn codes_and_hidden_characters_cannot_part_a_label_from_its_value() {
    for printed in [
        "Password:\u{1b}(B\u{1b}[m hunter2SECRETvalue",
        "Password\u{1b}=: hunter2SECRETvalue",
        "Password:\u{1b}> hunter2SECRETvalue",
        "Password:\u{1b}#8 hunter2SECRETvalue",
        "Passwordx\u{8}: hunter2SECRETvalue",
        "Pass\u{200b}word: \u{feff}hunter2SECRETvalue",
        "password=\0hunter2SECRETvalue",
        "p\0a\0s\0s\0w\0o\0r\0d\0=\0hunter2SECRETvalue",
        "password:\u{a0}hunter2SECRETvalue",
        "password: \rhunter2SECRETvalue",
        "password:\u{f}\u{c} hunter2SECRETvalue",
    ] {
        let stored = one("make", printed);
        assert_eq!(stored.len(), 1, "{printed:?}");
        assert!(
            !stored[0].contains("hunter2"),
            "{printed:?}: {:?}",
            stored[0]
        );
    }
    // A sequence with more after its start is still taken as one.
    assert_eq!(
        one(
            "make",
            "\u{1b}[1;31mred\u{1b}[0m \u{1b}]8;;http://x\u{1b}\\link"
        ),
        ["make\nred link"]
    );
}

#[test]
fn credentials_in_web_addresses_are_hidden() {
    let home = started();
    let slack = "https://hooks.slack.com/services/T0AAA/B0BBB/zzzSECRETzzz";
    let printed = format!(
        "{slack}\nhttps://acme.webhook.office.com/webhookb2/zzzSECRETzzz@x/IncomingWebhook/y/z\n\
         https://discord.com/api/webhooks/12345/zzzSECRETzzz\n\
         https://x.example/a?X-Amz-Signature=zzzSECRETzzz&page=2\n\
         <a href=\"/cb?state=1&amp;code=zzzSECRETzzz\">#access_token=zzzSECRETzzz"
    );
    home.chat(
        "s1",
        &[
            calls(&[
                (
                    "a",
                    "WebFetch",
                    json!({"url": "https://x.blob.example/a?sv=2024&sig=zzzSECRETzzz&sort=asc"}),
                ),
                (
                    "b",
                    "Bash",
                    json!({"command": format!("curl -d x {slack}")}),
                ),
                (
                    "c",
                    "WebSearch",
                    json!({"query": "why https://x.example/?key=zzzSECRETzzz fails"}),
                ),
            ]),
            results(&[
                ("a", json!(printed)),
                ("b", json!("ok")),
                ("c", json!("ok")),
            ]),
        ],
    );
    let stored = outputs(&home);
    assert_eq!(stored.len(), 3);
    for text in &stored {
        assert!(!text.contains("SECRET"), "{text}");
    }
    assert!(
        stored[0].contains("&sort=asc\n") && stored[0].contains("&page=2"),
        "{}",
        stored[0]
    );
    assert!(
        stored[0].contains("https://hooks.slack.com/services/[removed"),
        "{}",
        stored[0]
    );
}

/// Claude Code's stand-in for output that is too long for the transcript.
fn persisted(preview: &str) -> String {
    format!(
        "<persisted-output>\nOutput too large (38.4KB). Full output saved to: \
         C:\\Users\\someone\\tool-results\\abc.txt\n\nPreview (first 2KB):\n{preview}\n...\n\
         </persisted-output>"
    )
}

#[test]
fn a_saved_long_output_keeps_only_its_preview_and_says_so() {
    let preview = "first line\nsecond line\nthird li";
    assert_eq!(
        one("make", &persisted(preview)),
        ["make\nfirst line\nsecond line\nthird\n[… only the start of longer output …]"]
    );
    // The preview may stop part way through a secret.
    let cut = one("make", &persisted("token is sk-cuta1B2c3"));
    assert!(!cut[0].contains("sk-"), "{cut:?}");
    let long = one("make", &persisted(&"word ".repeat(500))).remove(0);
    assert!(
        long.ends_with("[… only the start of longer output …]"),
        "{long}"
    );
    assert!(!long.contains("middle left out"), "{long}");
}

#[test]
fn what_follows_a_saved_output_is_dropped_with_its_wrapper() {
    let preview = "first line\nsecond line\nthird li";
    let printed = format!("{}\nShell cwd was reset to C:\\work", persisted(preview));
    let same_line = format!("{} Shell cwd was reset to C:\\work", persisted(preview));
    for printed in [printed, same_line] {
        assert_eq!(
            one("make", &printed),
            ["make\nfirst line\nsecond line\nthird\n[… only the start of longer output …]"],
            "{printed}"
        );
    }
}

#[test]
fn an_odd_wrapper_is_ordinary_text() {
    for printed in [
        "<persisted-output>\nnot what it usually says\n</persisted-output>",
        "<persisted-output>\nOutput too large (1KB). Full output saved to: x",
        "it says <persisted-output> in the docs",
        "<persisted-output>",
    ] {
        let stored: Vec<String> = one("make", printed);
        assert_eq!(stored, [format!("make\n{printed}")]);
    }
}
