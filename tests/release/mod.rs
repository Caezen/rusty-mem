//! A server on this PC with an invented release, and temporary folders for everything an
//! install script or the program could write to.

use std::env::{self, consts::EXE_SUFFIX};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

use crate::common::fake_claude;

pub const SH: &str = include_str!("../../install.sh");
pub const PS1: &str = include_str!("../../install.ps1");

#[derive(Clone)]
pub enum Shell {
    Sh(PathBuf),
    PowerShell(&'static str),
}

pub fn shells() -> Vec<Shell> {
    if cfg!(unix) {
        return vec![Shell::Sh("sh".into())];
    }
    let found = |name: &str| {
        Command::new(name)
            .args(["-NoProfile", "-Command", "exit 0"])
            .output()
            .is_ok_and(|output| output.status.success())
    };
    let mut shells: Vec<Shell> = ["powershell", "pwsh"]
        .into_iter()
        .filter(|name| found(name))
        .map(Shell::PowerShell)
        .collect();
    assert!(!shells.is_empty(), "no PowerShell");
    shells.extend(env::var_os("RUSTY_MEM_TEST_SH").map(|sh| Shell::Sh(sh.into())));
    shells
}

impl Shell {
    pub fn script(&self) -> (&'static str, &'static str) {
        match self {
            Shell::Sh(_) => ("install.sh", SH),
            Shell::PowerShell(_) => ("install.ps1", PS1),
        }
    }

    /// The archive this system downloads.
    pub fn archive(&self) -> &'static str {
        match self {
            Shell::PowerShell(_) => "rusty-mem-windows-x64.zip",
            Shell::Sh(_) if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") => {
                "rusty-mem-macos-arm64.tar.gz"
            }
            Shell::Sh(_) if cfg!(target_os = "macos") => "rusty-mem-macos-x64.tar.gz",
            Shell::Sh(_) => "rusty-mem-linux-x64.tar.gz",
        }
    }

    /// The program's name inside the archive.
    pub fn packed(&self) -> &'static str {
        match self {
            Shell::PowerShell(_) => "rusty-mem.exe",
            Shell::Sh(_) => "rusty-mem",
        }
    }
}

/// What the server has: the files, by path, and whether it stops half way through them.
#[derive(Default)]
pub struct Served {
    pub files: Vec<(String, Vec<u8>)>,
    /// Paths that answer with another address.
    pub redirects: Vec<(String, String)>,
    pub cut_short: Option<String>,
    asked: Vec<String>,
}

pub struct World {
    _dir: tempfile::TempDir,
    pub root: PathBuf,
    pub url: String,
    pub served: Arc<Mutex<Served>>,
    pub shell: Shell,
}

impl World {
    pub fn new(shell: &Shell) -> World {
        let dir = tempfile::tempdir().unwrap();
        // A user's name may have a space and an accent.
        let root = dir.path().join("Zo\u{eb} Test");
        for folder in ["data", "home", "tmp", "local", "fake", "release"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let config = json!({"claude_path": fake_claude()});
        fs::write(root.join("data/config.json"), config.to_string()).unwrap();
        let served = Arc::new(Mutex::new(Served::default()));
        let url = serve(Arc::clone(&served));
        World {
            _dir: dir,
            root,
            url,
            served,
            shell: shell.clone(),
        }
    }

    pub fn program(&self) -> PathBuf {
        self.root.join(format!("bin/rusty-mem{EXE_SUFFIX}"))
    }

    pub fn put(&self, path: &str, bytes: impl Into<Vec<u8>>) {
        let mut served = self.served.lock().unwrap();
        served.files.retain(|(known, _)| known != path);
        served.files.push((path.to_string(), bytes.into()));
    }

    /// An archive holding `program`, made with the system's `tar`.
    pub fn pack(&self, name: &str, program: &[u8]) -> Vec<u8> {
        let from = self.root.join("release/files");
        let _ = fs::remove_dir_all(&from);
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join(name), program).unwrap();
        // Git's `tar` cannot write a zip; the one that comes with Windows can.
        let tar = match env::var_os("SystemRoot") {
            Some(windows) if cfg!(windows) => Path::new(&windows).join("System32/tar.exe"),
            _ => "tar".into(),
        };
        let kind: &[&str] = match self.shell {
            Shell::PowerShell(_) => &["-a", "-cf"],
            Shell::Sh(_) => &["-czf"],
        };
        let archive = self.shell.archive();
        // Relative names, so that no path is read as another computer's.
        let output = Command::new(tar)
            .args(kind)
            .args([&format!("../{archive}"), name])
            .current_dir(&from)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        fs::read(self.root.join("release").join(archive)).unwrap()
    }

