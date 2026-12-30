//! `restore`: puts a backup in the database's place through SQLite, so that helpers which
//! have the database open see the change. What was deleted since the backup was made stays
//! deleted, and the database as it was is kept as one more backup.

use std::env;
use std::fs::{self, TryLockError};
use std::io::{self, BufRead, ErrorKind, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};

use super::{BUSY, DAMAGED, STAGING, carry, check, folder, guard, list, make, stamp};
use crate::manage::{Outcome, apply_deleted};
use crate::paths::{create_private_dir, private_file};
use crate::store::Store;
use crate::store::deleted::{empty_log, log_pending};
use crate::{notes, store};

const USAGE: &str = "usage: rusty-mem restore <backup file> [--yes]";
/// How long to wait for others to let go of the database.
const WAIT: Duration = Duration::from_secs(30);

/// `rusty-mem restore` with the arguments after it.
pub fn command(data_dir: &Path, args: &[String]) -> Outcome {
    let yes = args.iter().any(|arg| arg == "--yes");
    let files: Vec<&String> = args.iter().filter(|arg| *arg != "--yes").collect();
    let [file] = files[..] else {
        return Err(USAGE.into());
    };
    let chosen = find(data_dir, file)?;
    if !yes && !confirmed(&chosen)? {
        println!("Nothing was changed.");
        return Ok(false);
    }
    let _guard = guard(data_dir)?;
    // A summary being made holds numbers of chats and records.
    let summarising = private_file()
        .create(true)
        .write(true)
        .truncate(false)
        .open(data_dir.join("summarise.lock"))?;
    match summarising.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err("Nothing was changed: a summary is being made. Try again shortly.".into());
        }
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    let staging = folder(data_dir).join(STAGING);
    let done = restore(data_dir, &chosen, &staging);
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    done
}

/// A backup by its name, or any file by its path, that is a sound database of ours.
fn find(data_dir: &Path, written: &str) -> Result<PathBuf, String> {
    let named = folder(data_dir).join(written);
    let file = match Path::new(written).components().count() == 1 && named.is_file() {
        true => named,
        false => PathBuf::from(written),
    };
    let refused = |why: String| format!("Nothing was changed: {}: {why}", file.display());
    if !file.is_file() {
        return Err(refused("there is no such file".to_string()));
    }
    let version = check(&file).map_err(refused)?;
    if !(1..=store::VERSION).contains(&version) || !ours(&file) {
        return Err(refused(format!(
            "it is not a Rusty-Mem database this version can read (version {version})"
        )));
    }
    Ok(file)
}

/// Whether it has the tables every version of ours has had.
fn ours(file: &Path) -> bool {
    let sql = "SELECT count(*) FROM sqlite_schema WHERE type = 'table'
        AND name IN ('meta', 'projects', 'sessions', 'sources', 'records')";
    open_to_read(file)
        .and_then(|db| db.query_row(sql, [], |r| r.get::<_, i64>(0)))
        .is_ok_and(|tables| tables == 5)
}

