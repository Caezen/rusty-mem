# How it works

The [README](../README.md) covers installing, what is stored and sent, and removal. The
reasons behind the choices are in the [design](superpowers/specs/2026-12-27-rusty-mem-design.md).

## Capture

Four hooks (`SessionStart`, `Stop`, `PreCompact`, `SessionEnd`) read what is new in Claude
Code's transcript. There is no hook on each tool call. Kept are prompts, replies (subagents'
too), shortened commands, the paths of files changed, and the names of other tools with any
path they were given. The output of tools is not kept. Chats that already exist at install are
not captured, nor is anything said while Rusty-Mem was uninstalled.

A project is told by its Claude Code memory folder, so subfolders and worktrees of one git
repo count as one project.

## What is left out

**Private text.** What is between `<private>` and `</private>`, in any case and with any
attributes or line breaks, becomes `[private]` before secrets are removed, text is cut to size,
or anything is stored. It applies to prompts (queued ones too), replies, commands, file paths,
what is given to the summary, what `remember` saves and what is imported. Tags may be nested. A
tag that is not closed hides to the end of that message, and so does a doubtful closing tag such
as `</private x>`; the prompt is then kept as `[private]` even if nothing else is left of it.
Escaped forms (`&lt;private&gt;`) and tags with zero-width or lookalike characters are not
recognised, and a literal `</private>` inside private text ends the hiding there. Text stored
before the update that added these tags stays as it was; `delete` removes it. It is still hidden
from what is given to a summary.
Tags are not told apart from text that only mentions them, in prose or code: too much is hidden
rather than too little. The blocks that Claude Code and editors are known to put at the start or
end of a prompt (`system-reminder`, `ide_opened_file`, `ide_selection`, `ide_diagnostics`) are
removed first and not stored, so that a file naming the tag does not hide what you typed. The
same names further into a prompt, and any other name, are kept as your own words. Claude reads private
text as usual, and if it repeats it without the tags, that is recorded. If the summary's reply
repeats the tags, what is between them is hidden before its lines, findings and notes are
stored, and a finding or note with nothing left to say is dropped. Memory notes are not
changed or filtered.

**Folders.** `exclude_projects` lists folders, each absolute or starting with `~`. A chat that
started in one, or below it, is not captured, summarised or told anything at its start, and
whatever a chat says while it is in one is left out. `*` stands for part of one name and `**`
for any number of folders (`~/clients/*`, `**/scratch`). On Windows case and the direction of
slashes do not matter, nor does case on macOS. A path through a link or junction also excludes
the folder it leads to; links below a `*` are not followed, so name those folders as they
are reached. Links are not followed for a folder on a network share or mapped network drive,
which is compared as it is written: list it in each form you open it by. The names of these three settings may be in any case, spaces around an
entry are ignored, and an entry may be at most 1,000 characters. `status` lists them, and says if
a listed folder on this PC is not there. It is the folder the chat is in that counts, so a git worktree of an
excluded repo that lies elsewhere needs its own entry.

What is left out is counted as read and noted as deleted, by its transcript ID and without its
text. Removing the exclusion later does not bring it back, nor does resuming the chat: only
what is said from then on is captured.

**Tools and commands.** `exclude_tools` names tools whose uses are not recorded, such as
`mcp__mail__*`. `exclude_commands` are patterns matched against the whole of a `Bash` or
`PowerShell` command, so `vault *` does not match `cd x && vault read`; use `*vault *` for
that. In both, `*` stands for anything and case is ignored. Claude may still mention in a reply
what such a tool or command did.

**Other memory tools.** Chats in `.claude-mem/observer-sessions`, wherever it is, or in
`observer-sessions` under `CLAUDE_MEM_DATA_DIR`, are claude-mem watching your chats. They are
always left out.

**Exclusions cannot take back** what was stored before them: it stays searchable until
`rusty-mem delete --excluded`, except that findings from an excluded folder are no longer
listed at the start of a chat. They do not apply to items imported from claude-mem, which do not
say which folder they came from, nor to memory notes already there. Claude's `remember` tool
refuses to write one for an excluded project; searching still works there.

**If `config.json` cannot be understood**, or one of these three is not a list of texts, has a
folder that is not absolute, or is misspelt (any other name starting `exclude`), what you meant
to exclude is not known. Then nothing is captured, summarised or shown at the start of a chat,
`remember` and `import` refuse, and `status` and the log say why. Once it is put right, what was
not excluded is captured from the transcripts, with summaries off too; summaries still only
catch up on chats of the last 7 days.

## Summaries

When a chat ends or is compacted, `claude -p` is run once, with your own login and no tools,
MCP servers, settings or saved session. A chat is skipped unless it changed a file, was asked
three things, ran 20 commands or had 10 KB of replies; once part of it has been summarised,
anything more that was asked counts. A new chat also picks up earlier chats that were never
summarised and have been idle for 30 minutes. `rusty-mem summarise` runs whatever is due.

