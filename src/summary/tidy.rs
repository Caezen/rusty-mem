//! Removes what a run that was cut short may have left behind. Only the holder of the lock
//! may do it.

use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::config;

/// A temporary note this old is not being written any more.
const STALE: Duration = Duration::from_secs(60 * 60);

/// The memory folders are looked through only if `memory` is true.
pub(super) fn leftovers(data_dir: &Path, projects_dir: &Path, memory: bool) {
    // Holds part of a chat; nothing else uses it while the lock is held.
    let _ = fs::remove_dir_all(data_dir.join("claude-run"));
    if !memory {
        return;
    }
    let custom = projects_dir
        .parent()
        .and_then(|claude| config::claude_only(claude).auto_memory);
    let folders = match custom {
        Some(folder) => vec![folder],
        None => fs::read_dir(projects_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|project| project.path().join("memory"))
            .collect(),
    };
    for folder in folders {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let ours = name.starts_with(".rusty-mem-") && name.ends_with(".tmp");
            let old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= STALE));
            if ours && old {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}
