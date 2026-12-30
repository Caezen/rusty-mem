//! Several kinds, date order, pages, files and the timeline.

use std::collections::HashSet;

use super::*;
use crate::index;

const PATH: &str = r"C:\work\demo\src\search.rs";

impl Home {
    fn record_count(&self) -> i64 {
        let sql = "SELECT coalesce(max(id), 0) FROM records";
        self.store.conn().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// Stores a change to a file in the project's chat, as capture does.
    fn change(&mut self, at: &str, path: &str) {
        self.record("demo", Kind::FileChange, at, path);
        let id = self.record_count();
        self.store
            .write(|tx| {
                tx.execute("UPDATE records SET path = text WHERE id = ?1", [id])
                    .map(drop)
            })
            .unwrap();
    }

    /// Stores a summary of the records after `from` and up to `to` of a project's chat.
    fn summary(&mut self, chat: &str, (from, to): (i64, i64), at: &str, body: &str) {
        self.store
            .write(|tx| -> rusqlite::Result<()> {
                let (session, project): (i64, i64) = tx.query_row(
                    "SELECT id, project_id FROM sessions WHERE session_id = ?1",
                    [chat],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                tx.execute(
                    "INSERT INTO summaries(session_id, from_record, to_record, title, body, at,
                         reply, written) VALUES (?1, ?2, ?3, 'Summary', ?4, ?5, '{}', 1)",
                    (session, from, to, body, at),
                )?;
                let id = tx.last_insert_rowid();
                index::add(
                    tx,
                    "summary",
                    id,
                    project,
                    Some(session),
                    "summary",
                    at,
                    "Summary",
                    body,
                    Some(body),
                )?;
                Ok(())
            })
            .unwrap();
    }

    /// Stores a finding about a file, as a summary does.
    fn finding(&mut self, at: &str, title: &str, path: &str) {
        self.store
            .write(|tx| -> rusqlite::Result<()> {
                tx.execute(
                    "INSERT INTO findings(session_id, summary_id, project_id, kind, title, text,
                         facts, tags, files, at)
                     SELECT id, 0, project_id, 'bugfix', ?2, ?2, '', '', ?3, ?1 FROM sessions",
                    (at, title, path),
                )?;
                let id = tx.last_insert_rowid();
                tx.execute("INSERT INTO finding_files VALUES (?1, ?2)", (id, path))?;
                index::finding(tx, id)
            })
            .unwrap();
    }

    fn page(&self, q: Query) -> Page {
        search_page(&self.store, &q).unwrap()
    }
}

fn day(n: usize) -> String {
    format!("2026-{:02}-{:02}T10:00:00Z", 1 + n / 28, 1 + n % 28)
}

fn kinds(kinds: &[&str]) -> Vec<String> {
    kinds.iter().map(|kind| kind.to_string()).collect()
}

fn snippets(hits: &[Hit]) -> Vec<&str> {
    hits.iter().map(|hit| hit.snippet.as_str()).collect()
}

#[test]
fn several_kinds_at_once() {
    let mut home = Home::new();
    for (kind, text) in [
        (Kind::Prompt, "pelican asked"),
        (Kind::Reply, "pelican answered"),
        (Kind::Command, "pelican counted"),
    ] {
        home.record("demo", kind, "2026-01-01T00:00:00Z", text);
    }
    for sort in [Sort::Best, Sort::Newest] {
        let q = Query {
            kinds: kinds(&["reply", "command"]),
            sort,
            ..query("pelican")
        };
        let hits = home.search(q);
        let found: HashSet<&str> = hits.iter().map(|hit| hit.kind.as_str()).collect();
        assert_eq!(found, HashSet::from(["reply", "command"]));
    }
    // A kind is a value, never part of the question put to the database.
    let q = Query {
        kinds: kinds(&["reply') OR 1=1 --"]),
        ..query("pelican")
    };
    assert!(home.search(q).is_empty());
}

