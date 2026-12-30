//! Daily copies of the database, `backup`, `restore`, and what `delete` says of them.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use rusqlite::Connection;
use serde_json::json;

mod common;
mod deleting;
use common::*;
use deleting::*;

fn folder(home: &Home) -> PathBuf {
    home.data().join("backups")
}

/// The finished copies, oldest first.
fn copies(home: &Home) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(folder(home))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = name(path);
            name.starts_with("rusty-mem-") && name.ends_with(".db")
        })
        .collect();
    found.sort();
    found
}

fn count(file: &PathBuf, sql: &str) -> i64 {
    Connection::open(file)
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

fn sound(file: &PathBuf) -> bool {
    let db = Connection::open(file).unwrap();
    db.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
        .is_ok_and(|said| said == "ok")
}

fn installed() -> Home {
    let home = Home::new();
    home.hook("Stop", "none");
    home
}

/// Makes a backup and returns it.
fn backup(home: &Home) -> PathBuf {
    let before = copies(home);
    ok(home, &["backup"]);
    let new: Vec<PathBuf> = copies(home)
        .into_iter()
        .filter(|copy| !before.contains(copy))
        .collect();
    assert_eq!(new.len(), 1, "{new:?}");
    new[0].clone()
}

fn date_back(file: &PathBuf, hours: u64) {
    let open = fs::File::options().append(true).open(file).unwrap();
    open.set_modified(SystemTime::now() - Duration::from_secs(hours * 3600))
        .unwrap();
}

/// Waits for a detached backup.
fn wait_for(home: &Home, wanted: usize) {
    let start = Instant::now();
    while copies(home).len() < wanted && start.elapsed() < Duration::from_secs(20) {
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(copies(home).len(), wanted);
}

fn none_appears(home: &Home, have: usize) {
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(copies(home).len(), have);
}

#[test]
fn a_chat_start_makes_one_a_day() {
    let home = installed();
    home.write("s1", None, &[prompt("Mind the pelicans")]);
    home.hook("SessionStart", "s1");
    wait_for(&home, 1);
    let first = copies(&home)[0].clone();
    assert!(sound(&first));
    assert_eq!(count(&first, "SELECT count(*) FROM records"), 1);
    home.hook("SessionStart", "s1");
    none_appears(&home, 1);
    date_back(&first, 23);
    home.hook("SessionStart", "s1");
    none_appears(&home, 1);
    date_back(&first, 25);
    home.hook("SessionStart", "s1");
    wait_for(&home, 2);
    assert_eq!(home.log(), "");
}

#[test]
fn backups_can_be_turned_off() {
    let home = installed();
    home.config(json!({"backups": 0}));
    home.hook("SessionStart", "s1");
    none_appears(&home, 0);
}

#[test]
fn only_the_newest_are_kept() {
    let home = installed();
    for _ in 0..9 {
        backup_any(&home);
    }
    assert_eq!(copies(&home).len(), 7);
    home.config(json!({"backups": 3}));
    let newest = backup_any(&home);
    assert_eq!(copies(&home).len(), 3);
    assert_eq!(copies(&home)[2], newest);
    let listed = ok(&home, &["backup", "--list"]);
    for copy in copies(&home) {
        assert!(listed.contains(&name(&copy)), "{listed}");
    }
}

/// Makes a backup, pruning others or not.
fn backup_any(home: &Home) -> PathBuf {
    ok(home, &["backup"]);
    copies(home).pop().unwrap()
}

#[test]
fn a_copy_made_while_others_write_is_whole() {
    let home = installed();
    home.write("s1", None, &[prompt(&"pelican ".repeat(100))]);
    home.hook("Stop", "s1");
    let db = home.database();
    db.busy_timeout(Duration::from_secs(10)).unwrap();
    db.execute_batch("CREATE TABLE pairs(n INTEGER, half TEXT)")
        .unwrap();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let stop = &stop;
        scope.spawn(move || {
            let mut n = 0;
            while !stop.load(Ordering::Relaxed) {
                // Both halves or neither.
                db.execute_batch(&format!(
                    "BEGIN IMMEDIATE;
                     INSERT INTO pairs VALUES ({n}, hex(randomblob(2000)));
                     INSERT INTO pairs VALUES ({n}, hex(randomblob(2000)));
                     COMMIT;"
                ))
                .unwrap();
                n += 1;
                thread::sleep(Duration::from_millis(1));
            }
        });
        thread::sleep(Duration::from_millis(100));
        let output = run(&home, &["backup"]);
        stop.store(true, Ordering::Relaxed);
        assert!(output.status.success(), "{output:?}");
    });
    let copy = copies(&home).pop().unwrap();
    assert!(sound(&copy));
    assert!(count(&copy, "SELECT count(*) FROM pairs") > 0);
    assert_eq!(count(&copy, "SELECT count(*) % 2 FROM pairs"), 0);
}

