//! Where command output comes in a search: every third place, from the third, is the next
//! best output, and what was said is ranked as if there were none.

use serde_json::{Value, json};

mod common;
mod deleting;
mod printed;
use common::*;
use deleting::ok;
use printed::*;

const WORD: &str = "flibbertigibbet";

/// Replies that hold the word, each a little different.
fn said(count: usize) -> Vec<Value> {
    (0..count)
        .map(|n| {
            reply(&format!(
                "The {WORD} export, round {n}.{}",
                " more".repeat(n % 7)
            ))
        })
        .collect()
}

/// Commands whose output holds the word.
fn made(count: usize) -> Vec<Value> {
    (0..count)
        .flat_map(|n| {
            let text = format!("{WORD} export {WORD} row {n}{}", " data".repeat(n % 5));
            ran(&format!("t{n}"), "make", &text)
        })
        .collect()
}

fn home_of(replies: usize, commands: usize) -> Home {
    let home = started();
    let mut lines = said(replies);
    lines.extend(made(commands));
    home.chat("s1", &lines);
    home
}

/// Each hit's ID and kind, of a search for the word.
fn hits(home: &Home, more: &[&str]) -> Vec<(i64, String)> {
    let mut args = vec!["search", WORD, "--json"];
    args.extend(more);
    let found: Value = serde_json::from_str(&ok(home, &args)).unwrap();
    found
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| {
            let kind = hit["kind"].as_str().unwrap().to_string();
            (hit["id"].as_i64().unwrap(), kind)
        })
        .collect()
}

/// The hits as a letter each: `o` for output, `s` for anything else.
fn shape(hits: &[(i64, String)]) -> String {
    hits.iter()
        .map(|(_, kind)| if kind == "output" { 'o' } else { 's' })
        .collect()
}

#[test]
fn every_third_place_is_an_output() {
    let home = home_of(10, 5);
    assert_eq!(shape(&hits(&home, &["--limit", "15"])), "ssossossossosso");
    // By a filter that names no kind too.
    let since = hits(&home, &["--limit", "15", "--since", "2000-01-01"]);
    assert_eq!(shape(&since), "ssossossossosso");
}

#[test]
fn when_one_side_runs_out_the_other_fills_up() {
    assert_eq!(
        shape(&hits(&home_of(8, 2), &["--limit", "20"])),
        "ssossossss"
    );
    assert_eq!(shape(&hits(&home_of(2, 6), &["--limit", "20"])), "ssoooooo");
    assert_eq!(shape(&hits(&home_of(0, 4), &[])), "oooo");
    assert_eq!(shape(&hits(&home_of(4, 0), &[])), "ssss");
}

#[test]
fn pages_are_one_long_list() {
    let home = home_of(130, 70);
    let paged: Vec<(i64, String)> = (0..10)
        .flat_map(|page| {
            let offset = (page * 17).to_string();
            hits(&home, &["--limit", "17", "--offset", &offset])
        })
        .collect();
    let mut ids: Vec<i64> = paged.iter().map(|hit| hit.0).collect();
    for (at, chunk) in paged.chunks(50).enumerate() {
        let offset = (at * 50).to_string();
        assert_eq!(
            hits(&home, &["--limit", "50", "--offset", &offset])[..chunk.len()],
            *chunk
        );
    }
    assert_eq!(shape(&paged), "sso".repeat(57)[..170]);
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 170);
}

#[test]
fn output_does_not_change_what_was_said_or_its_order() {
    let home = home_of(30, 0);
    let before = hits(&home, &["--limit", "30"]);
    // More than a ranking reads ahead, and each holds the word more often.
    home.chat("s1", &made(250));
    let after: Vec<(i64, String)> = hits(&home, &["--limit", "45"])
        .into_iter()
        .filter(|hit| hit.1 != "output")
        .collect();
    assert_eq!(after, before);
}

#[test]
fn a_kind_or_a_date_order_leaves_search_as_it_was() {
    let home = home_of(6, 4);
    assert_eq!(shape(&hits(&home, &["--kind", "output"])), "oooo");
    assert_eq!(shape(&hits(&home, &["--kind", "reply"])), "ssssss");
    assert_eq!(
        shape(
            &hits(&home, &["--sort", "newest"])
                .into_iter()
                .filter(|h| h.1 != "command")
                .collect::<Vec<_>>()
        ),
        "oooossssss"
    );
}

#[test]
fn an_output_that_alone_holds_a_term_takes_the_third_place() {
    let home = started();
    let mut lines: Vec<Value> = (0..80)
        .map(|n| reply(&format!("The server was restarted, round {n}.")))
        .collect();
    let filler = "other words here\n".repeat(40);
    let printed = format!("{filler}the server listens on zylophone\n{filler}");
    lines.extend(ran("a", "make", &printed));
    home.chat("s1", &lines);
    let text = ok(&home, &["search", "zylophone", "--json"]);
    let found: Value = serde_json::from_str(&text).unwrap();
    assert!(
        found[0]["snippet"].as_str().unwrap().contains("zylophone"),
        "{text}"
    );
    let text = ok(
        &home,
        &["search", "was the server restarted zylophone", "--json"],
    );
    let found: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(found[2]["kind"], json!("output"), "{text}");
}