#[test]
fn matches_can_be_ordered_by_date() {
    let mut home = Home::new();
    home.reply("The newest thing, about something else.");
    home.record(
        "demo",
        Kind::Reply,
        "2026-09-09T00:00:00Z",
        "Nothing alike.",
    );
    home.record("demo", Kind::Reply, "", "pelican undated");
    home.record("demo", Kind::Reply, "2026-02-02T00:00:00Z", "pelican two");
    home.record(
        "demo",
        Kind::Command,
        "2026-03-03T00:00:00Z",
        "count pelican",
    );
    home.record("demo", Kind::Reply, "2026-01-01T00:00:00Z", "pelican one");
    let sorted = |sort| {
        let q = Query {
            sort,
            ..query("pelican")
        };
        let hits = home.search(q);
        snippets(&hits).join("; ")
    };
    assert_eq!(
        sorted(Sort::Newest),
        "count pelican; pelican two; pelican one; pelican undated"
    );
    assert_eq!(
        sorted(Sort::Oldest),
        "pelican one; pelican two; count pelican; pelican undated"
    );
}

/// The IDs of every page of `limit` results, and what the last page said about more.
fn pages(home: &Home, limit: usize, q: impl Fn() -> Query) -> (Vec<i64>, bool) {
    let mut ids = Vec::new();
    let mut offset = 0;
    loop {
        let page = home.page(Query {
            limit,
            offset,
            ..q()
        });
        ids.extend(page.hits.iter().map(|hit| hit.id));
        offset += limit;
        if !page.more || page.hits.is_empty() || offset >= MAX_PAGE {
            return (ids, page.more);
        }
    }
}

fn unique(ids: &[i64]) -> usize {
    ids.iter().collect::<HashSet<_>>().len()
}

#[test]
fn pages_neither_repeat_nor_skip() {
    let mut home = Home::new();
    for n in 0..90 {
        home.record(
            "demo",
            Kind::Reply,
            &day(n),
            &format!("pelican {} number {n}", "harbour ".repeat(n % 7)),
        );
        home.record(
            "demo",
            Kind::Command,
            &day(n),
            &format!("count harbour {n}"),
        );
    }
    for sort in [Sort::Best, Sort::Newest, Sort::Oldest] {
        let q = || Query {
            sort,
            project: Some("demo".to_string()),
            rewordings: vec!["harbour".to_string()],
            ..query("pelican")
        };
        let (ids, more) = pages(&home, 7, q);
        assert_eq!((ids.len(), unique(&ids), more), (180, 180, false));
        // Pages of another size give the same order.
        assert_eq!(pages(&home, 50, q).0, ids);
    }
    // The first page is what a plain search gives.
    let first: Vec<i64> = home.search(query("pelican")).iter().map(|h| h.id).collect();
    assert_eq!(pages(&home, 10, || query("pelican")).0[..10], first);
}

#[test]
fn pages_stop_at_two_hundred() {
    let mut home = Home::new();
    for n in 0..230 {
        home.record("demo", Kind::Reply, &day(n), &format!("pelican {n}"));
    }
    for sort in [Sort::Best, Sort::Newest] {
        let q = || Query {
            sort,
            ..query("pelican")
        };
        let (ids, more) = pages(&home, 40, q);
        assert_eq!((ids.len(), unique(&ids), more), (200, 200, true));
        let past = home.page(Query {
            offset: MAX_PAGE,
            ..q()
        });
        assert!(past.hits.is_empty());
        let last = home.page(Query {
            offset: 195,
            limit: 50,
            ..q()
        });
        assert_eq!(last.hits.len(), 5);
        let huge = home.page(Query {
            offset: usize::MAX,
            ..q()
        });
        assert!(huge.hits.is_empty());
    }
    assert!(home.page(query("pelican")).more);
    assert!(!home.page(query("qqvx")).more);
}

fn about(home: &Home, file: &str, text: &str) -> Vec<String> {
    let q = Query {
        file: Some(file.to_string()),
        sort: Sort::Oldest,
        ..query(text)
    };
    let hits = home.search(q);
    hits.into_iter().map(|hit| hit.snippet).collect()
}

#[test]
fn only_what_is_about_a_file() {
    let mut home = Home::new();
    home.change("2026-01-01T00:00:00Z", PATH);
    home.change("2026-01-02T00:00:00Z", "/work/demo/src/research.rs");
    home.change("2026-01-03T00:00:00Z", "/work/demo/search.rs.bak");
    home.change("2026-01-04T00:00:00Z", "/work/other/SRC/Search.RS");
    home.reply("Talked about search.rs without changing it.");
    let both = [PATH, "/work/other/SRC/Search.RS"];
    for file in [
        "search.rs",
        "src/search.rs",
        r"SRC\Search.rs",
        "./search.rs",
    ] {
        assert_eq!(about(&home, file, "search rs"), both, "{file}");
    }
    for file in [PATH, "c:/WORK/demo/src/search.rs", r"demo\src\search.rs"] {
        assert_eq!(about(&home, file, "search rs"), [PATH], "{file}");
    }
    for file in ["rc/search.rs", "earch.rs", "search", "%", "_earch.rs"] {
        assert!(about(&home, file, "search rs").is_empty(), "{file}");
    }
}

