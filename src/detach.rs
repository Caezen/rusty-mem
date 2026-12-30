//! Starts a process that keeps running after the hook, and the chat, have ended.

use std::env;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Starts `program` with no input or output and does not wait for it.
pub fn spawn(program: &Path, args: &[impl AsRef<OsStr>]) -> io::Result<()> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    launch(&mut command)
}

/// Starts a summariser of its own, which outlives whatever started it and the chat.
pub(crate) fn summariser(projects: &Path) -> io::Result<()> {
    this_program("summarise", projects)
}

/// Starts this program again as `command --projects <projects>`.
pub(crate) fn this_program(command: &str, projects: &Path) -> io::Result<()> {
    let args = [
        OsStr::new(command),
        OsStr::new("--projects"),
        projects.as_os_str(),
    ];
    // Tests name another program; a released one does not read the variable.
    let other = cfg!(debug_assertions)
        .then(|| env::var_os("RUSTY_MEM_TEST_SUMMARISER"))
        .flatten();
    let program = match other {
        Some(program) => PathBuf::from(program),
        None => env::current_exe()?,
    };
    spawn(&program, &args)
}

#[cfg(windows)]
fn launch(command: &mut Command) -> io::Result<()> {
    use std::os::windows::process::CommandExt;

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

    keep_std_handles_to_ourselves();
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    match command
        .creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
    {
        // The job the hook runs in may not allow leaving it.
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            command.creation_flags(flags).spawn().map(drop)
        }
        started => started.map(drop),
    }
}

/// A child inherits every inheritable handle, even with its own input and output set to
/// nothing. If it held the pipes Claude Code gave the hook, Claude Code would wait for it.
#[cfg(windows)]
fn keep_std_handles_to_ourselves() {
    use std::os::windows::io::{AsRawHandle, RawHandle};

    const HANDLE_FLAG_INHERIT: u32 = 1;
    unsafe extern "system" {
        fn SetHandleInformation(object: RawHandle, mask: u32, flags: u32) -> i32;
    }
    for handle in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        // SAFETY: the call only changes a flag, and fails harmlessly on a missing handle.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

#[cfg(unix)]
fn launch(command: &mut Command) -> io::Result<()> {
    use std::os::unix::process::CommandExt;

    let mut child = command.process_group(0).spawn()?;
    // Waited for, so that a caller that runs on is not left with a dead entry.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn a_child_that_has_ended_is_not_left_behind() {
        spawn(Path::new("true"), &[] as &[&str]).unwrap();
        thread::sleep(Duration::from_secs(1));
        let listed = Command::new("ps")
            .args(["-A", "-o", "ppid=,stat="])
            .output()
            .unwrap();
        let me = std::process::id().to_string();
        let dead = String::from_utf8_lossy(&listed.stdout).lines().any(|line| {
            let mut fields = line.split_whitespace();
            fields.next() == Some(me.as_str()) && fields.next().is_some_and(|s| s.starts_with('Z'))
        });
        assert!(!dead);
    }
}
