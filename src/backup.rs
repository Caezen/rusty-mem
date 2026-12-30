//! Copies of the database, in `<data folder>/backups`: one a day, made by a process of its
//! own that a chat's start launches, and whenever `rusty-mem backup` asks. Each is a
//! consistent copy made while others write, checked before it takes its name.

use std::env;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::{Connection, OpenFlags};

use crate::config::{self, Config};
use crate::manage::Outcome;
use crate::paths::{self, create_private_dir, private_file};
use crate::{detach, log, scrub};

mod carry;
mod restore;
pub use restore::command as restore_command;

/// The folder of the copies, inside the data folder.
pub const DIR: &str = "backups";
/// Held while copies are made or removed, and by `delete` and `restore`.
pub const LOCK: &str = "backup.lock";

const PREFIX: &str = "rusty-mem-";
/// A database that was moved aside because it was damaged.
const DAMAGED: &str = "damaged-";
const STAGING: &str = "restore-staging";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How far ahead of now a time may be and still be taken as now.
const SKEW: Duration = Duration::from_secs(60 * 60);
const BUSY: Duration = Duration::from_secs(5);
const USAGE: &str = "usage: rusty-mem backup [--list]";

pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join(DIR)
}

/// A finished copy.
pub struct Backup {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
    /// When it was made, from its name, as `YYYY-MM-DDTHH:MM:SSZ`.
    pub at: String,
}

/// The time in a name, `rusty-mem-YYYYMMDD-HHMMSS-mmm[-before-restore].db`.
fn made_at(name: &str) -> Option<String> {
    let rest = name.strip_prefix(PREFIX)?.strip_suffix(".db")?;
    let stamp = rest.strip_suffix("-before-restore").unwrap_or(rest);
    let shaped = stamp.len() == 19
        && stamp.bytes().enumerate().all(|(at, b)| match at {
            8 | 15 => b == b'-',
            _ => b.is_ascii_digit(),
        });
    if !shaped {
        return None;
    }
    let part = |from: usize, to: usize| &stamp[from..to];
    Some(format!(
        "{}-{}-{}T{}:{}:{}Z",
        part(0, 4),
        part(4, 6),
        part(6, 8),
        part(9, 11),
        part(11, 13),
        part(13, 15)
    ))
}

/// The copies there are, newest first.
pub fn list(data_dir: &Path) -> Vec<Backup> {
    let mut found: Vec<Backup> = fs::read_dir(folder(data_dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let at = made_at(&name)?;
            let bytes = entry.metadata().ok()?.len();
            Some(Backup {
                path: entry.path(),
                name,
                bytes,
                at,
            })
        })
        .collect();
    found.sort_by(|a, b| b.name.cmp(&a.name));
    found
}

/// The lock, waited for.
pub fn guard(data_dir: &Path) -> io::Result<File> {
    create_private_dir(data_dir)?;
    paths::lock(&data_dir.join(LOCK))
}

/// Whether no copy was made in the last day. One dated well ahead of now, by a clock since
/// set back, does not count.
fn due(data_dir: &Path) -> bool {
    let lately = |backup: &Backup| {
        let made = fs::metadata(&backup.path).and_then(|m| m.modified());
        made.is_ok_and(|made| match SystemTime::now().duration_since(made) {
            Ok(age) => age < DAY,
            Err(ahead) => ahead.duration() < SKEW,
        })
    };
    data_dir.join("rusty-mem.db").is_file() && !list(data_dir).iter().any(lately)
}

/// Starts the day's copy, if it is due, in a process of its own: no chat waits for it.
pub fn start_if_due(data_dir: &Path, config: &Config) {
    if config.exclude.unknown || config.backups() == 0 || !due(data_dir) {
        return;
    }
    let started =
        env::current_exe().and_then(|program| detach::spawn(&program, &["backup", "--if-due"]));
    if let Err(e) = started {
        let problem = format!("SessionStart: the backup was not started: {e}");
        log::write(data_dir, &scrub::scrub(&problem));
    }
}

/// `rusty-mem backup` with the arguments after it.
pub fn command(data_dir: &Path, args: &[String]) -> Outcome {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let config = config::load(data_dir);
    // How many to keep, or none where nothing is to be removed: daily backups are off, or
    // what was asked for cannot be read.
    let unknown = config.exclude.unknown || config.backups_unread;
    let keep = if unknown { 0 } else { config.backups() };
    match args[..] {
        [] => {
            let _guard = guard(data_dir)?;
            let made = make(data_dir, "")?;
            prune(data_dir, keep, &made);
            println!("Saved {}", made.display());
            for problem in &config.problems {
                eprintln!("rusty-mem: {problem}");
            }
        }
        ["--list"] => {
            let found = list(data_dir);
            if found.is_empty() {
                println!("There are no backups yet.");
            }
            for backup in found {
                let megabytes = backup.bytes as f64 / 1_048_576.0;
                let at = backup.at.replace('T', " ").replace('Z', " UTC");
                println!("{}  {at}  {megabytes:.1} MB", backup.name);
            }
            println!("They are in {}.", folder(data_dir).display());
        }
        ["--if-due"] => if_due(data_dir, config.backups(), keep),
        _ => return Err(USAGE.into()),
    }
    Ok(true)
}

