# Changelog

All notable changes to ConvoyLens will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-12-22

First public release.

ConvoyLens is a local, read-only desktop monitor for AI coding agents and harnesses. It shows
sessions, nested subagents, continuation chains, cron runs, context window pressure, token
breakdowns and costs.

### Monitoring & adapters

- **13 built-in adapters:** Hermes, Codex CLI, Claude Code, Grok Build, T3 Code, OpenCode, Gemini
  CLI, Cursor, Cline, Roo Code, Aider, GitHub Copilot CLI and Antigravity. Each adapter reports
  whether it found data and how many fields it could fill.
- **Honest accounting:** missing values stay `None` instead of `0`. Input tokens include cache
  reads and writes. A session's totals never include child sessions. Subtree sums are reported
  separately.
- **Session tree:** iterative tree builder with cycle breaking, continuation-chain collapsing,
  cron bundling, a pinned running group and deterministic sorting. Cross-source `wraps` links
  connect related sessions across agents.
- **Usage and cost:** cache-split token breakdown, live burn rate, 24-hour and 14-day series, a
  7×24 activity heatmap, recorded costs (deduplicated per tree) and optional OpenRouter
  comparison estimates computed with exact decimal arithmetic.
- **Liveness:** a status is set to active only on positive evidence. Linux uses open file
  descriptors and `/proc` PID and start-time checks. macOS and Windows use `sysinfo` with
  timestamp heuristics and have no open-file detection.
- **Performance:** parallel scan with Rayon, a persistent incremental SQLite metadata cache
  (`cache.db`) and a debounced, write-only file watcher.

### Search locations & platforms

- **Search locations per operating system.** Each adapter lists its default locations for
  Linux, macOS and Windows, for example Hermes in `%LOCALAPPDATA%\hermes`, Gemini CLI's macOS
  sandbox folder, OpenCode in `~/.local/share/opencode` on every system, and for Cline and Roo
  Code the editor folders of `Code - Insiders`, `Code - OSS`, `VSCodium - Insiders`, the Flatpak
  folders and the remote-server folders (`~/.vscode-server` and others). Windows and macOS paths
  are covered by unit tests that simulate those systems and by the test suite on GitHub's macOS
  and Windows runners; the app itself is not yet tested there.
- **Agent environment variables** are honored, in addition to the defaults:
  `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `CODEX_SQLITE_HOME`, `GROK_HOME`, `HERMES_HOME`,
  `T3CODE_HOME`, `COPILOT_HOME`, `GEMINI_CLI_HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`,
  `XDG_STATE_HOME` (read and validated, currently selects no location), `OPENCODE_DB`,
  `AIDER_ANALYTICS_LOG` and the Cline v4 variables `CLINE_DIR`, `CLINE_DATA_DIR`,
  `CLINE_SESSION_DATA_DIR`, `CLINE_DB_DATA_DIR`. Invalid values are ignored with a warning that
  names only the variable.
- **Custom locations:** **Sources → Add location…** adds an agent folder or file that ConvoyLens
  does not find on its own (for example when an app started from the macOS Finder does not see
  your shell variables). Up to 8 per agent, stored in `settings.json`, validated on every start.
  If one overlaps the data directory, the desktop app starts in memory mode and persists nothing.
- **Sources shows where ConvoyLens looked:** every search location with its origin and status,
  and every store found with its format status (recognized, empty, unknown format, unreadable,
  rejected). A store in an unknown format produces one warning instead of silently showing
  nothing. The status bar counts source issues.
- **Agent formats:** Codex compressed rollouts (`.jsonl.zst`), `archived_sessions/` and
  versioned `state_<N>.sqlite`; T3 Code `statev2.sqlite` (0.1.0 and later) with token
  usage and parent threads; OpenCode 2.x `session_v2` and channel databases
  (`opencode-<channel>.db`); Gemini CLI
  JSONL sessions (0.39 and later) and subagent sessions; Cursor 3.x composer indexes
  (experimental); Cline v4 sessions and `sessions.db`; the Antigravity CLI and IDE data folders;
  GitHub Copilot CLI per-model metrics from `session.shutdown`; Hermes profiles.
- **Linux:** ConvoyLens sets `WEBKIT_DISABLE_DMABUF_RENDERER=1` at startup unless you set it
  yourself, to avoid blank windows on some NVIDIA/Wayland systems. `CONVOYLENS_KEEP_DMABUF=1`
  keeps WebKitGTK's default.

### Privacy & security

- **Typed allowlists:** adapters deserialize local stores into structs that hold metadata and
  numeric counters only. Prompts, message bodies, system prompts and credentials are never
  retained, stored, cached or exported.
- **Read-only SQLite:** databases open with `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`
  (plus `SQLITE_OPEN_NOFOLLOW` on Unix) and `PRAGMA query_only = ON`. A WAL database whose `-wal`
  is absent or empty and that has no existing `-wal`/`-shm` pair opens with
  `mode=ro&immutable=1`, so no `-wal` or `-shm` file is created in an agent's directory. With an
  existing pair, SQLite records a reader mark in the existing `-shm` file; the `.db` and `-wal`
  files stay unchanged. A failed regular open falls back to `immutable=1` only if neither the
  `-wal` nor the rollback journal is non-empty. A non-empty `-wal` without `-shm` is refused with
  a warning, and so are databases or sidecars with more than one hard link (Unix). SQLite errors
  appear only as a fixed category, never as SQLite's own error text.
- **SQLite read guard:** reads through views, triggers, generated columns and virtual tables are
  refused, so a crafted schema cannot turn an allowed column into prompt text. A view or virtual
  table under an expected table name marks the store as an unknown format.
- **File admission:** every agent file is opened through one module that accepts only regular
  files and refuses links and reparse points below an agent location. Adapters do not look for
  files outside their documented formats, and a central denylist of credential, configuration
  and conversation file names is refused for every location, including files you select
  yourself; variable and custom roots inside a denylisted folder are refused too. No agent
  configuration file is read.
- **No network paths on Windows:** UNC, device and drive-less paths from variables, custom
  locations, `CONVOYLENS_HOME`, `CONVOYLENS_DATA_DIR` and export targets are refused before any
  file system access. Linux and macOS have no such syntax; mounted shares and local links to
  shares can still cause network traffic.
- **Own data files:** `settings.json` and the price catalog are read only as regular files that
  are not symbolic links, within a size limit.
- **Bounded process checks:** liveness compares only the process name, the executable basename
  and a bounded entrypoint prefix of at most 256 bytes (`argv[0]`, a non-option `argv[1]` without
  whitespace, or the module after `-m`). No argument text is kept; a positional first argument
  can be mistaken for an entrypoint.
- **Single data directory:** all writes go through `convoylens_core::paths`. The default is the OS
  local data directory (`convoylens`). `CONVOYLENS_DATA_DIR` and `CONVOYLENS_HOME` are validated. With an unsafe
  override, or when the directory overlaps an agent location, the desktop app persists no settings,
  cache or price catalog and keeps that state in memory; `convoylens` stops with an error.
- **Safe cache:** `cache.db` is stamped with SQLite `application_id` `CLC1`. It is deleted or
  rebuilt only when it is positively identified as a ConvoyLens cache whose version is not
  newer. Foreign databases, foreign non-SQLite files, symlinks and `CLC1`-stamped caches whose
  version is newer or cannot be determined, also corrupt ones, are never deleted; ConvoyLens
  then uses an in-memory cache.
- **Guarded export:** the native save dialog opens in the Rust backend. The webview has no
  `dialog:allow-save` permission. Export refuses a destination or immediate parent folder that is
  a symbolic link, monitored agent directories and the data directory, writes atomically with
  mode `0o600` on Unix and escapes spreadsheet formulas in CSV.
- **Minimal network:** one optional, user-triggered request to
  `https://openrouter.ai/api/v1/models` (HTTPS only, no redirects, 20 s timeout, 8 MB limit).
