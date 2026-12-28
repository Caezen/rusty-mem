//! Stands in for an editor in tests. The last argument is the file. `FAKE_EDITOR_LOG` is
//! given the arguments, `FAKE_EDITOR_FROM` is replaced by `FAKE_EDITOR_TO`, and a line is
//! added to the file `FAKE_EDITOR_ALSO` names, as a sync might while the editor is open.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let var = |name: &str| env::var(name).ok();
    if let Some(log) = var("FAKE_EDITOR_LOG") {
        fs::write(log, serde_json::Value::from(args.clone()).to_string()).unwrap();
    }
    let file = args.last().unwrap();
    if let Some(from) = var("FAKE_EDITOR_FROM") {
        let to = var("FAKE_EDITOR_TO").unwrap_or_default();
        let text = fs::read_to_string(file).unwrap();
        assert!(text.contains(&from), "{from}: {text}");
        fs::write(file, text.replace(&from, &to)).unwrap();
    }
    if let Some(other) = var("FAKE_EDITOR_ALSO") {
        let mut other = OpenOptions::new().append(true).open(other).unwrap();
        other.write_all(b"synced\n").unwrap();
    }
    match var("FAKE_EDITOR_FAIL") {
        Some(_) => ExitCode::FAILURE,
        None => ExitCode::SUCCESS,
    }
}
