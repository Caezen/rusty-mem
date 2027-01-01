//! `setup/notes.sh` and `setup/notes.ps1`, run entirely in temporary folders.
//!
//! `notes.sh` runs on macOS and Linux, and `notes.ps1` on Windows under both PowerShells.
//! To try `notes.sh`'s sync on Windows too, name Git's `usr\bin\sh.exe` in `RUSTY_MEM_TEST_SH`.

// long-file: ok - one program for both scripts; the cases share one World.

use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Debug)]
enum Shell {
    Sh(PathBuf),
    PowerShell(&'static str),
}

/// Runs a case under every shell there is, at once. Under Git's `sh` on Windows only sync works.
fn each(links: bool, case: impl Fn(&Shell) + Sync) {
    let mut shells = Vec::new();
    if cfg!(unix) {
        shells.push(Shell::Sh("sh".into()));
    } else {
        for name in ["powershell", "pwsh"] {
            let asked = Command::new(name)
                .args(["-NoProfile", "-Command", "exit 0"])
                .output();
            if asked.is_ok_and(|output| output.status.success()) {
                shells.push(Shell::PowerShell(name));
            }
        }
        assert!(!shells.is_empty(), "no PowerShell");
        if !links {
            shells.extend(env::var_os("RUSTY_MEM_TEST_SH").map(|sh| Shell::Sh(sh.into())));
        }
    }
    thread::scope(|scope| {
        for shell in &shells {
            scope.spawn(|| case(shell));
        }
    });
}

/// How many scripts run now. Each starts many programs, and all the cases at once can slow
/// an older PC so much that a quiet sync reaches its own 25 seconds.
static RUNNING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// A place among the scripts that run, given back when dropped.
struct Place;

impl Place {
    fn wait() -> Self {
        let most = thread::available_parallelism().map_or(2, |cores| (cores.get() / 2).max(2));
        let running = RUNNING.0.lock().unwrap();
        *RUNNING.1.wait_while(running, |now| *now >= most).unwrap() += 1;
        Self
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        *RUNNING.0.lock().unwrap() -= 1;
        RUNNING.1.notify_one();
    }
}

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    shell: Shell,
}

/// The long form of a path, without Windows' `\\?\`.
fn real(path: &Path) -> PathBuf {
    let path = fs::canonicalize(path).unwrap();
    let text = path.to_str().unwrap();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text))
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// What Claude Code calls a project's folder.
fn folder_name(path: &Path) -> String {
    text(path)
        .encode_utf16()
        .map(|unit| match char::from_u32(unit.into()) {
            Some(c) if c.is_ascii_alphanumeric() => c,
            _ => '-',
        })
        .collect()
}

fn said(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}

fn ok(output: Output) -> String {
    assert!(output.status.success(), "{}", said(&output));
    said(&output)
}

fn refused(output: Output, why: &str) {
    assert_eq!(output.status.code(), Some(1), "{}", said(&output));
    let text = said(&output);
    assert!(text.contains(why), "{why:?} not in: {text}");
}