/// Asks at a terminal; anything but yes is no.
fn confirmed(file: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    // Tests have no terminal; a released program does not read the variable.
    let pretend = cfg!(debug_assertions) && env::var_os("RUSTY_MEM_TEST_TERMINAL").is_some();
    if !(pretend || io::stdin().is_terminal()) {
        return Err("Nothing was changed: there is no terminal to ask at, so add --yes.".into());
    }
    println!(
        "The database will be replaced by {}. What has been stored since it was made will go, \
         and is not read from the transcripts again; what you have deleted stays deleted. The \
         database as it is now is kept as one more backup.",
        file.display()
    );
    print!("Restore it? [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    let answer = answer.trim().to_ascii_lowercase();
    Ok(answer == "y" || answer == "yes")
}

fn open_to_read(file: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(BUSY)?;
    Ok(conn)
}

/// The chosen backup is made ready in a folder of its own, with everything deleted since
/// taken out of it, and then copied over the database in one step.
fn restore(data_dir: &Path, chosen: &Path, staging: &Path) -> Outcome {
    if staging.exists() {
        fs::remove_dir_all(staging)?;
    }
    create_private_dir(staging)?;
    let ready_file = staging.join("rusty-mem.db");
    private_file()
        .write(true)
        .create_new(true)
        .open(&ready_file)?;
    copy_over(&open_to_read(chosen)?, &mut Connection::open(&ready_file)?)?;
    // Brought up to this version, if an older one made it.
    let mut ready = Store::open(staging)?;

    let live = data_dir.join("rusty-mem.db");
    let sound = live.is_file() && check(&live).is_ok();
    if sound {
        // Brought up to this version, so that what it lists can be read.
        Store::open(data_dir)?;
        let kept = make(data_dir, "-before-restore")?;
        println!("The database as it was is kept as {}", kept.display());
    }
    // What has been deleted is listed in the database and in any copy made since, and the
    // database says what has been read. A sound one must be read, or nothing is changed.
    let mut carried = false;
    if live.is_file() {
        let read = open_to_read(&live).map_err(Into::into).and_then(|conn| {
            apply_deleted(&mut ready, &conn)?;
            Ok::<_, Box<dyn std::error::Error>>(carry::carry(&mut ready, &conn)?)
        });
        match read {
            Err(e) if sound => return Err(format!("Nothing was changed: {e}").into()),
            read => carried = read.is_ok(),
        }
    }
    let unread = live.is_file() && !carried;
    for backup in list(data_dir) {
        // One that cannot be read has nothing to add.
        let _ = open_to_read(&backup.path)
            .map_err(Into::into)
            .and_then(|conn| apply_deleted(&mut ready, &conn));
    }
    carry::settle(&mut ready)?;
    if !carried {
        carry::skip_all(&mut ready)?;
    }
    // The notes and chat files as they are now, not as they were.
    notes::refresh_configured(&mut ready, data_dir);
    ready.write(|tx| -> rusqlite::Result<()> {
        notes::mark_superseded(tx)?;
        tx.execute("INSERT INTO docs_fts(docs_fts) VALUES ('optimize')", [])?;
        log_pending(tx)
    })?;

    if !sound {
        move_aside(data_dir, &live)?;
    }
    let mut conn = Store::open(data_dir)?;
    copy_over(ready.conn(), conn.conn_mut())?;
    empty_log(conn.conn(), BUSY, false)?;
    println!("Restored {}", chosen.display());
    if unread {
        println!(
            "The list of what you had deleted could not be read from the damaged database, so \
             something deleted since that backup may be back. Check with `rusty-mem list`."
        );
    }
    Ok(true)
}

/// Moves a damaged database out of the way, to where `delete --backups` finds it.
fn move_aside(data_dir: &Path, live: &Path) -> Result<(), String> {
    let folder = folder(data_dir);
    let aside = folder.join(format!("{DAMAGED}{}.db", stamp()?));
    let mut moved = false;
    for (from, to) in [("", ""), ("-wal", "-wal"), ("-shm", "-shm")] {
        let named = |path: &Path, end: &str| {
            let mut name = path.as_os_str().to_owned();
            name.push(end);
            PathBuf::from(name)
        };
        match fs::rename(named(live, from), named(&aside, to)) {
            Ok(()) => moved = true,
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "Nothing was changed: the damaged database is in use ({e}). Close Claude \
                     Code and run this again."
                ));
            }
        }
    }
    if moved {
        println!("The damaged database is kept as {}", aside.display());
    }
    Ok(())
}

/// Replaces what `to` holds with what `from` holds, in one transaction.
fn copy_over(from: &Connection, to: &mut Connection) -> Result<(), String> {
    let mut run = || -> rusqlite::Result<()> {
        to.busy_timeout(BUSY)?;
        let backup = Backup::new(from, to)?;
        let start = Instant::now();
        loop {
            match backup.step(-1)? {
                StepResult::Done => return Ok(()),
                _ if start.elapsed() < WAIT => thread::sleep(Duration::from_millis(50)),
                _ => {
                    return Err(rusqlite::Error::SqliteFailure(
                        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                        Some("others are still using the database".to_string()),
                    ));
                }
            }
        }
    };
    run().map_err(|e| format!("the copy failed: {e}"))
}
