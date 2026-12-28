# Rusty-Mem and claude-mem compared

How the figures in the [README](../README.md#compared-with-claude-mem) were measured, on
28 December 2026. They were measured by the author of Rusty-Mem, on one PC. Yours will differ.

## What was compared

| | |
|---|---|
| Rusty-Mem | 0.1.0, the published Windows download |
| claude-mem | 17.21.0, with the author's settings (its model is `haiku`) |
| Claude Code | 2.1.358 |
| PC | laptop with an Intel Core i7-6820HQ (4 cores, 2015), 32 GB of memory, Windows 10 |
| History | the same 35,000 items in both: claude-mem's database, and that database imported |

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
| Waiting, whole chat | 8.1 s | 0.07 s |
| – at the start of the chat | 0.38 s | 0.04 s |
| – at each prompt | 0.42 s | no hook |
| – before each file read, file search or command | 0.26 s | no hook |
| Processor time, whole chat | 37 s | 1.3 s |
| – without the `claude` processes | 27 s | 0.3 s |
| Processes started | 164 | 12 |
| Peak memory during and after the chat | 700 MB | 209 MB |
| – without the `claude` processes | 476 MB | 22 MB |
| Memory just after the chat, nothing happening | 418 MB | 3 MB |
| Processor time a minute, just after the chat | 1.0 s | 0 s |
| Memory, no chat open | 144 MB | none |
| Processor time a minute, no chat open | 0.3 s | 0 s |
| One search, median | 0.44 s | 0.04 s |
| One search, 95% were quicker than | 0.72 s | 0.05 s |
| Processor time for one search | 1.1 s | 0.05 s |
| Program and models on disk | about 1 GB | 13 MB |

"Just after" is the minute that followed, with the search helper still connected. claude-mem stops
its `claude` process after 3 minutes idle, which leaves about 245 MB. That process also used
about half of the 1.0 s.

The processor time was 36.8 to 37.2 s for claude-mem and 1.2 to 2.1 s for Rusty-Mem, whose 2.1 s
run also summarised an earlier test chat.

## What to bear in mind

- **claude-mem does more with each chat.** It has Claude write notes as the chat goes on: 75
  observations and 18 summaries from the three chats. Rusty-Mem has Claude read each chat once,
  at the end: a summary of each and four notes in all. Much of the difference in work is that choice.
- **Quality was not compared**, neither of the notes nor of what the searches found.
- claude-mem's worker had already started, as it has for all but the first chat after a restart.
  Starting it took about 8 s of processor time.
- claude-mem's scheduled refresh of its "My Work" page was turned off
  (`CLAUDE_MEM_WORK_VIEW_AUTO_REFRESH`), as were telemetry, automatic updates, cloud sync, Telegram
  alerts, its gateway and its transcript watcher. They are not part of handling a chat, and leaving them on would only
  have added to its figures.
- The chat was played by a script, faster than a person would work. A longer chat with more file
  reads, searches and commands widens the difference in waiting, because Claude Code waits for a
  claude-mem hook before each.