fn put(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn get(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// A symbolic link, or on Windows a junction.
fn link_dir(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J", text(link), text(target)])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

impl World {
    fn new(shell: &Shell) -> World {
        let dir = tempfile::tempdir().unwrap();
        // A user's name may have a space and an accent.
        let root = real(dir.path()).join("Zo\u{eb} Test [1]");
        fs::create_dir_all(root.join("home")).unwrap();
        let world = World {
            _dir: dir,
            root,
            shell: shell.clone(),
        };
        world.git_settings(
            "[user]\n\tname = Zoe\n\temail = zoe@example.invalid\n[core]\n\tautocrlf = false\n",
        );
        world
    }

    fn git_settings(&self, settings: &str) {
        put(&self.root.join("home/.gitconfig"), settings);
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// Where Claude Code keeps the notes of the project in `root`.
    fn memory(&self, root: &Path) -> PathBuf {
        self.root
            .join("claude")
            .join("projects")
            .join(folder_name(root))
            .join("memory")
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        for (name, _) in env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command
            .env_remove("XDG_CONFIG_HOME")
            .env("HOME", self.root.join("home"))
            .env("USERPROFILE", self.root.join("home"))
            .env("CLAUDE_CONFIG_DIR", self.root.join("claude"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("NO_PROXY", "*")
            .current_dir(&self.root);
        command
    }

    fn script(&self) -> Command {
        let setup = Path::new(env!("CARGO_MANIFEST_DIR")).join("setup");
        match &self.shell {
            Shell::Sh(sh) => {
                let mut command = self.command(sh);
                command.arg(setup.join("notes.sh"));
                command
            }
            Shell::PowerShell(name) => {
                let mut command = self.command(Path::new(name));
                command
                    .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                    .arg(setup.join("notes.ps1"));
                command
            }
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        let _place = Place::wait();
        self.script().args(args).output().unwrap()
    }

    /// A quiet sync that is timed. It takes no place, as waiting for one would count, and it
    /// mostly waits for its time to run out.
    fn sync_timed(&self, store: &Path) -> Output {
        let args = ["sync", text(store), "--quiet"];
        self.script().args(args).output().unwrap()
    }

    fn link(&self, store: &Path, project: &Path) -> Output {
        self.run(&["link", text(store), "app", text(project)])
    }

    fn sync(&self, store: &Path) -> Output {
        self.run(&["sync", text(store)])
    }

    fn git(&self, at: &Path, args: &[&str]) -> String {
        let output = self
            .command(Path::new("git"))
            .arg("-C")
            .arg(at)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {}", said(&output));
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// An empty bare repository and a store on `main` that has it as `origin`.
    fn store(&self) -> (PathBuf, PathBuf) {
        let origin = self.folder("origin.git");
        self.git(&origin, &["init", "-q", "--bare", "-b", "main"]);
        let store = self.folder("store \u{e9}");
        self.git(&store, &["init", "-q", "-b", "main"]);
        self.git(&store, &["remote", "add", "origin", text(&origin)]);
        (origin, store)
    }

    fn clone(&self, origin: &Path, name: &str) -> PathBuf {
        let store = self.root.join(name);
        self.git(&self.root, &["clone", "-q", text(origin), name]);
        store
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn the_powershell_script_is_plain_ascii() {
    assert!(include_str!("../setup/notes.ps1").is_ascii());
}

#[test]
fn no_command_shows_how_to_use_it() {
    each(true, |shell| {
        let world = World::new(shell);
        for args in [&[][..], &["move"], &["link", "x"], &["sync"]] {
            let output = world.run(args);
            assert_eq!(output.status.code(), Some(2), "{}", said(&output));
            assert!(said(&output).contains("usage: notes."));
        }
    });
}

#[test]
fn link_moves_the_notes_into_the_store_without_overwriting() {
    each(true, |shell| {
        let world = World::new(shell);
        let project = world.folder("my pr\u{f6}ject \u{1f600}");
        let store = world.folder("st\u{f6}re one");
        let memory = world.memory(&project);
        put(&memory.join("MEMORY.md"), "# Index\r\n- mine\r\n- both\r\n");
        put(&memory.join("same.md"), "same");
        put(&memory.join("differs.md"), "this PC");
        put(&memory.join("sub/new.md"), "new");
        put(&memory.join("sub/other.txt"), "not a note");
        put(&store.join("app/MEMORY.md"), "# Index\n- both\n- theirs");
        put(&store.join("app/same.md"), "same");
        put(&store.join("app/differs.md"), "the store");

        let out = ok(world.link(&store, &project));
        assert!(out.contains("Linked "), "{out}");
        assert!(out.contains("Added 1 line(s) to MEMORY.md."), "{out}");
        assert!(
            out.contains("already had 2 notes; this project now shares them."),
            "{out}"
        );
        assert!(out.contains("as it is not a note: sub"), "{out}");
        assert!(
            out.contains("Kept this PC's copy of differs.md as differs.from-"),
            "{out}"
        );
        let app = store.join("app");
        assert_eq!(
            get(&app.join("MEMORY.md")),
            "# Index\n- both\n- theirs\n- mine\n"
        );
        assert_eq!(get(&app.join("differs.md")), "the store");
        assert_eq!(get(&app.join("sub/new.md")), "new");
        let kept = names(&app);
        assert_eq!(kept.len(), 5, "{kept:?}");
        let other = kept.iter().find(|n| n.starts_with("differs.from-"));
        assert_eq!(get(&app.join(other.unwrap())), "this PC");
        assert!(is_link(&memory));
        assert_eq!(get(&memory.join("sub/new.md")), "new");

        let beside = names(memory.parent().unwrap());
        assert_eq!(beside.len(), 2, "{beside:?}");
        assert!(beside[1].starts_with("memory.before-link-"), "{beside:?}");
        let before = memory.parent().unwrap().join(&beside[1]);
        assert_eq!(get(&before.join("differs.md")), "this PC");
        assert_eq!(get(&before.join("sub/other.txt")), "not a note");
        assert!(!app.join("sub/other.txt").exists());

        let out = ok(world.link(&store, &project));
        assert!(out.contains("Already linked to"), "{out}");
        assert_eq!(names(memory.parent().unwrap()), beside);

        let elsewhere = world.folder("elsewhere");
        refused(world.link(&elsewhere, &project), "is already linked to");
        assert!(!elsewhere.join("app").exists());

        // Linking the same notes again makes no second copy.
        ok(world.run(&["unlink", text(&project)]));
        put(&memory.join("differs.md"), "this PC");
        ok(world.link(&store, &project));
        assert_eq!(names(&app), kept);
    });
}

#[test]
fn link_keeps_both_of_two_names_that_differ_only_in_case() {
    each(true, |shell| {
        let world = World::new(shell);
        let project = world.folder("app");
        let store = world.folder("store");
        put(&world.memory(&project).join("Deploy.md"), "mine");
        put(&store.join("app/deploy.md"), "theirs");
        ok(world.link(&store, &project));
        let kept = names(&store.join("app"));
        assert_eq!(kept.len(), 2, "{kept:?}");
        let mut content: Vec<String> = kept
            .iter()
            .map(|n| get(&store.join("app").join(n)))
            .collect();
        content.sort();
        assert_eq!(content, ["mine", "theirs"]);
    });
}

#[test]
fn a_worktree_or_subfolder_is_the_project_it_belongs_to() {
    each(true, |shell| {
        let world = World::new(shell);
        let repo = world.folder("repo");
        world.git(&repo, &["init", "-q", "-b", "main"]);
        world.git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let tree = world.root.join("tree");
        world.git(&repo, &["worktree", "add", "-q", text(&tree)]);
        fs::create_dir(tree.join("sub")).unwrap();
        let store = world.folder("store");

        // With no folder named, the one it is run in.
        let output = world
            .script()
            .args(["link", text(&store), "My notes_1.0"])
            .current_dir(tree.join("sub"))
            .output()
            .unwrap();
        ok(output);
        assert!(is_link(&world.memory(&repo)));

        let plain = world.folder("plain");
        ok(world.link(&store, &plain));
        assert!(is_link(&world.memory(&plain)));
    });
}

#[test]
fn a_shortened_folder_name_is_found_only_if_there_is_one() {
    each(true, |shell| {
        let world = World::new(shell);
        // Short enough for Windows to open, long enough for Claude Code to cut.
        let mut project = world.root.clone();
        while folder_name(&project).len() <= 210 {
            project.push("long name");
        }
        fs::create_dir_all(&project).unwrap();
        let store = world.folder("store");
        refused(world.link(&store, &project), "too long to tell");

        let projects = world.folder("claude/projects");
        let start = &folder_name(&project)[..200];
        for end in ["-abc", "-def"] {
            fs::create_dir(projects.join(format!("{start}{end}"))).unwrap();
        }
        refused(world.link(&store, &project), "2 could be");
        fs::remove_dir(projects.join(format!("{start}-def"))).unwrap();
        ok(world.link(&store, &project));
        assert!(is_link(
            &projects.join(format!("{start}-abc")).join("memory")
        ));
    });
}

#[test]
fn link_refuses_what_it_cannot_do_safely() {
    each(true, |shell| {
        let world = World::new(shell);
        let project = world.folder("app");
        let store = world.folder("store");
        let memory = world.memory(&project);
        put(&memory.join("a.md"), "a");
        for name in [".x", "a/b", "a\\b", "..", "CON", "nul.txt", "a.", "a "] {
            let output = world.run(&["link", text(&store), name, text(&project)]);
            refused(output, "cannot be used as a name");
        }
        for store in [Path::new("store"), &world.root.join("missing")] {
            refused(world.link(store, &project), "full path of a folder");
        }
        let inside = memory.join("in");
        fs::create_dir(&inside).unwrap();
        refused(world.link(&inside, &project), "must not be inside");
        let output = world.run(&[
            "link",
            text(memory.parent().unwrap()),
            "memory",
            text(&project),
        ]);
        refused(output, "must not be inside");
        assert!(!is_link(&memory));
        assert_eq!(names(&memory), ["a.md", "in"]);
        assert_eq!(names(&store), [""; 0]);
    });
}

#[test]
fn a_link_that_cannot_be_made_leaves_the_folder_as_it_was() {
    each(true, |shell| {
        let world = World::new(shell);
        let project = world.folder("app");
        let store = world.folder("store");
        let memory = world.memory(&project);
        put(&memory.join("a.md"), "a");
        let mut command = world.script();
        match shell {
            // The program that makes the link, in each case, made to fail.
            Shell::PowerShell(_) => {
                command.env("ComSpec", world.root.join("no-such.exe"));
            }
            Shell::Sh(_) => {
                let fake = world.folder("fake");
                put(&fake.join("ln"), "#!/bin/sh\nexit 1\n");
                executable(&fake.join("ln"));
                let path = format!("{}:{}", text(&fake), env::var("PATH").unwrap());
                command.env("PATH", path);
            }
        }
        let output = command
            .args(["link", text(&store), "app", text(&project)])
            .output()
            .unwrap();
        refused(output, "so the folder is as it was");
        assert!(!is_link(&memory));
        assert_eq!(get(&memory.join("a.md")), "a");
        assert_eq!(names(memory.parent().unwrap()), ["memory"]);
    });
}

#[test]
fn links_inside_the_notes_are_not_followed() {
    each(true, |shell| {
        let world = World::new(shell);
        let project = world.folder("app");
        let store = world.folder("store");
        let outside = world.folder("outside");
        put(&outside.join("private.md"), "private");
        let memory = world.memory(&project);
        put(&memory.join("a.md"), "a");
        link_dir(&outside, &memory.join("away"));
        let out = ok(world.link(&store, &project));
        assert!(out.contains("Not copied, as it is a link: away"), "{out}");
        assert_eq!(names(&store.join("app")), ["a.md"]);
        assert_eq!(get(&outside.join("private.md")), "private");
    });
}

#[test]
fn unlink_leaves_a_copy_and_the_store_alone() {
    each(true, |shell| {
        let world = World::new(shell);
        let project = world.folder("app");
        let store = world.folder("store \u{e9}");
        let memory = world.memory(&project);
        ok(world.link(&store, &project));
        put(&memory.join("sub/a.md"), "a");
        put(&store.join("app/other.txt"), "not a note");

        let out = ok(world.run(&["unlink", text(&project)]));
        assert!(out.contains("Unlinked "), "{out}");
        assert!(!is_link(&memory));
        assert_eq!(get(&memory.join("sub/a.md")), "a");
        assert_eq!(get(&store.join("app/sub/a.md")), "a");
        assert_eq!(names(memory.parent().unwrap()), ["memory"]);
        let out = ok(world.run(&["unlink", text(&project)]));
        assert!(out.contains("is not a link; nothing was changed."), "{out}");

        // A store that is away: the link stays.
        let other = world.folder("other");
        ok(world.link(&store, &other));
        fs::rename(&store, world.root.join("away")).unwrap();
        refused(world.run(&["unlink", text(&other)]), "so the link was left");
        assert!(is_link(&world.memory(&other)));
    });
}

#[test]
fn two_computers_share_notes_through_one_origin() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, first) = world.store();
        put(&first.join("app/one.md"), "one");
        // The first push of an empty repository.
        let out = ok(world.sync(&first));
        assert!(out.starts_with("Notes synced: "), "{out}");
        assert_eq!(
            world.git(&first, &["rev-parse", "--abbrev-ref", "@{u}"]),
            "origin/main"
        );
        assert!(
            world
                .git(&origin, &["log", "-1", "--format=%s"])
                .starts_with("notes: ")
        );

        let second = world.clone(&origin, "second");
        put(&second.join("app/two.md"), "two");
        put(&first.join("app/three.md"), "three");
        assert_eq!(ok(world.run(&["sync", text(&second), "--quiet"])), "");
        assert_eq!(ok(world.run(&["sync", "--quiet", text(&first)])), "");
        ok(world.sync(&second));
        for store in [&first, &second] {
            assert_eq!(names(&store.join("app")), ["one.md", "three.md", "two.md"]);
        }
        let head = world.git(&origin, &["rev-parse", "main"]);
        ok(world.sync(&first));
        assert_eq!(world.git(&origin, &["rev-parse", "main"]), head);

        // A branch that origin does not have yet.
        world.git(&first, &["checkout", "-q", "-b", "other"]);
        ok(world.sync(&first));
        assert_eq!(world.git(&origin, &["rev-parse", "other"]), head);
    });
}

#[test]
fn a_conflict_changes_no_file_and_keeps_the_commit() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, first) = world.store();
        put(&first.join("a.md"), "start\n");
        ok(world.sync(&first));
        let second = world.clone(&origin, "second");
        put(&first.join("a.md"), "first\n");
        ok(world.sync(&first));
        put(&second.join("a.md"), "second\n");
        world.git(&second, &["commit", "-q", "-a", "-m", "mine"]);
        let live = || ["a.md", ".git/index"].map(|file| fs::read(second.join(file)).unwrap());
        let before = live();

        refused(world.sync(&second), "conflict in a.md");
        assert!(live() == before);
        let out = ok(world.run(&["sync", text(&second), "--quiet"]));
        assert!(out.starts_with("Rusty-Mem notes sync: conflict in a.md"));
        assert_eq!(out.lines().count(), 1, "{out}");
        assert_eq!(get(&second.join("a.md")), "second\n");
        assert_eq!(world.git(&second, &["status", "--porcelain"]), "");
        assert_eq!(world.git(&second, &["branch", "--show-current"]), "main");
        assert!(!second.join(".git/rusty-mem-merge").exists());
        assert_eq!(world.git(&second, &["worktree", "list"]).lines().count(), 1);
        assert_eq!(world.git(&second, &["show", "HEAD:a.md"]), "second");
        assert_eq!(world.git(&origin, &["show", "main:a.md"]), "first");
    });
}

#[test]
fn sync_changes_nothing_when_the_store_is_not_ready() {
    each(false, |shell| {
        let world = World::new(shell);
        let plain = world.folder("plain");
        refused(world.sync(&plain), "not the top of a git repository");
        let out = ok(world.run(&["sync", text(&plain), "--quiet"]));
        assert!(out.starts_with("Rusty-Mem notes sync: "), "{out}");

        let (_, store) = world.store();
        fs::create_dir(store.join("sub")).unwrap();
        refused(
            world.sync(&store.join("sub")),
            "not the top of a git repository",
        );
        world.git(&store, &["commit", "-q", "--allow-empty", "-m", "one"]);
        put(&store.join("a.md"), "a");

        fs::create_dir(store.join(".git/rebase-merge")).unwrap();
        refused(world.sync(&store), "in progress");
        fs::remove_dir(store.join(".git/rebase-merge")).unwrap();

        world.git(&store, &["checkout", "-q", "--detach"]);
        refused(world.sync(&store), "detached HEAD");
        world.git(&store, &["checkout", "-q", "main"]);

        let nested = store.join("nested");
        fs::create_dir(&nested).unwrap();
        world.git(&nested, &["init", "-q"]);
        put(&nested.join("b.md"), "b");
        refused(world.sync(&store), "another git repository");
        assert_eq!(world.git(&store, &["diff", "--cached", "--name-only"]), "");
        fs::rename(&nested, world.root.join("moved")).unwrap();

        world.git(&store, &["remote", "remove", "origin"]);
        refused(world.sync(&store), "no remote called origin");
        assert_eq!(world.git(&store, &["rev-list", "--count", "HEAD"]), "1");
    });
}

#[test]
fn one_sync_runs_at_a_time_unless_the_lock_is_left_over() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, store) = world.store();
        put(&store.join("a.md"), "a");
        let lock = store.join(".git/rusty-mem-notes.lock");
        // Git's `sh` cannot see a Windows process by its id.
        let windows_sh = cfg!(windows) && matches!(shell, Shell::Sh(_));
        let mine = std::process::id().to_string();
        put(&lock, if windows_sh { "" } else { &mine });
        refused(world.sync(&store), "another sync is running");
        assert_eq!(ok(world.run(&["sync", text(&store), "--quiet"])), "");
        assert_eq!(world.git(&origin, &["for-each-ref"]), "");

        // Its process is gone.
        let mut gone = world
            .command(Path::new("git"))
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        gone.wait().unwrap();
        put(&lock, &gone.id().to_string());
        ok(world.sync(&store));
        assert_ne!(world.git(&origin, &["for-each-ref"]), "");
        assert!(!lock.exists());

        put(&lock, "");
        age(&lock);
        ok(world.sync(&store));
    });
}

