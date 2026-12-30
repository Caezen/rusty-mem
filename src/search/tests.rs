use std::fs;

use super::*;
use crate::notes;
use crate::project::ProjectRef;
use crate::store::{Store, insert, project_id, session_row};
use crate::transcript::{Kind, Record};

struct Home {
    dir: tempfile::TempDir,
    store: Store,
    added: usize,
}

impl Home {
    fn new() -> Home {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("data")).unwrap();
        Home {
            dir,
            store,
            added: 0,
        }
    }

    /// Stores a record in a project's chat.
    fn record(&mut self, project: &str, kind: Kind, at: &str, text: &str) {
        self.added += 1;
        let record = Record {
            uid: format!("u{}:0", self.added),
            agent_id: None,
            kind,
            text: text.to_string(),
            tool: (kind == Kind::Command).then(|| "Bash".to_string()),
            path: None,
            at: at.to_string(),
        };
        let folder = ProjectRef {
            key: format!("/k/{project}/memory"),
            name: project.to_string(),
            root: format!("/work/{project}").into(),
            own_root: true,
        };
        self.store
            .write(|tx| {
                let id = project_id(tx, &folder)?;
                let session = session_row(tx, project, id, "/work")?;
                insert(tx, session, &record)
            })
            .unwrap();
    }

    fn reply(&mut self, text: &str) {
        self.record("demo", Kind::Reply, "2026-03-04T10:00:00Z", text);
    }

    /// Writes a memory note and indexes it.
    fn note(&mut self, name: &str, text: &str) {
        let projects = self.dir.path().join("projects");
        let memory = projects.join("-work-demo/memory");
        fs::create_dir_all(&memory).unwrap();
        fs::write(memory.join(format!("{name}.md")), text).unwrap();
        notes::refresh(&mut self.store, &projects, &[]).unwrap();
    }

    fn search(&self, q: Query) -> Vec<Hit> {
        search(&self.store, &q).unwrap()
    }

    /// The snippets found, best first.
    fn found(&self, text: &str) -> Vec<String> {
        self.search(query(text))
            .into_iter()
            .map(|hit| hit.snippet)
            .collect()
    }
}

fn query(text: &str) -> Query {
    Query {
        text: text.to_string(),
        ..Query::default()
    }
}

#[test]
fn finds_by_exact_word() {
    let mut home = Home::new();
    home.reply("The harbour export uses the zylophane setting.");
    home.reply("Changed the chart colours to teal.");
    let hits = home.search(query("zylophane"));
    assert_eq!(
        hits[0].snippet,
        "The harbour export uses the zylophane setting."
    );
    let hit = &hits[0];
    assert_eq!(
        (hit.kind.as_str(), hit.project.as_str(), hit.title.as_str()),
        ("reply", "demo", "")
    );
    assert_eq!(
        (hit.at.as_str(), hit.superseded),
        ("2026-03-04T10:00:00Z", false)
    );
}

#[test]
fn finds_by_meaning() {
    let mut home = Home::new();
    home.reply("Users could not log in.");
    home.reply("Changed the chart colours to teal.");
    home.reply("Bought oat biscuits.");
    assert_eq!(
        home.found("authentication failure for customers")[0],
        "Users could not log in."
    );
}

#[test]
fn rewordings_help() {
    let mut home = Home::new();
    home.reply("The zylophane setting is off.");
    home.reply("Ferries leave hourly.");
    assert!(home.found("qqvx").is_empty());
    let q = Query {
        rewordings: vec!["zylophane".to_string()],
        ..query("qqvx")
    };
    assert_eq!(home.search(q)[0].snippet, "The zylophane setting is off.");
    // Only four wordings are used.
    let mut many = vec!["qqvx".to_string(); 3];
    many.push("zylophane".to_string());
    let q = Query {
        rewordings: many,
        ..query("qqvx")
    };
    assert!(home.search(q).is_empty());
}

#[test]
fn superseded_ranks_below_its_replacement() {
    let mut home = Home::new();
    home.note("old-way", "Deploy the website on Fridays.");
    home.note(
        "new-way",
        "---\nsupersedes: old-way\n---\nDeploy the website on Mondays, never on Fridays.",
    );
    // The older note is the better match for these words.
    let hits = home.search(query("deploy website Fridays"));
    let order: Vec<(&str, bool)> = hits
        .iter()
        .map(|h| (h.title.as_str(), h.superseded))
        .collect();
    assert_eq!(order, [("new-way", false), ("old-way", true)]);
}

#[test]
fn recency_decides_close_results_only() {
    let mut home = Home::new();
    let yesterday: String = home
        .store
        .conn()
        .query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-1 day')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let old = "2020-01-01T00:00:00Z";
    // Commands are ranked by keyword alone, so the older, shorter one is one place ahead.
    home.record("demo", Kind::Command, old, "count pelican nests");
    home.record(
        "demo",
        Kind::Command,
        &yesterday,
        "count pelican nests twice",
    );
    let first = |home: &Home, text: &str| home.search(query(text)).remove(0).at;
    assert_eq!(first(&home, "pelican nests"), yesterday);
    // A clearly better older item still wins: it is ahead by keyword and by meaning.
    home.record(
        "demo",
        Kind::Reply,
        old,
        "The cormorant ledger is kept by the warden.",
    );
    home.record(
        "demo",
        Kind::Reply,
        &yesterday,
        "A long reply about many other things which only once names a cormorant.",
    );
    assert_eq!(first(&home, "cormorant ledger"), old);
}

