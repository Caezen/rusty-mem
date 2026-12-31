# Rusty-Mem design

Status: approved 27 December 2026. Date: 27 December 2026.

Items marked **(call)** were chosen by the author of this document, not by the owner, and are open to correction.

## Intent

Rusty-Mem gives Claude Code a memory between chats: what was done, what was decided, and what not to do again. It is one small native program that uses almost nothing on the PC. It replaces the claude-mem plugin for its owner and is published so anyone can install it.

**Why:** claude-mem works, but keeps two background processes running. On the owner's older laptop they held about 850 MB of memory, and used nearly two CPU cores while building a search index. It also relies on bun, node and downloaded models. Load on the PC is the main concern. The cost of cloud model calls is not.

## Goals

1. Nothing runs in the background between chats.
2. Recent work, decisions and lessons are available at the start of each chat.
3. Past chats can be searched from inside Claude Code by meaning as well as by exact words.
4. Shared memories are stored as Claude Code's own memory notes, so an existing way of syncing them keeps working.
5. Existing claude-mem history can be imported without changing it.
6. Someone with only Claude Code can install it with one command, and remove it cleanly.
7. Secrets are removed before anything is stored or sent.

## Non-goals

- Neural network or language models running on the PC. The search model is a lookup table, not a neural network.
- A sync service, server, web page or dashboard.
- Tools other than Claude Code.
- A to-do system of its own. It changes the `todo.md` that is already there, and no other list.

## Anti-goals

It has failed, even if it works, if it slows a chat, leaves processes behind, adds noise to the start of each chat, causes sync conflicts between PCs, or puts private data in the public repo.

## Resource budget

Checked before the first release, on an older Windows 10 laptop:

| Item | Limit |
|---|---|
| Processes when no chat is open | 0 |
| Search helper, per open chat | under 30 MB, no CPU when idle |
| Hook run, 95th percentile | under 50 ms |
| Search over 50,000 records | under 100 ms |
| Summary runs at the same time | 1 per PC |
| Program size, including the search model | under 20 MB |
| Indexing 25,000 imported records | under 30 s, one core |

A trial summary call with a tiny input took 2.6 s, 0.8 s of CPU and 176 MB at peak, then exited. A real chat will take longer, mostly waiting on the network.

## Constraints

- Windows 10 first. macOS and Linux are built and tested in CI.
- A hook always exits 0 and prints nothing on failure. Errors go to a size-capped local log.
- claude-mem's data is opened read-only.
- Build output stays outside synced folders, through `CARGO_TARGET_DIR`.
- The repo contains no real memories, client names, machine names or addresses. Test data is invented.

## Approaches considered

**How activity becomes memory**

| Approach | Trade-off |
|---|---|
| A. No AI; Claude saves notes itself | Lightest, but depends on Claude remembering |
| **B. A, plus one cloud summary per chat (chosen; since extended to parts of long chats)** | One short process per chat; catches what was not saved |
| C. Condense throughout the chat | Most detail, but needs a background worker and creates noise |

The owner's priority is low load on the PC, not model cost, so B uses Sonnet by default **(call)**.

**How memory is shared**

| Approach | Trade-off |
|---|---|
| **Markdown notes in Claude Code's memory folder (chosen)** | Matches the owner's current storage; no new sync |
| One database on an always-on PC | Needs a server, and fails when that PC is off |
| Cloud database | Needs an account and holds private data elsewhere |

**How activity is captured**

| Approach | Trade-off |
|---|---|
| Hook on every tool call | Starts a process hundreds of times per chat |
| **Read Claude Code's transcript (chosen, call)** | One short run per reply; relies on the transcript format, so the reader must tolerate change |

**How search works**

Tested on 25,274 real notes. There were 60 searches, written by Sonnet to describe a known note in different words. The figure is how often that note was in the first ten results.

| Approach | Found | Cost on the PC |
|---|---|---|
| Keywords only | 58% | None |
| Keywords, with Claude adding rewordings | 75% | None |
| Keywords and a lookup-table model | 72% | About 1 s of CPU to index everything |
| **Keywords, lookup-table model and rewordings (chosen)** | **82%** | Same |

A small neural model (bge-small) would have taken about 46 minutes to index the same notes. It was tested on only 450 notes, where combining it with keywords found 97%, against 95% for the lookup-table model with keywords.

The test is small, and similar notes count as misses, so the figures compare approaches rather than predict real accuracy.