#[test]
fn commits_without_a_git_identity() {
    each(false, |shell| {
        let world = World::new(shell);
        world.git_settings("[user]\n\tuseConfigOnly = true\n");
        let (origin, store) = world.store();
        put(&store.join("a.md"), "a");
        ok(world.sync(&store));
        assert_eq!(
            world.git(&origin, &["log", "-1", "--format=%an %ce"]),
            "Rusty-Mem notes notes@rusty-mem.invalid"
        );
    });
}

#[derive(Clone)]
enum Answer {
    /// A bare repository's files, the "dumb" way git can read, to anyone.
    Files,
    /// The same, only to a request with this header.
    FilesWith(&'static str),
    Status(&'static str),
    MovedTo(String),
}

type Asked = Arc<Mutex<Vec<String>>>;

fn serve(folder: PathBuf, answer: Answer) -> (String, Asked) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let asked = Asked::default();
    let log = asked.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let (folder, answer, log) = (folder.clone(), answer.clone(), log.clone());
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                if reader.read_line(&mut request).is_err() {
                    return;
                }
                let mut headers = Vec::new();
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    headers.push(line.trim_end().to_string());
                    line.clear();
                }
                let target = request.split_whitespace().nth(1).unwrap_or("/");
                log.lock().unwrap().push(target.to_string());
                let path = target.split('?').next().unwrap().trim_start_matches('/');
                let file = || match fs::read(folder.join(path)) {
                    Ok(body) => ("200 OK".to_string(), body),
                    Err(_) => ("404 Not Found".to_string(), Vec::new()),
                };
                let empty = |status: &str| (status.to_string(), Vec::new());
                let (status, body) = match &answer {
                    Answer::Files => file(),
                    Answer::FilesWith(needs) if headers.iter().any(|h| h == needs) => file(),
                    Answer::FilesWith(_) => empty("401 Unauthorized"),
                    Answer::Status(status) => empty(status),
                    Answer::MovedTo(to) => empty(&format!("301 Moved\r\nLocation: {to}{target}")),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
        }
    });
    (url, asked)
}