#[test]
fn filters_by_project_kind_and_date() {
    let mut home = Home::new();
    // Many better matches elsewhere must not crowd out the filtered one.
    for _ in 0..60 {
        home.record(
            "other",
            Kind::Reply,
            "2026-05-05T00:00:00Z",
            "pelican pelican",
        );
    }
    home.record(
        "Demo",
        Kind::Command,
        "2026-02-02T09:00:00Z",
        "count pelican --all",
    );
    home.record(
        "Demo",
        Kind::Reply,
        "2026-01-01T09:00:00Z",
        "A pelican was seen.",
    );
    let count = |q: Query| home.search(q).len();
    let pelican = || Query {
        limit: 50,
        ..query("pelican")
    };
    let project = |name: &str| Query {
        project: Some(name.to_string()),
        ..pelican()
    };
    assert_eq!(count(project("DEMO")), 2);
    assert_eq!(count(project("unknown")), 0);
    let q = Query {
        kinds: vec!["command".to_string()],
        ..pelican()
    };
    let hits = home.search(q);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "Bash");
    let dated = |since: &str, until: &str| Query {
        since: Some(since.to_string()),
        until: Some(until.to_string()),
        ..pelican()
    };
    assert_eq!(count(dated("2026-02-02", "2026-02-02")), 1);
    assert_eq!(count(dated("2026-01-01", "2026-02-02")), 2);
    assert_eq!(count(dated("2026-02-03", "2026-02-09")), 0);
}

#[test]
fn odd_queries_never_fail() {
    let mut home = Home::new();
    home.reply("Built with C++ and a foo:bar flag, near the -x option.");
    let long = "pelican ".repeat(20_000);
    for text in [
        "\"",
        "*",
        "NEAR",
        "C++",
        "-x",
        "foo:bar",
        "a\"b",
        "(",
        "NEAR(\"a\" \"b\", 2)",
        "title:^x*",
        "AND OR NOT",
        "???!!!",
        "",
        "   ",
        "🎉",
        "the of and",
        &long,
    ] {
        let mut q = query(text);
        q.rewordings = vec![text.to_string()];
        search(&home.store, &q).unwrap_or_else(|e| panic!("{text:?}: {e}"));
    }
    assert_eq!(home.found("C++").len(), 1);
    assert_eq!(home.found("foo:bar").len(), 1);
    assert!(home.found("???!!!").is_empty());
}

#[test]
fn limit_is_clamped() {
    let mut home = Home::new();
    for n in 0..60 {
        home.reply(&format!("pelican number {n}"));
    }
    let count = |limit| {
        home.search(Query {
            limit,
            ..query("pelican")
        })
        .len()
    };
    assert_eq!(
        (count(0), count(3), count(1000), Query::default().limit),
        (1, 3, 50, 10)
    );
}

#[test]
fn snippets_are_short_and_show_the_match() {
    let mut home = Home::new();
    let text = format!(
        "{}\nThe zylophanes are here. {}",
        "é filler ".repeat(80),
        "after ".repeat(80)
    );
    home.reply(&text);
    let snippet = home.found("zylophane").remove(0);
    assert!(snippet.chars().count() <= 200, "{snippet}");
    assert!(snippet.contains("zylophanes"), "{snippet}");
    assert!(
        snippet.starts_with('…') && snippet.ends_with('…'),
        "{snippet}"
    );
    assert!(!snippet.contains('\n'));
}

#[test]
fn get_returns_neighbours_from_the_same_chat() {
    let mut home = Home::new();
    for n in 1..=5 {
        let at = format!("2026-03-0{n}T00:00:00Z");
        home.record("demo", Kind::Reply, &at, &format!("step {n}"));
    }
    home.record("other", Kind::Reply, "2026-03-03T00:00:00Z", "elsewhere");
    home.note("tides", "---\ndescription: Tide times\n---\nHigh at noon.");
    let step = home.search(query("step 3")).remove(0);
    assert_eq!(step.snippet, "step 3");
    let note = home.search(query("tide")).remove(0);
    let items = get(&home.store, &[step.id, 9999, note.id], 2).unwrap();
    assert_eq!(items.len(), 2);
    let texts = |hits: &[Hit]| hits.iter().map(|h| h.snippet.clone()).collect::<Vec<_>>();
    assert_eq!(items[0].text, "step 3");
    assert_eq!(texts(&items[0].before), ["step 1", "step 2"]);
    assert_eq!(texts(&items[0].after), ["step 4", "step 5"]);
    assert_eq!(items[1].text, "Tide times\n\nHigh at noon.");
    assert_eq!(items[1].hit.title, "tides");
    assert!(items[1].before.is_empty() && items[1].after.is_empty());
    assert!(
        get(&home.store, &[step.id], 0).unwrap()[0]
            .before
            .is_empty()
    );
}

#[test]
fn an_unknown_project_is_reported_with_the_known_ones() {
    let mut home = Home::new();
    assert_eq!(
        unknown_project(&home.store, "ferry").unwrap().unwrap(),
        "No project is called \"ferry\". No projects are known yet."
    );
    for n in 0..23 {
        home.record(&format!("p{n:02}"), Kind::Reply, "2026-01-01", "hello");
    }
    assert_eq!(unknown_project(&home.store, "P07").unwrap(), None);
    let message = unknown_project(&home.store, "ferry").unwrap().unwrap();
    assert!(message.contains("Known projects: p00, p01,"), "{message}");
    assert!(message.ends_with("p19 and 3 more."), "{message}");
}

#[test]
fn only_real_dates_are_dates() {
    for good in ["2026-01-31", "2024-02-29", "2000-02-29", "2026-12-01"] {
        assert!(is_date(good), "{good}");
    }
    for bad in [
        "2026-13-45",
        "2026-00-10",
        "2026-04-31",
        "2025-02-29",
        "1900-02-29",
        "2026-01-00",
        "2026-1-01",
        "yesterday",
        "+026-01-01",
    ] {
        assert!(!is_date(bad), "{bad}");
    }
}

mod options;
