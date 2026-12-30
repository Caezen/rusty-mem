//! Text stored before private tags were known is hidden when the database is brought up to
//! date.

use std::path::PathBuf;

use rusqlite::Connection;
use rusty_mem::index;
use rusty_mem::project::ProjectRef;
use rusty_mem::store::{Store, insert, project_id, session_row};
use rusty_mem::transcript::{Kind, Record};

mod common;
mod deleting;
use deleting::{WORD, held};

const AT: &str = "2026-03-04T10:00:00Z";

/// A database as version 4 left it, holding tagged text in every place text is kept.
fn old(dir: &std::path::Path) {
    let mut store = Store::open(dir).unwrap();
    let hidden = format!("seen <private>{WORD}</private> here");
    store
        .write(|tx| -> rusqlite::Result<()> {
            let project = ProjectRef {
                key: "k".into(),
                name: "harbour".into(),
                root: PathBuf::new(),
                own_root: false,
            };
            let project = project_id(tx, &project)?;
            let session = session_row(tx, "s1", project, "/work")?;
            for (uid, kind, text) in [
                ("u1:0", Kind::Prompt, hidden.as_str()),
                ("u2:0", Kind::Reply, "nothing to hide"),
                ("u3:0", Kind::Command, hidden.as_str()),
            ] {
                let record = Record {
                    uid: uid.into(),
                    agent_id: None,
                    kind,
                    text: text.into(),
                    tool: None,
                    path: None,
                    at: AT.into(),
                };
                insert(tx, session, &record)?;
            }
            tx.execute(
                "INSERT INTO imports(origin, source, source_id, project_id, kind, title, body,
                     meaning, at)
                 VALUES ('claude-mem', 'observation', 'a', ?1, 'discovery', ?2, ?2, ?2, ?3)",
                (project, &hidden, AT),
            )?;
            let id = tx.last_insert_rowid();
            index::add(
                tx,
                "import",
                id,
                project,
                None,
                "discovery",
                AT,
                &hidden,
                &hidden,
                Some(&hidden),
            )?;
            let reply = format!(
                r#"{{"title":"t","summary":["<private>{WORD}</private>"],"notes":[],"at":"{AT}"}}"#
            );
            tx.execute(
                "INSERT INTO summaries(session_id, from_record, to_record, title, body, at,
                     reply, written)
                 VALUES (?1, 0, 3, ?2, ?2, ?3, ?4, 1)",
                (session, &hidden, AT, reply),
            )?;
            let id = tx.last_insert_rowid();
            index::add(
                tx,
                "summary",
                id,
                project,
                None,
                "summary",
                AT,
                &hidden,
                &hidden,
                Some(&hidden),
            )?;
            Ok(())
        })
        .unwrap();
    store
        .conn()
        .execute_batch(
            "DROP INDEX records_by_path; DROP INDEX summaries_by_session;
             PRAGMA user_version = 4;",
        )
        .unwrap();
}

#[test]
fn tagged_text_is_hidden_when_the_database_is_brought_up_to_date() {
    let dir = tempfile::tempdir().unwrap();
    old(dir.path());
    assert!(!held(dir.path(), WORD).is_empty());
    // Held open, so that the log is not removed by being closed.
    let open = Connection::open(dir.path().join("rusty-mem.db")).unwrap();
    open.query_row("SELECT count(*) FROM records", [], |r| r.get::<_, i64>(0))
        .unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(held(dir.path(), WORD), Vec::<PathBuf>::new());
    let count = |sql: &str| -> i64 { store.conn().query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        count("SELECT count(*) FROM records WHERE text = 'seen [private] here'"),
        2
    );
    assert_eq!(
        count("SELECT count(*) FROM imports WHERE body = 'seen [private] here'"),
        1
    );
    assert_eq!(
        count(r#"SELECT count(*) FROM summaries WHERE reply LIKE '%"[private]"%'"#),
        1
    );
    // Still found by the words around it, and under the same IDs.
    assert_eq!(
        count("SELECT count(*) FROM docs_fts WHERE docs_fts MATCH 'seen'"),
        4
    );
    assert_eq!(count("SELECT count(*) FROM docs"), 5);
}