- **Sanitized diagnostics:** a custom panic hook prints only `file:line:column` with the home
  path redacted. Adapter panics become fixed generic warnings. The doctor report, UI warnings,
  source health details and `convoylens --json` show home paths as `~` and search locations
  outside the home as an origin label such as `<outside home: CODEX_HOME>`. The doctor report
  also covers a Windows home in WSL notation; `--json` also contains session metadata such as
  working directories, where other paths stay unredacted.
- **WebView hardening:** the window runs with `"incognito": true` under a restrictive Content
  Security Policy (`connect-src` limited to the app and Tauri IPC), and the frontend uses no
  `localStorage` or `IndexedDB`.
- **Privacy tests** cover all 13 adapters with synthetic fixtures: content canaries in
  representative forbidden fields and files, checked in the snapshot, warnings, doctor report,
  CLI JSON and `cache.db` with its WAL (cold and warm); path canaries, with export checks in
  selected tests; a SQLite access recorder that checks the tables and columns adapters read from
  the fixtures; WAL probes; corrupt files; and a structural test that keeps file access inside
  the admission module.

### Desktop UI & CLI

- **Desktop app** built with Tauri v2 and a React 19, TypeScript and Tailwind CSS v4 frontend, with
  Sessions, Projects, Analytics and Sources & diagnostics views.
- **Sessions view:** virtualized and keyboard-navigable tree, timeline (1h / 6h / 24h) and a
  multi-tab inspector.
- **Keyboard shortcuts** including a command palette (`Ctrl+K`), search, refresh and panel toggles.
- **Metadata-only export** of the filtered view as CSV or JSON.
- **`convoylens` on the command line:** per-adapter diagnostics by default, `--json` for the
  metadata-only snapshot, `--bench` for scan timing and `--home` for an isolated home. It loads
  custom locations read-only, keeps nothing on disk and stops with an error on an invalid data directory or
  home override. The diagnostics and the search locations in the JSON show the home as `~` and
  other locations as origin labels; session metadata such as working directories can contain other,
  unredacted paths.
- **Synthetic preview mode** for screenshots and tests, which contains no real session data.

### Packaging

- **Desktop app** as `.deb`, `.rpm` and `.AppImage` for Linux (x86_64 and aarch64), `.dmg` for macOS
  (Apple Silicon and Intel), and NSIS `.exe` and `.msi` for Windows (x86_64), with a
  `SHA256SUMS.txt`. macOS bundles are ad-hoc signed and not notarized, Windows installers are
  unsigned. The interface is tested on Linux x86_64 only.
- **Command line** on crates.io: `cargo install convoylens --locked`. The libraries
  `convoylens-core` and `convoylens-adapters` are published for it and have no stable API.
- Minimum supported Rust version is 1.95.
- Licensed under the [MIT License](LICENSE).

### How some values are counted

- **Gemini CLI** counts thoughts as output tokens and tool-use prompt tokens as input tokens.
- **Roo Code:** `tokensIn` already includes the cache and is used directly. Only if the cache
  counters exceed `tokensIn` are they added.
- **Wrappers counted once:** a T3 Code thread whose emitted `wraps` links all resolve to
  measured, non-wrapping sessions in the same set is left out of multi-session sums (totals,
  tree, projects, analytics), because those sessions already count its usage. Missing or
  truncated links are not seen, so such sums can be too low.
- **Cache never exceeds input:** cache counters that a record's input does not cover are
  dropped with a warning instead of being shown.

[Unreleased]: https://github.com/juvenile454/convoylens/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/juvenile454/convoylens/releases/tag/v0.1.0