/// An origin with one commit, ready to be served, and a store cloned from it that has the
/// served address as `origin`.
fn served(world: &World, answer: Answer) -> (PathBuf, PathBuf, String, Asked) {
    let (origin, first) = world.store();
    put(&first.join("a.md"), "a");
    ok(world.sync(&first));
    world.git(&origin, &["update-server-info"]);
    let (url, asked) = serve(world.root.clone(), answer);
    let url = format!("{url}/origin.git");
    let store = world.clone(&origin, "second");
    world.git(&store, &["remote", "set-url", "origin", &url]);
    (origin, store, url, asked)
}

#[test]
fn an_origin_anyone_can_read_is_never_pushed_to() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, store, url, _) = served(&world, Answer::Files);
        put(&store.join("b.md"), "b");
        let head = world.git(&origin, &["rev-parse", "main"]);
        refused(
            world.sync(&store),
            "can be read by anyone without signing in",
        );
        let out = ok(world.run(&["sync", text(&store), "--quiet"]));
        assert!(
            out.starts_with(&format!("Rusty-Mem notes sync: {url} can be read")),
            "{out}"
        );
        assert_eq!(out.lines().count(), 1, "{out}");

        // Only the address to push to is public.
        world.git(&store, &["remote", "set-url", "origin", text(&origin)]);
        world.git(&store, &["remote", "set-url", "--push", "origin", &url]);
        refused(world.sync(&store), "can be read by anyone");
        assert_eq!(world.git(&origin, &["rev-parse", "main"]), head);
    });
}

