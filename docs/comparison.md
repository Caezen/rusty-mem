# Rusty-Mem and claude-mem compared

How the figures in the [README](../README.md#compared-with-claude-mem) were measured, on
30 December 2026. They were measured by the author of Rusty-Mem, on one PC. Yours will differ.

## What was compared

| | |
|---|---|
| Rusty-Mem | 0.2.0, built from its source just before release (its model is `sonnet`) |
| claude-mem | 18.0.1, with the author's settings (its model is `haiku`) |
| Claude Code | 2.1.358 |
| PC | laptop with an Intel Core i7-6820HQ (4 cores, 2015), 32 GB of memory, Windows 10 |
| History | the same 36,469 items in both: claude-mem's database, and that database imported |

## The test

A script played the same invented coding chat to each program: 6 prompts and 30 tool calls
(reads, edits, commands, searches and new files) over about 90 seconds. It ran each program's
own hooks with the input Claude Code gives them, and its own MCP server. Both programs made
their real calls to Claude. There were three runs of each, taken in turn, and the figures are
the middle one of the three, or the median of all the timings.

- **Waiting** is the time Claude Code would be held up. Hooks that run in the background are
  not counted.
- **Processor time** is that of every process the program started, including `claude` and ones
  that had already exited, from the start of the chat until all was quiet. It is read from a
  Windows job object.
- **Memory** is the working set of all those processes added together, read five times a second.
  Memory that processes share is counted once for each.
- **Search** is 10 questions asked three times through the MCP server, from asking to the reply.

## Results

| | claude-mem | Rusty-Mem |
|---|---|---|
| Waiting, whole chat | 7.8 s | 0.19 s |
| – at the start of the chat | 0.40 s | 0.04 s |
| – at each prompt | 0.42 s | no hook |
| – before each file read | 0.26 s | 0.02 s |
| – before each file search or command | 0.26 s | no hook |
| – at the end of the chat | runs in the background | 0.03 s |
| Processor time, whole chat | 36 s | 1.4 s |
| – without the `claude` processes | 27 s | 0.4 s |
| Processes started | 164 | 18 |
| Peak memory during and after the chat | 713 MB | 213 MB |
| – without the `claude` processes | 472 MB | 23 MB |
| Memory just after the chat, nothing happening | 427 MB | 3 MB |
| Processor time a minute, just after the chat | 0.6 s | 0 s |
| Memory, no chat open | 145 MB | none |
| Processor time a minute, no chat open | 0.3 s | 0 s |
| One search, median | 0.15 s | 0.04 s |
| One search, 95% were quicker than | 0.63 s | 0.06 s |
| Processor time for one search | 0.65 s | 0.05 s |
| Program and models on disk | about 1 GB | 13 MB |

"Just after" is the minute that followed, with the search helper still connected. claude-mem stops
its `claude` process after 3 minutes idle, which leaves about 245 MB. Rusty-Mem's helper first looks
at the transcripts after 5 minutes, and then settles at about 8 MB; that was measured separately.

The processor time was 35.5 to 36.3 s for claude-mem and 1.1 to 3.1 s for Rusty-Mem. Its 3.1 s
run was the first, which also made the daily backup of a 160 MB database, and in which the chat
waited 0.27 s in all.

## Compared with last time

On 28 December 2026 the same test was run with claude-mem 17.21.0 and Rusty-Mem 0.1.0.

- Rusty-Mem now has Claude Code wait before each file read, to say what earlier chats did to the
  file: 0.19 s of waiting for the chat, from 0.07 s, and 18 processes, from 12.
- claude-mem's searches were quicker, 0.15 s from 0.44 s, and took 0.65 s of processor time each,
  from 1.1 s. It also did less just after a chat, 0.6 s of processor time a minute from 1.0 s. Its
  waiting, processor time and memory for the chat itself hardly changed.

## What to bear in mind

- **claude-mem does more with each chat.** It has Claude write notes as the chat goes on: 67
  observations and 18 summaries from the three chats. Rusty-Mem has Claude read a chat this short
  once, at the end: a summary of each, three findings and one decision in all. Much of the
  difference in work is that choice.
- **Long chats are not measured here.** Rusty-Mem has Claude read those in parts while they go
  on, at least 10 minutes apart unless a lot is waiting. Each part is one more run of `claude`,
  of about the size of the one counted here.
- **Quality was not compared**, neither of the notes nor of what the searches found.
- claude-mem's worker had already started, as it has for all but the first chat after a restart.
  Starting it took about 8 s of processor time.
- claude-mem's scheduled refresh of its "My Work" page was turned off
  (`CLAUDE_MEM_WORK_VIEW_AUTO_REFRESH`), as were telemetry, automatic updates, cloud sync, Telegram
  alerts, its gateway and its transcript watcher. They are not part of handling a chat, and
  leaving them on would only have added to its figures.
- The chat was played by a script, faster than a person would work. A longer chat with more file
  reads, searches and commands widens the difference in waiting, because Claude Code waits for a
  claude-mem hook before each, and for Rusty-Mem only before a file read.

## What claude-mem has and Rusty-Mem does not

- Notes written after each step, and a web page to browse them.
- Codex, Cursor, OpenCode and other tools, and models other than Claude's.
- Sync between PCs, team sharing and hosted access.
- Search through code, and knowledge bases made from past work.
- Memories chosen for each prompt, and standing rules it reminds Claude of.
- Reports on usage and cost, alerts, and modes for other kinds of work.
