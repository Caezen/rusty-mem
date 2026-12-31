# Security

## Reporting a problem

Please report it privately: on [the repository](https://github.com/Caezen/rusty-mem), open the
**Security** tab and choose **Report a vulnerability**. Do not open a public issue, and leave
real keys, passwords and private chats out of the report; an invented example is enough.

Only the latest release is fixed. This is a small project, so no reply time is promised.

## What it does and does not protect

- Secret removal works by pattern and cannot catch everything. A pattern it misses is worth
  reporting.
- An extract of what commands and web calls printed is stored by default, so part of a file or
  of data that a command prints can be in the database. Commands that name secret files or print
  secrets by design are passed over, but this too goes by pattern. `"command_output": false` in
  `config.json` turns it off.
- The database, log and notes are not encrypted. Anyone who can read your files can read them.
- Downloads are not code-signed. The checksum in a release shows that a file arrived whole, not
  who built it; the build provenance attestation shows that.
