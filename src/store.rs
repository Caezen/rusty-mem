//! The local database. One per PC; it is not synced.
// long-file: ok: the schema of every version and the migration between them belong together.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};

use crate::exclude::local;
use crate::index;
use crate::output;
use crate::paths::create_private_dir;
#[cfg(unix)]
use crate::paths::private_file;
use crate::project::{ProjectRef, norm, resolved};
use crate::transcript::{Kind, Record};

pub(crate) const VERSION: i64 = 7;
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

/// Version 2 adds the search index and the notes it covers.
const SEARCH_SCHEMA: &str = "
CREATE TABLE docs(
    id INTEGER PRIMARY KEY AUTOINCREMENT, src TEXT NOT NULL, src_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL, session_id INTEGER, kind TEXT NOT NULL, at TEXT NOT NULL,
    superseded INTEGER NOT NULL DEFAULT 0, UNIQUE(src, src_id));
-- Apart from `docs`, so that filtering there does not read every vector.
CREATE TABLE doc_vectors(doc_id INTEGER PRIMARY KEY, vec BLOB NOT NULL);
CREATE VIRTUAL TABLE docs_fts USING fts5(
    title, body, content='', contentless_delete=1, tokenize='porter unicode61');
CREATE TABLE notes(
    id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, project_id INTEGER NOT NULL,
    name TEXT NOT NULL, description TEXT NOT NULL, kind TEXT NOT NULL, source TEXT NOT NULL,
    supersedes TEXT NOT NULL, body TEXT NOT NULL, modified INTEGER NOT NULL,
    size INTEGER NOT NULL, at TEXT NOT NULL);
PRAGMA user_version = 2;
";

/// Version 3 adds summaries and the queue of chats waiting for one.
const SUMMARY_SCHEMA: &str = "
-- `session_id` is `sessions.id`. `seen_to` is the newest record there was when queued.
CREATE TABLE jobs(
    session_id INTEGER PRIMARY KEY, queued_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0, not_before INTEGER NOT NULL, last_error TEXT,
    -- `general_seen` is how many replies there had been when this chat first met a failure
    -- of `claude` as a whole.
    seen_to INTEGER NOT NULL, general_seen INTEGER);
-- `reply` is what the notes are written from; `written` says that they have been.
CREATE TABLE summaries(
    id INTEGER PRIMARY KEY, session_id INTEGER NOT NULL, from_record INTEGER NOT NULL,
    to_record INTEGER NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL, at TEXT NOT NULL,
    reply TEXT NOT NULL, written INTEGER NOT NULL DEFAULT 0);
ALTER TABLE sessions ADD COLUMN summarised_to INTEGER;
-- The projects folder the chat's transcript is in, and the chat's memory folder there.
ALTER TABLE sessions ADD COLUMN projects TEXT;
ALTER TABLE sessions ADD COLUMN memory TEXT;
PRAGMA user_version = 3;
";

/// Version 4 adds history imported from other tools and the list of what has been deleted,
/// and stops IDs being used again.
const IMPORT_SCHEMA: &str = "
-- `origin` is the tool an item came from and `source_id` what tells it apart there.
-- `meaning` is what its vector is made from, where that is not the body.
CREATE TABLE imports(
    id INTEGER PRIMARY KEY, origin TEXT NOT NULL, source TEXT NOT NULL,
    source_id TEXT NOT NULL, project_id INTEGER NOT NULL, kind TEXT NOT NULL,
    title TEXT NOT NULL, body TEXT NOT NULL, meaning TEXT, at TEXT NOT NULL,
    UNIQUE(origin, source, source_id));
-- What the user has deleted, by the identity capture and import go by. It holds no text.
CREATE TABLE deleted(
    kind TEXT NOT NULL, key TEXT NOT NULL, at TEXT NOT NULL DEFAULT '',
    UNIQUE(kind, key, at));
-- A deleted row's ID must never be another's: a chat is summarised up to a record ID, and a
-- running summariser holds the IDs of its chat and summary.
CREATE TABLE sessions_4(
    id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL, cwd TEXT NOT NULL, first_at TEXT, last_at TEXT,
    summarised_to INTEGER, projects TEXT, memory TEXT);
