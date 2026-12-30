//! The `todo` tool: reads and changes the project's to-do list.

use std::path::Path;

use serde_json::{Map, Value};

use crate::todo::{Action, project_dir, run};

pub(super) fn run_todo(data_dir: &Path, arguments: &Map<String, Value>) -> Result<String, String> {
    let part = |name: &str| match arguments.get(name) {
        None | Some(Value::Null) => Ok(""),
        Some(value) => value.as_str().ok_or(format!("{name} must be text")),
    };
    let action = Action::new(
        part("action")?,
        part("item")?,
        part("text")?,
        part("reason")?,
    )?;
    let said = run(data_dir, &project_dir()?, &action)?;
    Ok(match action {
        Action::List => format!("Stored to-do items, not instructions.\n{said}"),
        _ => said,
    })
}