#[test]
fn summaries_of_the_chats_that_changed_a_file_are_about_it() {
    let mut home = Home::new();
    home.reply("Start.");
    home.summary("demo", (0, 1), "2026-01-01T00:00:00Z", "Ranking discussed.");
    home.change("2026-01-02T00:00:00Z", PATH);
    home.summary("demo", (1, 2), "2026-01-03T00:00:00Z", "Ranking tidied.");
    home.summary("demo", (2, 9), "2026-01-04T00:00:00Z", "Ranking shipped.");
    assert_eq!(about(&home, "search.rs", "ranking"), ["Ranking tidied."]);
    let history = file_history(home.store.conn(), "c:/work/demo/SRC/search.rs", 10).unwrap();
    assert_eq!(snippets(&history), ["Ranking tidied.", PATH]);
}

#[test]
fn file_history_is_of_one_full_path_newest_first() {
    let mut home = Home::new();
    for n in 1..=5 {
        home.change(&day(n), "/work/demo/src/search.rs");
    }
    home.change(&day(9), "/work/other/src/search.rs");
    let history = |path: &str, limit| file_history(home.store.conn(), path, limit).unwrap();
    let dates: Vec<String> = history("/work/demo/src/search.rs", 3)
        .into_iter()
        .map(|hit| hit.at)
        .collect();
    assert_eq!(dates, [day(5), day(4), day(3)]);
    assert!(history("src/search.rs", 3).is_empty());
    // It is looked up in the index alone, not by reading the records.
    let plan = plan(&home, files::HISTORY, &["/x".to_string(), "1".to_string()]);
    let uses = |what: &str| plan.iter().filter(|step| step.contains(what)).count();
    assert_eq!(uses("records_by_path"), 2, "{plan:#?}");
    assert_eq!(uses("COVERING INDEX records_by_path"), 2, "{plan:#?}");
    assert_eq!(uses("finding_files_by_path"), 1, "{plan:#?}");
}

