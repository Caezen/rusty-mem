use super::*;
use crate::project::ProjectRef;
use crate::store::{Store, insert, project_id, session_row};
use crate::transcript::{Kind, Record};

/// A chat with `parts` summaries of long non-ASCII lines, each with eight findings.
fn chat(store: &mut Store, parts: i64) {
    store
        .write(|tx| -> rusqlite::Result<()> {
            for part in 1..=parts {
                let line = format!("{}{}", "é€".repeat(150), part);
                let body = vec![line; 15].join("\n");
                tx.execute(
                    "INSERT INTO summaries(session_id, from_record, to_record, title, body, at,
                         reply) VALUES (1, ?1 - 1, ?1, 'Part ' || ?1, ?2, '', '{}')",
                    (part, &body),
                )?;
                for n in 0..8 {
                    let title = format!("found {part}-{n} {}", "ü".repeat(60));
                    tx.execute(
                        "INSERT INTO findings(session_id, summary_id, project_id, kind, title,
                             text, facts, tags, files, at)
                         VALUES (1, ?1, 1, 'change', ?2, 't', '', '', '', '')",
                        (part, title),
                    )?;
                }
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn the_newest_part_and_what_was_found_always_fit() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    chat(&mut store, 6);
    let text = earlier(store.conn(), 1, 6).unwrap();
    assert!(text.len() <= EARLIER + 200, "{}", text.len());
    // Every line of the newest part is there, cut short if it must be.
    assert!(text.contains("- Part 6\n"), "{text}");
    assert_eq!(text.matches("\n  - é€").count(), 15, "{text}");
    // And the titles of what it found, then of what was found before, newest first.
    for n in 0..8 {
        assert!(text.contains(&format!("found 6-{n} ")), "{n}: {text}");
    }
    assert!(text.contains("found 5-0 "), "{text}");
}

#[test]
fn a_tag_left_open_hides_the_rest_of_its_message_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    // As stored before tags were known.
    let session = store
        .write(|tx| -> rusqlite::Result<i64> {
            let project = ProjectRef {
                key: "k".into(),
                name: "harbour".into(),
                root: Default::default(),
                own_root: false,
            };
            let project = project_id(tx, &project)?;
            let session = session_row(tx, "s1", project, "/work")?;
            for (uid, text) in [
                ("u1:0", "tide <private>pelican"),
                ("u1:1", "cormorant"),
                ("u1:2", "gannet</private> table"),
                ("u2:0", "ring <private>puffin"),
                ("u3:0", "the bell"),
            ] {
                let record = Record {
                    uid: uid.into(),
                    agent_id: None,
                    kind: Kind::Prompt,
                    text: text.into(),
                    tool: None,
                    path: None,
                    at: "2026-03-04T10:00:00Z".into(),
                };
                insert(tx, session, &record)?;
            }
            Ok(session)
        })
        .unwrap();
    let (input, _) = build(store.conn(), session, (0, i64::MAX), &[]).unwrap();
    for hidden in ["pelican", "cormorant", "gannet", "puffin"] {
        assert!(!input.contains(hidden), "{input}");
    }
    assert!(
        input.contains("table") && input.contains("the bell"),
        "{input}"
    );
}

#[test]
fn what_an_earlier_part_said_and_found_is_hidden_where_tagged() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    // As stored before tags were known.
    store
        .write(|tx| {
            tx.execute_batch(
                "INSERT INTO summaries(session_id, from_record, to_record, title, body, at, reply)
                 VALUES (1, 0, 1, 'Tides <private>pelican</private>',
                     'ring <private>puffin\ngannet', '', '{}');
                 INSERT INTO findings(session_id, summary_id, project_id, kind, title, text,
                     facts, tags, files, at)
                 VALUES (1, 1, 1, 'change', 'Bell <private>cormorant', 't', '', '', '', '');",
            )
        })
        .unwrap();
    let text = earlier(store.conn(), 1, 1).unwrap();
    for hidden in ["pelican", "puffin", "gannet", "cormorant"] {
        assert!(!text.contains(hidden), "{text}");
    }
    assert!(
        text.contains("Tides [private]") && text.contains("- Bell [private]"),
        "{text}"
    );
}