#[test]
fn an_origin_that_needs_signing_in_passes_the_check() {
    const HEADER: &str = "Authorization: Basic em9lOnNlY3JldA==";
    each(false, |shell| {
        let world = World::new(shell);
        let (_, store, _, _) = served(&world, Answer::FilesWith(HEADER));
        put(&store.join("b.md"), "b");
        // Signed in only through this setting, which the check must leave behind.
        world.git_settings(&format!(
            "[user]\n\tname = Zoe\n\temail = z@example.invalid\n[http]\n\textraHeader = {HEADER}\n"
        ));
        // It gets past the check and the pull; this server cannot be pushed to.
        refused(world.sync(&store), "could not push to origin");
    });
}

#[test]
fn ssh_addresses_are_checked_over_https() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, store) = world.store();
        put(&store.join("a.md"), "a");
        for (push, checked) in [
            (
                "git@nohost.invalid:me/notes.git",
                "https://nohost.invalid/me/notes.git",
            ),
            (
                "ssh://git@nohost.invalid:2222/me/notes.git",
                "https://nohost.invalid/me/notes.git",
            ),
            (
                "https://me:s3cret@nohost.invalid/me/notes.git",
                "https://nohost.invalid/me/notes.git",
            ),
        ] {
            world.git(&store, &["remote", "set-url", "--push", "origin", push]);
            let output = world.sync(&store);
            let out = said(&output);
            assert!(!out.contains("s3cret"), "{out}");
            refused(output, &format!("could not reach {checked} to check"));
        }
        assert_eq!(world.git(&store, &["status", "--porcelain"]), "");
        assert_eq!(world.git(&origin, &["for-each-ref"]), "");
    });
}

#[test]
fn only_being_asked_to_sign_in_counts_as_private() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, store) = world.store();
        put(&store.join("a.md"), "a");
        let (elsewhere, _) = serve(world.root.clone(), Answer::Status("401 Unauthorized"));
        for answer in [
            Answer::Status("403 Forbidden"),
            Answer::Status("404 Not Found"),
            Answer::Status("500 Error"),
            Answer::MovedTo(elsewhere),
        ] {
            let (url, _) = serve(world.root.clone(), answer);
            let url = format!("{url}/origin.git");
            world.git(&store, &["remote", "set-url", "--push", "origin", &url]);
            refused(
                world.sync(&store),
                "could not confirm that http://127.0.0.1:",
            );
        }
        assert_eq!(world.git(&origin, &["for-each-ref"]), "");
    });
}

