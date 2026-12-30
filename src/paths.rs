//! Where Rusty-Mem keeps its local data.

use std::env;
use std::ffi::OsString;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// `RUSTY_MEM_DATA_DIR` if set, else the platform's local data folder.
pub fn data_dir() -> Option<PathBuf> {
    data_dir_from(|name| env::var_os(name))
}

/// Claude Code's own folder, honouring its `CLAUDE_CONFIG_DIR`.
pub fn claude_dir() -> Option<PathBuf> {
    claude_dir_from(|name| env::var_os(name))
}

/// Claude Code's projects folder: `RUSTY_MEM_PROJECTS_DIR` if set, else the one in
/// Claude Code's folder. `settings.json` is read from the folder above it. Setting the
/// variable keeps Rusty-Mem away from the real notes while `claude` keeps its real login.
pub fn projects_dir() -> Option<PathBuf> {
    projects_dir_from(|name| env::var_os(name))
}

fn projects_dir_from(read: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    match folder(&read, "RUSTY_MEM_PROJECTS_DIR") {
        Some(dir) => Some(dir),
        None => Some(claude_dir_from(read)?.join("projects")),
    }
}

/// Where `install` puts the program: `RUSTY_MEM_BIN_DIR` if set, else
/// `%LOCALAPPDATA%\rusty-mem\bin` on Windows and `~/.local/bin` elsewhere.
pub fn bin_dir() -> Option<PathBuf> {
    let var = |name: &str| folder(&|name: &str| env::var_os(name), name);
    if let Some(dir) = var("RUSTY_MEM_BIN_DIR") {
        return Some(dir);
    }
    if cfg!(windows) {
        Some(var("LOCALAPPDATA")?.join("rusty-mem").join("bin"))
    } else {
        Some(var(HOME)?.join(".local/bin"))
    }
}

/// Claude Code's `.claude.json`, which lists the MCP servers: in `CLAUDE_CONFIG_DIR` if
/// set, else in the home folder.
pub fn claude_json() -> Option<PathBuf> {
    let read = |name: &str| env::var_os(name);
    let dir = folder(&read, "CLAUDE_CONFIG_DIR").or_else(|| folder(&read, HOME))?;
    Some(dir.join(".claude.json"))
}

/// A variable that names a folder, but not as a full path. It is otherwise passed over,
/// which `install` and `uninstall` must not do: they would change the real folders.
pub fn relative_folder() -> Option<&'static str> {
    [
        "CLAUDE_CONFIG_DIR",
        "RUSTY_MEM_BIN_DIR",
        "RUSTY_MEM_DATA_DIR",
        "RUSTY_MEM_PROJECTS_DIR",
    ]
    .into_iter()
    .find(|name| {
        env::var_os(name).is_some_and(|value| !value.is_empty() && !Path::new(&value).is_absolute())
    })
}

pub fn home_dir() -> Option<PathBuf> {
    folder(&|name: &str| env::var_os(name), HOME)
}

const HOME: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

/// Creates the data folder; on Unix only its owner may enter it.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Options for creating a data file that, on Unix, only its owner can read.
pub fn private_file() -> OpenOptions {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// The folder Claude Code started this helper for, or the one a command is run in.
pub fn project_dir() -> io::Result<PathBuf> {
    env::var_os("CLAUDE_PROJECT_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .map_or_else(env::current_dir, Ok)
}

/// The lock file at `path`, held until the file is dropped. Waits for whoever has it.
pub fn lock(path: &Path) -> io::Result<File> {
    let file = private_file()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    file.lock()?;
    Ok(file)
}

fn claude_dir_from(read: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    match folder(&read, "CLAUDE_CONFIG_DIR") {
        Some(dir) => Some(dir),
        None => Some(folder(&read, HOME)?.join(".claude")),
    }
}

/// The folder a variable names. A relative one would depend on where each hook happens to
/// run, so it is ignored.
fn folder(read: &impl Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    read(name)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

fn data_dir_from(read: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let var = |name| folder(&read, name);
    if let Some(dir) = var("RUSTY_MEM_DATA_DIR") {
        return Some(dir);
    }
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")?
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support")
    } else {
        match var("XDG_DATA_HOME") {
            Some(dir) => dir,
            None => var("HOME")?.join(".local/share"),
        }
    };
    Some(base.join("rusty-mem"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_folder_can_be_moved() {
        let home = std::env::temp_dir();
        let dir = claude_dir_from(|name| match name {
            "HOME" | "USERPROFILE" => Some(home.clone().into_os_string()),
            _ => None,
        });
        assert_eq!(dir, Some(home.join(".claude")));
        let dir = claude_dir_from(|_| Some(home.clone().into_os_string()));
        assert_eq!(dir, Some(home.clone()));
    }

    #[test]
    fn projects_folder_can_be_moved_alone() {
        let home = std::env::temp_dir();
        let chosen = home.join("chosen/projects");
        let dir = projects_dir_from(|name| match name {
            "RUSTY_MEM_PROJECTS_DIR" => Some(chosen.clone().into_os_string()),
            _ => Some(home.clone().into_os_string()),
        });
        assert_eq!(dir, Some(chosen.clone()));
        let dir = projects_dir_from(|name| match name {
            "CLAUDE_CONFIG_DIR" => Some(home.clone().into_os_string()),
            _ => None,
        });
        assert_eq!(dir, Some(home.join("projects")));
    }

    #[test]
    fn relative_folders_are_ignored() {
        let home = std::env::temp_dir();
        let dir = data_dir_from(|name| match name {
            "RUSTY_MEM_DATA_DIR" | "XDG_DATA_HOME" => Some("relative/data".into()),
            "HOME" | "LOCALAPPDATA" => Some(home.clone().into_os_string()),
            _ => None,
        })
        .unwrap();
        assert!(dir.is_absolute() && dir.starts_with(&home), "{dir:?}");
        let chosen = home.join("chosen");
        let dir = data_dir_from(|_| Some(chosen.clone().into_os_string()));
        assert_eq!(dir, Some(chosen.clone()));
    }
}
