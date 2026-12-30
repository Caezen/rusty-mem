use super::*;
use crate::store::Store;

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