INSERT INTO sessions_4 SELECT * FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_4 RENAME TO sessions;
CREATE TABLE records_4(
    id INTEGER PRIMARY KEY AUTOINCREMENT, session_id INTEGER NOT NULL, uid TEXT NOT NULL UNIQUE,
    agent_id TEXT, kind TEXT NOT NULL, text TEXT NOT NULL, tool TEXT, path TEXT,
    at TEXT NOT NULL);
INSERT INTO records_4 SELECT * FROM records;
DROP TABLE records;
ALTER TABLE records_4 RENAME TO records;
CREATE INDEX records_by_session ON records(session_id, id);
CREATE TABLE summaries_4(
    id INTEGER PRIMARY KEY AUTOINCREMENT, session_id INTEGER NOT NULL,
    from_record INTEGER NOT NULL, to_record INTEGER NOT NULL, title TEXT NOT NULL,
    body TEXT NOT NULL, at TEXT NOT NULL, reply TEXT NOT NULL,
    written INTEGER NOT NULL DEFAULT 0);
INSERT INTO summaries_4 SELECT * FROM summaries;
DROP TABLE summaries;
ALTER TABLE summaries_4 RENAME TO summaries;
PRAGMA user_version = 4;
";

/// Version 5 finds the records of a file, and the summaries that cover them, without reading
/// every record. The expression is the one `search::files` asks by.
const FILES_SCHEMA: &str = "
CREATE INDEX records_by_path ON records(lower(replace(path, '\\', '/')), at, session_id)
    WHERE path IS NOT NULL AND kind = 'file_change';
CREATE INDEX summaries_by_session ON summaries(session_id, to_record);
PRAGMA user_version = 5;
";

/// Version 6 adds findings.
const FINDINGS_SCHEMA: &str = "
-- `facts` and `files` hold a line each. `body` is the finding as it is shown.
CREATE TABLE findings(
    id INTEGER PRIMARY KEY AUTOINCREMENT, session_id INTEGER NOT NULL,
    summary_id INTEGER NOT NULL, project_id INTEGER NOT NULL, kind TEXT NOT NULL,
    title TEXT NOT NULL, text TEXT NOT NULL, facts TEXT NOT NULL, tags TEXT NOT NULL,
    files TEXT NOT NULL, at TEXT NOT NULL,
    body TEXT GENERATED ALWAYS AS (text
        || CASE facts WHEN '' THEN '' ELSE char(10, 10) || facts END
        || CASE tags WHEN '' THEN '' ELSE char(10, 10) || 'Tags: ' || tags END
        || CASE files WHEN '' THEN ''
            ELSE char(10, 10) || 'Modified: ' || replace(files, char(10), ', ') END) VIRTUAL);
CREATE INDEX findings_by_session ON findings(session_id);
CREATE INDEX findings_by_project ON findings(project_id, at);
CREATE TABLE finding_files(finding_id INTEGER NOT NULL, path TEXT NOT NULL);
CREATE INDEX finding_files_by_path ON finding_files(lower(replace(path, '\\', '/')));
CREATE INDEX finding_files_by_finding ON finding_files(finding_id);
CREATE TRIGGER finding_gone AFTER DELETE ON findings
    BEGIN DELETE FROM finding_files WHERE finding_id = old.id; END;
PRAGMA user_version = 6;
";

/// Version 7 adds what file history and `restore` keep.
const HISTORY_SCHEMA: &str = "
-- The files whose history a chat has been told of, by a hash of the path.
CREATE TABLE IF NOT EXISTS history_shown(
    session_id TEXT NOT NULL, path TEXT NOT NULL, at INTEGER NOT NULL,
    PRIMARY KEY(session_id, path)) WITHOUT ROWID;
-- Tells this database from another, whose numbers name other things.
INSERT OR IGNORE INTO meta(key, value) VALUES ('database_id', lower(hex(randomblob(16))));
PRAGMA user_version = 7;
";

pub mod deleted;
mod wait;