#[test]
fn too_little_room_is_no_backup() {
    let home = installed();
    let output = home
        .command(&["backup"])
        .env("RUSTY_MEM_TEST_FREE_BYTES", "1000")
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(said(&output).contains("free space"), "{output:?}");
    assert!(copies(&home).is_empty());
    // And a real measure of a real disk does not stand in the way.
    backup(&home);
}

#[cfg(unix)]
#[test]
fn backups_are_private_to_their_owner() {
    use std::os::unix::fs::PermissionsExt;

    let home = installed();
    let copy = backup(&home);
    let mode = |path: &PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&folder(&home)), 0o700);
    assert_eq!(mode(&copy), 0o600);
}

#[test]
fn restore_brings_back_and_keeps_what_was_there() {
    let home = installed();
    home.write("s1", None, &[prompt("first words")]);
    home.hook("Stop", "s1");
    let copy = backup(&home);
    home.write("s1", None, &[prompt("second words")]);
    home.hook("Stop", "s1");
    // A helper with the database open, as Claude Code's may be.
    let open = home.database();
    open.query_row("SELECT count(*) FROM records", [], |r| r.get::<_, i64>(0))
        .unwrap();

    let refused = run(&home, &["restore", &name(&copy)]);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(said(&refused).contains("--yes"), "{refused:?}");
    let no = answer(&home, &["restore", &name(&copy)], "n\n");
    assert!(said(&no).contains("Nothing"), "{no:?}");
    assert_eq!(records(&home), 2);

    let yes = answer(&home, &["restore", &name(&copy)], "y\n");
    assert!(yes.status.success(), "{yes:?}");
    assert_eq!(records(&home), 1);
    // The helper sees the restored database.
    let seen: i64 = open
        .query_row("SELECT count(*) FROM records", [], |r| r.get(0))
        .unwrap();
    assert_eq!(seen, 1);
    let kept = copies(&home).pop().unwrap();
    assert!(name(&kept).contains("before-restore"), "{kept:?}");
    assert_eq!(count(&kept, "SELECT count(*) FROM records"), 2);
    // What was said since is not read from the transcript again, and the number it had is
    // not used for what comes next.
    home.hook("Stop", "s1");
    assert_eq!(records(&home), 1);
    home.write("s1", None, &[prompt("third words")]);
    home.hook("Stop", "s1");
    assert_eq!(records(&home), 2);
    assert!(home.number("SELECT max(id) FROM records") > 2);
}

#[test]
fn what_was_deleted_stays_deleted_after_a_restore() {
    let home = summarised();
    let source = claude_mem(&home, "demo");
    ok(&home, &["import", "claude-mem", source.to_str().unwrap()]);
    let word = format!("The {WORD}ish lamp");
    home.chat("s3", &[prompt(&word), prompt("Kept words")]);
    let copy = backup(&home);
    // One record, one imported item, one whole chat.
    ok(&home, &["delete", &id(&home, "prompt", "lamp"), "--yes"]);
    ok(
        &home,
        &["delete", &id(&home, "discovery", "nests"), "--yes"],
    );
    ok(&home, &["delete", "--chat", "s1", "--yes"]);
    let summary = id(&home, "summary", "Added a CSV export");
    ok(&home, &["delete", &summary, "--yes"]);
    let left = |home: &Home| {
        (
            home.number("SELECT count(*) FROM records"),
            home.number("SELECT count(*) FROM summaries"),
            home.number("SELECT count(*) FROM imports"),
            home.number("SELECT count(*) FROM sessions"),
            home.number("SELECT count(*) FROM docs"),
        )
    };
    let after = left(&home);

    ok(&home, &["restore", copy.to_str().unwrap(), "--yes"]);
    assert_eq!(left(&home), after);
    assert_eq!(
        ok(&home, &["search", "nests", "--kind", "discovery"]),
        "Nothing found.\n"
    );
    let gone = ok(&home, &["search", "lamp", "--kind", "prompt"]);
    assert!(!gone.contains("lamp"), "{gone}");
    // The kept-aside copy still has what the database had, which was already without them;
    // the database itself holds none of the deleted words.
    for file in ["rusty-mem.db", "rusty-mem.db-wal"] {
        let bytes = fs::read(home.data().join(file)).unwrap_or_default();
        let word = format!("{WORD} nests");
        assert!(
            !bytes.windows(word.len()).any(|w| w == word.as_bytes()),
            "{file}"
        );
    }
    read_again(&home, "s3");
    assert_eq!(left(&home), after);
}

