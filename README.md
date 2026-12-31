# Rusty-Mem

A small memory for [Claude Code](https://code.claude.com), written in Rust. It keeps a note of
what was done, decided and learnt in your chats, shows the recent part when a new chat starts,
and lets Claude search the rest.

**This is an early version.** Tests cover it, but it has not been used in interactive chats over
long periods, and updating it while a chat is open has not been tried. On macOS and Linux it has
only been tested automatically.

Rusty-Mem is an independent project. It is not made or endorsed by Anthropic, or by the authors
of claude-mem.

## What it does

**Remembers**
- Records each chat in a database on your PC: what you asked, what Claude replied, which files
  were changed, which commands were run, and a short extract of what commands and web calls
  printed.
- Has Claude summarise each chat when it ends, and long chats in parts as they go, and saves
  decisions and lessons as Markdown notes in Claude Code's own memory folder. The same call
  notes findings, such as a bug and its cause, which stay in the database.
- Removes keys, passwords and tokens that match known patterns before anything is stored.
- Keeps a daily backup of the database, the newest seven of them.

**Recalls**
- Starts each new chat with the current decisions, lessons and saved notes, the last five
  summaries, the newest findings and open to-do items.
- Gives Claude tools to search past chats by meaning as well as by exact words, read a result in
  full, see what happened around it, and save something to remember straight away.
- Searches from the command line too, by project, kind, file and date, best match, newest or
  oldest first.
- When Claude reads a whole file, tells it which earlier chats changed it.
- Reads and changes the project's to-do list, `todo.md`: add, tick off, park and more.

**Stays in your control**
- Lists, shows, edits and deletes what is kept. What you delete stays deleted.
- Leaves out what you mark `<private>`, and the folders, tools and commands you exclude.
- Imports claude-mem's history, without changing it.
- Installs and uninstalls with one command, and `status` says whether it is working.

**Stays light**
- One program of about 13 MB. No Node, Bun or Python, and nothing to download later.
- Installs no service and leaves no resident process. When there is something to summarise, a
  short-lived process takes up to ten chats that are waiting, using your allowance, then exits.

## Compared with claude-mem

The same invented chat (6 prompts, 30 tool calls) was played to both, each with the same history
of 36,000 items, on one older Windows laptop:

| | claude-mem 18.0.1 | Rusty-Mem 0.2.0 |
|---|---|---|
| Time Claude Code is kept waiting, whole chat | 7.8 s | **0.19 s** |
| Processor time, whole chat | 36 s | **1.4 s** |
| Peak memory | 713 MB | **213 MB** |
| Memory just after a chat, nothing happening | 427 MB, 245 MB after 3 minutes | **3 MB**, about 8 MB after 5 minutes |
| Memory with no chat open | 145 MB | **none** |
| One search | 0.15 s | **0.04 s** |
| Program and models on disk | about 1 GB | **13 MB** |

Processor time and memory include the `claude` processes each one starts; claude-mem stops its
own after 3 minutes idle. **claude-mem does more
for its share**: it has Claude write notes after each thing it does, where Rusty-Mem has it read
a short chat like this one once, at the end, and a long one in parts. Once a day Rusty-Mem also
copies its database, which took about 2 s more of processor time. Quality was not compared.
These are our own measurements: [how they were made](docs/comparison.md).

| | claude-mem | Rusty-Mem |
|---|---|---|
| Captures | each tool call, as it happens | prompts, replies, commands with a short extract of their output, and files changed, after each reply |
| Notes written by Claude | throughout the chat | when the chat ends or is compacted, and in parts while a long one goes on |
| Where notes are kept | its database | Markdown files in Claude Code's memory folder, and its database |
| Search by words and by meaning | yes | yes |
| Timeline around an item, and what earlier chats did to a file | yes | yes |
| To-do lists | yes | yes, one for each project |
| Private text, and excluded projects, tools and commands | yes | yes |
| Backups of the database | yes | yes, daily |
| Removes secrets by pattern | yes | yes |
| Background service | yes | no |
| Needs | Node and Bun | nothing else |
| Sends usage statistics | on by default, can be turned off | never |
| Works with | Claude Code, Codex, Cursor, OpenCode and others | Claude Code only |
| Web page to browse memories | yes | no, command line only |
| Sync and team sharing | optional, sync is paid | notes only, through your own [private repo or synced folder](docs/setup-with-claude.md) |
| Code search, knowledge bases and other extras | yes | no |
| Licence | Apache 2.0 | MIT |

Choose claude-mem if you want the wider set of features, or use other tools as well as Claude
Code. Its side of this table is from its own documentation and versions 17.21.0 and 18.0.1, in
December 2026.

## Install

**Let Claude set it up**, if you want to choose where your notes are kept: on this computer, in a
private GitHub repo, or in a folder such as OneDrive or Dropbox that your computers share. Paste
this into Claude Code:

> Set up Rusty-Mem for me. Download
> https://raw.githubusercontent.com/Caezen/rusty-mem/main/docs/setup-with-claude.md with curl,
> read all of it, and follow it.

It asks before it changes anything. You can [read the guide](docs/setup-with-claude.md) first.
**Or install it yourself**, with notes kept on this computer:


You need Claude Code 2.1.139 or later, signed in. There are downloads for Windows (x64), macOS
(Apple silicon and Intel) and Linux (x86_64). Windows 10 is the one Windows it has been tried on.

Windows, in PowerShell, without administrator rights:

```powershell
irm https://github.com/Caezen/rusty-mem/releases/latest/download/install.ps1 | iex
```

macOS and Linux:

```sh
curl -fsSL https://github.com/Caezen/rusty-mem/releases/latest/download/install.sh | sh
```

With `wget`, use `wget -qO-` in place of `curl -fsSL`. You can open either script in a browser
and read it first. It downloads the release, compares it with the published checksum and runs
`rusty-mem install`, which:

- copies the program to `%LOCALAPPDATA%\rusty-mem\bin` on Windows, or `~/.local/bin`;
- adds five hooks to Claude Code's `settings.json`, after saving a copy of the file beside it:
  four that capture chats and one that runs before Claude reads a file;
- registers an MCP server named `rusty-mem` with Claude Code.

Run the same command again to update, then restart any open chats. There is no automatic update. Chats that already exist
when you install are not captured.

The program is **not added to your `PATH`** by the installer. Where this page says `rusty-mem`,
give the full path:

```powershell
& "$env:LOCALAPPDATA\rusty-mem\bin\rusty-mem.exe" status
```

```sh
~/.local/bin/rusty-mem status
```

`status` shows whether it is switched on and working, and exits with 1 if something needs
attention.

## Your data

**What is stored**, with secrets removed (see below):

- your prompts and Claude's replies (long ones shortened), subagents' replies included;
- commands (shortened), the paths of files changed, and the names of other tools used with any
  path they were given, such as a file read or a folder searched;
- **a short extract of what `Bash`, `PowerShell`, `WebFetch` and `WebSearch` calls printed**
  (see below);
- the folder each chat was in, the summaries and the findings;
- the text of the notes in Claude Code's memory folders, **for every project, including notes
  you wrote yourself**, and of notes in `extra_note_folders` and `autoMemoryDirectory`, copied
  so that they can be searched. `MEMORY.md` and files over 1 MB are left out;
- anything you import from claude-mem.

**Command output is stored by default.** For each call of those four tools, the command,
address or question and up to about 2,000 characters of what came back are kept: the start and
the end of longer output, or only the start of very long output (over about 30,000 characters),
which is all Claude Code puts in its transcript. **This means a command such as `cat file` puts part of that file in
the database**, and a command that lists customers or prints a configuration does the same with
those. Secrets that match known patterns are removed, but **patterns cannot catch everything**.
Nothing is kept where the command names a file such as `.env` or a private key, or prints
secrets by design, such as `env`, `printenv` or `gh auth token`; this goes by the words of the
command, so it can miss one. The output of other tools, such as file reads and MCP tools, is
not stored. To turn it off, put `"command_output": false` in
[`config.json`](docs/how-it-works.md#profiles-and-settings): commands are still recorded, and
what was stored before stays until you delete it. See
[command output](docs/how-it-works.md#command-output).

**Private text.** Put `<private>` and `</private>` around anything that is not to be kept. It
is replaced by `[private]` before anything is stored or sent for summary, in your prompts,
Claude's replies, commands and their output, what Claude saves with `remember` and imported items. A prompt that
is wholly between the two is not stored at all. A tag that is never closed hides the rest of
that message, and leaves `[private]` behind so that you can see it happened. **A tag you only
mention hides too**: a message that explains `<private>` in backticks is cut off at that point.

What this does not do: **Claude still reads private text**, and it is still in Claude Code's own
transcripts. If Claude repeats it in a reply, a command or a file name without the tags, that is
recorded. Only the tags as written count (not `&lt;private&gt;` or lookalike characters), and a
closing tag written inside private text ends it there. Memory notes, including ones Claude
writes with its own file tools, are copied as they are. Text stored before the update that added
these tags stays as it was; `rusty-mem delete` removes it.

**Excluding folders, tools and commands.** In `config.json` (see
[settings](docs/how-it-works.md#profiles-and-settings)):

```json
{
  "exclude_projects": ["~/clients/acme", "~/work/*/secret"],
  "exclude_tools": ["mcp__mail__*"],
  "exclude_commands": ["*password*", "vault *"]
}
```

A chat in an excluded folder, or below it, is not recorded or summarised, and is told nothing
when it starts. What was stored before you excluded it stays, and can still be searched, until
you run `rusty-mem delete --excluded`, which chooses chats by the folder they started in.
`remember` and `import` refuse where they should not write. `rusty-mem status` lists what is
excluded. Chats that claude-mem runs for itself are always left out.

**Where**: in a database on your PC, in `%LOCALAPPDATA%\rusty-mem`,
`~/Library/Application Support/rusty-mem` or `~/.local/share/rusty-mem`; and as notes in the
project's Claude Code memory folder, under `~/.claude/projects`. Neither is encrypted.

**Backups**: a copy of the database is made once a day, when a chat starts, in `backups` inside
that folder. The newest seven are kept. **Something you delete stays in the backups made before
until they age out**; `delete` says so, and `delete --backups` removes them at once. A restore
brings back what was stored in the backup: what was said or summarised since is not read
again, and nothing restored is sent to be summarised. See
[backups](docs/how-it-works.md#backups).

**What is sent to Anthropic.** Rusty-Mem itself makes no network connections. Text reaches
Anthropic through Claude Code, with your own login:

- To summarise a chat, up to 100 KB of what is new in it (prompts, replies, commands and files
  changed), with what earlier parts of it were summarised as, the titles of what they found and
  the names and descriptions of
  the decisions, lessons and notes already saved for the project, goes to the `sonnet` model. This
  happens when a chat ends or is compacted, and **while it is still open**: any chat open for
  over about 15 minutes with work in it is sent, in parts at least 10 minutes apart unless
  60 KB is waiting. **This uses your Claude usage allowance**, more for long
  chats than for short ones. If `ANTHROPIC_API_KEY` is set, `claude` may bill that key instead.
- A new chat is started with the project's decisions, lessons and saved notes, recent summaries,
  the titles of its newest findings and open items from its `todo.md`.
- When Claude reads a file that earlier chats changed, the dates and titles of up to five of
  their findings
  and summaries.
- What Claude finds by searching becomes part of that chat, command output included. Output is
  not sent to be summarised.

**Search covers every project** unless it is told to keep to one. A chat in one project can
bring in text from another, which then goes to Anthropic as part of that chat. There is no
setting that stops this. **If you must keep clients or employers apart, do not count on
Rusty-Mem to do it.** Separate Claude Code profiles do not help, because they share one
database.

**Summaries only at the end of a chat**: put `"as_it_goes": false` in
[`config.json`](docs/how-it-works.md#profiles-and-settings).

**Turning summaries off**: `rusty-mem install --model none`. Capture and search still work.
Nothing is then sent for summarising, and no summaries or notes are written by themselves.

**Secrets**: keys, tokens, passwords and private keys that match known patterns are replaced
with `[removed: <kind>]` before text is stored, sent or written to a note, and only the name is
kept of files such as `.env`. **Patterns cannot catch everything.** A secret written some other
way will be stored and may be sent. Claude Code's own transcripts are not changed.

You can browse, edit and delete what is kept: see
[looking after memories](docs/how-it-works.md#looking-after-memories).

## Between PCs

The [guided set-up](docs/setup-with-claude.md) can keep your notes in a private GitHub repo or a
synced folder, so that your PCs share them. The rest of this section is for doing it another way.

Notes are plain Markdown files in Claude Code's memory folder. Rusty-Mem does no syncing
itself, and the database stays on each PC. Claude Code names a memory folder after the
project's path, so if the project is at a different path on another PC, the two see each
other's notes only if your sync maps one folder to the other. Each PC writes its own file of
chat summaries, so two PCs do not write the same file.

## Coming from claude-mem

```
rusty-mem import claude-mem
```

It copies observations (with their concept tags and the files read and changed), session
summaries and prompts from `~/.claude-mem/claude-mem.db` (or a
file you name) so that they can be searched, with secrets removed. That database is only read.
Importing again adds only what is new: it does not add tags or files to items already imported.
It is best done once, when you switch over: a chat that both tools recorded appears twice.

## What it costs your PC

Measured on one older Windows laptop:

| | |
|---|---|
| Program | about 13 MB |
| Between chats | no service or resident process |
| Helper, while a chat is open | 3 MB of memory, 8 MB once it has captured, about 12 MB after many searches |
| Each hook | usually 20-60 ms; Claude Code waits for those at the start and end of a chat, when it is compacted and before a file is read |
| Search with 36,000 items | about 0.04 s |
| Importing 36,000 items from claude-mem | about 20 s, giving a database of about 160 MB |
| Backups | up to seven copies of the database: about 1.1 GB with one that size. `"backups"` in [`config.json`](docs/how-it-works.md#profiles-and-settings) sets how many |
| A summary | runs Claude Code briefly: about 5 s and 180 MB |

On 60 questions over one real history, the right note was in the top ten 80% of the time when
Claude added rewordings of the question, and 67% without. Your history will differ.

## Uninstall

```
rusty-mem uninstall
```

It removes the hooks, the MCP server and the program, and keeps your data.
`uninstall --delete-data` removes the database, its backups, log and settings too. Notes and
to-do lists in memory folders are always kept, as are the copies of `settings.json` made beside it. On Windows a program
that is still running is moved to the temporary folder, and may be left there.

## If something goes wrong

Start with `rusty-mem status`, which also shows the last lines of the log.

**Windows may warn about the program.** It is not code-signed, so SmartScreen or your antivirus
may warn about it or block it. Microsoft Defender flagged one development build as a threat,
which was a false positive. Do not take that on trust for the copy you have: check that its
checksum matches the one published with the release, and do not run it if it does not. If your
protection blocks a copy that does match, leave your protection as it is; you can
[report the false positive to Microsoft](https://www.microsoft.com/en-us/wdsi/filesubmission),
wait for the next release, or build from source.

**Checking a download yourself.** Each release has a `SHA256SUMS` file. Download it and the
archive for your system, then:

```powershell
(Get-FileHash rusty-mem-windows-x64.zip).Hash
Get-Content SHA256SUMS   # the same, apart from the case of the letters
```

```sh
sha256sum --check --ignore-missing SHA256SUMS      # Linux
shasum -a 256 --check --ignore-missing SHA256SUMS  # macOS
```

The checksum shows that the file arrived whole. It comes from the same place as the file, so it
is not proof of who built it. Releases also carry a build provenance attestation, which
`gh attestation verify <archive> --repo Caezen/rusty-mem` checks.

**Another version** than the latest, such as `v0.1.0`. On macOS and Linux, put the variable on
the `sh` side of the pipe, or the latest is installed. **An older version may not open a database
that a newer one has used**: 0.1.0 cannot open one from 0.2.0 or later.

```sh
curl -fsSL https://github.com/Caezen/rusty-mem/releases/latest/download/install.sh | RUSTY_MEM_VERSION=v0.1.0 sh
```

In PowerShell, set it first and clear it afterwards:

```powershell
$env:RUSTY_MEM_VERSION = 'v0.1.0'
irm https://github.com/Caezen/rusty-mem/releases/latest/download/install.ps1 | iex
Remove-Item Env:RUSTY_MEM_VERSION
```

## Build from source

You need a current stable [Rust](https://rustup.rs) and a C compiler, which builds SQLite.

```sh
git clone https://github.com/Caezen/rusty-mem
cd rusty-mem
cargo run --release --locked -- install
```

`install --dry-run` shows what would change without changing it.

## More

- [How it works](docs/how-it-works.md): summaries, search, commands and settings
- [How it was compared with claude-mem](docs/comparison.md)
- [Security](SECURITY.md), [changes](CHANGELOG.md), [third-party software](THIRD-PARTY.md)
- [MIT licence](LICENSE), copyright Caezen Ltd
