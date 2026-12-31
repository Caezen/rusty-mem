//! The documents agree with the code: the third-party list with what is built, the change
//! log with the version, and every link to a file or heading here with what is there.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// What releases are built for.
const TARGETS: [&str; 4] = [
    "x86_64-pc-windows-msvc",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-musl",
];

fn read(name: &str) -> String {
    fs::read_to_string(Path::new(ROOT).join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The name and version of every crate that goes into a released program.
fn shipped() -> BTreeSet<(String, String)> {
    let mut found = BTreeSet::new();
    for target in TARGETS {
        let output = Command::new(env!("CARGO"))
            .args(["metadata", "--format-version", "1", "--locked"])
            .args(["--filter-platform", target])
            .current_dir(ROOT)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
        let by_id = |list: &Value| -> HashMap<String, Value> {
            let list = list.as_array().unwrap().iter();
            list.map(|one| (one["id"].as_str().unwrap().to_string(), one.clone()))
                .collect()
        };
        let packages = by_id(&metadata["packages"]);
        let nodes = by_id(&metadata["resolve"]["nodes"]);
        let root = metadata["resolve"]["root"].as_str().unwrap();
        let mut waiting = vec![root.to_string()];
        while let Some(id) = waiting.pop() {
            for dependency in nodes[&id]["deps"].as_array().unwrap() {
                // Not those for building or testing, which have a kind.
                let kinds = dependency["dep_kinds"].as_array().unwrap();
                if !kinds.iter().any(|kind| kind["kind"].is_null()) {
                    continue;
                }
                let id = dependency["pkg"].as_str().unwrap().to_string();
                let text = |name: &str| packages[&id][name].as_str().unwrap().to_string();
                if found.insert((text("name"), text("version"))) {
                    waiting.push(id);
                }
            }
        }
    }
    found
}

#[test]
fn the_third_party_list_is_what_is_built() {
    let listed: BTreeSet<(String, String)> = read("THIRD-PARTY.md")
        .lines()
        .filter_map(|line| {
            let mut cells = line.strip_prefix("| ")?.split(" | ");
            let (name, version) = (cells.next()?, cells.next()?);
            version
                .starts_with(|c: char| c.is_ascii_digit())
                .then(|| (name.to_string(), version.to_string()))
        })
        .collect();
    assert_eq!(listed, shipped(), "run `python tools/third_party.py`");
}

#[test]
fn the_change_log_has_this_version() {
    let heading = format!("## {}", env!("CARGO_PKG_VERSION"));
    assert!(read("CHANGELOG.md").lines().any(|line| line == heading));
}

#[test]
fn the_third_party_list_has_the_standard_library_notice() {
    let list = read("THIRD-PARTY.md");
    assert!(list.contains("Copyright (c) The Rust Project Contributors"));
}

/// A heading as GitHub names it in a link.
fn anchor(heading: &str) -> String {
    heading
        .trim_start_matches('#')
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

fn anchors(text: &str) -> Vec<String> {
    let headings = text.lines().filter(|line| line.starts_with('#'));
    headings.map(anchor).collect()
}

#[test]
fn links_lead_somewhere() {
    let documents = [
        "README.md",
        "SECURITY.md",
        "CHANGELOG.md",
        "THIRD-PARTY.md",
        "docs/how-it-works.md",
        "docs/comparison.md",
        "docs/setup-with-claude.md",
    ];
    for document in documents {
        let text = read(document);
        let folder = Path::new(document).parent().unwrap();
        for link in text.split("](").skip(1) {
            let link = link.split(')').next().unwrap();
            if link.contains("://") {
                continue;
            }
            let (file, heading) = link.split_once('#').unwrap_or((link, ""));
            let file = match file {
                "" => document.to_string(),
                _ => folder.join(file).to_string_lossy().into_owned(),
            };
            assert!(Path::new(ROOT).join(&file).exists(), "{document}: {link}");
            if !heading.is_empty() {
                let there = anchors(&read(&file));
                assert!(there.iter().any(|a| a == heading), "{document}: {link}");
            }
        }
    }
    // The install scripts send people here.
    let help = "if-something-goes-wrong";
    assert!(anchors(&read("README.md")).iter().any(|a| a == help));
    for script in ["install.sh", "install.ps1"] {
        assert!(read(script).contains(&format!("#{help}")), "{script}");
    }
}