A long chat is also summarised in parts while it is open, so that little is lost if it is never
closed properly. A part is due once what is new is worth a summary and either comes to 40 KB or
its oldest item is 15 minutes old. Parts of one chat are at least 10 minutes apart, unless 60 KB
is waiting. Two things look:

- `Stop`, after each reply.
- The MCP server, which runs as long as the chat does, for one very long reply with no `Stop`
  and for a chat left idle. Every 5 minutes it captures the transcripts changed in the last 10,
  and applies the same rule to them and to any chat active in the last day that has something
  unsummarised. When the chat closes it has one last look taken by a short process of its own,
  if the system lets it get that far. It does nothing while Claude Code's `settings.json`
  turns hooks off or no longer has Rusty-Mem's, or after `uninstall`. It reads only your user
  `settings.json`, not project or managed settings, so hooks turned off there do not stop it.

A chat waiting after a failure, and any chat during a pause, is left to wait. Later parts are
told what earlier ones said, so as not to repeat it. Each part has its own entry in the chat
file. Turning summaries back on does not send what was stored while they were off.
`"as_it_goes": false` in `config.json` leaves summaries to the end of a chat; any value but
`true` or `false` is reported and taken as `false`.

The process that does this outlives the chat for a short time: it takes up to ten chats that
are waiting, one after another, and exits.

The one call returns:

- a summary: a title, what was asked, what was done, what was learned and what comes next;
- up to three decisions or lessons;
- up to eight findings, often none: a bugfix, feature, refactor, change, discovery or security
  matter, each with a title, a short text and, if there are any, facts, tags (such as `gotcha`
  or `how-it-works`) and the changed files it is about.

It writes the summary to `chats-<year>-<month>-<PC>.md` and the `decision-*.md` or
`lesson-*.md` notes in the project's memory folder. Findings are kept only in the database, as
the memory folder is one you may sync; so they stay on the PC that made them. A reply over a
limit is cut to it, and a finding that cannot be used is left out by itself. One with a title
the chat already has is not stored again. Notes that Rusty-Mem did not write,
`MEMORY.md` and `todo.md` are never changed. Claude Code itself may create a `MEMORY.md` in a
memory folder that has notes and none.

`claude` is run with your environment as it is. `ANTHROPIC_API_KEY` is left alone because some
people sign in that way.

If `claude` cannot answer at all (not signed in, at its limit, not found), summaries pause for
10 minutes, then an hour, then 6 hours at a time, and nothing is given up. A chat that gets an
unusable reply is tried five times, and so is one that `claude` keeps refusing while it answers
others; `rusty-mem summarise --retry` tries those again. If a memory folder cannot be written,
the reply is kept and written later. Chats that were last active over 7 days ago, or while
summaries were off, are not caught up.

## Start of a chat

At most 6,000 characters for the current project: current decisions and lessons, then saved
notes, one line each; the summaries of the last five chats, the parts of one chat counting once; up to
five of the newest findings, one line each with the ID `get` takes; and up to five open `- [ ]`
items from the memory folder's `todo.md`, if it has one. When the summaries do not all fit, what
was learned is left out of them first, then things done, so that what is next is still said. The
findings give way to what the newest chat was asked and has next.

## Search

Claude has four tools: `search`, `get` for the full text of a result, `timeline` for what
happened around it, and `remember` to save something straight away. You can search too:

```
rusty-mem search <words> [--also <rewording>]... [--project <name>] [--kind <kind>]...
          [--file <path>] [--sort best|newest|oldest] [--since <date>] [--until <date>]
          [--limit <n>] [--offset <n>] [--json]
rusty-mem timeline <id>|<words> [--project <name>] [--kind <kind>]... [--before <n>]
          [--after <n>] [--json]
```

- `--kind` may be repeated, or given several kinds with commas.
- `--sort newest` or `oldest` puts the matches of the question in date order: everything holding
  one of its words, and the closest by meaning. Items with no date come last.
- `--offset` pages through the results, up to the 200th. The output says if there may be more.
- `--file` keeps what is about one file: the changes to it, the summaries of the chats that
  changed it and the findings that name it. Give its name or the end of its path (`search.rs`, `src/search.rs`), whole folder
  names only; the case of the letters A to Z and the direction of the slashes do not matter.
  Notes and imported history are not tied to files, so they are left out.
- `timeline` shows one item among its project's items before and after it, from every chat, in
  date order, five each side and at most 20. Give the item's ID, or words whose best match it is.
  Commands are left out unless asked for with `--kind`.

It searches captured chats, imported history and Claude Code's memory notes, **of every
project** unless `--project`, or the `project` argument of Claude's tool, names one. What
Claude finds becomes part of the chat it is in, and so goes to Anthropic, even if it came from
another project. No setting limits this, and Claude Code profiles share one database.

The notes are copied into the database when a search or `list` runs, and those of the current
project when a chat starts: every `*.md` file in every memory folder, hand-written ones
included, and in `extra_note_folders` and `autoMemoryDirectory`, except `MEMORY.md` and files
over 1 MB. It matches by
keyword and by meaning, with a small lookup-table [model](../assets/README.md) built into the
program.

