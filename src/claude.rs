//! Asks Claude one question through `claude -p`, with the user's own login and nothing
//! else of theirs: no tools, MCP servers, settings or saved session.

use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::config::Config;
use crate::paths::{create_private_dir, private_file};

const TIME_LIMIT: Duration = Duration::from_secs(180);
/// The most of a reply or of an error that is read.
const MAX_REPLY: u64 = 4 * 1024 * 1024;
const MAX_ERROR: usize = 500;

/// The structured reply to `input`, or why there is none. `work_dir` holds the files of one
/// call at a time. No argument may hold a line break, which a batch file cannot be given.
pub fn ask(
    cfg: &Config,
    work_dir: &Path,
    system: &str,
    schema: &str,
    input: &str,
) -> Result<Value, String> {
    let files = ["input.txt", "output.json", "errors.txt"].map(|name| work_dir.join(name));
    let outcome = call(cfg, work_dir, &files, [system, schema], input);
    for file in &files {
        let _ = fs::remove_file(file);
    }
    outcome
}

fn call(
    cfg: &Config,
    work_dir: &Path,
    [stdin, stdout, stderr]: &[PathBuf; 3],
    [system, schema]: [&str; 2],
    input: &str,
) -> Result<Value, String> {
    let failed = |e: io::Error| format!("claude could not be run: {e}");
    // Empty, so that there is no project for Claude Code to read.
    let empty = work_dir.join("empty");
    let _ = fs::remove_dir_all(&empty);
    create_private_dir(&empty).map_err(failed)?;
    let write = |path: &Path| {
        private_file()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
    };
    io::Write::write_all(&mut write(stdin).map_err(failed)?, input.as_bytes()).map_err(failed)?;
    let program = cfg
        .claude_path
        .clone()
        .or_else(on_path)
        .ok_or("claude was not found on the PATH")?;
    let mut command = Command::new(program);
    command
        .args(["-p", "--model", cfg.model()])
        .args([
            "--tools",
            "",
            "--strict-mcp-config",
            "--setting-sources",
            "",
        ])
        .args(["--no-session-persistence", "--system-prompt", system])
        .args(["--output-format", "json", "--json-schema", schema])
        .current_dir(&empty)
        // Stops Rusty-Mem's own hooks from acting on this run.
        .env("RUSTY_MEM_CHILD", "1")
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        // Files rather than pipes: nothing can block, or be held open by a grandchild.
        .stdin(File::open(stdin).map_err(failed)?)
        .stdout(Stdio::from(write(stdout).map_err(failed)?))
        .stderr(Stdio::from(write(stderr).map_err(failed)?));
    alone(&mut command);
    let child = command.spawn().map_err(failed)?;
    let status = wait(child, time_limit()).map_err(failed)?;
    let Some(status) = status else {
        return Err("claude took too long and was stopped".to_string());
    };
    read(status, &text(stdout), &text(stderr))
}

/// What a finished run said.
fn read(status: ExitStatus, output: &str, errors: &str) -> Result<Value, String> {
    let short = |text: &str| text.trim().chars().take(MAX_ERROR).collect::<String>();
    let reply: Value = serde_json::from_str(output).unwrap_or_default();
    if reply["is_error"] == true {
        return Err(format!(
            "claude: {}",
            short(reply["result"].as_str().unwrap_or("it reported an error"))
        ));
    }
    if !status.success() {
        return Err(format!("claude failed ({status}): {}", short(errors)));
    }
    match &reply["structured_output"] {
        Value::Null => Err("claude gave no structured reply".to_string()),
        found => Ok(found.clone()),
    }
}

fn text(path: &Path) -> String {
    let mut bytes = Vec::new();
    if let Ok(file) = File::open(path) {
        let _ = file.take(MAX_REPLY).read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `claude` in the folders of `PATH`: `claude.exe`, or the batch file npm installs.
fn on_path() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd", "claude.bat"]
    } else {
        &["claude"]
    };
    env::split_paths(&env::var_os("PATH")?)
        // Not the folder we happen to be in.
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|path| path.is_file())
}

fn time_limit() -> Duration {
    // Tests shorten it; a released program does not read the variable.
    let shortened = cfg!(debug_assertions)
        .then(|| env::var("RUSTY_MEM_TEST_TIMEOUT_MS").ok()?.parse().ok())
        .flatten();
    shortened.map_or(TIME_LIMIT, Duration::from_millis)
}

/// `None` if it had to be stopped.
fn wait(mut child: Child, limit: Duration) -> io::Result<Option<ExitStatus>> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if start.elapsed() >= limit {
            stop(&mut child);
            child.wait()?;
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The summariser has no console, so without this Windows would open one for `claude`.
#[cfg(windows)]
fn alone(command: &mut Command) {
    use std::os::windows::process::CommandExt;

    command.creation_flags(CREATE_NO_WINDOW);
}

/// A batch file or a launcher has children of its own, which must be stopped with it.
#[cfg(windows)]
fn stop(child: &mut Child) {
    use std::os::windows::process::CommandExt;

    let system = env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let _ = Command::new(Path::new(&system).join("System32\\taskkill.exe"))
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
}

/// Its own process group, so that it can be stopped with its children.
#[cfg(unix)]
fn alone(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    command.process_group(0);
}

#[cfg(unix)]
fn stop(child: &mut Child) {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    // SAFETY: a negative ID names the process group made for this child, which is not
    // reused while the child has yet to be waited for.
    unsafe { kill(-(child.id() as i32), SIGKILL) };
    let _ = child.kill();
}
