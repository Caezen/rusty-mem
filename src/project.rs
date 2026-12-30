//! Works out which project a chat belongs to. A project is identified by its Claude Code
//! memory folder, so subfolders and worktrees of one git repo count as one. Git is not run.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::config;

#[derive(Debug, Clone)]
pub struct ProjectRef {
    /// The memory folder, links resolved.
    pub key: String,
    pub name: String,
    /// The main git working folder, or the chat's folder outside git.
    pub root: PathBuf,
    /// Whether `root` is really where this chat's folder came from. If not, the root says
    /// nothing about the project and is not recorded.
    pub own_root: bool,
}

/// How paths are compared and stored: `/` and lower case on Windows, unchanged elsewhere.
pub fn norm(path: &Path) -> String {
    let path = path.to_string_lossy();
    if !cfg!(windows) {
        return path.into_owned();
    }
    let path = match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(&path).to_string(),
    };
    path.replace('\\', "/").to_lowercase()
}

/// `transcript` is `<projects folder>/<project folder>/<session>.jsonl`.
pub fn identify(transcript: &Path, cwd: &Path) -> ProjectRef {
    let start = tidy(cwd);
    let root = main_root(&start);
    let (folder, by_root) = project_folder(transcript, &root);
    let parent = transcript.parent().unwrap_or(Path::new(""));
    let chat_folder = parent.file_name().unwrap_or_default().to_string_lossy();
    let own_root =
        by_root || is_named_for(&chat_folder, &root) || is_named_for(&chat_folder, &start);
    let memory = resolved(&folder.join("memory"));
    let name = if own_root {
        let name = root.file_name().unwrap_or(root.as_os_str());
        name.to_string_lossy().into_owned()
    } else {
        chat_folder.into_owned()
    };
    ProjectRef {
        key: norm(&memory),
        name,
        root,
        own_root,
    }
}

/// A memory folder with links resolved. It is made with the first note: until then, as it
/// will be then.
pub(crate) fn resolved(memory: &Path) -> PathBuf {
    fs::canonicalize(memory)
        .or_else(|e| match memory.parent().zip(memory.file_name()) {
            Some((folder, name)) => fs::canonicalize(folder).map(|real| real.join(name)),
            None => Err(e),
        })
        .unwrap_or_else(|_| memory.to_path_buf())
}

/// The project folder Claude Code uses for a chat in `root`, and whether it is the one
/// named after it.
fn project_folder(transcript: &Path, root: &Path) -> (PathBuf, bool) {
    let parent = transcript.parent().unwrap_or(Path::new(""));
    let projects = parent.parent().unwrap_or(Path::new(""));
    let folder = projects.join(folder_name(root));
    // Claude Code shortens the names of long paths; the chat's own folder covers those.
    if folder.is_dir() {
        (folder, true)
    } else {
        (parent.to_path_buf(), false)
    }
}

/// Where the memory folder of a chat is, in its own Claude Code profile. Links are left to
/// be followed when it is used, so that one made later counts.
pub fn memory_path(transcript: &Path, cwd: &Path) -> PathBuf {
    let root = main_root(&tidy(cwd));
    project_folder(transcript, &root).0.join("memory")
}

/// Claude Code cuts a longer folder name to this length and adds a hash.
const LONGEST_NAME: usize = 200;

