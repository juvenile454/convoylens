# ConvoyLens (Tauri v2 + Rust core)
Local read-only AI agent & harness session/token desktop monitor.
Rust workspace (`crates/convoylens-core`, `crates/convoylens-adapters`, `crates/convoylens`) + Tauri v2 (`apps/desktop/src-tauri`) + React/TypeScript/Tailwind CSS (`apps/desktop/src`).
English UI & documentation.

## Non-negotiable invariants
- **100% local & read-only** toward monitored agents: no AI/LLM calls, no credential reads, no instrumentation/proxy, no modifications to monitored agent directories or stores.
- **Network** is strictly limited to the explicit user-triggered OpenRouter price catalog refresh (`https_only(true)`, redirects disabled).
- **Disk writes** by ConvoyLens itself are strictly limited to:
  1. The single validated application data directory resolved via `convoylens_core::paths` (explicit absolute `CONVOYLENS_DATA_DIR` without symlink components that is neither inside nor an ancestor of a monitored agent root (`paths::monitored_agent_roots`), or isolated `<CONVOYLENS_HOME>/Data/convoylens`, or OS local data dir `dirs::data_local_dir()/convoylens`) — storing only `settings.json`, `openrouter-prices.json`, and `cache.db`.
  2. An explicit metadata-only export file selected interactively via the native backend-bound save dialog (`export_view` in Rust), rejecting symlinks and monitored agent directories.
  - The OS WebView (WebKitGTK / WKWebView / WebView2) is a platform component outside this guarantee; the window runs with `"incognito": true` to minimize persistent WebView caches/storage, and the frontend uses no `localStorage`/`IndexedDB`.
- **Privacy by Type System**: Every adapter MUST deserialize local logs and registries into strict typed allowlist structs containing metadata and numeric counters only. Prompt text, message bodies, system prompts, recaps, credentials, tokens, and keys must never be retained, stored, cached, or exported.
- **Explicitly forbidden sources/fields**:
  - Claude Code: `last-prompt` records, message content, `~/.claude/sessions/*.key`, `peerToken`, `messagingSocketPath`
  - Codex: `title`, `first_user_message`, `preview` columns, `auth.json`
  - Grok: `session_summary`, `last_recap`, `last_turn_summary`, `chat_history.jsonl`, `system_prompt.txt`, `prompt_context.json`
  - Hermes: `messages*` tables, `system_prompt`, `display_name`, `last_activity_description`, `origin_json`, `chat_id`, `user_id`
  - T3 Code: message/activity payloads, auth tables
  - Other adapters (OpenCode, Gemini CLI, Cursor, Cline/Roo, Aider, Copilot CLI, Antigravity): never retain prompt/conversation text, system prompts, auth/token/secret files; metadata & numeric counters only.
- **Honest accounting**: Missing values are `None`/`null`, never `0`. `input_tokens` includes `cache_read_tokens` + `cache_write_tokens`. Do not add `reasoning_tokens` again if already inside `output_tokens`. Session totals must never include child sessions; subtree sums exist only in `TreeNode.stats.subtree_tokens`.
- **Resilience**: Catch per-file errors and emit sanitized warnings instead of aborting collection. Always open SQLite databases read-only (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`). WAL databases without pending WAL data are opened with `mode=ro&immutable=1` (no `-wal`/`-shm` created); an active WAL database with an existing `-wal`/`-shm` pair gets a regular read-only open, where SQLite records a reader mark in the existing `-shm` (`.db` and `-wal` unchanged, no new files). Never delete foreign or newer-schema cache databases.
- **Verification**: Tests use synthetic fixtures explicitly labeled as synthetic; never present synthetic fixtures as live output. Include privacy canary tests for every adapter. Commit per milestone/task.