#[test]
fn a_damaged_backup_is_refused() {
    let home = installed();
    home.write("s1", None, &[prompt("first words")]);
    home.hook("Stop", "s1");
    let copy = backup(&home);
    let whole = fs::read(&copy).unwrap();
    let mut broken = whole.clone();
    for byte in &mut broken[4096..8192 + 4096] {
        *byte = 0x5a;
    }
    let text = home.dir.path().join("text.db");
    fs::write(&text, "not a database").unwrap();
    let empty = home.dir.path().join("empty.db");
    fs::write(&empty, "").unwrap();
    fs::write(&copy, broken).unwrap();
    for file in [copy.clone(), text, empty, home.dir.path().join("none.db")] {
        let output = run(&home, &["restore", file.to_str().unwrap(), "--yes"]);
        assert!(!output.status.success(), "{file:?}: {output:?}");
        assert!(said(&output).contains("Nothing was changed"), "{output:?}");
    }
    assert_eq!(records(&home), 1);
    assert_eq!(copies(&home).len(), 1);
}

#[test]
fn a_damaged_database_is_restored_over() {
    let home = installed();
    home.write("s1", None, &[prompt("first words")]);
    home.hook("Stop", "s1");
    let copy = backup(&home);
    home.write("s1", None, &[prompt("second words")]);
    home.hook("Stop", "s1");
    let used = home.number("SELECT max(id) FROM records");
    let newer = backup(&home);
    fs::write(home.data().join("rusty-mem.db"), "scribbled over").unwrap();
    let output = run(&home, &["restore", &name(&copy), "--yes"]);
    assert!(output.status.success(), "{output:?}");
    assert!(said(&output).contains("damaged"), "{output:?}");
    assert_eq!(records(&home), 1);
    // Numbers that a newer copy shows were used are not used again.
    assert!(newer.exists());
    home.write("s1", None, &[prompt("third words")]);
    home.hook("Stop", "s1");
    assert_eq!(records(&home), 2);
    assert!(home.number("SELECT max(id) FROM records") > used);
}

#[test]
fn delete_says_what_copies_remain_and_can_remove_them() {
    let home = installed();
    home.write("s1", None, &[prompt(&format!("{WORD} one")), prompt("two")]);
    home.hook("Stop", "s1");
    backup(&home);
    backup(&home);
    let item = id(&home, "prompt", WORD);
    let dry = ok(&home, &["delete", &item, "--dry-run", "--backups"]);
    assert!(dry.contains("2 backups"), "{dry}");
    assert_eq!(copies(&home).len(), 2);
    let text = ok(&home, &["delete", &item, "--yes"]);
    assert!(
        text.contains("2 backups") && text.contains("--backups"),
        "{text}"
    );
    assert_eq!(copies(&home).len(), 2);
    let text = ok(&home, &["delete", &item, "--yes", "--backups"]);
    assert!(text.contains("Removed 2 backups"), "{text}");
    assert!(copies(&home).is_empty());
    assert_eq!(held(&home.data(), WORD), Vec::<PathBuf>::new());
}

#[test]
fn status_shows_the_backups() {
    let home = installed();
    let status = |home: &Home| {
        let output = run(home, &["status", "--json"]);
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["backups"].clone()
    };
    assert_eq!(
        status(&home),
        json!({"count": 0, "newest": null, "keep": 7})
    );
    backup(&home);
    let shown = status(&home);
    assert_eq!(shown["count"], 1);
    assert!(shown["newest"].as_str().unwrap().ends_with('Z'), "{shown}");
    let text = said(&run(&home, &["status"]));
    assert!(text.contains("Backups: 1, newest "), "{text}");
    home.config(json!({"backups": 0}));
    let text = said(&run(&home, &["status"]));
    assert!(text.contains("daily backups are off"), "{text}");
}

/// Fills the folder past what is kept, then says the setting and makes one more.
fn three_then(home: &Home, config: &str) -> String {
    for _ in 0..3 {
        backup(home);
    }
    fs::write(home.data().join("config.json"), config).unwrap();
    let output = run(home, &["backup"]);
    assert!(output.status.success(), "{output:?}");
    said(&output)
}

