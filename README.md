# Rusty-Mem

A small memory tool for Claude Code, written in Rust.

**Under construction. It cannot be installed yet.**

## What it will do

- Keep a note of what was done, decided and learnt in each chat.
- Show recent work, decisions and lessons at the start of a chat.
- Let Claude search past chats by meaning as well as by exact words.
- Run nothing in the background between chats.
- Remove secrets before anything is stored or sent. Scrubbing works by pattern, so it cannot catch everything.

The design is in [docs/superpowers/specs](docs/superpowers/specs/2026-12-27-rusty-mem-design.md).

## Licence

[MIT](LICENSE)