/// True if `folder` is what Claude Code would call the folder of a chat started in `path`.
fn is_named_for(folder: &str, path: &Path) -> bool {
    let full = folder_name(path);
    let same = |a: &str, b: &str| {
        if cfg!(windows) {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    same(folder, &full)
        || full.len() > LONGEST_NAME
            && folder
                .get(..LONGEST_NAME)
                .is_some_and(|start| same(start, &full[..LONGEST_NAME]))
}

/// The name Claude Code gives a project's folder under `~/.claude/projects`.
pub(crate) fn folder_name(root: &Path) -> String {
    root.to_string_lossy()
        .encode_utf16()
        .map(|unit| match char::from_u32(unit.into()) {
            Some(c) if c.is_ascii_alphanumeric() => c,
            _ => '-',
        })
        .collect()
}

/// The project of a chat started in `cwd`, when there is no transcript to go by.
pub fn identify_in(projects_dir: &Path, cwd: &Path) -> ProjectRef {
    let own = projects_dir.join(folder_name(&tidy(cwd)));
    identify(&own.join("session.jsonl"), cwd)
}

/// The form in which a projects folder is remembered, links resolved.
pub fn folder_key(dir: &Path) -> String {
    norm(&fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()))
}

/// Whether `dir` is the memory folder of the project with this key, rather than one that
/// several projects share.
pub fn is_own_folder(dir: &Path, key: &str) -> bool {
    folder_key(dir) == folder_key(Path::new(key))
}

/// Where a project's notes are written; `None` if Claude Code keeps no memory for it, or
/// has no folder for it. An error if that cannot be told, or the folder cannot be made: the
/// notes should then wait. Links are followed, never replaced. The folder is made if need
/// be, so ask only in order to write; `memory_dir` is for looking.
pub fn notes_dir(projects_dir: &Path, p: &ProjectRef) -> io::Result<Option<PathBuf>> {
    let Some((dir, custom)) = place(projects_dir, p)? else {
        return Ok(None);
    };
    if dir.is_dir() {
        return Ok(Some(dir));
    }
    if custom {
        fs::create_dir_all(&dir)?;
        return Ok(Some(dir));
    }
    // A project's own folder is made only inside a project folder that there is.
    let parent = dir.parent().unwrap_or(Path::new(""));
    match fs::metadata(parent) {
        Ok(_) => fs::create_dir(&dir)?,
        // No project folder. A memory folder linked from elsewhere may only be away.
        Err(e) if e.kind() == io::ErrorKind::NotFound && is_inside(&dir, projects_dir) => {
            return Ok(None);
        }
        Err(e) => return Err(e),
    }
    Ok(Some(dir))
}

fn is_inside(dir: &Path, projects_dir: &Path) -> bool {
    let dir = norm(dir);
    [norm(projects_dir), folder_key(projects_dir)]
        .iter()
        .any(|projects| dir.starts_with(&format!("{}/", projects.trim_end_matches('/'))))
}

/// The folder `notes_dir` names, if it is there already.
pub fn memory_dir(projects_dir: &Path, p: &ProjectRef) -> Option<PathBuf> {
    let (dir, _) = place(projects_dir, p).ok()??;
    dir.is_dir().then_some(dir)
}

/// The folder a project's notes belong in, and whether it is one the settings name.
fn place(projects_dir: &Path, p: &ProjectRef) -> io::Result<Option<(PathBuf, bool)>> {
    let Some(claude_dir) = projects_dir.parent() else {
        return Ok(None);
    };
    let settings = config::claude_only(claude_dir);
    // If the settings cannot be read, neither can where the notes belong.
    if settings.settings_unread {
        return Err(io::Error::other(
            "Claude Code's settings.json cannot be read",
        ));
    }
    if settings.auto_memory_off {
        return Ok(None);
    }
    if let Some(dir) = settings.auto_memory {
        return Ok(Some((dir, true)));
    }
    let memory = PathBuf::from(&p.key);
    // A project known only by name has a key that is not a folder.
    Ok(memory.is_absolute().then_some((memory, false)))
}

/// The main git working folder above `cwd`, or `cwd` itself outside git.
fn main_root(cwd: &Path) -> PathBuf {
    for dir in cwd.ancestors() {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return dir.to_path_buf();
        }
        if dot_git.is_file() {
            return worktree_owner(dir, &dot_git).unwrap_or_else(|| dir.to_path_buf());
        }
    }
    cwd.to_path_buf()
}

/// Follows a `.git` file to the repo a worktree belongs to. `None` for submodules.
fn worktree_owner(dir: &Path, dot_git: &Path) -> Option<PathBuf> {
    let pointer = fs::read_to_string(dot_git).ok()?;
    let git_dir = dir.join(pointer.trim().strip_prefix("gitdir:")?.trim());
    let common = fs::read_to_string(git_dir.join("commondir")).ok()?;
    let common = tidy(&git_dir.join(common.trim()));
    if common.file_name()? == ".git" {
        common.parent().map(Path::to_path_buf)
    } else {
        Some(common)
    }
}

