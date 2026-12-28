//! Asks Claude one question through `claude -p`, with the user's own login and nothing
//! else of theirs: no tools, MCP servers, settings or saved session.

use std::env;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::config::Config;
use crate::paths::{create_private_dir, private_file};
use crate::scrub::scrub;

const TIME_LIMIT: Duration = Duration::from_secs(180);
/// The most of a reply or of an error that is read.
const MAX_REPLY: u64 = 4 * 1024 * 1024;
const MAX_ERROR: usize = 500;

/// Why there is no reply, and whose fault that looks to be.
#[derive(Debug)]
pub enum Failure {
    /// Nothing would have been answered: `claude` is missing, signed out, at its limit or
    /// broken.
    General(String),
    /// `claude` ran but gave no usable reply to this input.
    Chat(String),
    /// It was stopped for taking too long, which may be the input or the service.
    TimedOut(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (Failure::General(why) | Failure::Chat(why) | Failure::TimedOut(why)) = self;
        f.write_str(why)
    }
}

/// The structured reply to `input`, or why there is none. `work_dir` holds the files of one
/// call at a time. No argument may hold a line break, which a batch file cannot be given.
pub fn ask(
    cfg: &Config,
    work_dir: &Path,
    system: &str,
    schema: &str,
    input: &str,
) -> Result<Value, Failure> {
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
) -> Result<Value, Failure> {
    let failed = |e: io::Error| Failure::General(format!("claude could not be run: {e}"));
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
    let program = find(cfg)
        .ok_or_else(|| Failure::General("claude was not found on the PATH".to_string()))?;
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
    // Held until the run is over: closing it stops whatever is left of the run.
    let tree = Tree::of(&child);
    let status = wait(child, tree, time_limit()).map_err(failed)?;
    let Some(status) = status else {
        let why = "claude took too long and was stopped";
        return Err(Failure::TimedOut(why.to_string()));
    };
    read(status, &text(stdout), &text(stderr))
}

/// The start of what an error said, scrubbed first: a secret cut in half would pass.
fn short(text: &str) -> String {
    scrub(text.trim()).chars().take(MAX_ERROR).collect()
}

/// What a finished run said.
fn read(status: ExitStatus, output: &str, errors: &str) -> Result<Value, Failure> {
    let reply: Value = serde_json::from_str(output).unwrap_or_default();
    // Claude Code gave up getting this input's reply to keep to the schema.
    if reply["subtype"] == "error_max_structured_output_retries" {
        let why = "claude could not reply in the form asked for";
        return Err(Failure::Chat(why.to_string()));
    }
    if reply["is_error"] == true {
        let why = short(reply["result"].as_str().unwrap_or("it reported an error"));
        return Err(Failure::General(format!("claude: {why}")));
    }
    if !status.success() {
        let why = format!("claude failed ({status}): {}", short(errors));
        return Err(Failure::General(why));
    }
    match &reply["structured_output"] {
        Value::Null => Err(Failure::Chat("claude gave no structured reply".to_string())),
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

/// Where `claude` is, as the settings say or on the `PATH`.
pub fn find(cfg: &Config) -> Option<PathBuf> {
    cfg.claude_path.clone().or_else(on_path)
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
fn wait(mut child: Child, tree: Tree, limit: Duration) -> io::Result<Option<ExitStatus>> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if start.elapsed() >= limit {
            // A batch file or a launcher has children of its own, stopped with it.
            drop(tree);
            let _ = child.kill();
            child.wait()?;
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// The summariser has no console, so without this Windows would open one for `claude`.
#[cfg(windows)]
fn alone(command: &mut Command) {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

/// A child and all it starts, in a job object that Windows empties when its last handle is
/// closed: on dropping this, or when this process ends in any way.
#[cfg(windows)]
struct Tree {
    _job: Option<std::os::windows::io::OwnedHandle>,
}

#[cfg(windows)]
impl Tree {
    /// Without a job, only the child itself can be stopped.
    fn of(child: &Child) -> Tree {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};

        // `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`, of which only the flags are set.
        #[repr(C)]
        #[derive(Default)]
        struct Limits {
            process_time: i64,
            job_time: i64,
            flags: u32,
            working_set: [usize; 2],
            active_processes: u32,
            affinity: usize,
            priority: u32,
            scheduling: u32,
            io: [u64; 6],
            memory: [usize; 4],
        }
        const EXTENDED_LIMITS: i32 = 9;
        const KILL_ON_JOB_CLOSE: u32 = 0x2000;
        unsafe extern "system" {
            fn CreateJobObjectW(attributes: *const u8, name: *const u16) -> RawHandle;
            fn SetInformationJobObject(
                job: RawHandle,
                class: i32,
                info: *const Limits,
                length: u32,
            ) -> i32;
            fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
        }
        let limits = Limits {
            flags: KILL_ON_JOB_CLOSE,
            ..Limits::default()
        };
        // SAFETY: the new handle is checked and then owned; `Limits` has the layout and
        // size Windows expects of this class; the child's handle is open while it is.
        let job = unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            (!raw.is_null())
                .then(|| OwnedHandle::from_raw_handle(raw))
                .filter(|job| {
                    let size = size_of::<Limits>() as u32;
                    let job = job.as_raw_handle();
                    SetInformationJobObject(job, EXTENDED_LIMITS, &limits, size) != 0
                        && AssignProcessToJobObject(job, child.as_raw_handle()) != 0
                })
        };
        Tree { _job: job }
    }
}

/// Its own process group, so that it can be stopped with its children. On Linux it is also
/// stopped if this process is.
#[cfg(unix)]
fn alone(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    command.process_group(0);
    #[cfg(target_os = "linux")]
    {
        unsafe extern "C" {
            fn prctl(option: i32, ...) -> i32;
        }
        const PR_SET_PDEATHSIG: i32 = 1;
        const SIGKILL: std::ffi::c_ulong = 9;
        // SAFETY: `prctl` is a plain system call, safe to make between fork and exec.
        unsafe {
            command.pre_exec(|| {
                prctl(PR_SET_PDEATHSIG, SIGKILL);
                Ok(())
            });
        }
    }
}

/// The child's process group, killed on dropping this.
#[cfg(unix)]
struct Tree {
    group: i32,
}

#[cfg(unix)]
impl Tree {
    fn of(child: &Child) -> Tree {
        Tree {
            group: child.id() as i32,
        }
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        const SIGKILL: i32 = 9;
        // SAFETY: a negative ID names the process group made for this child. A group that
        // has emptied is not found; its ID is not given out again this soon.
        unsafe { kill(-self.group, SIGKILL) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_scrubbed_before_they_are_cut() {
        // Put together here so that nothing that looks like a key is in the source.
        let key = format!("sk-{}", "a1B2c3D4e5".repeat(3));
        let cut = short(&format!("{} {key}", "x".repeat(MAX_ERROR - 8)));
        assert!(!cut.contains("a1B2"), "{cut}");
        assert!(cut.chars().count() <= MAX_ERROR);
    }
}