## Saving something to remember

`remember` needs only the text. With no kind it writes `note-<slug>-<id>.md`; a decision or a
lesson writes `decision-*.md` or `lesson-*.md`, with why and how to apply it if given. The title
and description are taken from the first sentence when they are not given. Such notes are listed
at the start of a chat, and are replaced, edited and deleted in the same way.

## Looking after memories

```
rusty-mem list [--project <name>] [--kind <kind>]... [--file <path>] [--since <date>]
          [--until <date>] [--limit <n>] [--json]
rusty-mem show <id>... [--around <n>] [--json]
rusty-mem edit <id>
rusty-mem delete <id>... | --chat <session or record id> | --project <name>
          | --excluded [--yes] [--dry-run]
```

The IDs are those `search` and `list` print. These commands are for you; Claude is not offered
them. They only ever change files Rusty-Mem wrote, in a memory folder. `MEMORY.md`, `todo.md`
and notes without `source: rusty-mem` are shown but never changed.

`edit` opens a copy of a decision, lesson or saved note in `VISUAL`, `EDITOR`, or Notepad (`vi` elsewhere);
put quotes around a path with spaces if arguments follow it. An editor that returns at once
needs its waiting option, such as `code --wait`: if it is gone within three seconds with nothing
changed, the copy is kept and you are told where. Secrets are removed from what you save. If the
note changed meanwhile, say by sync, or cannot be saved, your copy is kept. If you break the
header, the note as it was is kept beside it as `<name>.md.original`.

`delete` shows what will go and asks first; `--yes` skips the question and is needed where
there is no terminal, and `--dry-run` only shows.

- An ID is a record, a summary (with its entry in the chat file and its findings), a finding, an imported item
  or a Rusty-Mem note (the file and the `.original` copies of it are removed). A chat file holds
  every chat of a month, so it is not deleted by ID.
- `--chat` is everything from one chat, its findings and what is said in it later included.
  Decisions and
  lessons noted in it are kept; delete those by their IDs.
- `--project` is everything the database holds for a project. Its Markdown notes are listed,
  not deleted. If several projects have the name, they are listed with their folders; give the
  key or a folder instead.

- `--excluded` is every stored chat that **started** in a folder that is now excluded,
  claude-mem's own included, as `--chat` would delete each. A chat that only went into such a
  folder later is not chosen: name it with `--chat`. Decisions and lessons noted in them are kept. Records
  of tools and commands excluded since are not picked out.

"Deleted." means everything listed has gone. If a file cannot be read or changed, a note
changed while the question waited, a memory folder set in settings is missing, or another
program is using the database, it says so and exits with 1; run the same command again. A chat
goes from the database whatever becomes of the files, and the files its entry may remain in are
named. A summary or note asked for by ID is kept while its file cannot be changed.

What is deleted stays deleted when transcripts are read again or claude-mem is imported again.
The list kept for this holds IDs and hashes, not text. The text is overwritten in Rusty-Mem's
database. It is still in Claude Code's own transcripts, and may be in a summary, finding or note made
from it, in synced copies of a note and in git history. `uninstall --delete-data` removes the
list with the rest of the data, so a later import would bring imported items back.

## Importing from claude-mem

```
rusty-mem import claude-mem [<file>]
```

claude-mem may stay running. Running the import again adds only what is new, so it does not add
concept tags or files to items already imported without them. Another PC's database can be
copied across and imported too. Imported items are not turned into notes.

## Profiles and settings

Each Claude Code profile (`CLAUDE_CONFIG_DIR`) is installed and uninstalled by itself and has
its own queue of summaries. The program and data are shared, and are kept while another profile
still has the hooks. A chat's notes go to the memory folder of the profile it was in, and a new
chat is told of that folder only. On Windows a running program cannot be deleted, so
`uninstall` moves it to the temporary folder.

Settings are in `config.json` in the data folder:

- `model`: `sonnet` unless set; `none` turns summaries off.
- `as_it_goes`: `false` stops long chats being summarised before they end.
- `claude_path`: where `claude` is, if it is not on the `PATH`.
- `machine_name`: what this PC is called in chat file names.
- `extra_note_folders`: other folders of Markdown notes to search, such as
  `["/absolute/path/to/notes"]`. A leading `~` means your home folder; relative paths are
  ignored with a warning.
- `exclude_projects`, `exclude_tools`, `exclude_commands`: see
  [what is left out](#what-is-left-out).

While `config.json` cannot be understood, nothing is captured or summarised; the log says why.
Claude Code's
`autoMemoryDirectory` setting is followed, and a note there belongs to the project named by
`metadata.project` in its header. A note that is a symbolic link is only read if it points at
a Markdown file.

`RUSTY_MEM_DATA_DIR` moves the data folder and `RUSTY_MEM_BIN_DIR` the installed program.
`RUSTY_MEM_PROJECTS_DIR` moves the projects folder, and `settings.json` is read from the folder
above it. To try it without touching your own notes, set the first and last to temporary
folders; `claude` keeps your login.