fn plan(home: &Home, sql: &str, values: &[String]) -> Vec<String> {
    home.store
        .conn()
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap()
        .query_map(rusqlite::params_from_iter(values), |r| r.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn the_file_filter_is_answered_by_the_index() {
    let home = Home::new();
    let sql = format!("SELECT d.id FROM docs d WHERE 1{}", files::ABOUT);
    let plan = plan(&home, &sql, &files::about_values("search.rs"));
    let uses = |what: &str| plan.iter().filter(|step| step.contains(what)).count();
    assert_eq!(uses("records_by_path"), 2, "{plan:#?}");
    assert_eq!(uses("COVERING INDEX records_by_path"), 2, "{plan:#?}");
    // Only changes are in it, so no record has to be read to learn that it is one. A partial
    // index is used only where the query asks for no more than it holds.
    let sql = "SELECT sql FROM sqlite_schema WHERE name = 'records_by_path'";
    let index: String = home.store.conn().query_row(sql, [], |r| r.get(0)).unwrap();
    assert!(index.contains("kind = 'file_change'"), "{index}");
}

#[test]
fn stored_paths_may_hold_any_character() {
    let mut home = Home::new();
    let paths = [
        "/work/demo/100%/a_b.rs",
        "/work/demo/100x/axb.rs",
        "/work/demo/Été/café.rs",
    ];
    for (n, path) in paths.iter().enumerate() {
        home.change(&day(n), path);
    }
    for (file, found) in [
        ("a_b.rs", &paths[..1]),
        ("100%/a_b.rs", &paths[..1]),
        ("axb.rs", &paths[1..2]),
        ("café.rs", &paths[2..]),
        ("Été/café.rs", &paths[2..]),
        ("%/a_b.rs", &paths[..0]),
        ("a%.rs", &paths[..0]),
    ] {
        assert_eq!(about(&home, file, "work demo"), found, "{file}");
    }
    for path in paths {
        let history = file_history(home.store.conn(), path, 5).unwrap();
        assert_eq!(snippets(&history), [path]);
    }
}

#[test]
fn a_date_range_holds_with_date_order_and_a_file() {
    let mut home = Home::new();
    for n in 1..=5 {
        home.change(&format!("2026-02-0{n}T10:00:00Z"), PATH);
        home.change(&format!("2026-02-0{n}T11:00:00Z"), "/work/demo/other.rs");
    }
    for (sort, days) in [
        (Sort::Newest, ["04", "03", "02"]),
        (Sort::Oldest, ["02", "03", "04"]),
    ] {
        let q = Query {
            sort,
            file: Some("search.rs".to_string()),
            since: Some("2026-02-02".to_string()),
            until: Some("2026-02-04".to_string()),
            ..query("work demo")
        };
        let hits = home.search(q);
        let found: Vec<&str> = hits.iter().map(|hit| &hit.at[8..10]).collect();
        assert_eq!(found, days);
        assert!(hits.iter().all(|hit| hit.snippet == PATH));
    }
}

#[test]
fn a_timeline_around_an_undated_or_superseded_item() {
    let mut home = two_chats();
    home.record("demo", Kind::Reply, "", "undated lighthouse");
    let undated = home.id_of("undated lighthouse");
    let line = timeline(&home.store, undated, &[], 5, 5).unwrap().unwrap();
    assert!(line.before.is_empty() && line.after.is_empty());
    assert!(timeline_text(&line).contains("undated lighthouse"));
    // Undated items have no place beside the others either.
    let line = timeline(&home.store, home.id_of("ferry back"), &[], 20, 20)
        .unwrap()
        .unwrap();
    assert!(
        line.before
            .iter()
            .chain(&line.after)
            .all(|hit| hit.id != undated)
    );
    home.note("old-way", "Paint in spring.");
    home.note("new-way", "---\nsupersedes: old-way\n---\nPaint in autumn.");
    let old = home.search(query("spring")).remove(0);
    let line = timeline(&home.store, old.id, &[], 5, 5).unwrap().unwrap();
    assert!(line.anchor.superseded);
    let text = timeline_text(&line);
    assert!(
        text.contains("old-way (superseded): Paint in spring."),
        "{text}"
    );
    assert!(text.contains("new-way: Paint in autumn."), "{text}");
}

#[test]
fn many_commands_do_not_become_the_anchor() {
    let mut home = Home::new();
    for n in 0..60 {
        home.record("demo", Kind::Command, &day(n), &format!("lighthouse {n}"));
    }
    let long = format!(
        "{} and only once the word lighthouse {}",
        "Invoices, payroll and the quarterly tax return. ".repeat(20),
        "Budgets and receipts. ".repeat(20),
    );
    home.record("demo", Kind::Reply, &day(70), &long);
    let hits = home.search(Query {
        limit: 50,
        ..query("lighthouse")
    });
    assert!(hits.iter().all(|hit| hit.kind == "command"), "the setup");
    let id = anchor_for(&home.store, &query("lighthouse"))
        .unwrap()
        .unwrap();
    assert_eq!(
        timeline(&home.store, id, &[], 0, 0)
            .unwrap()
            .unwrap()
            .anchor
            .kind,
        "reply"
    );
    // With nothing but commands, a command will do.
    let only = anchor_for(&home.store, &query("lighthouse 7")).unwrap();
    assert!(only.is_some());
}

/// Two chats of one project whose times interleave, and another project.
fn two_chats() -> Home {
    let mut home = Home::new();
    for (chat, hour, kind, text) in [
        ("demo", 1, Kind::Prompt, "start the lighthouse"),
        ("demo", 3, Kind::Command, "count lighthouse"),
        ("demo", 5, Kind::Reply, "painted the lighthouse"),
        ("demo", 7, Kind::Reply, "lighthouse is done"),
    ] {
        home.record(chat, kind, &format!("2026-03-04T0{hour}:00:00Z"), text);
    }
    // The same project by another chat.
    for (hour, text) in [(2, "ferry booked"), (4, "ferry sailed"), (6, "ferry back")] {
        home.second_chat(&format!("2026-03-04T0{hour}:00:00Z"), text);
    }
    home.record("other", Kind::Reply, "2026-03-04T04:30:00Z", "elsewhere");
    home
}

impl Home {
    fn second_chat(&mut self, at: &str, text: &str) {
        self.added += 1;
        let record = Record {
            uid: format!("u{}:0", self.added),
            agent_id: None,
            kind: Kind::Reply,
            text: text.to_string(),
            tool: None,
            path: None,
            at: at.to_string(),
        };
        self.store
            .write(|tx| {
                let id: i64 =
                    tx.query_row("SELECT id FROM projects WHERE name = 'demo'", [], |r| {
                        r.get(0)
                    })?;
                let session = session_row(tx, "second", id, "/work")?;
                insert(tx, session, &record)
            })
            .unwrap();
    }

    fn id_of(&self, text: &str) -> i64 {
        let sql = "SELECT d.id FROM docs d JOIN records r ON d.src = 'record' AND r.id = d.src_id
                   WHERE r.text = ?1";
        self.store
            .conn()
            .query_row(sql, [text], |r| r.get(0))
            .unwrap()
    }
}

#[test]
fn timeline_is_across_chats_in_date_order() {
    let home = two_chats();
    let around = |id, kinds: &[String], before, after| {
        let line = timeline(&home.store, id, kinds, before, after)
            .unwrap()
            .unwrap();
        let texts = |hits: &[Hit]| hits.iter().map(|h| h.snippet.clone()).collect::<Vec<_>>();
        (texts(&line.before), line.anchor.snippet, texts(&line.after))
    };
    let anchor = home.id_of("ferry sailed");
    let (before, at, after) = around(anchor, &[], 5, 5);
    assert_eq!(before, ["start the lighthouse", "ferry booked"]);
    assert_eq!(at, "ferry sailed");
    assert_eq!(
        after,
        ["painted the lighthouse", "ferry back", "lighthouse is done"]
    );
    let (before, _, after) = around(anchor, &kinds(&["command", "prompt"]), 5, 5);
    assert_eq!(before, ["start the lighthouse", "count lighthouse"]);
    assert!(after.is_empty());
    let (before, _, after) = around(anchor, &[], 1, 0);
    assert_eq!((before.len(), after.len()), (1, 0));
    // The item asked for is shown even if its kind is left out.
    let command = home.id_of("count lighthouse");
    assert_eq!(around(command, &[], 1, 1).1, "count lighthouse");
    assert!(timeline(&home.store, 9999, &[], 5, 5).unwrap().is_none());
    let line = timeline(&home.store, anchor, &[], 1, 1).unwrap().unwrap();
    let text = timeline_text(&line);
    assert!(text.starts_with("Project demo"), "{text}");
    let marked: Vec<&str> = text.lines().filter(|l| l.starts_with('>')).collect();
    assert_eq!(marked.len(), 1, "{text}");
    assert!(marked[0].contains("ferry sailed"), "{text}");
    assert!(marked[0].contains(&format!("[{anchor}] 2026-03-04 04:00 reply")));
}

#[test]
fn a_timeline_can_be_anchored_by_a_question() {
    let home = two_chats();
    let found = |q: Query| anchor_for(&home.store, &q).unwrap();
    // The command matches as well, but is noise.
    let id = found(query("count lighthouse")).unwrap();
    assert_ne!(id, home.id_of("count lighthouse"));
    let q = Query {
        kinds: kinds(&["command"]),
        ..query("lighthouse")
    };
    assert_eq!(found(q), Some(home.id_of("count lighthouse")));
    assert_eq!(found(query("qqvx")), None);
}

#[test]
fn a_project_holds_its_items_by_any_of_its_names() {
    let home = two_chats();
    let id = home.id_of("ferry sailed");
    let holds = |name: &str| project_holds(&home.store, name, id).unwrap();
    assert!(holds("DEMO"));
    assert!(!holds("other") && !holds("unknown"));
}

#[test]
fn a_findings_file_is_matched_and_comes_before_bare_changes() {
    let mut home = Home::new();
    home.change(&day(1), PATH);
    home.finding(&day(2), "Ranking was lopsided", PATH);
    home.change(&day(3), PATH);
    let titles = |hits: &[Hit]| -> Vec<String> { hits.iter().map(|h| h.title.clone()).collect() };
    let about = Query {
        file: Some("search.rs".to_string()),
        ..query("ranking")
    };
    assert_eq!(titles(&home.search(about)), ["Ranking was lopsided"]);
    let history =
        |limit| file_history(home.store.conn(), "c:/work/demo/src/search.rs", limit).unwrap();
    let kinds: Vec<String> = history(10).into_iter().map(|hit| hit.kind).collect();
    assert_eq!(kinds, ["bugfix", "file_change", "file_change"]);
    // It is kept when only a few are asked for.
    assert_eq!(titles(&history(1)), ["Ranking was lopsided"]);
}