/// The detached run: it says nothing, and leaves it to another that is already at it.
fn if_due(data_dir: &Path, wanted: usize, keep: usize) {
    // So as not to hold open the folder of the chat whose hook started this.
    let _ = env::set_current_dir(data_dir);
    let Ok(lock) = private_file()
        .create(true)
        .write(true)
        .truncate(false)
        .open(data_dir.join(LOCK))
    else {
        return;
    };
    if lock.try_lock().is_err() {
        return;
    }
    // Left by a restore that was cut off: one at work holds the lock.
    let _ = fs::remove_dir_all(folder(data_dir).join(STAGING));
    if wanted == 0 || !due(data_dir) {
        return;
    }
    match make(data_dir, "") {
        Ok(made) => prune(data_dir, keep, &made),
        Err(why) => log::write(data_dir, &scrub::scrub(&format!("backup: {why}"))),
    }
}

/// A time for a file name, which sorts as it was made.
fn stamp() -> Result<String, String> {
    Connection::open_in_memory()
        .and_then(|db| {
            db.query_row(
                "SELECT replace(strftime('%Y%m%d-%H%M%f', 'now'), '.', '-')",
                [],
                |r| r.get(0),
            )
        })
        .map_err(|e| e.to_string())
}

/// Copies the database, checks the copy and only then gives it its name, which ends with
/// `label`. The caller holds the lock.
fn make(data_dir: &Path, label: &str) -> Result<PathBuf, String> {
    let source = data_dir.join("rusty-mem.db");
    let size = |path: PathBuf| fs::metadata(path).map_or(0, |m| m.len());
    let bytes = match fs::metadata(&source) {
        Ok(found) => found.len() + size(data_dir.join("rusty-mem.db-wal")),
        Err(e) => return Err(format!("{}: {e}", source.display())),
    };
    let folder = folder(data_dir);
    let failed = |e: io::Error| format!("{}: {e}", folder.display());
    create_private_dir(&folder).map_err(failed)?;
    // Whoever left these was cut off: only the holder of the lock makes them.
    remove_matching(&folder, |name| name.contains(".partial"));
    if free_space(&folder).is_some_and(|free| free < bytes.saturating_mul(2)) {
        return Err(format!(
            "no backup was made: the free space in {} is under twice the database's size",
            folder.display()
        ));
    }
    let name = format!("{PREFIX}{}{label}.db", stamp()?);
    let file = folder.join(&name);
    let partial = folder.join(format!("{name}.partial"));
    // Made first, so that it is private; SQLite fills an empty file.
    private_file()
        .write(true)
        .create_new(true)
        .open(&partial)
        .map_err(failed)?;
    let done = copy_into(&source, &partial)
        .and_then(|()| check(&partial).map(drop))
        .and_then(|()| fs::rename(&partial, &file).map_err(|e| e.to_string()));
    if let Err(why) = done {
        let _ = fs::remove_file(&partial);
        return Err(format!("no backup was made: {why}"));
    }
    Ok(file)
}

/// Writes a consistent copy of `source` while others may be writing to it.
fn copy_into(source: &Path, into: &Path) -> Result<(), String> {
    let run = || -> rusqlite::Result<()> {
        let db = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(BUSY)?;
        db.execute("VACUUM INTO ?1", [into.to_string_lossy()])?;
        Ok(())
    };
    run().map_err(|e| e.to_string())
}

/// The version of a database that passes SQLite's own check.
fn check(file: &Path) -> Result<i64, String> {
    let run = || -> rusqlite::Result<(String, i64)> {
        let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(BUSY)?;
        let said = db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        let version = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Ok((said, version))
    };
    match run() {
        Ok((said, version)) if said == "ok" => Ok(version),
        Ok((said, _)) => Err(format!("it fails its check: {said}")),
        Err(e) => Err(e.to_string()),
    }
}