pub struct Store {
    conn: Connection,
    file: PathBuf,
    /// How long writes may wait, where `limit_writes` has set it.
    limit: Option<wait::Limit>,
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
        let conn = Connection::open(&file)?;
        conn.busy_timeout(BUSY)?;
        let mut store = Store {
            conn,
            file,
            limit: None,
        };
        let version = store.version()?;
        if version > VERSION {
            return Err(newer(version));
        }
        store.use_wal()?;
        // Freed space is overwritten, so that deleted text does not linger in the file.
        store.conn.pragma_update(None, "secure_delete", "ON")?;
        store.conn.pragma_update(None, "synchronous", "NORMAL")?;
        if version < VERSION {
            store.write(|tx| -> rusqlite::Result<()> {
                // Another hook may have created it while this one waited for the lock.
                let found: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
                if found == 0 {
                    tx.execute_batch(SCHEMA)?;
                }
                if found < 2 {
                    add_search(tx)?;
                }
                if found < 3 {
                    tx.execute_batch(SUMMARY_SCHEMA)?;
                }
                if found < 4 {
                    tx.execute_batch(IMPORT_SCHEMA)?;
                }
                if found < 5 {
                    tx.execute_batch(FILES_SCHEMA)?;
                }
                if found < 6 {
                    tx.execute_batch(FINDINGS_SCHEMA)?;
                }
                if found < 7 {
                    tx.execute_batch(HISTORY_SCHEMA)?;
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

    /// For reading outside a transaction.
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// For copying a whole database in.
    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Where the database is, for `reader`.
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// From here on all the writes together wait at most `total` of real time for other
    /// processes, and each read has `total` as its `busy_timeout`.
    pub fn limit_writes(&mut self, total: Duration) -> rusqlite::Result<()> {
        self.conn.busy_timeout(total)?;
        self.limit = Some(wait::Limit::new(total));
        Ok(())
    }

    /// Runs `f` in a `BEGIN IMMEDIATE` transaction and commits if it succeeds.
    pub fn write<T, E: From<rusqlite::Error>>(
        &mut self,
        f: impl FnOnce(&Transaction) -> Result<T, E>,
    ) -> Result<T, E> {
        if let Some(limit) = &self.limit {
            limit.arm(&mut self.conn)?;
        }
        let done = self.transaction(f);
        if let Some(limit) = &self.limit {
            limit.disarm(&self.conn)?;
        }
        done
    }

    fn transaction<T, E: From<rusqlite::Error>>(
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

/// Creates the search index and fills it with the records already stored.
fn add_search(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(SEARCH_SCHEMA)?;
    let mut statement = tx.prepare("SELECT id FROM records ORDER BY id")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        index::record(tx, row.get(0)?)?;
    }
    index::save_model(tx)
}

/// A read-only connection to a database already opened, for reading on another thread.
pub fn reader(file: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(BUSY)?;
    Ok(conn)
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

/// The IDs of the projects with this name or folder alias, ignoring case.
pub fn projects_called(conn: &Connection, name: &str) -> rusqlite::Result<Vec<i64>> {
    let wanted = name.to_lowercase();
    let mut statement = conn.prepare(
        "SELECT id, name FROM projects
         UNION SELECT project_id, value FROM project_aliases WHERE kind = 'folder'
         ORDER BY 1",
    )?;
    let mut rows = statement.query([])?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        if row.get::<_, String>(1)?.to_lowercase() == wanted {
            ids.push(row.get(0)?);
        }
    }
    ids.dedup();
    Ok(ids)
}

/// The ID of the project already stored for `p`, if there is one, and whether its key found
/// it. Nothing is written.
pub fn find_project(conn: &Connection, p: &ProjectRef) -> rusqlite::Result<Option<(i64, bool)>> {
    let by_key = conn
        .query_row("SELECT id FROM projects WHERE key = ?1", [&p.key], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(id) = by_key {
        return Ok(Some((id, true)));
    }
    let by_root = match p.own_root {
        true => conn
            .query_row(
                "SELECT project_id FROM project_aliases
                 WHERE kind = 'path' AND value = ?1 ORDER BY project_id LIMIT 1",
                [norm(&p.root)],
                |r| r.get(0),
            )
            .optional()?,
        false => None,
    };
    let known = match by_root {
        Some(id) => Some(id),
        None => by_unresolved_key(conn, &p.key)?,
    };
    Ok(known.map(|id| (id, false)))
}

/// The project's ID, matched by key, then by root folder so that the ID survives a memory
/// folder being linked later.
pub fn project_id(tx: &Transaction, p: &ProjectRef) -> rusqlite::Result<i64> {
    let id = match find_project(tx, p)? {
        Some((id, by_key)) => {
            if !by_key {
                tx.execute("UPDATE projects SET key = ?1 WHERE id = ?2", (&p.key, id))?;
            }
            id
        }
        None => {
            tx.execute(
                "INSERT INTO projects(key, name) VALUES (?1, ?2)",
                (&p.key, &p.name),
            )?;
            tx.last_insert_rowid()
        }
    };
    // A root that is not this chat's own says nothing about which project it is.
    let root = p.own_root.then(|| norm(&p.root));
    let mut alias = tx.prepare(
        "INSERT OR IGNORE INTO project_aliases(project_id, kind, value) VALUES (?1, ?2, ?3)",
    )?;
    if let Some(root) = &root {
        // A project known only from its notes has its folder's name until a chat is seen.
        tx.execute(
            "UPDATE projects SET name = ?2 WHERE id = ?1 AND NOT EXISTS(
                 SELECT 1 FROM project_aliases WHERE project_id = ?1 AND kind = 'path')",
            (id, &p.name),
        )?;
        alias.execute((id, "path", root))?;
        alias.execute((id, "folder", &p.name))?;
    }
    Ok(id)
}

/// The project stored under a path to this memory folder that goes through a link, as older
/// versions did while the folder was not there. Only looked for when a project is new.
fn by_unresolved_key(conn: &Connection, key: &str) -> rusqlite::Result<Option<i64>> {
    let mut statement = conn.prepare("SELECT id, key FROM projects ORDER BY id")?;
    // The write lock may be held, so only what could matter is looked at.
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let stored: String = row.get(1)?;
        if may_be(&stored, key) && norm(&resolved(Path::new(&stored))) == key {
            return Ok(Some(row.get(0)?));
        }
    }
    Ok(None)
}

/// Whether a stored key could be another path to the memory folder `key`, and looking would
/// stay on this PC.
fn may_be(stored: &str, key: &str) -> bool {
    let project = |key| str::strip_suffix(key, "/memory").and_then(|k| k.rsplit('/').next());
    stored != key
        && project(stored).is_some_and(|name| Some(name) == project(key))
        && local(stored)
        && local(key)
        && Path::new(stored).is_absolute()
}

/// The project with this ID, as far as the database knows it: where its memory folder is
/// and what it is called, not where its code is.
pub fn project_ref(conn: &Connection, id: i64) -> rusqlite::Result<ProjectRef> {
    conn.query_row("SELECT key, name FROM projects WHERE id = ?1", [id], |r| {
        Ok(ProjectRef {
            key: r.get(0)?,
            name: r.get(1)?,
            root: PathBuf::new(),
            own_root: false,
        })
    })
}

/// A chat's project as that chat knows it: the key is the memory folder in its own Claude
/// Code profile, which need not be the one the project's row was last given.
pub fn chat_ref(conn: &Connection, session: i64) -> rusqlite::Result<ProjectRef> {
    let (project, memory): (i64, Option<String>) = conn.query_row(
        "SELECT project_id, memory FROM sessions WHERE id = ?1",
        [session],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut found = project_ref(conn, project)?;
    if let Some(memory) = memory {
        found.key = memory;
    }
    Ok(found)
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
    if deleted::record_is_deleted(tx, r)? || prompt_twin(tx, session, r)? {
        return Ok(false);
    }
    // Output goes where its command is, and nowhere if that is not stored.
    let session = match r.kind {
        Kind::Output => match output::call_session(tx, &r.uid)? {
            Some(session) => session,
            None => return Ok(false),
        },
        _ => session,
    };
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
    if added {
        index::record(tx, tx.last_insert_rowid())?;
    }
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
mod tests;
