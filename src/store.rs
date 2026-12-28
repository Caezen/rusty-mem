//! The local database. One per PC; it is not synced.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior};

use crate::paths::create_private_dir;
#[cfg(unix)]
use crate::paths::private_file;
use crate::project::{ProjectRef, norm};
use crate::transcript::{Kind, Record};

const VERSION: i64 = 1;
const BUSY: Duration = Duration::from_secs(5);

const SCHEMA: &str = "
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE projects(id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, name TEXT NOT NULL);
CREATE TABLE project_aliases(
    project_id INTEGER NOT NULL, kind TEXT NOT NULL, value TEXT NOT NULL,
    UNIQUE(project_id, kind, value));
CREATE TABLE sessions(
    id INTEGER PRIMARY KEY, session_id TEXT NOT NULL UNIQUE, project_id INTEGER NOT NULL,
    cwd TEXT NOT NULL, first_at TEXT, last_at TEXT);
CREATE TABLE sources(path TEXT PRIMARY KEY, session_id INTEGER, offset INTEGER NOT NULL);
CREATE TABLE records(
    id INTEGER PRIMARY KEY, session_id INTEGER NOT NULL, uid TEXT NOT NULL UNIQUE,
    agent_id TEXT, kind TEXT NOT NULL, text TEXT NOT NULL, tool TEXT, path TEXT,
    at TEXT NOT NULL);
CREATE INDEX records_by_session ON records(session_id, id);
PRAGMA user_version = 1;
";

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Opens `<dir>/rusty-mem.db`, creating or migrating it. A database written by a newer
    /// version is refused and left as it is.
    pub fn open(dir: &Path) -> rusqlite::Result<Store> {
        // If the folder cannot be made, opening the database fails and says so.
        let _ = create_private_dir(dir);
        let file = dir.join("rusty-mem.db");
        // SQLite gives its -wal and -shm files the same permissions as the database.
        #[cfg(unix)]
        make_private(&file);
        let conn = Connection::open(file)?;
        conn.busy_timeout(BUSY)?;
        let mut store = Store { conn };
        let version = store.version()?;
        if version > VERSION {
            return Err(newer(version));
        }
        store.use_wal()?;
        store.conn.pragma_update(None, "synchronous", "NORMAL")?;
        if version < VERSION {
            store.write(|tx| -> rusqlite::Result<()> {
                // Another hook may have created it while this one waited for the lock.
                let found: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
                if found == 0 {
                    tx.execute_batch(SCHEMA)?;
                }
                Ok(())
            })?;
        }
        Ok(store)
    }

    fn version(&self) -> rusqlite::Result<i64> {
        self.conn.query_row("PRAGMA user_version", [], |r| r.get(0))
    }

    /// Changing the journal mode does not wait on `busy_timeout`, so retry here.
    fn use_wal(&self) -> rusqlite::Result<()> {
        let start = Instant::now();
        loop {
            match self.conn.pragma_update(None, "journal_mode", "WAL") {
                Err(e)
                    if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                        && start.elapsed() < BUSY =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                done => return done,
            }
        }
    }

    /// Runs `f` in a `BEGIN IMMEDIATE` transaction and commits if it succeeds.
    pub fn write<T, E: From<rusqlite::Error>>(
        &mut self,
        f: impl FnOnce(&Transaction) -> Result<T, E>,
    ) -> Result<T, E> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }
}

#[cfg(unix)]
fn make_private(file: &Path) {
    use std::os::unix::fs::PermissionsExt;

    // A failure here shows up when SQLite opens the file.
    if let Ok(file) = private_file().create(true).append(true).open(file) {
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
}

fn newer(version: i64) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
        Some(format!(
            "database version {version} is newer than this program"
        )),
    )
}