/// Removes all but `made` and the newest others, `keep` in all; none with 0.
fn prune(data_dir: &Path, keep: usize, made: &Path) {
    if keep == 0 {
        return;
    }
    let others = list(data_dir).into_iter().filter(|old| old.path != made);
    for old in others.skip(keep - 1) {
        if let Err(e) = fs::remove_file(&old.path) {
            log::write(
                data_dir,
                &format!("backup: {} was not removed: {e}", old.name),
            );
        }
    }
}

fn remove_matching(folder: &Path, wanted: impl Fn(&str) -> bool) -> (usize, Vec<String>) {
    let (mut removed, mut failed) = (0, Vec::new());
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !ours(&name) || !wanted(&name) {
            continue;
        }
        match fs::remove_file(entry.path()) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => failed.push(format!("{}: {e}", entry.path().display())),
        }
    }
    (removed, failed)
}

fn ours(name: &str) -> bool {
    name.starts_with(PREFIX) || name.starts_with(DAMAGED)
}

/// The names of the files `remove_all` would remove.
fn removable(data_dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(folder(data_dir))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| ours(name))
        .collect();
    found.sort();
    found
}

/// Those of them that stand for themselves: a database's `-wal` and `-shm` go with it.
fn counted(data_dir: &Path) -> Vec<String> {
    let all = removable(data_dir);
    let beside = |name: &String| {
        let of = name
            .strip_suffix("-wal")
            .or_else(|| name.strip_suffix("-shm"));
        of.is_some_and(|database| all.iter().any(|other| other == database))
    };
    all.iter().filter(|name| !beside(name)).cloned().collect()
}

/// How many backups `remove_all` would remove.
pub fn count(data_dir: &Path) -> usize {
    counted(data_dir).len()
}

/// Those of them that `backup --list` does not show.
pub fn unlisted(data_dir: &Path) -> Vec<String> {
    let listed = list(data_dir);
    let mut found = counted(data_dir);
    found.retain(|name| listed.iter().all(|backup| backup.name != *name));
    found
}

/// Removes every copy, finished or not, and the folder if that empties it. Returns how many
/// finished ones went, and what could not be removed. The caller holds the lock.
pub fn remove_all(data_dir: &Path) -> (usize, Vec<String>) {
    let folder = folder(data_dir);
    let finished = count(data_dir);
    let (_, mut failed) = remove_matching(&folder, |_| true);
    let staging = folder.join(STAGING);
    if staging.is_dir()
        && let Err(e) = fs::remove_dir_all(&staging)
    {
        failed.push(format!("{}: {e}", staging.display()));
    }
    // Only if empty.
    let _ = fs::remove_dir(&folder);
    (finished.saturating_sub(count(data_dir)), failed)
}

/// The bytes free where `folder` is, if that can be told.
fn free_space(folder: &Path) -> Option<u64> {
    // Tests name a figure; a released program does not read the variable.
    if cfg!(debug_assertions)
        && let Ok(free) = env::var("RUSTY_MEM_TEST_FREE_BYTES")
    {
        return free.parse().ok();
    }
    measured(folder)
}

#[cfg(windows)]
fn measured(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;

    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            folder: *const u16,
            for_caller: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let folder: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let (mut for_caller, mut total, mut free) = (0, 0, 0);
    // SAFETY: the name ends in a zero and each number has room for itself.
    let ok =
        unsafe { GetDiskFreeSpaceExW(folder.as_ptr(), &mut for_caller, &mut total, &mut free) };
    (ok != 0).then_some(for_caller)
}

/// `df` says the same on macOS and Linux with `-Pk`; calling the system would not.
#[cfg(unix)]
fn measured(folder: &Path) -> Option<u64> {
    let output = std::process::Command::new("df")
        .arg("-Pk")
        .arg(folder)
        .output()
        .ok()?;
    df_free(&String::from_utf8(output.stdout).ok()?)
}

/// The bytes free by what `df -Pk` says. The figure is the one before the percentage, since
/// the name of a filesystem may have spaces in it.
#[cfg(any(unix, test))]
fn df_free(text: &str) -> Option<u64> {
    let words: Vec<&str> = text.lines().nth(1)?.split_whitespace().collect();
    let number = |word: &str| word.parse::<u64>().ok();
    let found = words.windows(4).find(|four| {
        four[..3].iter().all(|word| number(word).is_some()) && four[3].ends_with('%')
    })?;
    number(found[2])?.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_space_is_read_past_a_name_with_spaces() {
        let head = "Filesystem 1024-blocks Used Available Capacity Mounted on\n";
        for name in ["/dev/sda1", "//host/My Shared Folder", "map auto 2024"] {
            let text = format!("{head}{name} 1000 600 400 60% /mnt/a b\n");
            assert_eq!(df_free(&text), Some(400 * 1024), "{name}");
        }
        assert_eq!(df_free(head), None);
    }
}