**Existing tools.** This comparison is from their READMEs; neither was tested.
- [Atlas](https://github.com/bloodfeast/atlas) is the closest: Rust, hooks, search, Markdown notes and a Windows download. It also includes a code index, output handling and a 35 MB embedding model.
- [Membrick](https://github.com/RooAGI/Membrick) needs no embeddings and records chats word for word, but keeps its store inside each project and includes a local server and dashboard.

Neither README describes per-chat summaries written as Claude Code memory notes, or a claude-mem import. Rusty-Mem is justified by being smaller and by fitting that storage.

## How it works

```
chat reply  -> Stop hook        -> read new transcript lines -> scrub -> local database
chat ends / compacts            -> queue a summary -> detached run -> Sonnet -> notes
long chat still open            -> the same, for what is new (Stop, or the MCP helper)
chat starts -> SessionStart hook -> print recent context; start any overdue summary
Claude asks -> MCP helper        -> search database and notes
```

### Program

One executable, `rusty-mem`, with these commands: `hook <event>`, `mcp`, `summarise`, `search`, `timeline`, `todo`, `backup`, `restore`, `import claude-mem <file>`, `install`, `uninstall`, `status`. Later: `list`, `show`, `edit`, `delete`.

- SQLite is compiled in through `rusqlite` with `bundled`, which includes FTS5.
- The MCP server is written by hand over stdin/stdout **(call)**. It needs only `initialize`, `ping`, `tools/list` and `tools/call`; the official SDK would bring in an async runtime.

### Capture

Hooks: `SessionStart`, `Stop`, `PreCompact`, `SessionEnd`. Nothing is captured per tool call. A fifth hook, `PreToolUse` on `Read`, only tells of a file's history (below).

`Stop` reads the transcript from the last saved byte offset, up to the last complete line. It keeps prompts, Claude's replies, tool names, file paths and shortened commands. It does not keep tool output. (Added 31 Dec 2026: it now keeps a short extract of what `Bash`, `PowerShell`, `WebFetch` and `WebSearch` calls printed, unless `command_output` is `false`; see [how it works](../../how-it-works.md#command-output).) Unknown line types are skipped. If the file is shorter than the saved offset, it is read again from the start, and records already stored are recognised by their transcript ID.

Subagents write their own transcripts beside the main one. `Stop` reads those too, each with its own offset, and records them under the parent chat. File changes made by subagents count as the chat's own.

On first install, existing transcripts are marked as already seen, so there is no burst of work.

### Summaries

- **When:** a chat ends or is compacted. `SessionStart` also picks up chats that have unsummarised activity and have been idle for 30 minutes, which covers crashes and chats left open. Chats with no file changes, fewer than three prompts, fewer than 20 commands and under 10 KB of replies are skipped; after a part, any new prompt counts **(call)**.
- **As it goes (added 29 December 2026):** an open chat also gets a part summary once what is new passes the same test and either comes to 40 KB or has waited 15 minutes, so that a chat whose window is killed has lost little. Parts are at least 10 minutes apart unless 60 KB is waiting. `Stop` checks this; so does the MCP helper, every 5 minutes, for one long turn with no `Stop` and for chats left idle, and once more as it closes, through a short process of its own. The helper does nothing while the hooks are off or removed. There is still no hook on each tool call and nothing runs between chats. A chat that is waiting out a failure or a pause is not queued again. Later parts are given what earlier ones said; at chat start the parts of one chat count as one. `"as_it_goes": false` turns this off.
- **How:** a detached process runs `claude -p` with the user's existing login, no tools, no MCP servers, no settings and no saved session. It receives up to 100 KB of condensed new activity, with the main chat taking priority over subagents, plus the names and descriptions of the project's existing notes. If there is more, it keeps the start and the most recent part.
- **Result (widened 30 December 2026):** JSON from the same single call: a title; what was asked (one line), done (one to six), learned and next (up to four each), lines of at most 300 characters; at most three decisions or lessons, each marked new or as replacing a named note; and at most eight findings, none being normal. A finding is a bugfix, feature, refactor, change, discovery or security matter, with a title (80 characters), a text (400), up to four facts and tags from a fixed list, and up to six of the changed files the model was shown. Limits are told to the model and applied here, not by the schema, so that going over one does not cost another call: what is over is cut, an unusable finding or note is left out by itself (a finding of no known kind counts as a discovery), what was learned holds only what no finding covers, and only a reply with no title or nothing done is refused. Replies saved by 0.1.0 are still read.
- **No loops:** the process sets `RUSTY_MEM_CHILD=1`, and every hook exits at once when that is set.
- **Failure:** the work stays queued and `status` shows it. If `claude` cannot answer at all (missing, signed out, at its limit), summaries pause for 10 minutes, an hour, then 6 hours at a time, and nothing is given up. A missing or unusable reply, or a timeout, counts against that chat, which is tried five times; so does an error for a chat that has had one before while other chats have been answered since. If a memory folder cannot be written, the saved reply is written later.
- **Limits on catching up:** the sweep leaves chats last active over 7 days ago, and those from while summaries were off. The baseline, sweep, pause and queue are kept for each projects folder, so one Claude Code profile is never summarised with another's login. Each chat keeps the path of its own profile's memory folder, used for its notes and its chat-start context, although search treats the repo as one project. While `config.json` cannot be understood, nothing is captured or summarised.
- **Setting:** `model = "sonnet"`; `"none"` turns summaries off.

Chat text is treated as data. The model has no tools, and its reply can only become scrubbed note text with a validated file name.

### Storage

**Local database**, one per PC, in the user's local application data folder: activity, summaries, imported history, the summary queue and an index of the notes. It is not synced. It uses WAL mode, a busy timeout and short `BEGIN IMMEDIATE` transactions.

**Shared notes**, in the project's Claude Code memory folder (`~/.claude/projects/<project>/memory/`, or `autoMemoryDirectory` when set):

| File | Contents |
|---|---|
| `decision-<slug>-<id>.md`, `lesson-<slug>-<id>.md` | One fact per file, with the reason and how to apply it |
| `note-<slug>-<id>.md` | One thing Claude was asked to remember that is neither |
| `chats-<year>-<month>-<machine>.md` | Short chat summaries, newest last; a new part starts at 200 KB |

Findings are not written here: many of them would flood a synced folder. They are kept in the local database only, saved in the same transaction as their summary, and searched, listed, shown and deleted like other items. Deleting a chat or a summary deletes its findings. A chat holds one finding of a title, and a finding deleted by itself is not saved again from that chat under the same title; titles are compared without case, surrounding space or final punctuation.

- Notes use Claude Code's existing header (`name`, `description`, `metadata.type`), plus `source: rusty-mem`. Decisions and notes are `project` and lessons are `feedback`.
- Notes sit directly in the folder, with no subfolders, so other tools that read the folder can find them.
- Each PC writes its own chat file, which avoids sync conflicts.
- The short random ID in each decision and lesson name stops two PCs creating the same file.
- Rusty-Mem never edits a decision or lesson automatically. A changed decision is a new note with `supersedes: <name>`, and superseded notes are left out at chat start and ranked lower in search. Only the owner's own `edit` and `delete` commands change existing notes.
- It never writes to `MEMORY.md` **(call)**. Two PCs adding lines there would cause sync conflicts, and Claude Code loads only its first 200 lines or 25 KB. Rusty-Mem lists its own notes at chat start instead.
- Notes it did not create are never changed. `todo.md` is changed only when asked (below).
- Files are written to a temporary file and then renamed.

If the project folder cannot be identified, the summary stays in the local database and `status` reports it.

### Project identity

A project is identified by its memory folder, after following any links. Subfolders and worktrees of one git repo therefore count as one project, as they do in Claude Code. In the database each project has its own internal ID and a list of aliases: its paths and folder name. Records point to the ID, so aliases can be corrected later without changing records.

Imported claude-mem project names are matched to an alias when exactly one fits. Otherwise they keep their original name as a separate project. Search covers all projects unless one is given.

### Start of a chat

At most 6,000 characters **(call)**, below Claude Code's 10,000 limit, for the current project:

1. Current decisions and lessons, then saved notes, newest first within each, one line each with the note's name. They get up to half the space. If some do not fit, a line says how many more can be searched.
2. The last five chat summaries, from any PC. If they do not all fit, what was learned is left out of them first, then things done, so that what is next is still said; the findings below give way to what the newest chat was asked and has next.
3. Up to five of the project's newest findings from this PC, one line each with their IDs.
4. Up to five open to-do items, if the memory folder has a `todo.md`. An open item is a top-level `- [ ]` line. Items with an indented `parked:` line beneath them are skipped. No file means no section.

### Search tools for Claude

- `search`: a question, up to three rewordings, and optional project, kinds, file and dates. Order is best (default), newest or oldest, and `offset` pages up to the 200th result. Returns short results with IDs, so full text is loaded only when needed. The tool description tells Claude to supply the rewordings.
- `get`: full text for chosen IDs, with neighbouring activity from the same chat when asked.
- `timeline`: around one item, given by ID or by a question, the project's items from every chat in date order; five each side, at most 20. Commands are left out unless asked for **(call)**.
- `remember`: saves a note straight away. Only the text is required. Kind (decision, lesson or note; a plain note if left out), title, description, why and how to apply are optional; title and description come from the first sentence **(call)**.

**Files.** A file is matched by the end of its path on whole segments, ignoring ASCII case and slash direction. What is about it is its change records, the summaries whose stretch of chat changed it and the findings that name it; in a file's history the findings come first. Indexes on the records' paths let the newest items for a full path be looked up directly.

**Pages.** The rankings are read 50 deep, and deeper only when a page needs it; what a deeper reading adds goes after what came before, so pages neither repeat nor skip. In date order the matches are every keyword match and the 50 closest by meaning for each wording **(call)**.

**Ranking.** Each wording is searched by keyword (FTS5) and by meaning. The result lists are merged by rank, then superseded notes are moved down. Recent items win only when results are otherwise close.

**Meaning.** The model is `potion-base-8M` (MIT), stored in 8-bit form and built into the program, so there is nothing to download or run separately. The 8-bit form adds about 7.6 MB and also found 82% in the test. Each record's vector takes 256 bytes in the local database, about 6.5 MB for 25,000 records. Vectors are written as records are saved and compared directly, so no vector extension is needed. The model's version is stored, and records are re-indexed if it changes.

Search covers the local database and the Markdown notes. Changed notes are re-indexed by modified time when a search runs. Extra note folders can be listed in the settings.

### To-do list

`todo` (tool and command) lists, adds, ticks off, reopens, edits, parks, unparks and drops items of the project's `todo.md`, in the format chat start already reads: top-level `- [ ]` and `- [x]`, with an indented `parked:` line under a parked item.

The file is hand-written, used by other tools and synced, so only the lines concerned change and every other byte is kept. An item is chosen by its exact text or an unambiguous part, among those the action can be done to; otherwise it is refused and the items listed **(call)**. Exact text never falls back to a longer item, and of identical items the first is used. Lines in ``` and ~~~ blocks are never items, and only a `parked:` line that is not further in than the item's earlier lines counts, here and at chat start. A new item goes after the last open one, or at the end **(call)**. Done does not remove a `parked:` line **(call)**. Writing goes through a temporary file and a rename; a lock in the data folder keeps this PC's processes apart, and a file changed since it was read is read again.

### File history

Before Claude reads a whole file, a `PreToolUse` hook adds at most five lines, newest first, 800 characters at most: the summaries of earlier chats that changed it, with their IDs. Claude Code waits for it, so the target is under 50 ms with 100,000 records.

- Only `additionalContext` is returned, never a permission decision (Claude Code 2.1.9 or later, [hooks](https://code.claude.com/docs/en/hooks#pretooluse-decision-control)).
- Only summaries are told: a change record by itself says nothing, and notes are not tied to files **(call)**.
- Only the file's newest 300 changes are looked back over **(call)**: reading all 2,000 of a much-changed file took the hook past its target.
- Passed over: secret files, files outside the chat's folder and every known project, reads with an `offset`, subagents, and `RUSTY_MEM_CHILD`.
- A file is told once per chat, and again after a compaction, remembered in the database by a hash of its path for 30 days **(call)**.
- The database is never migrated or created here, and is waited for at most 50 ms. Any failure is silence.
- `file_history: false` in `config.json` turns it off.

### Backups

A copy a day, made at a chat start by a detached process, with `VACUUM INTO` to a temporary name, checked, then renamed. The newest `backups` (default 7, `0` off) are kept, private like the database, and none is made with under twice the database's size free.

A restore brings back what was stored, and nothing is read from a transcript or sent to a model again because of it. So `restore` prepares the chosen backup apart, applies every deletion recorded in the present database and in the other backups (those named by number only from a copy of the same database, told by a random ID in `meta`), carries over the numbers already used so that none is used twice, takes from the present database how far transcripts are read and what is off (where it cannot be read, transcripts count as read), counts every restored chat as summarised up to its newest record with no job waiting and no reply left to write, so that a chat waiting when the backup was made gets no summary, drops summaries made since the backup with the rest of what is newer, keeps the present database as a further backup, and then copies the result in with SQLite's backup API in one step, so that processes holding the database open see it. `delete` says that older backups still hold the item and takes `--backups` to remove them; `uninstall --delete-data` removes them.

### Private text and exclusions (added 30 December 2026)

- What is between `<private>` and `</private>` becomes `[private]` before scrubbing, cutting to size and storing, and before it is given to a summary. An unclosed tag hides to the end of the text and leaves `[private]` stored, and a tag only mentioned hides too. Known `system-reminder` and editor blocks at the ends of a prompt are taken out first **(call)**. `remember` follows the same rules. What was stored before stays as it was, and `delete` removes it.
- `config.json` may list `exclude_projects` (folders, with `*` and `**`), `exclude_tools` and `exclude_commands`. Chats that claude-mem runs for itself are always excluded **(call)**.
- An excluded chat's lines are counted as read and their transcript IDs noted as deleted, so that removing the exclusion, or resuming the chat, does not bring them back **(call)**.
- If `config.json` or one of those lists cannot be understood, nothing is captured, summarised or shown at chat start until it can **(call)**. Transcripts are left unread meanwhile, `remember` and `import` refuse, and the capture sweep runs afterwards even with summaries off.
- `delete --excluded` removes what was stored from folders excluded since.
- `todo` follows `remember`: private text is left out of what it writes, and it changes nothing in an excluded folder or while what is excluded is not known. File history tells nothing to such a chat, and nothing about chats from folders excluded since. No backup is pruned while the settings cannot be understood.

### Secret scrubbing

Applied before text is stored, sent for summary or written to a note. It covers private key blocks, known API key and token formats, JWTs, authorisation headers, passwords in URLs and connection strings, and values assigned to names such as `password`, `secret`, `token` or `api_key`. Each becomes `[removed: <kind>]`. Activity on secret files such as `.env` and `*.pem` keeps the file name only.

Scrubbing by pattern cannot catch everything, and the README will say so.

### Import from claude-mem

`rusty-mem import claude-mem <file>` opens the database read-only and copies observations (with their concept tags and files read and changed), session summaries and prompts into the local database, scrubbing each one. Records are keyed by source database and original ID, so running it again adds nothing twice. Copying another PC's database across and importing it brings in that history too. Importing again adds only new items, so it does not add concept tags or files to items already imported without them.

Imported items are searchable but are not turned into notes, which would flood the memory folder. The command reports counts read, imported and skipped.

### Install and removal

- A PowerShell or shell one-liner downloads the release for the platform and checks its checksum.
- `rusty-mem install` backs up `settings.json`, adds the hooks by absolute path without a shell, and registers the MCP server for the user. It is safe to re-run.
- `rusty-mem uninstall` removes only what it added. It keeps memories unless `--delete-data` is given, and even then keeps the shared notes.
- There is no automatic update **(call)**. Re-running the installer updates it, moving a running Windows executable aside first.
- A Claude Code plugin was rejected for now because no documented way was found to choose a program per operating system.
- Windows downloads are unsigned at first, so Windows may show a warning. The README will explain this.

## Testing

- Unit tests: scrubbing, transcript reading (partial lines, unknown types, truncation), subagent transcripts, note writing, superseded notes, project matching, import, and a search quality check on invented notes that fails if results get worse.
- Integration tests run the real program against a temporary home folder and a fake `claude` command. They cover simultaneous hooks, a failed summary, re-running import and install followed by uninstall.
- `RUSTY_MEM_DATA_DIR` moves Rusty-Mem's data, and `RUSTY_MEM_PROJECTS_DIR` moves the projects folder it reads and writes notes in (`settings.json` is read from the folder above it). Together they allow a trial with the real `claude` login that touches no real notes.
- CI runs format, lint and tests on Windows, macOS and Linux.
- The resource budget is measured on a real laptop before release.

**Detached process on Windows (tested 27 December 2026, Claude Code 2.1.358).** A process started from a `SessionEnd` hook, detached, in its own process group and breaking away from the job where allowed, outlived `claude -p`. In three runs it finished about 4 s after Claude Code had exited, and Claude Code did not wait for it. The hook's own input and output handles must not be passed on to the child, or the caller waits for it. Not tested: an interactive chat, or closing its terminal window. If the process does not survive there, the summary runs at the next chat start, which already exists as the fallback.

## Delivery

| PR | Contents |
|---|---|
| 1 | Project skeleton, CI, detached-process test, database, scrubbing, transcript capture |
| 2 | Keyword and meaning search, note indexing, MCP server |
| 3 | Summaries, note writing, start-of-chat context |
| 4 | Install, uninstall, status, claude-mem import. **First usable version; run beside claude-mem** |
| 5 | Installers, release builds, README, privacy check. **Repo becomes public** |
| 6 | Browse, edit and delete commands |

The repo is `Caezen/rusty-mem`, MIT licensed, private until PR 5. Before it becomes public, the full git history is checked for secrets and personal data. claude-mem is switched off only when the owner is satisfied after using both.

## Left to the builder

Database schema, module layout, exact scrubbing patterns, summary wording, crate choices beyond those named, and release tooling (cargo-dist is maintained and suits this).
