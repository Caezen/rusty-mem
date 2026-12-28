//! Measures the search and hook budgets on 50,000 invented records.
//!
//! `cargo build --release && cargo run --release --example bench_search`
//!
//! It does so twice. With the few words listed below nearly every record matches every
//! query, which is the worst case for keyword search. The wide vocabulary is nearer to real
//! text. Each is searched with no filter and then by project, kind and date.

use std::env;
use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rusty_mem::project;
use rusty_mem::store::{Store, insert, project_id, session_row};
use rusty_mem::transcript::{Kind, Record};
use serde_json::{Value, json};

const RECORDS: usize = 50_000;
const RUNS: usize = 30;
const PROJECTS: usize = 5;
/// The size of the wide vocabulary.
const WIDE: usize = 20_000;
const WORDS: &str = "the a to of and is in it on for was with this that file test build error \
    page user login report chart export import table column query index server client cache \
    timeout retry button form field date price order invoice payment email message upload \
    download image photo map search filter sort list detail screen phone layout colour theme \
    font margin print label barcode stock warehouse delivery customer account password token \
    session cookie permission role admin audit log warning crash memory disk network offline \
    sync queue worker job schedule backup restore migration schema version release deploy \
    branch merge review commit feature flag setting option config default value number text \
    string parse format encode decode compress archive delete undo create update save load \
    open close start stop restart fix add remove rename move copy check verify measure slow \
    fast large small empty missing broken stale duplicate wrong correct new old first last \
    weekly monthly yearly morning night total average limit range summary dashboard widget \
    calendar booking reminder voucher discount basket checkout refund receipt address \
    postcode country currency language translation accessibility keyboard mouse touch scroll \
    zoom rotate resize crop upload stream batch thread lock race deadlock leak overflow";

/// A small repeatable random number generator.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((self.0 >> 33) as usize) % limit
    }
}

/// Where the words of the invented text come from. Common ones come up far more often, as
/// in real text.
struct Vocabulary {
    words: Vec<&'static str>,
    wide: bool,
}

impl Vocabulary {
    fn word(&self, random: &mut Random) -> String {
        let count = self.words.len();
        if !self.wide {
            let at = random.below(count) * random.below(count) / count;
            return self.words[at].to_string();
        }
        // Zipf's law over the listed words and then invented ones.
        let share = random.below(1_000_000) as f64 / 1_000_000.0;
        let at = (WIDE as f64).powf(share) as usize;
        if let Some(word) = self.words.get(at) {
            return word.to_string();
        }
        const SYLLABLES: [&str; 20] = [
            "ka", "lo", "mi", "ren", "tu", "sa", "vel", "or", "pin", "da", "gro", "ne", "qua",
            "bi", "shu", "zet", "mar", "fo", "ly", "ix",
        ];
        [1, 20, 400, 8000]
            .iter()
            .map(|place| SYLLABLES[(at / place) % 20])
            .collect()
    }

    fn sentence(&self, random: &mut Random, length: usize) -> String {
        let words: Vec<String> = (0..length).map(|_| self.word(random)).collect();
        words.join(" ")
    }
}

fn folder(n: usize) -> project::ProjectRef {
    project::ProjectRef {
        key: format!("/bench-{n}/memory"),
        name: format!("bench-{n}"),
        root: format!("/bench-{n}").into(),
        own_root: true,
    }
}