/// Resolves `.` and `..` by name and uses the platform's separators. Links are left alone,
/// so the result still matches the way Claude Code wrote the path.
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    /// A temporary home with a repo and a projects folder.
    struct Home {
        dir: tempfile::TempDir,
    }

    impl Home {
        fn new() -> Home {
            Home {
                dir: tempfile::tempdir().unwrap(),
            }
        }

        fn path(&self, rel: &str) -> PathBuf {
            let path = self.dir.path().join(rel);
            fs::create_dir_all(&path).unwrap();
            path.components().collect()
        }

        fn project_folder(&self, root: &Path) -> PathBuf {
            self.path(&format!("projects/{}", folder_name(root)))
        }

        /// The transcript of a chat started in `cwd`.
        fn transcript(&self, cwd: &Path) -> PathBuf {
            self.project_folder(cwd).join("s1.jsonl")
        }
    }

    pub(crate) fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            // `mklink` reads a `/` as the start of a switch.
            let native = |path: &Path| path.to_string_lossy().replace('/', "\\");
            let (link, target) = (native(link), native(target));
            let made = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
    }

    #[test]
    fn folder_name_replaces_everything_but_ascii_letters_and_digits() {
        assert_eq!(folder_name(Path::new("C:\\a b\\é_1.x")), "C--a-b---1-x");
    }

    #[test]
    fn a_project_reached_through_a_link_stays_the_same_once_it_has_notes() {
        let home = Home::new();
        let real = home.path("real");
        let linked = home.dir.path().join("linked");
        link_dir(&real, &linked);
        fs::create_dir(linked.join("demo")).unwrap();
        let transcript = linked.join("demo/s1.jsonl");
        let before = identify(&transcript, Path::new("/work/demo"));
        fs::create_dir(linked.join("demo/memory")).unwrap();
        let after = identify(&transcript, Path::new("/work/demo"));
        assert_eq!(before.key, after.key);
    }

    #[test]
    fn subfolder_is_the_same_project() {
        let home = Home::new();
        let repo = home.path("repo");
        home.path("repo/.git");
        let sub = home.path("repo/src/deep");
        home.project_folder(&repo);
        let top = identify(&home.transcript(&repo), &repo);
        let below = identify(&home.transcript(&sub), &sub);
        assert_eq!(below.key, top.key);
        assert_eq!((below.root, below.name.as_str()), (repo, "repo"));
        assert!(top.key.ends_with("/memory"), "{}", top.key);
        assert!(!top.key.contains('\\'));
    }

    #[test]
    fn worktree_is_the_same_project() {
        let home = Home::new();
        let repo = home.path("repo");
        let admin = home.path("repo/.git/worktrees/wt");
        fs::write(admin.join("commondir"), "../..\n").unwrap();
        let tree = home.path("elsewhere/wt");
        let pointer = format!("gitdir: {}\n", admin.to_string_lossy().replace('\\', "/"));
        fs::write(tree.join(".git"), pointer).unwrap();
        home.project_folder(&repo);
        let main = identify(&home.transcript(&repo), &repo);
        let other = identify(&home.transcript(&tree), &tree);
        assert_eq!(other.root, repo);
        assert_eq!(other.key, main.key);
    }

    #[test]
    fn linked_memory_folders_share_a_project() {
        let home = Home::new();
        let (a, b) = (home.path("a"), home.path("b"));
        let shared = home.path("shared");
        link_dir(&shared, &home.project_folder(&a).join("memory"));
        link_dir(&shared, &home.project_folder(&b).join("memory"));
        let first = identify(&home.transcript(&a), &a);
        let second = identify(&home.transcript(&b), &b);
        assert_eq!(first.key, second.key);
        assert!(first.key.ends_with("/shared"), "{}", first.key);
    }

    #[test]
    fn a_folder_alone_identifies_the_same_project() {
        let home = Home::new();
        let repo = home.path("repo");
        home.path("repo/.git");
        let sub = home.path("repo/src");
        home.project_folder(&repo);
        let chat = identify(&home.transcript(&repo), &repo);
        let found = identify_in(&home.path("projects"), &sub);
        assert_eq!((found.key, found.name), (chat.key, chat.name));
        assert!(found.own_root);
    }

    #[test]
    fn missing_project_folder_uses_transcript_parent() {
        let home = Home::new();
        let root = home.path("work");
        let folder = home.path("projects/shortened-abc123");
        let found = identify(&folder.join("s1.jsonl"), &root);
        assert_eq!(found.key, format!("{}/memory", folder_key(&folder)));
        assert!(!found.own_root);
        assert_eq!(found.name, "shortened-abc123");
    }

    #[test]
    fn shortened_folder_names_still_belong_to_their_root() {
        let home = Home::new();
        let root = home.path(&format!("work/{}", "long-name-".repeat(12)));
        let root = root.join("x".repeat(60));
        let full = folder_name(&root);
        assert!(full.len() > 200);
        let folder = home.path(&format!("projects/{}-1a2b3c", &full[..200]));
        let found = identify(&folder.join("s1.jsonl"), &root);
        assert!(found.own_root);
        assert_eq!(found.key, format!("{}/memory", folder_key(&folder)));
    }

    #[test]
    fn a_subfolder_chat_belongs_to_a_repo_never_opened_itself() {
        let home = Home::new();
        let repo = home.path("repo");
        home.path("repo/.git");
        let sub = home.path("repo/src");
        let found = identify(&home.transcript(&sub), &sub);
        assert!(found.own_root);
        assert_eq!(found.root, repo);
    }
}
