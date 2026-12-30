# Changes

## Unreleased

- Long chats are summarised in parts while they go on, not only when they end, so that a chat
  that is never closed properly loses little. `"as_it_goes": false` turns this off.
- A chat with no file changes is now summarised if it ran 20 commands or had 10 KB of replies.
  After updating, chats of the last 7 days that were skipped before may be summarised.
- Turning summaries back on no longer sends what was stored while they were off.
- A new chat counts the parts of one chat as one of its last five.

## 0.1.0

The first release. It is an early version.

- Captures chats into a local database, with secrets removed by pattern.
- Summarises each chat with your own Claude login, into notes in Claude Code's memory folders.
- Starts new chats with recent decisions, lessons, summaries and to-do items.
- Searches by keyword and by meaning, from Claude Code or the command line.
- Lists, shows, edits and deletes what is kept.
- Imports claude-mem's history.
- Installs and uninstalls itself, with downloads for Windows, macOS and Linux.

Not tried: interactive chats over long periods, and updating while a chat is open. The Windows
program is not code-signed.
