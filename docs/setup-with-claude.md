# Setting up Rusty-Mem with Claude

**For people:** paste this into Claude Code, in the folder of a project you use:

> Set up Rusty-Mem for me. Download
> https://raw.githubusercontent.com/Caezen/rusty-mem/main/docs/setup-with-claude.md with curl,
> read all of it, and follow it.

Claude asks a few questions, shows you what it will change, and does it once you agree. You can
read the rest of this page first: it is what Claude is told. Use it again to add a computer or a
project. To keep notes on one computer only, the [install
command](https://github.com/Caezen/rusty-mem#install) is enough.

---

**For Claude:** the rest is for you. Your user asked you to follow it, but they decide: where it
says ask, ask, and change nothing before step 4 is agreed. If your own rules or permissions stop a
step, say so and give the user the command to run; do not look for a way round. Use plain words.
Say what happened as it happened, and never say a check passed that you did not run.

## 1. Look first

Change nothing yet. Find out:

- the system, and that `claude --version` is 2.1.139 or later;
- whether Rusty-Mem is installed: run `status`, at `%LOCALAPPDATA%\rusty-mem\bin\rusty-mem.exe` on
  Windows or `~/.local/bin/rusty-mem` elsewhere;
- which projects have notes: the folders `~/.claude/projects/*/memory` that hold `.md` files, and
  which of those are already links. Leave links as they are: the user has a set-up of their own.
  Ask before going on;
- whether `~/.claude/settings.json` sets `autoMemoryDirectory`. If so, all notes are already kept in
  that one folder and the links below would do nothing: tell the user, and ask before going on;
- whether `~/.claude-mem/claude-mem.db` exists;
- whether `git` and `gh` are there, and `gh auth status`.

If `CLAUDE_CONFIG_DIR` is set, use it wherever this page says `~/.claude`.

## 2. Ask

Use your question tool if you have one. Ask only what step 1 did not answer.

**Is this the first computer, or are you joining notes you already keep somewhere?** If joining,
ask where, and use the same choice and the same project names.

**Where should the notes be kept?**

| Choice | Good for | Know that |
|---|---|---|
| This computer only (recommended for one computer) | the simplest and most private | there is no copy elsewhere |
| A private GitHub repo (recommended for several) | several computers, with history | it needs a GitHub account; notes sync when a chat starts and ends |
| A synced folder: OneDrive, Dropbox, iCloud Drive | several computers, no GitHub | two computers changing one note at once can leave two copies |
| Another folder, such as a network drive | a set-up of their own | notes cannot be read or saved while it is away, and a drive that is slow to answer can hold up a chat |

Tell them, before they choose anything but the first:

- Only the Markdown notes (`.md` files) are shared: chat summaries, decisions, lessons and the
  notes Claude Code writes itself. The full text of chats, findings and the search database stay
  on each computer. **Never put the database in a synced folder or a repo**: it can be damaged.
- Whoever can read that place can read the notes. Known kinds of password and key are removed from
  what Rusty-Mem writes, but [not every kind](https://github.com/Caezen/rusty-mem#your-data), and
  Claude Code's own notes are not checked.
- For work, their employer or client may have rules about where notes may go.

**Which projects?** Offer those found in step 1 and the present one. Suggest a short name for
each, from its folder. A project has the same name on every computer, and **no two projects may
share a name**: their notes would be mixed. Names that differ only in capitals count as the same.
Suggest leaving out projects whose notes should not leave this computer.

**Should chats be summarised automatically?** Yes is the default: chat text, with known secrets
removed, is sent to Claude through their own account, which uses some of their allowance. No
(`install --model none`) keeps capture and search, but writes no summaries by itself.

**Any folders to leave out altogether?** Chats there are not recorded.

**Import claude-mem's history?** Only if it is there. Importing copies it; claude-mem itself is
not changed. If they will go on using both, suggest waiting, as later chats would show twice.

## 3. Show the plan

List every change with its real path: what is installed, which folders move and to where, which
files are edited, any repo that will be made. Say that each project's present notes folder is
kept beside the new link. Ask whether to go ahead.

## 4. Do it

Do only the parts that were chosen, in this order.

### Install

Use the [install command](https://github.com/Caezen/rusty-mem#install) for the system, unless
`status` already shows the latest version. For no summaries, then run `rusty-mem install --model
none`.

For folders to leave out, add `exclude_projects` to `config.json` in the data folder, the one that
holds the database `status` names:

```json
{ "exclude_projects": ["~/clients/acme"] }
```

Keep what the file already has. It must be strict JSON: while it cannot be read, nothing is
captured.

**This computer only:** go to step 5.

### The place

- **GitHub.** First computer: suggest the name `claude-notes` and make it with
  `gh repo create <name> --private --clone`, in `~/.claude`. Another computer: `gh repo clone` it
  to the same place. Then run `gh repo view <owner>/<name> --json visibility` and **stop unless it
  says `PRIVATE`**. If `gh` is missing or not signed in, the user must install it or run
  `gh auth login` themselves; never ask for a password or token. Another git host works too, if
  the repo is private, git can already sign in, and it answers over https (that is how the
  script checks it is private). In a new repo, before anything else is added, make a
  `.gitattributes` file with these two lines, so that git leaves line endings alone and two
  computers can both add to an index:

  ```
  * -text
  MEMORY.md merge=union
  ```

  Keep the clone out of OneDrive and the like: sync a folder one way, not two.
- **Synced folder.** Make a folder such as `Claude notes` inside it. Check that it is really
  being synced, and ask the user to set it to be always kept on this device: a file that is only
  online is slow or impossible to read.
- **Another folder.** Check that you can write a file there and delete it again.

### The scripts

Download `notes.ps1` (Windows) or `notes.sh` (macOS, Linux) to `~/.claude/rusty-mem/`, from
`https://raw.githubusercontent.com/Caezen/rusty-mem/main/setup/`. Read it before you run it. Use
it rather than commands of your own: it never overwrites a note, and keeps the old folder.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File "$HOME\.claude\rusty-mem\notes.ps1" link "<place>" "<name>" "<project folder>"
```

```sh
sh ~/.claude/rusty-mem/notes.sh link "<place>" "<name>" "<project folder>"
```

Run it for each project chosen. It puts that project's notes in `<place>/<name>` and makes Claude
Code's notes folder a link to it. If it reports notes that differed, show the user both and ask
which to keep: put that text under the original name, delete the other copy (its original is still
in the kept folder), and leave one line for the note in `MEMORY.md`. Claude Code's documentation
does not mention links here; they work, but if a later version stops following them, `unlink` puts
an ordinary folder back.

### Every note searchable

Rusty-Mem reads the notes of projects that have a folder in `~/.claude/projects` on this computer.
To search the others too, add each project folder in the place to `extra_note_folders` in
`config.json`, with the full path:

```json
{ "extra_note_folders": ["/full/path/to/place/project-one", "/full/path/to/place/project-two"] }
```

A folder's subfolders are not searched, so name each one.

### Syncing, for GitHub only

Run `notes.ps1 sync "<place>"` or `notes.sh sync "<place>"` once, and check that it succeeded. It
refuses to upload to a repo that anyone can read.

Then have it run when chats start and end. Copy `~/.claude/settings.json` first. In its `hooks`,
**add one entry to the end of the `SessionStart` list and one to the end of the `SessionEnd` list**.
Rusty-Mem has entries in both already: keep every entry that is there, and do not write either key
twice. Make a list only if it is missing. The same entry goes in both. On Windows, with the real
paths and `/` in them:

```json
{
  "hooks": [
    {
      "type": "command",
      "timeout": 45,
      "command": "powershell -NoProfile -ExecutionPolicy Bypass -File \"C:/Users/<user>/.claude/rusty-mem/notes.ps1\" sync \"<place>\" --quiet"
    }
  ]
}
```

On macOS and Linux the command is
`"sh \"/full/path/.claude/rusty-mem/notes.sh\" sync \"<place>\" --quiet"`.

Check that the file is still valid JSON and that every hook it had is still there. A chat is
summarised after it ends, so its summary goes up when the next chat starts.

If two computers change the same note, the later one to sync says `conflict in <files>` at the
start of each chat, and **nothing more from it is sent until that is settled**. Nothing is lost.
Tell the user this can happen, and that they can ask you to settle it:

1. run `git -C "<place>" pull --no-rebase --no-edit`, which stops at the conflict;
2. show them both versions of each note and write the one they want, without git's marks;
3. run `git -C "<place>" add -- "<note>"` for each of those notes, and only those: adding
   everything could publish other files. Then `git -C "<place>" commit --no-edit`, and `sync` again.

If git asks who you are, ask the user for the name and email to set in that repo.

### claude-mem's history

If chosen: `rusty-mem import claude-mem`.

## 5. Check it

Run these, and tell the user what each one showed:

1. `rusty-mem status` exits with 0.
2. For each linked project, a note in the place can be read through
   `~/.claude/projects/<project>/memory`.
3. `rusty-mem search` with a distinctive word from a note finds it. Take the word from a project
   that is not open here, if there is one.
4. GitHub: `git -C "<place>" status -sb` shows nothing waiting to be sent, and the repo is
   still private.

Then tell the user:

- to **restart open Claude chats**: until then they lack Rusty-Mem;
- where their notes are, and where the old folders were kept (`memory.before-link-...`); they can
  delete those when content;
- on another computer, to paste the same line and say they are joining;
- for a new project, to ask you to follow this page again for it.

## Undoing it

`notes.ps1 unlink "<project folder>"` or `notes.sh unlink "<project folder>"` turns the link back
into an ordinary folder with a copy of the notes. The place keeps its own. Do this for every
project before moving or deleting the place. Take the two hooks that run `notes.ps1` or `notes.sh`
out of `settings.json`, and the folders out of `config.json`. The place itself, any GitHub repo,
the scripts in `~/.claude/rusty-mem`, the `memory.before-link-...` folders and the copy of
`settings.json` stay until the user deletes them. Then, if wanted,
[uninstall](https://github.com/Caezen/rusty-mem#uninstall).