    /// Serves a release of `program` from `folder`, with its checksum.
    pub fn release_in(&self, folder: &str, program: &[u8]) {
        let archive = self.pack(self.shell.packed(), program);
        let name = self.shell.archive();
        let sums = format!("{}  other.zip\n{}  {name}\n", "0".repeat(64), sha(&archive));
        self.put(&format!("/{folder}/{name}"), archive);
        self.put(&format!("/{folder}/SHA256SUMS"), sums);
    }

    pub fn release(&self) {
        self.release_in("latest/download", &built());
    }

    pub fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        let at = |folder: &str| self.root.join(folder);
        command
            .current_dir(&self.root)
            .env("RUSTY_MEM_DATA_DIR", at("data"))
            .env("RUSTY_MEM_PROJECTS_DIR", at("claude/projects"))
            .env("RUSTY_MEM_BIN_DIR", at("bin"))
            .env("CLAUDE_CONFIG_DIR", at("claude"))
            .env("HOME", at("home"))
            .env("USERPROFILE", at("home"))
            .env("LOCALAPPDATA", at("local"))
            .env("APPDATA", at("local"))
            .env("TMPDIR", at("tmp"))
            .env("TMP", at("tmp"))
            .env("TEMP", at("tmp"))
            .env("FAKE_CLAUDE_LOG", at("calls.jsonl"))
            .env("RUSTY_MEM_BASE_URL", &self.url)
            .env_remove("RUSTY_MEM_VERSION")
            .env_remove("RUSTY_MEM_CHILD")
            .env_remove("FAKE_CLAUDE_MODE")
            .env_remove("XDG_DATA_HOME")
            // Set in a 32-bit process, and would hide the processor a test gives.
            .env_remove("PROCESSOR_ARCHITEW6432")
            .env("NO_COLOR", "1")
            // Windows PowerShell cannot load its modules with PowerShell 7's list of them.
            .env_remove("PSModulePath");
        for proxy in ["http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY"] {
            command.env_remove(proxy);
        }
        command
    }

    /// Runs the script as the README says to: downloaded and piped into the shell.
    pub fn run_with(&self, script: &str, envs: &[(&str, &str)]) -> Output {
        let (name, _) = self.shell.script();
        match &self.shell {
            Shell::PowerShell(_) => {
                self.put(&format!("/{name}"), script);
                // As the README says to, with nothing added: the exit code is its own.
                self.powershell(&format!("irm '{}/{name}' | iex", self.url), envs)
            }
            Shell::Sh(sh) => {
                let mut command = self.command(sh);
                command
                    .arg("-s")
                    .envs(envs.iter().copied())
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                if cfg!(windows) && !envs.iter().any(|(name, _)| *name == "PATH") {
                    // Git's shell is not a system there is a download for.
                    let path = self.fake_uname("Linux", "x86_64");
                    command.env("PATH", path);
                }
                let mut child = command.spawn().unwrap();
                let mut stdin = child.stdin.take().unwrap();
                // A script that has stopped need not read the rest.
                let _ = stdin.write_all(script.as_bytes());
                drop(stdin);
                child.wait_with_output().unwrap()
            }
        }
    }

    /// Runs a line of PowerShell.
    pub fn powershell(&self, line: &str, envs: &[(&str, &str)]) -> Output {
        let Shell::PowerShell(shell) = &self.shell else {
            panic!("not PowerShell");
        };
        self.command(Path::new(shell))
            .args(["-NoProfile", "-NonInteractive", "-Command", line])
            .envs(envs.iter().copied())
            .output()
            .unwrap()
    }

    pub fn run(&self) -> Output {
        self.run_with(self.shell.script().1, &[])
    }

    /// A `PATH` on which `uname` says this.
    pub fn fake_uname(&self, system: &str, processor: &str) -> String {
        let folder = self.root.join("fake");
        let uname = folder.join("uname");
        let text =
            format!("#!/bin/sh\ncase $1 in -m) echo {processor};; *) echo {system};; esac\n");
        fs::write(&uname, text).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&uname, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let rest = env::var_os("PATH").unwrap();
        let all = [folder].into_iter().chain(env::split_paths(&rest));
        env::join_paths(all).unwrap().into_string().unwrap()
    }

    /// Nothing is left of the download.
    pub fn tidy(&self) {
        let left: Vec<_> = fs::read_dir(self.root.join("tmp"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("rusty-mem"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    pub fn installed(&self, output: &Output) {
        assert!(output.status.success(), "{}", said(output));
        assert_eq!(
            fs::read(self.program()).unwrap(),
            built(),
            "{}",
            said(output)
        );
        let settings = fs::read(self.root.join("claude/settings.json")).unwrap();
        let settings: Value = serde_json::from_slice(&settings).unwrap();
        assert!(settings["hooks"]["Stop"].is_array(), "{settings}");
        self.tidy();
    }

    /// It stopped saying why, having changed nothing.
    pub fn refused(&self, output: &Output, why: &str) {
        let text = said(output);
        assert!(!output.status.success(), "{text}");
        match self.shell {
            // PowerShell wraps an error to the window's width, and shows it its own way.
            Shell::PowerShell(_) => {
                let squashed = squash(&text);
                assert!(squashed.contains("rusty-mem:"), "{text}");
                assert!(squashed.contains(&squash(why)), "{why}: {text}");
            }
            // One line.
            Shell::Sh(_) => {
                let lines: Vec<&str> = text.lines().filter(|l| l.contains("rusty-mem: ")).collect();
                assert_eq!(lines.len(), 1, "{text}");
                assert!(lines[0].contains(why), "{why}: {text}");
            }
        }
        self.untouched(&text);
    }

    pub fn untouched(&self, text: &str) {
        assert!(!self.program().exists(), "{text}");
        assert!(!self.root.join("claude/settings.json").exists(), "{text}");
        self.tidy();
    }

    pub fn asked(&self) -> Vec<String> {
        let mut asked = self.served.lock().unwrap().asked.clone();
        asked.retain(|path| !path.starts_with("/install."));
        asked
    }
}

/// Answers `GET` requests until the tests end; returns where it is.
pub fn serve(served: Arc<Mutex<Served>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            if reader.read_line(&mut request).is_err() {
                continue;
            }
            let mut header = String::new();
            while reader.read_line(&mut header).is_ok_and(|read| read > 2) {
                header.clear();
            }
            let path = request.split_whitespace().nth(1).unwrap_or_default();
            let (body, cut, moved) = {
                let mut served = served.lock().unwrap();
                served.asked.push(path.to_string());
                let found = served.files.iter().find(|(known, _)| known == path);
                let cut = served.cut_short.as_deref() == Some(path);
                let moved = served.redirects.iter().find(|(known, _)| known == path);
                let moved = moved.map(|(_, to)| to.clone());
                (found.map(|(_, body)| body.clone()), cut, moved)
            };
            let mut stream = reader.into_inner();
            if let Some(to) = moved {
                let head = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\
                     Connection: close\r\n\r\n"
                );
                let _ = stream.write_all(head.as_bytes());
                continue;
            }
            let status = if body.is_some() {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let body = body.unwrap_or_default();
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let sent = if cut { body.len() / 2 } else { body.len() };
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body[..sent]);
        }
    });
    url
}

