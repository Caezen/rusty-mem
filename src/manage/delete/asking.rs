//! What `delete` asks before it goes ahead, and what it says and does of the backups.

use std::env;
use std::error::Error;
use std::fs::File;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;

use crate::backup;

pub(super) fn copies_left(data_dir: &Path, going: bool) -> String {
    let copies = backup::count(data_dir);
    let backups = if copies == 1 { "backup" } else { "backups" };
    match going {
        true => {
            let mut said = format!("{copies} {backups} of the database would be removed too.");
            let unlisted = backup::unlisted(data_dir);
            if !unlisted.is_empty() {
                let names = unlisted.join(", ");
                said += &format!(" Among them, not shown by `backup --list`: {names}.");
            }
            said
        }
        false => format!(
            "Copies of it may remain in {copies} {backups} of the database until they age out; \
             run the command again with `--backups` to remove them now. A restore does not \
             bring back what was deleted."
        ),
    }
}

/// Removes every backup; false if one is left. The lock is held.
pub(super) fn remove_backups(_guard: &File, data_dir: &Path) -> bool {
    let (removed, failed) = backup::remove_all(data_dir);
    let backups = if removed == 1 { "backup" } else { "backups" };
    println!("Removed {removed} {backups}.");
    for problem in &failed {
        eprintln!("rusty-mem: {problem}");
    }
    failed.is_empty()
}

/// Asks at a terminal; anything but yes is no.
pub(super) fn confirmed() -> Result<bool, Box<dyn Error>> {
    // Tests have no terminal; a released program does not read the variable.
    let pretend = cfg!(debug_assertions) && env::var_os("RUSTY_MEM_TEST_TERMINAL").is_some();
    if !(pretend || io::stdin().is_terminal()) {
        return Err("Nothing was deleted: there is no terminal to ask at, so add --yes.".into());
    }
    print!("Delete this? [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    let answer = answer.trim().to_ascii_lowercase();
    Ok(answer == "y" || answer == "yes")
}
