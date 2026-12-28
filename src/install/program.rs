//! The installed copy of the program. Windows will not overwrite or delete one that is
//! running, but will rename it.

use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub(super) fn name() -> String {
    format!("rusty-mem{EXE_SUFFIX}")
}

/// Whether the installed copy is already this program.
pub(super) fn same(source: &Path, installed: &Path) -> bool {
    let size = |path: &Path| fs::metadata(path).map(|m| m.len()).ok();
    size(source) == size(installed)
        && matches!((fs::read(source), fs::read(installed)), (Ok(a), Ok(b)) if a == b)
}

/// Puts a copy of `source` at `target`, moving a running one aside.
pub(super) fn copy(source: &Path, target: &Path) -> Result<(), String> {
    let folder = target.parent().unwrap_or(Path::new(""));
    let new = folder.join(format!("rusty-mem.new-{}", std::process::id()));
    let put = || -> std::io::Result<()> {
        fs::create_dir_all(folder)?;
        // Keeps the permission to run it.
        fs::copy(source, &new)?;
        if fs::rename(&new, target).is_ok() {
            return Ok(());
        }
        let aside = free_name(target);
        fs::rename(target, &aside)?;
        fs::rename(&new, target).inspect_err(|_| {
            let _ = fs::rename(&aside, target);
        })
    };
    put().map_err(|e| {
        let _ = fs::remove_file(&new);
        format!("the program was not copied to {}: {e}", target.display())
    })?;
    clean(target);
    Ok(())
}

fn old(target: &Path, n: u32) -> PathBuf {
    target.with_file_name(format!("rusty-mem.old-{n}{EXE_SUFFIX}"))
}

fn free_name(target: &Path) -> PathBuf {
    let mut n = 1;
    while old(target, n).exists() {
        n += 1;
    }
    old(target, n)
}

/// Deletes the copies moved aside that are no longer running.
pub(super) fn clean(target: &Path) {
    let folder = target.parent().unwrap_or(Path::new(""));
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("rusty-mem.old-")
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// True if there was a program to delete. An error says what is left behind.
pub(super) fn remove(target: &Path) -> Result<bool, String> {
    clean(target);
    let removed = match fs::remove_file(target) {
        Ok(()) => true,
        Err(e) if e.kind() == ErrorKind::NotFound => false,
        Err(e) => {
            return Err(format!(
                "{} is in use or cannot be deleted ({e}). Delete it once Claude Code is closed.",
                target.display()
            ));
        }
    };
    // Only if empty.
    let _ = fs::remove_dir(target.parent().unwrap_or(Path::new("")));
    Ok(removed)
}
