//! What each Claude Code hook does. The hook's JSON arrives on stdin.

use std::error::Error;
use std::path::Path;

use serde_json::Value;

use crate::capture::{baseline, capture_session};
use crate::store::Store;

/// All four capture what is new; later versions add to individual events.
const EVENTS: [&str; 4] = ["SessionStart", "Stop", "PreCompact", "SessionEnd"];

/// Handles one hook event, keeping data in `data_dir`.
pub fn run(event: &str, input: &str, data_dir: &Path) -> Result<(), Box<dyn Error>> {
    if !EVENTS.contains(&event) {
        return Err(format!("unknown event {event:?}").into());
    }
    let input: Value = serde_json::from_str(input)?;
    let field = |name: &str| {
        input[name]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("input has no {name}"))
    };
    let session_id = field("session_id")?;
    let transcript = Path::new(field("transcript_path")?);
    let cwd = Path::new(field("cwd")?);
    // The baseline walks two folders up from the transcript, so a relative path is refused.
    if !transcript.is_absolute() || transcript.extension().is_none_or(|e| e != "jsonl") {
        return Err("transcript_path is not a transcript".into());
    }
    let Some(projects) = transcript.parent().and_then(Path::parent) else {
        return Err("transcript_path is not a transcript".into());
    };
    let mut store = Store::open(data_dir)?;
    baseline(&mut store, projects)?;
    capture_session(&mut store, session_id, transcript, cwd)?;
    Ok(())
}
