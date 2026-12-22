# convoylens

Command-line companion of [ConvoyLens](https://github.com/juvenile454/convoylens), a local,
read-only monitor for your AI coding agents. It finds the session stores that agents such as
Claude Code, Codex, Gemini CLI, OpenCode and GitHub Copilot CLI already keep on disk and reports
what is there: sessions, token coverage, search locations and warnings.

Metadata only. No proxy, no API key, no network access. It keeps nothing on disk and does not change
any agent file.

## Install

```sh
cargo install convoylens --locked
```

You need Rust 1.95 or newer and a C compiler (SQLite is built from source).

## Use

```sh
convoylens                  # diagnostics: one row per agent
convoylens --json           # metadata-only JSON snapshot of all sessions
convoylens --bench          # scan timing, cold and warm
convoylens --home <dir>     # scan an isolated home instead of your own
```

The diagnostics show your home as `~` and other locations as labels. They can still contain project
names, file names and model IDs, and `--json` also contains session titles and working directories.
Review the output before you share it.

The desktop app with session tree, timeline and analytics, the list of all 13 supported agents and
the privacy specification are in the
[main repository](https://github.com/juvenile454/convoylens).

License: MIT
