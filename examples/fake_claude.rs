//! Stands in for `claude -p` in tests. Appends what it was given to the file named by
//! `FAKE_CLAUDE_LOG`, then replies as `FAKE_CLAUDE_MODE` says.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

fn main() -> ExitCode {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).unwrap();
    let log = env::var("FAKE_CLAUDE_LOG").unwrap();
    let var = |name: &str| env::var(name).ok();
    let cwd = env::current_dir().unwrap();
    let inherited: Vec<&str> = [
        "CLAUDECODE",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_SESSION_ID",
    ]
    .into_iter()
    .filter(|name| var(name).is_some())
    .collect();
    let call = json!({
        "args": env::args().skip(1).collect::<Vec<_>>(),
        "cwd": cwd,
        "files_in_cwd": fs::read_dir(&cwd).unwrap().count(),
        "child": var("RUSTY_MEM_CHILD"),
        "inherited": inherited,
        "key_passed_on": var("ANTHROPIC_API_KEY").is_some_and(|key| key == "test-value"),
        "input": &input,
    });
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .unwrap();
    writeln!(file, "{call}").unwrap();

    let reply = match var("FAKE_CLAUDE_REPLY") {
        Some(reply) => serde_json::from_str::<Value>(&reply).unwrap(),
        None => json!({"title": "Added a CSV export", "summary": ["Added the export."],
            "notes": []}),
    };
    let result = |is_error: bool, structured: Value| {
        println!(
            "{}",
            json!({"type": "result", "is_error": is_error, "result": "usage limit reached",
                "structured_output": structured})
        );
    };
    // One chat in particular that cannot be answered.
    if var("FAKE_CLAUDE_REFUSE").is_some_and(|word| input.contains(&word)) {
        result(true, reply);
        return ExitCode::SUCCESS;
    }
    match var("FAKE_CLAUDE_MODE").as_deref() {
        None | Some("good") => result(false, reply),
        Some("badjson") => println!("Sorry, I cannot do that."),
        Some("schema") => result(false, json!({"title": "x", "summary": "not a list"})),
        Some("error") => result(true, reply),
        // Claude Code gave up getting the model to keep to the schema.
        Some("structure") => println!(
            "{}",
            json!({"type": "result", "subtype": "error_max_structured_output_retries",
                "is_error": true})
        ),
        Some("hang") => {
            thread::sleep(Duration::from_secs(4));
            // Only reached if nobody stopped it.
            fs::write(format!("{log}.finished"), "").unwrap();
            result(false, reply);
        }
        _ => {
            eprintln!("not signed in");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
