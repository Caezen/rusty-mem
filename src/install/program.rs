//! The installed copy of the program. Windows will not overwrite or delete one that is
//! running, but will rename it.

use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::io::{self, ErrorKind};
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
    let put = || -> io::Result<()> {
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

/// The copies moved aside.
fn aside(target: &Path) -> Vec<PathBuf> {
    let folder = target.parent().unwrap_or(Path::new(""));
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            name.to_string_lossy().starts_with("rusty-mem.old-")
        })
        .map(|entry| entry.path())
        .collect()
}

/// Deletes the copies moved aside that are no longer running.
pub(super) fn clean(target: &Path) {
    for file in aside(target) {
        let _ = fs::remove_file(file);
    }
}

/// What became of the program.
#[derive(Default)]
pub(super) struct Removed {
    /// There was one, and it is no longer where it was.
    pub gone: bool,
    /// Where running ones were moved to, having nothing better to do with them.
    pub moved: Vec<PathBuf>,
    /// Why some are still in place.
    pub left: Vec<String>,
}

/// Deletes the program and the copies moved aside. One that is running cannot be deleted on
/// Windows, so it is moved to the temporary folder and deletion tried there.
pub(super) fn remove(target: &Path) -> Removed {
    let mut removed = Removed::default();
    let mut files = aside(target);
    files.push(target.to_path_buf());
    for (n, file) in files.iter().enumerate() {
        let gone = match fs::remove_file(file) {
            Ok(()) => true,
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Err(e) if !cfg!(windows) => {
                let why = format!("{} could not be deleted: {e}", file.display());
                removed.left.push(why);
                false
            }
            Err(_) => move_away(file, n, &mut removed),
        };
        removed.gone |= gone && file == target;
    }
    removed
}

/// Moving works only on the drive the file is on. True if it went.
fn move_away(file: &Path, n: usize, removed: &mut Removed) -> bool {
    let name = format!("rusty-mem-removed-{}-{n}{EXE_SUFFIX}", std::process::id());
    let to = std::env::temp_dir().join(name);
    match fs::rename(file, &to) {
        Ok(()) => {
            if fs::remove_file(&to).is_err() {
                removed.moved.push(to);
            }
            true
        }
        Err(e) => {
            removed.left.push(format!(
                "{} is running, so it cannot be deleted, and it could not be moved to {}: {e}",
                file.display(),
                to.display()
            ));
            false
        }
    }
}