/// The project's ID, matched by key, then by root folder so that the ID survives a memory
/// folder being linked later.
pub fn project_id(tx: &Transaction, p: &ProjectRef) -> rusqlite::Result<i64> {
    // A root that is not this chat's own says nothing about which project it is.
    let root = p.own_root.then(|| norm(&p.root));
    let by_key = tx
        .query_row("SELECT id FROM projects WHERE key = ?1", [&p.key], |r| {
            r.get(0)
        })
        .optional()?;
    let found: Option<i64> = match by_key {
        Some(id) => Some(id),
        None => {
            let by_root = match &root {
                Some(root) => tx
                    .query_row(
                        "SELECT project_id FROM project_aliases
                         WHERE kind = 'path' AND value = ?1 ORDER BY project_id LIMIT 1",
                        [root],
                        |r| r.get(0),
                    )
                    .optional()?,
                None => None,
            };
            if let Some(id) = by_root {
                tx.execute("UPDATE projects SET key = ?1 WHERE id = ?2", (&p.key, id))?;
            }
            by_root
        }
    };
    let id = match found {
        Some(id) => id,
        None => {
            tx.execute(
                "INSERT INTO projects(key, name) VALUES (?1, ?2)",
                (&p.key, &p.name),
            )?;
            tx.last_insert_rowid()
        }
    };
    let mut alias = tx.prepare(
        "INSERT OR IGNORE INTO project_aliases(project_id, kind, value) VALUES (?1, ?2, ?3)",
    )?;
    if let Some(root) = &root {
        alias.execute((id, "path", root))?;
        alias.execute((id, "folder", &p.name))?;
    }
    Ok(id)
}

/// The row for a chat, created on first sight.
pub fn session_row(
    tx: &Transaction,
    session_id: &str,
    project_id: i64,
    cwd: &str,
) -> rusqlite::Result<i64> {
    tx.execute(
        "INSERT OR IGNORE INTO sessions(session_id, project_id, cwd) VALUES (?1, ?2, ?3)",
        (session_id, project_id, cwd),
    )?;
    tx.query_row(
        "SELECT id FROM sessions WHERE session_id = ?1",
        [session_id],
        |r| r.get(0),
    )
}

/// How close in time a queued prompt and a user line with the same words are one prompt.
const SAME_PROMPT_SECONDS: i64 = 30;

/// The row of a chat already seen.
pub fn find_session(tx: &Transaction, session_id: &str) -> rusqlite::Result<Option<i64>> {
    let mut statement = tx.prepare_cached("SELECT id FROM sessions WHERE session_id = ?1")?;
    statement.query_row([session_id], |r| r.get(0)).optional()
}

/// True if this prompt is already stored as the other kind of transcript line.
fn prompt_twin(tx: &Transaction, session: i64, r: &Record) -> rusqlite::Result<bool> {
    if r.kind != Kind::Prompt {
        return Ok(false);
    }
    let mut statement = tx.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM records
             WHERE session_id = ?1 AND kind = 'prompt' AND text = ?2
               AND (uid LIKE '%:q') != ?3
               AND abs(julianday(at) - julianday(?4)) * 86400 <= ?5)",
    )?;
    statement.query_row(
        (
            session,
            &r.text,
            r.uid.ends_with(":q"),
            &r.at,
            SAME_PROMPT_SECONDS,
        ),
        |row| row.get(0),
    )
}