fn fill(data: &Path, words: &Vocabulary, random: &mut Random) -> Result<(), Box<dyn Error>> {
    let mut store = Store::open(data)?;
    let numbers: Vec<usize> = (0..RECORDS).collect();
    for batch in numbers.chunks(5000) {
        store.write(|tx| -> rusqlite::Result<()> {
            for &n in batch {
                let chat = n / 100;
                let project = project_id(tx, &folder(chat % PROJECTS))?;
                let session = session_row(tx, &format!("chat-{chat}"), project, "/bench")?;
                let (kind, tool, length) = match n % 10 {
                    0 | 1 => (Kind::Prompt, None, 5 + random.below(30)),
                    2..=6 => (Kind::Reply, None, 20 + random.below(100)),
                    7 | 8 => (Kind::Command, Some("Bash"), 3 + random.below(10)),
                    _ => (Kind::FileChange, Some("Edit"), 2 + random.below(4)),
                };
                let at = format!(
                    "2026-{:02}-{:02}T{:02}:00:00.000Z",
                    1 + n * 12 / RECORDS,
                    1 + n % 28,
                    n % 24
                );
                let record = Record {
                    uid: format!("bench-{n}:0"),
                    agent_id: None,
                    kind,
                    text: words.sentence(random, length),
                    tool: tool.map(String::from),
                    path: None,
                    at,
                };
                insert(tx, session, &record)?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

struct Server {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Server {
    fn call(&mut self, method: &str, params: Value) -> Result<String, Box<dyn Error>> {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(self.input, "{request}")?;
        let mut reply = String::new();
        self.output.read_line(&mut reply)?;
        Ok(reply)
    }
}

/// What the operating system says about a process.
fn process(pid: u32) -> Result<String, Box<dyn Error>> {
    let output = if cfg!(windows) {
        let script = format!(
            "$p = Get-Process -Id {pid}; 'working set {{0:N1}} MB, private {{1:N1}} MB, \
             peak working set {{2:N1}} MB, CPU {{3:N3}} s' -f ($p.WorkingSet64 / 1MB), \
             ($p.PrivateMemorySize64 / 1MB), ($p.PeakWorkingSet64 / 1MB), \
             $p.TotalProcessorTime.TotalSeconds"
        );
        Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()?
    } else {
        Command::new("ps")
            .args(["-o", "rss=,time=", "-p", &pid.to_string()])
            .output()?
    };
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The median and 95th percentile, in milliseconds.
fn spread(mut times: Vec<Duration>) -> String {
    times.sort_unstable();
    let ms = |at: usize| times[at].as_secs_f64() * 1000.0;
    let last = times.len() - 1;
    format!(
        "median {:.1} ms, 95th percentile {:.1} ms, slowest {:.1} ms",
        ms(last / 2),
        ms((times.len() * 95).div_ceil(100) - 1),
        ms(last)
    )
}

fn program() -> Result<PathBuf, Box<dyn Error>> {
    if let Some(path) = env::args_os().nth(1) {
        return Ok(path.into());
    }
    let mut path = env::current_exe()?;
    path.pop();
    path.pop();
    path.push(format!("rusty-mem{}", env::consts::EXE_SUFFIX));
    Ok(path)
}

/// A temporary home holding a filled database and a few notes.
struct Home {
    dir: tempfile::TempDir,
    program: PathBuf,
}

impl Home {
    fn new(
        program: &Path,
        words: &Vocabulary,
        random: &mut Random,
    ) -> Result<Home, Box<dyn Error>> {
        let home = Home {
            dir: tempfile::tempdir()?,
            program: program.to_path_buf(),
        };
        let memory = home.chats().join("memory");
        fs::create_dir_all(&memory)?;
        for n in 0..50 {
            fs::write(
                memory.join(format!("note-{n}.md")),
                words.sentence(random, 80),
            )?;
        }
        let start = Instant::now();
        fill(&home.data(), words, random)?;
        println!(
            "indexed {RECORDS} records in {:.1} s",
            start.elapsed().as_secs_f64()
        );
        Ok(home)
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn chats(&self) -> PathBuf {
        self.dir.path().join("claude/projects/-bench")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .env("RUSTY_MEM_DATA_DIR", self.data())
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("claude"))
            .env_remove("RUSTY_MEM_CHILD")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        command
    }

    /// Searches through the MCP server, and reports on the server's process.
    fn search(&self, words: &Vocabulary, random: &mut Random) -> Result<(), Box<dyn Error>> {
        let mut child = self.command(&["mcp"]).spawn()?;
        let input = child.stdin.take().ok_or("no stdin")?;
        let output = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        let mut server = Server {
            child,
            input,
            output,
        };
        server.call("initialize", json!({"protocolVersion": "2025-06-18"}))?;
        println!("idle, before searching: {}", process(server.child.id())?);
        // The first call also indexes the notes, so it is not timed.
        server.call(
            "tools/call",
            json!({"name": "search", "arguments": {"query": "warm up"}}),
        )?;
        let cases = [
            ("no filter", json!({})),
            ("by project", json!({"project": "bench-1"})),
            ("by kind", json!({"kind": "reply"})),
            ("since a date", json!({"since": "2026-07-01"})),
        ];
        for (name, filter) in cases {
            let mut times = Vec::new();
            for _ in 0..RUNS {
                let mut arguments = filter.clone();
                arguments["query"] = words.sentence(random, 6).into();
                arguments["rewordings"] = (0..3)
                    .map(|_| words.sentence(random, 5))
                    .collect::<Vec<_>>()
                    .into();
                let params = json!({"name": "search", "arguments": arguments});
                let start = Instant::now();
                let reply = server.call("tools/call", params)?;
                times.push(start.elapsed());
                if !reply.contains("\"isError\":false") || reply.contains("Nothing found") {
                    return Err(reply.into());
                }
            }
            println!("search {name}, three rewordings: {}", spread(times));
        }
        println!("after the searches: {}", process(server.child.id())?);
        thread::sleep(Duration::from_secs(10));
        println!("10 s idle later:    {}", process(server.child.id())?);
        drop(server.input);
        server.child.wait()?;
        Ok(())
    }

    /// Times the `Stop` hook with one new reply each run.
    fn hook(&self, words: &Vocabulary, random: &mut Random) -> Result<(), Box<dyn Error>> {
        let transcript = self.chats().join("session.jsonl");
        let input = json!({"session_id": "bench-hook", "transcript_path": transcript,
            "cwd": self.dir.path()})
        .to_string();
        let hook = || -> Result<Duration, Box<dyn Error>> {
            let start = Instant::now();
            let mut child = self.command(&["hook", "Stop"]).spawn()?;
            child
                .stdin
                .take()
                .ok_or("no stdin")?
                .write_all(input.as_bytes())?;
            child.wait()?;
            Ok(start.elapsed())
        };
        // The first run records the baseline.
        hook()?;
        let mut times = Vec::new();
        for n in 0..RUNS {
            let line = json!({"type": "assistant", "uuid": format!("hook-{n}"),
                "timestamp": "2026-12-01T00:00:00.000Z",
                "message": {"content": [
                    {"type": "text", "text": words.sentence(random, 120)}]}});
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&transcript)?;
            writeln!(file, "{line}")?;
            drop(file);
            times.push(hook()?);
        }
        println!("hook with one new reply: {}", spread(times));
        let stored: i64 = Store::open(&self.data())?.conn().query_row(
            "SELECT count(*) FROM records WHERE uid LIKE 'hook-%'",
            [],
            |r| r.get(0),
        )?;
        println!("  replies it stored: {stored} of {RUNS}");
        let mut times = Vec::new();
        for _ in 0..RUNS {
            let start = Instant::now();
            self.command(&["--version"]).spawn()?.wait_with_output()?;
            times.push(start.elapsed());
        }
        println!("  starting the program alone: {}", spread(times));
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let program = program()?;
    let size = fs::metadata(&program)
        .map_err(|e| format!("{}: {e}; build it first", program.display()))?
        .len();
    println!("program size: {:.2} MB", size as f64 / 1024.0 / 1024.0);
    let mut words = Vocabulary {
        words: WORDS.split_whitespace().collect(),
        wide: false,
    };
    for wide in [false, true] {
        words.wide = wide;
        println!(
            "\n== {} vocabulary",
            if wide { "wide" } else { "worst-case" }
        );
        let mut random = Random(7);
        let home = Home::new(&program, &words, &mut random)?;
        home.search(&words, &mut random)?;
        if !wide {
            home.hook(&words, &mut random)?;
        }
        println!(
            "database size: {:.1} MB",
            fs::metadata(home.data().join("rusty-mem.db"))?.len() as f64 / 1024.0 / 1024.0
        );
    }
    Ok(())
}