#[test]
fn nothing_to_do_takes_one_call_to_origin_and_no_check() {
    each(false, |shell| {
        let world = World::new(shell);
        // Anyone can read it, which only matters before a push.
        let (_, store, _, asked) = served(&world, Answer::Files);
        let out = ok(world.sync(&store));
        assert!(out.starts_with("Notes synced: "), "{out}");
        let asked = asked.lock().unwrap();
        let calls = asked
            .iter()
            .filter(|path| path.contains("info/refs"))
            .count();
        assert_eq!(calls, 1, "{asked:?}");
    });
}

#[test]
fn names_that_differ_only_in_case_are_never_brought_together() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, first) = world.store();
        put(&first.join("app/a.md"), "a");
        ok(world.sync(&first));
        let second = world.clone(&origin, "second");
        for (theirs, mine, clash) in [
            ("app/deploy.md", "app/Deploy.md", "app/Deploy.md"),
            ("dir/a.md", "Dir/b.md", "Dir"),
        ] {
            // Not yet seen on the second computer.
            put(&first.join(theirs), "first");
            ok(world.sync(&first));
            let head = world.git(&origin, &["rev-parse", "main"]);
            put(&second.join(mine), "second");
            let output = world.sync(&second);
            assert!(said(&output).contains(clash), "{}", said(&output));
            refused(output, "differ only in case");
            assert_eq!(get(&second.join(mine)), "second");
            assert_eq!(world.git(&origin, &["rev-parse", "main"]), head);
            // Renamed, it goes: the commit that had the clash no longer counts.
            let renamed = format!("{}.md", &mine[..3]);
            fs::rename(second.join(mine), second.join(&renamed)).unwrap();
            let _ = fs::remove_dir(second.join(mine).parent().unwrap());
            ok(world.sync(&second));
            ok(world.sync(&first));
            assert_eq!(get(&first.join(&renamed)), "second");
        }
        // Renaming it on the other side is no clash either.
        world.git(&first, &["mv", "-f", "app/deploy.md", "app/Deploy.md"]);
        ok(world.sync(&first));
        ok(world.sync(&second));
        assert_eq!(get(&second.join("app/Deploy.md")), "first");
    });
}

#[test]
fn only_notes_are_shared_and_what_the_user_staged_stays_staged() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, store) = world.store();
        for file in ["a.md", "sub/B.MD", "data.txt", "sub/c.json", "staged.txt"] {
            put(&store.join(file), "x");
        }
        put(&store.join(".gitattributes"), "MEMORY.md merge=union\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink(store.join("data.txt"), store.join("link.md")).unwrap();
        world.git(&store, &["add", "staged.txt"]);
        ok(world.sync(&store));
        let shared = |world: &World| world.git(&origin, &["ls-tree", "-r", "--name-only", "main"]);
        assert_eq!(shared(&world), ".gitattributes\na.md\nsub/B.MD");
        let staged = ["diff", "--cached", "--name-only"];
        assert_eq!(world.git(&store, &staged), "staged.txt");

        // Another computer's change comes in around the staged file; deletions go out.
        let second = world.clone(&origin, "second");
        put(&second.join("new.md"), "new");
        ok(world.sync(&second));
        ok(world.sync(&store));
        assert_eq!(get(&store.join("new.md")), "new");
        assert_eq!(world.git(&store, &staged), "staged.txt");
        put(&second.join("theirs.md"), "theirs");
        ok(world.sync(&second));
        put(&store.join("new.md"), "newer");
        ok(world.sync(&store));
        assert_eq!(get(&store.join("theirs.md")), "theirs");
        assert_eq!(world.git(&store, &staged), "staged.txt");
        fs::remove_file(store.join("theirs.md")).unwrap();
        fs::remove_file(store.join("a.md")).unwrap();
        ok(world.sync(&store));
        assert_eq!(shared(&world), ".gitattributes\nnew.md\nsub/B.MD");
        assert_eq!(world.git(&store, &staged), "staged.txt");
    });
}

/// Two stores that have each committed a change to a different end of `note.md`.
fn diverged(world: &World) -> (PathBuf, PathBuf) {
    let (origin, first) = world.store();
    put(&first.join("note.md"), "top\n1\n2\n3\n4\nend\n");
    ok(world.sync(&first));
    let second = world.clone(&origin, "second");
    put(&first.join("note.md"), "theirs\n1\n2\n3\n4\nend\n");
    ok(world.sync(&first));
    put(&second.join("note.md"), "top\n1\n2\n3\n4\nmine\n");
    (origin, second)
}

fn add_line(note: &Path, line: &str) {
    put(note, &format!("{}{line}\n", get(note)));
}

fn age(file: &Path) {
    let old = SystemTime::now() - Duration::from_secs(11 * 60);
    let file = File::options().write(true).open(file).unwrap();
    file.set_modified(old).unwrap();
}

#[test]
fn a_sync_stopped_at_any_stage_loses_nothing() {
    each(false, |shell| {
        // Stopping a whole family of processes needs a `ps` that Git's `sh` lacks.
        if cfg!(windows) && matches!(shell, Shell::Sh(_)) {
            return;
        }
        thread::scope(|scope| {
            for stage in ["merge", "post-commit", "pre-push"] {
                scope.spawn(move || stopped_at(shell, stage));
            }
        });
    });
}

