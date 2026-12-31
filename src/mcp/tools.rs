//! What Claude is told the tools are. Every chat carries it, so it is kept short.

use serde_json::{Value, json};

use super::read::{MAX_AROUND, MAX_IDS, MAX_KINDS, MAX_SPAN, SPAN};
use super::remember::{MAX_DESCRIPTION, MAX_PART, MAX_TITLE};
use crate::search::MAX_PAGE;
use crate::todo::MAX_ITEM;

pub(super) fn tools() -> Value {
    let text = |description: &str| json!({"type": "string", "description": description});
    let up_to = |limit: usize| json!({"type": "string", "maxLength": limit});
    let kinds = json!({"type": "array", "items": {"type": "string"}, "maxItems": MAX_KINDS,
        "description": "Only these kinds, such as prompt, reply, file_change, command, \
            output, decision, lesson, note, chats or summary; findings and imported history have \
            bugfix, feature, refactor, change, discovery and security."});
    let span = json!({"type": "integer", "minimum": 0, "maximum": MAX_SPAN,
        "description": format!("Items on this side; {SPAN} if left out.")});
    json!([
        {
            "name": "search",
            "description": "Search earlier chats and memory notes by keyword and by meaning. \
                Look here before saying that something is unknown. Always give two or three \
                rewordings that use the terms the notes probably use. Results are short; call \
                get with their IDs for the detail. kinds [\"output\"] searches only what commands \
                printed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": text("What to look for."),
                    "rewordings": {"type": "array", "items": {"type": "string"}, "maxItems": 3,
                        "description": "Up to three other ways of saying it, in likely terms."},
                    "project": text("Only this project, by name; all if left out."),
                    "kinds": kinds,
                    "file": text("Only about this file: its name or the end of its path."),
                    "sort": {"type": "string", "enum": ["best", "newest", "oldest"]},
                    "since": text("Earliest date, YYYY-MM-DD."),
                    "until": text("Latest date, YYYY-MM-DD."),
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50,
                        "description": "How many results; 10 if left out."},
                    "offset": {"type": "integer", "minimum": 0, "maximum": MAX_PAGE - 1,
                        "description": "Skip this many, for the next page."},
                },
                "required": ["query"],
            },
        },
        {
            "name": "get",
            "description": "The full text of search results, by their IDs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ids": {"type": "array", "items": {"type": "integer"}, "minItems": 1,
                        "maxItems": MAX_IDS},
                    "around": {"type": "integer", "minimum": 0, "maximum": MAX_AROUND,
                        "description": "Also show this many items before and after each, from \
                            the same chat."},
                },
                "required": ["ids"],
            },
        },
        {
            "name": "timeline",
            "description": "What happened in a project around one moment, across all its \
                chats, in date order. Give id or query.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "integer", "description": "A result to centre on."},
                    "query": text("Or centre on the best match for this."),
                    "project": text("The project the query is about."),
                    "kinds": {"type": "array", "items": {"type": "string"}, "maxItems": MAX_KINDS,
                        "description": "Only these kinds; all but command and output if left out."},
                    "before": span,
                    "after": span,
                },
            },
        },
        {
            "name": "remember",
            "description": "Save a memory note for this project. Use it when the user makes a \
                decision, corrects you or asks for something to be remembered. One fact per \
                call. Only body is needed. Never include secrets.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "body": up_to(MAX_PART),
                    "kind": {"type": "string", "enum": ["decision", "lesson", "note"],
                        "description": "note if left out."},
                    "title": up_to(MAX_TITLE),
                    "description": up_to(MAX_DESCRIPTION),
                    "why": up_to(MAX_PART),
                    "how_to_apply": up_to(MAX_PART),
                    "supersedes": text("Name of the earlier note this replaces."),
                },
                "required": ["body"],
            },
        },
        {
            "name": "todo",
            "description": "Read or change this project's to-do list (todo.md). Name an item \
                by its text or an unambiguous part. Parked items are waiting.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["list", "add", "done", "reopen",
                        "edit", "park", "unpark", "drop"]},
                    "item": text("Which item, for all but list and add."),
                    "text": up_to(MAX_ITEM),
                    "reason": up_to(MAX_ITEM),
                },
                "required": ["action"],
            },
        },
    ])
}
