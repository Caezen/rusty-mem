# Rusty-Mem

A small memory tool for Claude Code, written in Rust.

**Under construction.** There are no downloads yet; it can be built from source and installed.

## What it will do

- Keep a note of what was done, decided and learnt in each chat.
- Show recent work, decisions and lessons at the start of a chat.
- Let Claude search past chats by meaning as well as by exact words.
- Run nothing in the background between chats.
- Remove secrets before anything is stored or sent. Scrubbing works by pattern, so it cannot catch everything.

## Install

```
cargo run --release -- install [--model <name|none>] [--dry-run]
```

`install` copies the program to `%LOCALAPPDATA%\rusty-mem\bin` on Windows or `~/.local/bin`
elsewhere (`RUSTY_MEM_BIN_DIR` overrides it), adds four hooks to Claude Code's
`settings.json` and registers an MCP server with `claude mcp add`. The rest of your settings
keeps its order, and a backup is made before the file is changed. Running it again updates an
older copy. Chats that already exist are not captured, nor is anything said while it was
uninstalled. It needs Claude Code 2.1.139 or later.

Each Claude Code profile is installed and uninstalled by itself. The program and data are
shared, and are kept while another profile still has the hooks. On Windows a running program
cannot be deleted, so `uninstall` moves it to the temporary folder.

`rusty-mem status [--json]` shows whether it is switched on and working, and exits with 1 if
something needs attention. `rusty-mem summarise --retry` tries again the chats that were
given up. `rusty-mem uninstall` takes out what `install` added and keeps your data;
`--delete-data` removes the database, log and settings too. Notes in memory folders are
always kept.

## Bringing in claude-mem's history

```
rusty-mem import claude-mem [<file>]
```

It copies observations, session summaries and prompts from claude-mem's database
(`~/.claude-mem/claude-mem.db` unless another is named) into Rusty-Mem's, with secrets removed,
so that they can be searched. claude-mem's database is only read, and claude-mem may stay
running. Running it again adds only what is new. Another PC's database can be copied across
and imported too. Imported items are not turned into notes.

Import is best done once, when switching over from claude-mem: a chat that both tools recorded
would otherwise appear twice.

Claude Code itself may create a `MEMORY.md` in a memory folder that has notes and none,
listing them, Rusty-Mem's included. Rusty-Mem never writes that file.

## Summaries

When a chat ends or is compacted, `claude -p` is run once, with your own login and no tools,
to summarise what is new. It writes the summary to `chats-<year>-<month>-<PC>.md` and up to
three `decision-*.md` or `lesson-*.md` notes in the project's memory folder. Notes that
Rusty-Mem did not write, `MEMORY.md` and `todo.md` are never changed. A new chat is then
started with the current decisions and lessons, the last five summaries and open to-do items.
`rusty-mem summarise` runs whatever is due.

Each summary is one model call, which comes out of your Claude usage allowance. `claude` is
run with your environment as it is, so if `ANTHROPIC_API_KEY` is set, `claude -p` may bill
that key instead. The variable is left alone because some people sign in that way.

If `claude` cannot answer at all (not signed in, at its limit, not found), summaries pause for
10 minutes, then an hour, then 6 hours at a time, and nothing is given up. A chat that gets an
unusable reply is tried five times, and so is one that `claude` keeps refusing while it answers
others. If a memory folder cannot be written, the reply is kept and written later. Chats that
were last active over 7 days ago, or while summaries were off, are not caught up. While
`config.json` cannot be read, nothing is summarised; the log says why.

Each Claude Code profile (`CLAUDE_CONFIG_DIR`) has its own queue. A chat's notes go to the
memory folder of the profile it was in, and a new chat is told of that folder only, even where
two profiles work in the same repo.

These can be set in `config.json`, described below:

- `model`: `sonnet` unless set; `none` turns summaries off.
- `claude_path`: where `claude` is, if it is not on the `PATH`.
- `machine_name`: what this PC is called in chat file names.

To try it without touching your own notes, set `RUSTY_MEM_DATA_DIR` and
`RUSTY_MEM_PROJECTS_DIR` to temporary folders; `claude` keeps your login, and
`settings.json` is read from the folder above the projects folder.

## Search

```
rusty-mem search <words> [--also <rewording>]... [--project <name>] [--kind <kind>]
          [--since <date>] [--until <date>] [--limit <n>] [--json]
```

It searches captured chats and Claude Code's memory notes. Notes are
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

`rusty-mem mcp` serves Claude Code as an MCP server: `search` and `get` for the same search,
and `remember` to save a decision or lesson straight away.

The search model is described in [assets/README.md](assets/README.md).

The design is in [docs/superpowers/specs](docs/superpowers/specs/2026-12-27-rusty-mem-design.md).

## Looking after memories

```
rusty-mem list [--project <name>] [--kind <kind>] [--since <date>] [--until <date>]
          [--limit <n>] [--json]
rusty-mem show <id>... [--around <n>] [--json]
rusty-mem edit <id>
rusty-mem delete <id>... | --chat <session or record id> | --project <name>
          [--yes] [--dry-run]
```

The IDs are those `search` and `list` print. These commands are for you; Claude is not offered
them. They only ever change files Rusty-Mem wrote, in a memory folder. `MEMORY.md`, `todo.md`
and notes without `source: rusty-mem` are shown but never changed.

`edit` opens a copy of a decision or lesson in `VISUAL`, `EDITOR`, or Notepad (`vi` elsewhere);
put quotes around a path with spaces if arguments follow it. An editor that returns at once
needs its waiting option, such as `code --wait`: if it is gone within three seconds with nothing
changed, the copy is kept and you are told where. Secrets are removed from what you save. If the
note changed meanwhile, say by sync, or cannot be saved, your copy is kept. If you break the
header, the note as it was is kept beside it as `<name>.md.original`.

`delete` shows what will go and asks first; `--yes` skips the question and is needed where
there is no terminal, and `--dry-run` only shows.

- An ID is a record, a summary (with its entry in the chat file), an imported item or a
  Rusty-Mem note (the file and the `.original` copies of it are removed). A chat file holds
  every chat of a month, so it is not deleted by ID.
- `--chat` is everything from one chat, including what is said in it later. Decisions and
  lessons noted in it are kept; delete those by their IDs.
- `--project` is everything the database holds for a project. Its Markdown notes are listed,
  not deleted. If several projects have the name, they are listed with their folders; give the
  key or a folder instead.

"Deleted." means everything listed has gone. If a file cannot be read or changed, a note
changed while the question waited, a memory folder set in settings is missing, or another
program is using the database, it says so and exits with 1; run the same command again. A chat
goes from the database whatever becomes of the files, and the files its entry may remain in are
named. A summary or note asked for by ID is kept while its file cannot be changed.

What is deleted stays deleted when transcripts are read again or claude-mem is imported again.
The list kept for this holds IDs and hashes, not text. The text is overwritten in Rusty-Mem's
database. It is still in Claude Code's own transcripts, and may be in a summary or note made
from it, in synced copies of a note and in git history. `uninstall --delete-data` removes the
list with the rest of the data, so a later import would bring imported items back.

## Licence

[MIT](LICENSE)