fn stopped_at(shell: &Shell, stage: &str) {
    let world = World::new(shell);
    let (origin, store) = diverged(&world);
    let hang = store.join(".git/hooks").join(stage);
    if stage == "merge" {
        // Hooks do not run in the merge, but a merge driver does.
        put(&store.join(".git/info/attributes"), "note.md merge=slow\n");
        world.git(&store, &["config", "merge.slow.driver", "sleep 40"]);
    } else {
        put(&hang, "#!/bin/sh\nsleep 40\n");
        executable(&hang);
    }
    let started = Instant::now();
    let out = ok(world.sync_timed(&store));
    let took = started.elapsed();
    assert!(took < Duration::from_secs(30), "{stage}: {took:?}");
    assert_eq!(
        out.trim_end(),
        "Rusty-Mem notes sync: gave up after 25 seconds; it will try again next time"
    );
    assert!(!store.join(".git/rusty-mem-notes.lock").exists());
    let aside = store.join(".git/rusty-mem-merge");
    assert_eq!(aside.exists(), stage == "merge", "{stage}");

    if stage == "merge" {
        world.git(&store, &["config", "--unset", "merge.slow.driver"]);
        // What was stopped may still stand in the folder for a while.
        thread::sleep(Duration::from_secs(16));
    } else {
        fs::remove_file(&hang).unwrap();
    }
    add_line(&store.join("note.md"), "written afterwards");
    ok(world.sync(&store));
    assert!(!aside.exists());
    let shared = world.git(&origin, &["show", "main:note.md"]);
    assert_eq!(
        shared, "theirs\n1\n2\n3\n4\nmine\nwritten afterwards",
        "{stage}"
    );
}

#[test]
fn a_note_changed_while_syncing_is_not_overwritten() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, store) = diverged(&world);
        let head = world.git(&origin, &["rev-parse", "main"]);
        // Written after the commit, before the other side's change is brought in.
        let hook = store.join(".git/hooks/post-commit");
        put(&hook, "#!/bin/sh\necho late >>note.md\nrm \"$0\"\n");
        executable(&hook);
        for (name, value) in [
            ("merge.autostash", "true"),
            ("branch.main.mergeoptions", "--squash"),
        ] {
            world.git(&store, &["config", name, value]);
        }
        let out = ok(world.run(&["sync", text(&store), "--quiet"]));
        assert_eq!(
            out.trim_end(),
            "Rusty-Mem notes sync: could not bring in origin's changes without overwriting a \
             file here; nothing was pushed and it will try again next time"
        );
        assert_eq!(get(&store.join("note.md")), "top\n1\n2\n3\n4\nmine\nlate\n");
        assert_eq!(world.git(&origin, &["rev-parse", "main"]), head);
        ok(world.sync(&store));
        assert_eq!(
            world.git(&origin, &["show", "main:note.md"]),
            "theirs\n1\n2\n3\n4\nmine\nlate"
        );
    });
}

#[test]
fn a_merge_keeps_to_its_own_folder_and_runs_no_hooks() {
    each(false, |shell| {
        let world = World::new(shell);
        let (_, store) = diverged(&world);
        // Left by a run that was killed, and unknown to git.
        put(&store.join(".git/rusty-mem-merge/note.md"), "stale");
        for name in ["pre-merge-commit", "post-checkout"] {
            let hook = store.join(".git/hooks").join(name);
            put(&hook, "#!/bin/sh\nexit 1\n");
            executable(&hook);
        }
        world.git(&store, &["commit", "-q", "-a", "-m", "mine"]);
        for (name, value) in [
            ("commit.gpgSign", "true"),
            ("gpg.program", "no-such-program"),
            ("merge.verifySignatures", "true"),
            ("merge.ff", "only"),
            ("rerere.enabled", "true"),
        ] {
            world.git(&store, &["config", name, value]);
        }
        ok(world.sync(&store));
        assert_eq!(get(&store.join("note.md")), "theirs\n1\n2\n3\n4\nmine\n");
        assert!(!store.join(".git/rusty-mem-merge").exists());
    });
}

#[test]
fn a_lock_left_by_a_stopped_git_is_removed_only_when_old() {
    each(false, |shell| {
        let world = World::new(shell);
        let (_, store) = world.store();
        put(&store.join("a.md"), "a");
        let index = store.join(".git/index.lock");
        put(&index, "");
        refused(world.sync(&store), "index.lock is there");
        assert!(index.exists());
        age(&index);
        ok(world.sync(&store));
    });
}

#[test]
fn both_additions_to_an_index_are_kept() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, first) = world.store();
        put(
            &first.join(".gitattributes"),
            "* -text\nMEMORY.md merge=union\n",
        );
        put(&first.join("app/MEMORY.md"), "- start\n");
        ok(world.sync(&first));
        let second = world.clone(&origin, "second");
        add_line(&first.join("app/MEMORY.md"), "- first");
        ok(world.sync(&first));
        add_line(&second.join("app/MEMORY.md"), "- second");
        ok(world.sync(&second));
        ok(world.sync(&first));
        for store in [&first, &second] {
            let index = get(&store.join("app/MEMORY.md"));
            assert_eq!(index, "- start\n- second\n- first\n");
        }
    });
}

#[test]
fn a_store_started_apart_from_origin_is_merged() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, first) = world.store();
        put(&first.join("one.md"), "one");
        ok(world.sync(&first));
        let second = world.folder("apart");
        world.git(&second, &["init", "-q", "-b", "main"]);
        world.git(&second, &["remote", "add", "origin", text(&origin)]);
        put(&second.join("two.md"), "two");
        ok(world.sync(&second));
        assert_eq!(names(&second), [".git", "one.md", "two.md"]);
        assert_eq!(
            world.git(&origin, &["ls-tree", "--name-only", "main"]),
            "one.md\ntwo.md"
        );
    });
}

