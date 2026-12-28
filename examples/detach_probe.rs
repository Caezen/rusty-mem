//! Checks by hand that a detached process outlives its parent, for example from a
//! `SessionEnd` hook. `start <file>` returns at once; the file appears 5 seconds later.
//! `install` does the same, for a test of the install script in which the program is still
//! held when it returns.

use std::path::Path;
use std::time::Duration;
use std::{env, fs, io, thread};

use rusty_mem::detach;

fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["start", file] => detach::spawn(&env::current_exe()?, &["wait", file]),
        ["install"] => detach::spawn(&env::current_exe()?, &["wait", "done.txt"]),
        ["wait", file] => {
            thread::sleep(Duration::from_secs(5));
            fs::write(Path::new(file), "the detached process finished\n")
        }
        _ => Err(io::Error::other(
            "usage: detach_probe start|wait <file>, or install",
        )),
    }
}
