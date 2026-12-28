//! `install.sh` and `install.ps1`, each given an invented release by a server on this PC,
//! and temporary folders for everything they or the program could write to.
//!
//! `install.sh` runs on macOS and Linux, and `install.ps1` on Windows under both PowerShells.
//! To try `install.sh` on Windows too, name Git's `usr\bin\sh.exe` in `RUSTY_MEM_TEST_SH`.

use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::process::Stdio;

mod common;
mod release;
use common::fake_claude;
use release::*;

#[test]
fn checksums_are_computed_correctly() {
    assert_eq!(
        sha(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn the_powershell_script_is_plain_ascii() {
    assert!(PS1.is_ascii());
}

#[test]
fn installs_the_latest_release() {
    for shell in shells() {
        let world = World::new(&shell);
        world.release();
        let output = world.run();
        world.installed(&output);
    }
}

#[test]
fn installs_the_version_asked_for() {
    for shell in shells() {
        for version in ["v9.8.7", "9.8.7"] {
            let world = World::new(&shell);
            world.release_in("download/v9.8.7", &built());
            let output = world.run_with(shell.script().1, &[("RUSTY_MEM_VERSION", version)]);
            world.installed(&output);
        }
        let world = World::new(&shell);
        let output = world.run_with(shell.script().1, &[("RUSTY_MEM_VERSION", "1.0/../..")]);
        world.refused(&output, "RUSTY_MEM_VERSION");
        assert!(world.asked().is_empty());
    }
}

#[test]
fn downloads_only_over_https() {
    for shell in shells() {
        let world = World::new(&shell);
        let elsewhere = [("RUSTY_MEM_BASE_URL", "http://example.invalid")];
        let output = world.run_with(shell.script().1, &elsewhere);
        world.refused(&output, "https");
    }
}

#[test]
fn a_wrong_or_cut_off_download_is_not_run() {
    for shell in shells() {
        let world = World::new(&shell);
        world.release();
        let name = format!("/latest/download/{}", shell.archive());
        let mut altered = world.pack(shell.packed(), &built());
        *altered.last_mut().unwrap() ^= 1;
        world.put(&name, altered);
        world.refused(&world.run(), "checksum");

        world.release();
        world.served.lock().unwrap().cut_short = Some(name);
        let output = world.run();
        let text = said(&output);
        // Which of the two notices depends on the downloader.
        let why = if text.contains("checksum") {
            "checksum"
        } else {
            "could not download"
        };
        world.refused(&output, why);
    }
}

#[test]
fn a_missing_file_stops_it() {
    for shell in shells() {
        let world = World::new(&shell);
        world.refused(&world.run(), "could not download");

        world.release();
        let mut served = world.served.lock().unwrap();
        served
            .files
            .retain(|(path, _)| !path.ends_with("SHA256SUMS"));
        drop(served);
        world.refused(&world.run(), "could not download");

        world.put("/latest/download/SHA256SUMS", "nothing listed\n");
        world.refused(&world.run(), "does not list");
    }
}

#[test]
fn a_program_that_will_not_start_is_explained() {
    for shell in shells() {
        let world = World::new(&shell);
        world.release_in("latest/download", b"#!/no/such/shell\n");
        let output = world.run();
        world.refused(&output, "could not be run");
        assert!(said(&output).contains("#if-something-goes-wrong"));
    }
}

#[test]
fn an_unsupported_system_is_refused() {
    for shell in shells() {
        let world = World::new(&shell);
        world.release();
        let script = shell.script().1;
        let outputs = match &shell {
            Shell::PowerShell(_) => ["x86", "ARM64"].map(|processor| {
                let envs = [("PROCESSOR_ARCHITECTURE", processor)];
                (processor, world.run_with(script, &envs))
            }),
            Shell::Sh(_) => [("Linux", "aarch64"), ("FreeBSD", "amd64")].map(|(system, at)| {
                let path = world.fake_uname(system, at);
                (system, world.run_with(script, &[("PATH", &path)]))
            }),
        };
        for (what, output) in outputs {
            world.refused(&output, what);
        }
        assert!(world.asked().is_empty());
    }
}

#[test]
fn a_script_cut_short_runs_nothing() {
    for shell in shells() {
        let world = World::new(&shell);
        world.release();
        let script = shell.script().1;
        let last = script.trim_end().rfind('\n').unwrap() + 1;
        for end in [script.len() / 3, script.len() * 2 / 3, last, last + 3] {
            let output = world.run_with(&script[..end], &[]);
            world.untouched(&said(&output));
        }
        assert!(world.asked().is_empty(), "{:?}", world.asked());
    }
}

#[test]
fn an_older_copy_that_is_running_is_updated() {
    for shell in shells() {
        let world = World::new(&shell);
        world.release();
        world.installed(&world.run());
        // Another program in its place, which waits to be told something.
        fs::copy(fake_claude(), world.program()).unwrap();
        let mut old = world
            .command(&world.program())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let output = world.run();
        old.kill().unwrap();
        old.wait().unwrap();
        world.installed(&output);
    }
}

/// Windows cannot delete a program that is running, or one a scanner is still reading.
#[test]
fn a_download_that_is_still_held_is_removed_once_free() {
    let probe =
        fs::read(fake_claude().with_file_name(format!("detach_probe{EXE_SUFFIX}"))).unwrap();
    for shell in shells() {
        if matches!(shell, Shell::Sh(_)) {
            continue;
        }
        let world = World::new(&shell);
        world.release_in("latest/download", &probe);
        let output = world.run();
        assert!(output.status.success(), "{output:?}");
        world.tidy();
    }
}

/// A PC may have `wget` and no `curl`.
#[cfg(unix)]
#[test]
fn works_with_wget_alone() {
    use std::env;
    let on_path = |name: &str| {
        let path = env::var_os("PATH").unwrap();
        env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|file| file.is_file())
    };
    if on_path("wget").is_none() {
        eprintln!("skipped: no wget");
        return;
    }
    let shell = shells().remove(0);
    let world = World::new(&shell);
    world.release();
    let only = world.root.join("only");
    fs::create_dir_all(&only).unwrap();
    for name in [
        "sh",
        "wget",
        "uname",
        "mktemp",
        "rm",
        "mkdir",
        "awk",
        "tar",
        "gzip",
        "chmod",
        "cat",
        "sha256sum",
        "shasum",
    ] {
        if let Some(found) = on_path(name) {
            std::os::unix::fs::symlink(found, only.join(name)).unwrap();
        }
    }
    let output = world.run_with(SH, &[("PATH", only.to_str().unwrap())]);
    world.installed(&output);
}