#[test]
fn a_quiet_sync_gives_up_within_its_time() {
    each(false, |shell| {
        // Stopping a whole family of processes needs a `ps` that Git's `sh` lacks.
        if cfg!(windows) && matches!(shell, Shell::Sh(_)) {
            return;
        }
        let world = World::new(shell);
        let (_, store) = world.store();
        put(&store.join("a.md"), "a");
        let hook = store.join(".git/hooks/pre-commit");
        put(&hook, "#!/bin/sh\nsleep 40\n");
        executable(&hook);
        let started = Instant::now();
        let out = ok(world.sync_timed(&store));
        let took = started.elapsed();
        assert!(took < Duration::from_secs(30), "{took:?}");
        assert_eq!(
            out.trim_end(),
            "Rusty-Mem notes sync: gave up after 25 seconds; it will try again next time"
        );
        assert!(!store.join(".git/rusty-mem-notes.lock").exists());
        fs::remove_file(hook).unwrap();
        let index = store.join(".git/index.lock");
        if index.exists() {
            refused(world.sync(&store), "index.lock is there");
            age(&index);
        }
        ok(world.sync(&store));
    });
}

#[test]
fn a_quiet_sync_asks_nobody_for_a_password() {
    each(false, |shell| {
        let world = World::new(shell);
        let (_, store, _, _) = served(&world, Answer::Status("401 Unauthorized"));
        let marker = world.root.join("asked");
        let ask = world.root.join("ask.sh");
        let script = format!(
            "#!/bin/sh\necho x >>'{}'\necho x\n",
            text(&marker).replace('\\', "/")
        );
        put(&ask, &script);
        executable(&ask);
        let ask = text(&ask).replace('\\', "/");
        world.git(&store, &["config", "core.askPass", &ask]);
        for (quiet, asks) in [(true, false), (false, true)] {
            let mut command = world.script();
            command
                .args(["sync", text(&store)])
                .env("GIT_ASKPASS", &ask);
            if quiet {
                command.arg("--quiet");
            }
            let out = said(&command.output().unwrap());
            assert!(out.contains("could not reach origin"), "{out}");
            assert_eq!(marker.exists(), asks, "{out}");
        }
    });
}

fn executable(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = file;
}

#[test]
fn an_ignored_note_is_not_overwritten() {
    each(false, |shell| {
        let world = World::new(shell);
        let ignored = world.root.join("home/ignored");
        put(&ignored, "priv.md\n");
        world.git_settings(&format!(
            "[user]\n\tname = Zoe\n\temail = z@example.invalid\n[core]\n\texcludesFile = {}\n",
            text(&ignored).replace('\\', "/")
        ));
        let (origin, first) = world.store();
        put(&first.join("a.md"), "a");
        ok(world.sync(&first));
        let second = world.clone(&origin, "second");
        // One that has no commit of its own yet.
        let fresh = world.folder("fresh");
        world.git(&fresh, &["init", "-q", "-b", "main"]);
        world.git(&fresh, &["remote", "add", "origin", text(&origin)]);
        put(&first.join("priv.md"), "theirs");
        world.git(&first, &["add", "-f", "priv.md"]);
        ok(world.sync(&first));
        for store in [&fresh, &second] {
            put(&store.join("priv.md"), "mine");
            refused(world.sync(store), "without overwriting a file here");
            assert_eq!(get(&store.join("priv.md")), "mine");
        }
        // The same with commits on both sides.
        put(&second.join("b.md"), "b");
        refused(world.sync(&second), "without overwriting a file here");
        assert_eq!(get(&second.join("priv.md")), "mine");
    });
}

#[test]
fn a_note_cut_short_by_a_killed_fast_forward_is_written_again() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, first) = world.store();
        for file in ["part.md", "sub/empty.md", "same.md"] {
            put(&first.join(file), "old\n");
        }
        put(&first.join("same.md"), "kept\n");
        ok(world.sync(&first));
        let second = world.clone(&origin, "second");
        put(&first.join("part.md"), "begin\nmore\n");
        put(&first.join("sub/empty.md"), "full\n");
        put(&first.join("new.md"), "brand new\n");
        put(&first.join("same.md"), "kept\nand more\n");
        ok(world.sync(&first));
        let head = world.git(&origin, &["rev-parse", "main"]);
        world.git(&second, &["fetch", "-q"]);
        let marker = second.join(".git/rusty-mem-notes.forward");
        put(&marker, &format!("{head}\n"));
        // What was written when it was killed; `same.md` had not been reached.
        put(&second.join("part.md"), "begin\n");
        put(&second.join("sub/empty.md"), "");
        put(&second.join("new.md"), "bra");
        ok(world.sync(&second));
        assert_eq!(get(&second.join("part.md")), "begin\nmore\n");
        assert_eq!(get(&second.join("sub/empty.md")), "full\n");
        assert_eq!(get(&second.join("new.md")), "brand new\n");
        assert_eq!(get(&second.join("same.md")), "kept\nand more\n");
        assert!(!marker.exists());
        let changed = world.git(&origin, &["diff", "--name-only", &head, "main"]);
        assert_eq!(changed, "");

        // Once the commit is in, or if the marker says nothing, an emptied note is the user's.
        let at = world.git(&second, &["rev-parse", "HEAD"]);
        for (content, file) in [
            (at.as_str(), "part.md"),
            ("not a commit", "new.md"),
            (&"0".repeat(40), "same.md"),
        ] {
            put(&marker, content);
            put(&second.join(file), "");
            ok(world.sync(&second));
            assert_eq!(get(&second.join(file)), "");
            assert!(!marker.exists());
        }
    });
}
