use std::env;
use std::io::{self, Read};
use std::panic;
use std::process::ExitCode;

use rusty_mem::{hook, log, paths, scrub};

fn main() -> ExitCode {
    let args: Vec<String> = env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match args.first().map(String::as_str) {
        Some("--version") => println!("rusty-mem {}", env!("CARGO_PKG_VERSION")),
        Some("hook") => run_hook(args.get(1).map_or("", String::as_str)),
        _ => {
            eprintln!("usage: rusty-mem hook <event> | rusty-mem --version");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

/// A hook must never disturb a chat: it prints nothing and failures only reach the log.
fn run_hook(event: &str) {
    // Set on the Claude Code runs Rusty-Mem starts itself, so that they cannot loop.
    if env::var_os("RUSTY_MEM_CHILD").is_some() {
        return;
    }
    let Some(dir) = paths::data_dir() else {
        return;
    };
    panic::set_hook(Box::new(|_| {}));
    let outcome = panic::catch_unwind(|| {
        let mut input = Vec::new();
        io::stdin().read_to_end(&mut input)?;
        hook::run(event, &String::from_utf8_lossy(&input), &dir)
    });
    let failure = match outcome {
        Ok(Ok(())) => return,
        Ok(Err(e)) => e.to_string(),
        Err(panic) => {
            let message = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied());
            format!("panic: {}", message.unwrap_or("unknown"))
        }
    };
    // A panic message can quote the text being handled.
    log::write(&dir, &scrub::scrub(&format!("{event}: {failure}")));
}
