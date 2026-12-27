//! Runs the `detach_probe` example, which `cargo test` builds beside the program.

use std::env::consts::EXE_SUFFIX;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn spawn_returns_at_once_and_the_child_finishes() {
    let probe = Path::new(env!("CARGO_BIN_EXE_rusty-mem"))
        .with_file_name("examples")
        .join(format!("detach_probe{EXE_SUFFIX}"));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("done.txt");
    let start = Instant::now();
    // `output` reads until every holder of the pipes has let go, so this also shows that
    // the child did not keep the parent's output open, which would hold up Claude Code.
    let parent = Command::new(&probe)
        .arg("start")
        .arg(&file)
        .output()
        .unwrap();
    assert!(parent.status.success(), "{parent:?}");
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
    assert!(!file.exists());
    while !file.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the child never finished"
        );
        thread::sleep(Duration::from_millis(200));
    }
}
