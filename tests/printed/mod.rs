//! What the tests of command output share.

// Each test program uses its own part of this.
#![allow(dead_code)]

use serde_json::{Value, json};

use crate::common::Home;

/// A home that has seen one hook, so that what is written next is captured.
pub fn started() -> Home {
    let home = Home::new();
    home.hook("Stop", "first");
    home
}

/// One assistant line with several calls: ID, tool and input.
pub fn calls(all: &[(&str, &str, Value)]) -> Value {
    let content: Vec<Value> = all
        .iter()
        .map(
            |(id, name, input)| json!({"type": "tool_use", "id": id, "name": name, "input": input}),
        )
        .collect();
    json!({"type": "assistant", "message": {"content": content}})
}

pub fn call(id: &str, name: &str, input: Value) -> Value {
    calls(&[(id, name, input)])
}

pub fn bash(id: &str, command: &str) -> Value {
    call(id, "Bash", json!({"command": command}))
}

/// The user line that carries results back.
pub fn results(all: &[(&str, Value)]) -> Value {
    let content: Vec<Value> = all
        .iter()
        .map(|(id, content)| json!({"type": "tool_result", "tool_use_id": id, "content": content}))
        .collect();
    json!({"type": "user", "message": {"content": content}})
}

pub fn result(id: &str, text: &str) -> Value {
    results(&[(id, json!(text))])
}

/// The lines of one command and what it printed.
pub fn ran(id: &str, command: &str, printed: &str) -> [Value; 2] {
    [bash(id, command), result(id, printed)]
}

pub fn column(home: &Home, sql: &str) -> Vec<String> {
    home.database()
        .prepare(sql)
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

pub fn outputs(home: &Home) -> Vec<String> {
    column(
        home,
        "SELECT text FROM records WHERE kind = 'output' ORDER BY id",
    )
}

/// What is stored of one command's output.
pub fn one(command: &str, printed: &str) -> Vec<String> {
    let home = started();
    home.chat("s1", &ran("t1", command, printed));
    outputs(&home)
}