/// Stores a record; false if it was already there.
pub fn insert(tx: &Transaction, session: i64, r: &Record) -> rusqlite::Result<bool> {
    if prompt_twin(tx, session, r)? {
        return Ok(false);
    }
    let mut statement = tx.prepare_cached(
        "INSERT OR IGNORE INTO records(session_id, uid, agent_id, kind, text, tool, path, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    let added = statement.execute((
        session,
        &r.uid,
        &r.agent_id,
        r.kind.as_str(),
        &r.text,
        &r.tool,
        &r.path,
        &r.at,
    ))? == 1;
    if added && !r.at.is_empty() {
        let mut span = tx.prepare_cached(
            "UPDATE sessions SET first_at = min(coalesce(first_at, ?2), ?2),
                 last_at = max(coalesce(last_at, ?2), ?2) WHERE id = ?1",
        )?;
        span.execute((session, &r.at))?;
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{folder_name, identify, norm, tests::link_dir};

    fn record(uid: &str, at: &str) -> Record {
        Record {
            uid: uid.to_string(),
            agent_id: None,
            kind: Kind::Prompt,
            text: "hello".to_string(),
            tool: None,
            path: None,
            at: at.to_string(),
        }
    }

    fn project(key: &str, root: &str) -> ProjectRef {
        ProjectRef {
            key: key.to_string(),
            name: "demo".to_string(),
            root: root.into(),
            own_root: true,
        }
    }

    fn add(store: &mut Store, r: &Record) -> bool {
        store
            .write(|tx| {
                let id = project_id(tx, &project("/k/memory", "/work/demo"))?;
                let session = session_row(tx, "s1", id, "/work/demo")?;
                insert(tx, session, r)
            })
            .unwrap()
    }

    fn one<T: rusqlite::types::FromSql>(store: &mut Store, sql: &str) -> T {
        store
            .write(|tx| tx.query_row(sql, [], |row| row.get(0)))
            .unwrap()
    }

    #[test]
    fn reopening_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        assert!(add(&mut store, &record("u:0", "t1")));
        drop(store);
        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(one::<i64>(&mut store, "SELECT count(*) FROM records"), 1);
        assert_eq!(one::<String>(&mut store, "PRAGMA journal_mode"), "wal");
    }

    #[test]
    fn newer_schema_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("rusty-mem.db");
        Connection::open(&file)
            .unwrap()
            .execute_batch("PRAGMA user_version = 2; CREATE TABLE later(x);")
            .unwrap();
        let before = std::fs::read(&file).unwrap();
        assert!(Store::open(dir.path()).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn many_can_create_it_at_once() {
        for _ in 0..5 {
            let dir = tempfile::tempdir().unwrap();
            std::thread::scope(|scope| {
                let opens: Vec<_> = (0..8)
                    .map(|_| scope.spawn(|| Store::open(dir.path()).map(drop)))
                    .collect();
                for open in opens {
                    open.join().unwrap().unwrap();
                }
            });
        }
    }

    #[test]
    fn same_uid_is_stored_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        assert!(add(&mut store, &record("u:0", "2026-01-02")));
        assert!(!add(&mut store, &record("u:0", "2026-01-03")));
        assert!(add(&mut store, &record("u:1", "2026-01-01")));
        let span = "SELECT first_at || ' ' || last_at FROM sessions";
        assert_eq!(one::<String>(&mut store, span), "2026-01-01 2026-01-02");
    }

    fn prompt(uid: &str, at: &str) -> Record {
        record(uid, &format!("2026-01-02T03:{at}Z"))
    }

    #[test]
    fn a_queued_prompt_and_its_user_line_are_stored_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        assert!(add(&mut store, &prompt("a:0:q", "00:00.000")));
        assert!(!add(&mut store, &prompt("b:0", "00:05.000")));
        assert!(add(&mut store, &prompt("c:0", "09:00.000")));
        assert!(!add(&mut store, &prompt("d:0:q", "09:01.000")));
        // Typing the same words twice is two prompts, either way of typing them.
        assert!(add(&mut store, &prompt("e:0", "09:02.000")));
        assert!(add(&mut store, &prompt("f:0:q", "20:00.000")));
        assert!(add(&mut store, &prompt("g:0:q", "20:01.000")));
    }

    #[test]
    fn a_failed_write_is_rolled_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let outcome: rusqlite::Result<()> = store.write(|tx| {
            tx.execute("INSERT INTO meta(key, value) VALUES ('a', 'b')", [])?;
            Err(rusqlite::Error::QueryReturnedNoRows)
        });
        assert!(outcome.is_err());
        assert_eq!(one::<i64>(&mut store, "SELECT count(*) FROM meta"), 0);
    }

    #[test]
    fn linking_later_keeps_the_id() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("work");
        let folder = home.path().join("projects").join(folder_name(&root));
        let shared = home.path().join("shared");
        for dir in [&root, &folder, &shared] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let transcript = folder.join("s1.jsonl");
        let mut store = Store::open(&home.path().join("data")).unwrap();

        let before = identify(&transcript, &root);
        let first = store.write(|tx| project_id(tx, &before)).unwrap();
        link_dir(&shared, &folder.join("memory"));
        let after = identify(&transcript, &root);
        assert_ne!(before.key, after.key);
        assert_eq!(store.write(|tx| project_id(tx, &after)).unwrap(), first);

        assert_eq!(one::<i64>(&mut store, "SELECT count(*) FROM projects"), 1);
        assert_eq!(
            one::<String>(&mut store, "SELECT key FROM projects"),
            after.key
        );
        let alias = "SELECT value FROM project_aliases WHERE kind = 'path'";
        assert_eq!(one::<String>(&mut store, alias), norm(&after.root));
    }
}
