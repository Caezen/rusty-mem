use super::*;

fn good() -> Value {
    json!({"title": "t", "asked": "q", "done": ["a"], "learned": [], "next": [],
        "findings": [{"kind": "bugfix", "title": "f", "text": "x"}],
        "notes": [{"kind": "lesson", "title": "t", "description": "d", "body": "b",
            "why": "w", "how_to_apply": "h"}]})
}

fn checked(value: &Value) -> Result<Reply, String> {
    let files = [
        "/work/demo/src/a.rs",
        "C:\\work\\demo\\b.rs",
        "/work/demo/tests/a.rs",
    ];
    check(value, String::new(), &files.map(String::from))
}

#[test]
fn only_a_title_and_something_done_are_required() {
    let least = checked(&json!({"title": "t", "done": ["a"]})).unwrap();
    assert_eq!(least.lines(), ["a"]);
    assert!(least.notes.is_empty() && least.findings.is_empty());
    for (field, value) in [
        ("title", json!("  ")),
        ("title", json!(3)),
        ("done", json!([])),
        ("done", json!(["  "])),
        ("done", json!("a")),
        ("done", Value::Null),
    ] {
        let mut reply = good();
        reply[field] = value.clone();
        assert!(checked(&reply).is_err(), "{field}: {value}");
    }
}

#[test]
fn what_breaks_a_limit_is_cut_or_left_out_by_itself() {
    let long = "é".repeat(500);
    let note = good()["notes"][0].clone();
    let mut other = note.clone();
    other["kind"] = json!("note");
    let mut reply = good();
    reply["title"] = json!(long);
    reply["asked"] = json!(["not a line"]);
    reply["done"] = json!([long, 3, "", "b\nc", "d", "e", "f", "g", "h"]);
    reply["learned"] = json!(["1", "2", "3", "4", "5"]);
    reply["next"] = json!("not a list");
    reply["notes"] = json!([other, {"kind": "lesson"}, note, note, note, note]);
    let found = checked(&reply).unwrap();
    assert_eq!(found.title.chars().count(), 80);
    assert_eq!(found.asked, "");
    assert_eq!(found.done.len(), 6);
    assert_eq!(found.done[0].chars().count(), 300);
    assert_eq!(found.done[1], "b c");
    assert_eq!(found.learned, ["1", "2", "3", "4"]);
    assert!(found.next.is_empty());
    assert_eq!(found.notes.len(), 3);
}

#[test]
fn findings_are_checked_one_by_one() {
    let long = "x".repeat(500);
    let mut all = vec![
        json!({"kind": "gossip", "title": "a", "text": "b"}),
        json!({"kind": "change", "title": " ", "text": "b"}),
        json!({"kind": "change", "title": "a"}),
        json!("not a finding"),
        json!({"kind": "security", "title": long, "text": long,
            "facts": [long, "", "2", "3", "4", "5"],
            "tags": ["gotcha", "gotcha", "unknown", "pattern", "trade-off", "how-it-works",
                "what-changed"],
            "files": ["a.rs", "SRC/A.rs", "B.rs", "c:/work/demo/b.rs", "/etc/passwd"]}),
    ];
    all.extend((0..9).map(|n| json!({"kind": "change", "title": n.to_string(), "text": "t"})));
    let mut reply = good();
    reply["findings"] = json!(all);
    let found = checked(&reply).unwrap().findings;
    assert_eq!(found.len(), 8);
    let first = format!("{:?}", found[0]);
    assert_eq!(found[0].title.len(), 80, "{first}");
    assert!(
        first.contains(&format!("text: \"{}\"", "x".repeat(400))),
        "{first}"
    );
    assert!(
        first.contains(&format!(
            "facts: [\"{}\", \"2\", \"3\", \"4\"]",
            "x".repeat(200)
        )),
        "{first}"
    );
    assert!(
        first.contains(r#"tags: ["gotcha", "pattern", "trade-off", "how-it-works"]"#),
        "{first}"
    );
    // `a.rs` could be either of two, so only what says which is taken.
    let files = r#"files: ["/work/demo/src/a.rs", "C:\\work\\demo\\b.rs"]"#;
    assert!(first.contains(files), "{first}");
}

#[test]
fn a_saved_reply_reads_back_the_same() {
    let mut long = good();
    long["learned"] = json!(["l"]);
    long["next"] = json!(["n"]);
    long["notes"][0]["supersedes"] = json!("decision-x-aaaa");
    let reply = check(&long, "2026-12-28T00:00:00Z".to_string(), &[]).unwrap();
    assert_eq!(reply.lines(), ["Asked: q", "a", "Learned: l", "Next: n"]);
    let saved: Value = serde_json::from_str(&reply.saved()).unwrap();
    assert_eq!(read(&saved).unwrap().saved(), reply.saved());
    assert!(!schema().contains('\n') && !SYSTEM.contains('\n'));
    // The model learns the tags from the prompt alone.
    assert!(
        super::super::finding::TAGS
            .iter()
            .all(|tag| SYSTEM.contains(tag))
    );
}

#[test]
fn a_reply_saved_by_an_older_version_is_read() {
    let old = json!({"at": "a", "title": "t", "summary": ["one", "two"], "notes": []});
    assert_eq!(read(&old).unwrap().lines(), ["one", "two"]);
    assert!(read(&json!({"title": "t"})).is_none());
}
