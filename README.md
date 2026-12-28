# Rusty-Mem

A small memory tool for Claude Code, written in Rust.

**Under construction. It cannot be installed yet.**

## What it will do

- Keep a note of what was done, decided and learnt in each chat.
- Show recent work, decisions and lessons at the start of a chat.
- Let Claude search past chats by meaning as well as by exact words.
- Run nothing in the background between chats.
- Remove secrets before anything is stored or sent. Scrubbing works by pattern, so it cannot catch everything.

## Search

```
rusty-mem search <words> [--also <rewording>]... [--project <name>] [--kind <kind>]
          [--since <date>] [--until <date>] [--limit <n>] [--json]
```

It searches captured chats and Claude Code's memory notes, which it only reads. Notes are
looked for in `projects/*/memory` under `~/.claude`, or under `CLAUDE_CONFIG_DIR` if that is set.
Other folders of Markdown notes can be listed in `config.json` in the data folder:

```json
{ "extra_note_folders": ["/absolute/path/to/notes"] }
```

A leading `~` means your home folder; relative paths are ignored with a warning. Claude
Code's `autoMemoryDirectory` setting is read too, and a note there belongs to the project
named by `metadata.project` in its header. A note that is a symbolic link is only read if it
points at a Markdown file.

The data folder is `%LOCALAPPDATA%\rusty-mem` on Windows, `~/Library/Application Support/rusty-mem`
on macOS and `~/.local/share/rusty-mem` on Linux. `RUSTY_MEM_DATA_DIR` overrides it.

`rusty-mem mcp` serves the same search to Claude Code as an MCP server, with a `search` and a
`get` tool.

The search model is described in [assets/README.md](assets/README.md).

The design is in [docs/superpowers/specs](docs/superpowers/specs/2026-12-27-rusty-mem-design.md).

## Licence

[MIT](LICENSE)
