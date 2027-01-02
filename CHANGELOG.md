# Changes

## 0.3.1

- A chat that starts, or is compacted, while the database is busy is still given its start
  context. Before, it got none if the database stayed busy for 5 seconds.
- A chat's start is no longer held up by a long chat that is not stored yet: after about 3
  seconds the rest is left for later hooks.
- Hooks take the database's write lock far less often, and storing a long chat no longer holds it
  for seconds at a time. Storing a very large backlog takes about a fifth longer.
- No output is kept of more commands that print the environment: through `eval`, `iex`, `watch`,
  `find -exec`, `env -u`, `uv run` and the like, and Python, Node or Ruby code that does so when given
  as a heredoc, a here-string (bash or PowerShell), quoted over several lines, or with `environ`
  imported from `os`.
- A note Claude Code adds on the same line after saved long output is no longer stored with its wrapper.

## 0.3.0

- **A short extract of what `Bash`, `PowerShell`, `WebFetch` and `WebSearch` calls printed is
  now stored by default**, up to about 2,000 characters a call, with secrets removed by pattern.
  A command such as `cat file` puts part of that file in the database, and patterns cannot catch
  everything. `"command_output": false` in `config.json` turns it off.
- Of output over about 30,000 characters, only the start is kept.
- It can be searched (kind `output`). An ordinary search gives it every third place. Output is
  deleted with its command. It is not shown at the start of a chat or sent for summary. Earlier
  chats are not read again.

## 0.2.0

- Long chats are summarised in parts while they go on, not only when they end, so that a chat
  that is never closed properly loses little. `"as_it_goes": false` turns this off.
- A chat with no file changes is now summarised if it ran 20 commands or had 10 KB of replies.
  After updating, chats of the last 7 days that were skipped before may be summarised.
- Turning summaries back on no longer sends what was stored while they were off.
- A new chat counts the parts of one chat as one of its last five.
- Text between `<private>` and `</private>` is replaced by `[private]` before anything is
  stored or sent.
- `exclude_projects`, `exclude_tools` and `exclude_commands` in `config.json` leave folders,
  tools and commands out. Chats that claude-mem runs for itself are always left out.
- `remember` hides private text too, and neither it nor `import` writes where capture is off.
- What was stored before the update stays as it was; `delete` removes it.
- `system-reminder` and editor blocks at the start or end of a prompt are not stored as part of a prompt.
- `status` lists what is excluded.
- `delete --excluded` removes what is already stored from excluded folders.
- While `config.json` cannot be understood, nothing is captured, not only unsummarised.
- Search can be narrowed to a file or to several kinds and to a time, take rewordings of the
  question, be put in date order and be paged through.
- `timeline`, a command and a tool for Claude, shows what happened around one item.
- `remember` needs only the text, and can save a plain note as well as a decision or lesson.
- A summary now says what was asked, done and learned and what comes next.
- The same call also notes findings (bug fixes, discoveries and the like), which can be searched
  and are listed by title at the start of a chat. They are kept in the database only.
- Importing claude-mem's history keeps its concept tags and the files each item read. Running
  the import again does not fill these in for items already imported.
- When Claude reads a file that earlier chats changed, it is told of their findings and
  summaries. Run `rusty-mem install` to add the hook; `"file_history": false` turns it off.
- A to-do list for each project: the `todo` tool and command add, finish, park and drop items.
- The database is backed up once a day, keeping seven. `backup` makes and lists copies,
  `restore` puts one back without bringing back what was deleted since, and `delete --backups`
  removes them.
- The database is upgraded on first use, and 0.1.0 cannot open it afterwards. Restart open
  chats after updating.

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