/// The program as built for these tests.
pub fn built() -> Vec<u8> {
    fs::read(env!("CARGO_BIN_EXE_rusty-mem")).unwrap()
}

/// SHA-256, so that the tests need no crate for it.
pub fn sha(bytes: &[u8]) -> String {
    let constants: Vec<u32> = primes().take(64).map(|p| fraction(p, 3)).collect();
    let mut hash: Vec<u32> = primes().take(8).map(|p| fraction(p, 2)).collect();
    let mut data = bytes.to_vec();
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend((bytes.len() as u64 * 8).to_be_bytes());
    for block in data.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes(word.try_into().unwrap());
        }
        for i in 16..64 {
            let a = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let b = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(a)
                .wrapping_add(w[i - 7])
                .wrapping_add(b);
        }
        let mut v: [u32; 8] = hash.clone().try_into().unwrap();
        for i in 0..64 {
            let [a, b, c, d, e, f, g, h] = v;
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let first = h
                .wrapping_add(s1)
                .wrapping_add((e & f) ^ (!e & g))
                .wrapping_add(constants[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let second = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
            v = [
                first.wrapping_add(second),
                a,
                b,
                c,
                d.wrapping_add(first),
                e,
                f,
                g,
            ];
        }
        for (total, part) in hash.iter_mut().zip(v) {
            *total = total.wrapping_add(part);
        }
    }
    hash.iter().map(|part| format!("{part:08x}")).collect()
}

pub fn primes() -> impl Iterator<Item = u32> {
    (2u32..).filter(|n| (2..*n).all(|d| n % d != 0))
}

/// The first 32 bits after the point of a prime's square or cube root.
pub fn fraction(prime: u32, root: u32) -> u32 {
    let value = match root {
        2 => f64::from(prime).sqrt(),
        _ => f64::from(prime).cbrt(),
    };
    (value.fract() * 4_294_967_296.0) as u32
}

/// Without the spaces, line breaks and margins that wrapping adds.
pub fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && *c != '|')
        .collect()
}

pub fn said(output: &Output) -> String {
    let out = String::from_utf8_lossy(&output.stdout);
    format!("{out}{}", String::from_utf8_lossy(&output.stderr))
}