#[test]
fn nothing_is_pruned_when_the_number_to_keep_is_not_known() {
    for (config, named) in [
        ("{ not json", "config.json"),
        (r#"{"backups": "1"}"#, "backups"),
        (r#"{"backups": -1}"#, "backups"),
    ] {
        let home = installed();
        let text = three_then(&home, config);
        assert!(text.contains(named), "{config}: {text}");
        assert_eq!(copies(&home).len(), 4, "{config}");
    }
}

#[test]
fn only_files_named_as_ours_are_pruned() {
    let home = installed();
    backup(&home);
    let others = [
        "rusty-mem-20200101-000000-000 copy.db",
        "rusty-mem-20200101-000000-000-mine.db",
        "rusty-mem-20200101-000000.db",
    ]
    .map(|name| folder(&home).join(name));
    for file in &others {
        fs::write(file, "kept by hand").unwrap();
    }
    home.config(json!({"backups": 1}));
    ok(&home, &["backup"]);
    for file in &others {
        assert!(file.exists(), "{file:?}");
    }
    assert_eq!(copies(&home).len(), 4);
}

#[test]
fn a_backup_dated_in_the_future_does_not_stop_the_daily_one() {
    let home = installed();
    let copy = backup(&home);
    let future = folder(&home).join("rusty-mem-20990101-000000-000.db");
    fs::rename(copy, &future).unwrap();
    let open = fs::File::options().append(true).open(&future).unwrap();
    open.set_modified(SystemTime::now() + Duration::from_secs(30 * 24 * 3600))
        .unwrap();
    drop(open);
    home.hook("SessionStart", "s1");
    wait_for(&home, 2);
    // And it does not crowd out the ones made after it.
    home.config(json!({"backups": 1}));
    let before = copies(&home);
    ok(&home, &["backup"]);
    assert!(copies(&home).iter().any(|copy| !before.contains(copy)));
}

#[test]
fn the_daily_run_clears_what_a_restore_left() {
    let home = installed();
    let staging = folder(&home).join("restore-staging");
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("rusty-mem.db"), "half made").unwrap();
    ok(&home, &["backup", "--if-due"]);
    assert!(!staging.exists());
}

#[test]
fn backups_are_not_removed_without_being_asked_about() {
    let home = installed();
    home.write("s1", None, &[prompt(&format!("{WORD} one")), prompt("two")]);
    home.hook("Stop", "s1");
    let item = id(&home, "prompt", WORD);
    ok(&home, &["delete", &item, "--yes"]);
    backup(&home);
    backup(&home);
    // Nothing is left to delete, and there is no terminal.
    let refused = run(&home, &["delete", &item, "--backups"]);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(said(&refused).contains("--yes"), "{refused:?}");
    assert!(said(&refused).contains("2 backups"), "{refused:?}");
    let no = answer(&home, &["delete", &item, "--backups"], "n\n");
    assert!(said(&no).contains("2 backups"), "{no:?}");
    assert_eq!(copies(&home).len(), 2);
    let yes = answer(&home, &["delete", &item, "--backups"], "y\n");
    assert!(said(&yes).contains("Removed 2 backups"), "{yes:?}");
    assert!(copies(&home).is_empty());
    // And with something to delete, how many backups go is said before asking.
    backup(&home);
    let other = id(&home, "prompt", "two");
    let no = answer(&home, &["delete", &other, "--backups"], "n\n");
    let text = said(&no);
    let at = |part: &str| text.find(part).unwrap_or_else(|| panic!("{part}: {text}"));
    assert!(at("1 backup") < at("[y/N]"), "{text}");
    assert_eq!(copies(&home).len(), 1);
}

#[test]
fn delete_data_waits_for_a_copy_being_made() {
    let home = installed();
    let copy = backup(&home);
    let lock = fs::File::create(home.data().join("backup.lock")).unwrap();
    lock.lock().unwrap();
    let mut uninstall = home
        .command(&["uninstall", "--delete-data"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_secs(2));
    assert!(copy.exists() && home.data().join("rusty-mem.db").exists());
    assert!(uninstall.try_wait().unwrap().is_none());
    drop(lock);
    assert!(uninstall.wait().unwrap().success());
    assert!(!home.data().exists());
}

#[test]
fn the_question_names_what_the_list_does_not_show() {
    let home = installed();
    home.write("s1", None, &[prompt(&format!("{WORD} one"))]);
    home.hook("Stop", "s1");
    let item = id(&home, "prompt", WORD);
    ok(&home, &["delete", &item, "--yes"]);
    fs::create_dir_all(folder(&home)).unwrap();
    let odd = folder(&home).join("rusty-mem-mine.db.old");
    fs::write(&odd, "kept by hand").unwrap();
    let listed = ok(&home, &["backup", "--list"]);
    assert!(!listed.contains("rusty-mem-mine"), "{listed}");
    let no = answer(&home, &["delete", &item, "--backups"], "n\n");
    assert!(said(&no).contains("rusty-mem-mine.db.old"), "{no:?}");
    assert!(odd.exists());
}
