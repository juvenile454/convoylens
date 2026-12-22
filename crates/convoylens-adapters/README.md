# convoylens-adapters

Internal adapter library of [ConvoyLens](https://github.com/juvenile454/convoylens), a local,
read-only monitor for AI coding agents. Each adapter reads the session metadata that one agent
(Claude Code, Codex, Gemini CLI and others) already keeps on disk. Prompts, message bodies and
credentials are never retained.

**Not a stable API.** This crate is published so that the
[`convoylens`](https://crates.io/crates/convoylens) command-line tool can be installed from
crates.io. Any release can change or remove any item without a major version bump. If you want to
build on it, pin an exact version.

License: MIT
