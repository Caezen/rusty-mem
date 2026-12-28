//! Stands in for an editor in tests. The last argument is the file. `FAKE_EDITOR_LOG` is
//! given the arguments, `FAKE_EDITOR_FROM` is replaced by `FAKE_EDITOR_TO`, and a line is
//! added to the file `FAKE_EDITOR_ALSO` names, as a sync might while the editor is open.
//! `FAKE_EDITOR_LOCK` names a file that then cannot be replaced, and
//! `FAKE_EDITOR_SLEEP_MS` keeps the editor open a while.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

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
    if let Some(locked) = var("FAKE_EDITOR_LOCK") {
        lock(Path::new(&locked));
    }
    if let Some(wait) = var("FAKE_EDITOR_SLEEP_MS") {
        thread::sleep(Duration::from_millis(wait.parse().unwrap()));
    }
    match var("FAKE_EDITOR_FAIL") {
        Some(_) => ExitCode::FAILURE,
        None => ExitCode::SUCCESS,
    }
}

/// Windows will not put a file over a read-only one; elsewhere it is the folder that says.
fn lock(file: &Path) {
    let target = if cfg!(windows) {
        file
    } else {
        file.parent().unwrap()
    };
    let mut permissions = fs::metadata(target).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(target, permissions).unwrap();
}
