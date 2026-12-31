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
use std::thread;
use std::time::{Duration, SystemTime};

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
        put(&store.join("app/MEMORY.md"), "# Index\n- both\n- theirs");
        put(&store.join("app/same.md"), "same");
        put(&store.join("app/differs.md"), "the store");

        let out = ok(world.link(&store, &project));
        assert!(out.contains("Linked "), "{out}");
        assert!(out.contains("Added 1 line(s) to MEMORY.md."), "{out}");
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
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(fake.join("ln"), fs::Permissions::from_mode(0o755))
                        .unwrap();
                }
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

        refused(world.sync(&second), "conflict in a.md");
        let out = ok(world.run(&["sync", text(&second), "--quiet"]));
        assert!(out.starts_with("Rusty-Mem notes sync: conflict in a.md"));
        assert_eq!(out.lines().count(), 1, "{out}");
        assert_eq!(get(&second.join("a.md")), "second\n");
        assert_eq!(world.git(&second, &["status", "--porcelain"]), "");
        assert_eq!(world.git(&second, &["branch", "--show-current"]), "main");
        assert!(!second.join(".git/rebase-merge").exists());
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
fn one_sync_runs_at_a_time_unless_the_lock_is_stale() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, store) = world.store();
        put(&store.join("a.md"), "a");
        let lock = store.join(".git/rusty-mem-notes.lock");
        put(&lock, "");
        assert_eq!(ok(world.sync(&store)), "");
        assert_eq!(world.git(&origin, &["for-each-ref"]), "");

        let old = SystemTime::now() - Duration::from_secs(11 * 60);
        let file = File::options().write(true).open(&lock).unwrap();
        file.set_modified(old).unwrap();
        drop(file);
        ok(world.sync(&store));
        assert_ne!(world.git(&origin, &["for-each-ref"]), "");
        assert!(!lock.exists());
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

/// Serves a bare repository's files, the "dumb" way git can read, to anyone or only to a
/// request with the header `needs`.
fn serve(folder: PathBuf, needs: Option<&'static str>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let folder = folder.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                if reader.read_line(&mut request).is_err() {
                    return;
                }
                let mut allowed = needs.is_none();
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    allowed |= needs.is_some_and(|needs| line.trim_end() == needs);
                    line.clear();
                }
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let path = path.split('?').next().unwrap().trim_start_matches('/');
                let (status, body) = match fs::read(folder.join(path)) {
                    _ if !allowed => ("401 Unauthorized", Vec::new()),
                    Ok(body) => ("200 OK", body),
                    Err(_) => ("404 Not Found", Vec::new()),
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
    url
}

/// An origin with one commit, ready to be served, and a store cloned from it with a new note.
fn served(world: &World, needs: Option<&'static str>) -> (PathBuf, PathBuf, String) {
    let (origin, first) = world.store();
    put(&first.join("a.md"), "a");
    ok(world.sync(&first));
    world.git(&origin, &["update-server-info"]);
    let url = serve(world.root.clone(), needs);
    let url = format!("{url}/origin.git");
    let store = world.clone(&origin, "second");
    world.git(&store, &["remote", "set-url", "origin", &url]);
    put(&store.join("b.md"), "b");
    (origin, store, url)
}

#[test]
fn an_origin_anyone_can_read_is_never_pushed_to() {
    each(false, |shell| {
        let world = World::new(shell);
        let (origin, store, url) = served(&world, None);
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
        let (_, store, _) = served(&world, Some(HEADER));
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
        let (_, store) = world.store();
        put(&store.join("a.md"), "a");
        for (origin, checked) in [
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
            world.git(&store, &["remote", "set-url", "origin", origin]);
            // A rewrite in the user's settings must not turn the check back into `ssh`.
            let output = world.sync(&store);
            let out = said(&output);
            assert!(!out.contains("s3cret"), "{out}");
            refused(output, &format!("could not reach {checked} to check"));
        }
        assert_eq!(world.git(&store, &["status", "--porcelain"]), "");
    });
}
