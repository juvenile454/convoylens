# Architecture

ConvoyLens separates pure domain computation, read-only agent adapters and the desktop shell. They live in one Cargo workspace plus a Tauri v2 app with a React frontend. This document describes version `0.1.0`.

```mermaid
flowchart TB
    subgraph Local["Local agent stores (read-only)"]
        AGENTS_A["Hermes · Codex · Claude Code · Grok · T3 Code · Copilot CLI · Aider"]
        AGENTS_B["OpenCode · Gemini CLI · Cursor · Cline · Roo Code · Antigravity"]
    end

    subgraph Own["ConvoyLens data directory (validated, paths.rs)"]
        FILES["cache.db · settings.json · openrouter-prices.json"]
    end

    subgraph Rust["Rust workspace"]
        LOC["locations.rs + admit.rs<br/>(ScanEnv · location candidates · file admission · read-only SQLite)"]
        ADAPT["convoylens-adapters<br/>(Rayon parallel scan · catch_unwind isolation · typed allowlist deserialization · store status · liveness)"]
        CACHE["MetadataCache (schema v10)<br/>(application_id CLC1 · batched commits · DbSignature)"]
        CORE["convoylens-core<br/>(model · sources · iterative tree builder · O(n) facets · analytics · decimal pricing · paths)"]
        TAURI["apps/desktop/src-tauri<br/>(async IPC · single-flight refresh · notify watcher · backend dialogs)"]
    end

    subgraph Web["React + TypeScript + Tailwind UI"]
        UI["Sessions · Projects · Timeline · Inspector · Analytics · Sources · Command palette"]
    end

    Local --> LOC
    LOC --> ADAPT
    ADAPT <--> CACHE
    CACHE --- FILES
    ADAPT --> CORE
    CORE --> TAURI
    TAURI <--> UI
```

## Design rules

These invariants shape every layer. [PRIVACY.md](PRIVACY.md) has the detail.

- **Local and read-only** toward monitored agents. No LLM calls, no proxy, no instrumentation. ConvoyLens never writes, checkpoints or creates files in a monitored agent's directory. The one exception is SQLite's own reader protocol: for an active WAL database whose `-wal` and `-shm` files already exist, SQLite records a reader mark in that existing `-shm` file; the `.db` and `-wal` files stay unchanged.
- **Typed allowlists.** Adapters deserialize into structs that hold metadata and numeric counters only.
- **One door to the file system.** Adapters open files, folders and databases only through the admission module, and read environment variables only through `ScanEnv`.
- **Narrow writes.** ConvoyLens writes only inside one validated data directory and to an export file the user selects.
- **Honest accounting.** Missing values are `None`. `input_tokens` includes cache reads and writes. Session totals never include child sessions. Subtree sums exist only in `TreeNode.stats.subtree_tokens`.
- **Resilience.** A broken file or a panicking adapter must not abort the scan or leak file content. Many parse failures yield a sanitized warning; invalid optional metadata may be skipped silently. An unknown format is reported, never silently shown as "nothing".

## Crates

### `crates/convoylens-core`

Pure domain logic with no UI. It builds without the `network` feature (and thus without `ureq`) under `--no-default-features`.

| Module | Role |
|---|---|
| `model.rs` | Canonical session schema, normalization and validation, `own_total`, `fresh_input`, the collection snapshot, `SOURCE_ORDER`, the 64-bit FNV-1a `fingerprint` (rendered as 16 hex characters over IPC) and the `discovery_revision`. |
| `sources.rs` | Location roles and origins, `LocationReport`, `StoreReport` with `StoreStatus`, `PathRef` and the `Redactor` for shareable output. |
| `tree.rs` | Arena-backed, fully iterative display-forest builder: cycle breaking, continuation-chain collapsing, grouping, cron bundling, running pin, bottom-up stats and deterministic sorting. |
| `filters.rs`, `view.rs` | Single-pass O(n) self-excluding facet counts, search, period and grouping state, cycle-safe ancestor expansion. |
| `usage.rs` | Token breakdown (`unclassified_input`, `cache_measurable`), cache efficiency, 24-hour bars, burn rate, tree-deduplicated recorded costs, 14-day series, the 7×24 activity heatmap and the wrapper-coverage rule. |
| `prices.rs` | OpenRouter catalog parsing and an exact `rust_decimal` cost estimator (model aliases, strict cache split, honest `None` for unknown cache-write pricing, `context_limit` enrichment). The only network code, behind the default `network` feature (which enables `ureq`). |
| `paths.rs` | Single source of truth for the data directory, the static monitored agent roots and path comparison (`compare_forms`). See [Storage](#storage-and-write-boundaries). |
| `links.rs`, `health.rs` | Cross-source `wraps` / `wrapped_by` links, adapter health, home-path redaction and the doctor report. |
| `settings.rs`, `export.rs` | Atomic settings persistence (including `agent_locations`) and guarded CSV/JSON export with a fixed, metadata-only field list. |

### `crates/convoylens-adapters`

- **`Adapter` trait** (`common.rs`): `id`, `display_name`, `accent_color`, `location_candidates`, `watch_roots`, optional `watch_dirs_non_recursive`, `detect` and `collect`. See [ADDING_AN_ADAPTER.md](ADDING_AN_ADAPTER.md).
- **`ScanEnv` and locations** (`locations.rs`): see [Finding stores](#finding-stores).
- **Admission** (`admit.rs`): the only module that opens agent files, lists their folders and opens their SQLite databases. It also hosts the SQLite read guard, `schema_object` and `PhysicalDedup`. See [File admission](PRIVACY.md#file-admission).
- **`AdapterRegistry`** (`registry.rs`): runs all 13 built-in adapters in parallel with `rayon`. Each adapter's `detect` and `collect` run inside `std::panic::catch_unwind`; a panic there becomes a fixed generic warning, never the panic payload. Building candidates, watch targets and location reports happens outside that guard. The registry also derives protected roots and redacts shareable output.
- **Typed readers** (`common.rs`): `read_jsonl_incremental` streams JSONL with a byte-level pre-filter (`memchr`) and incremental tail reads, and `read_json_typed` bounds JSON file size. Both take the location root and open the file only after admission. Production adapters deserialize into typed structs instead of untyped `serde_json::Value` trees.
- **`MetadataCache`** (`cache.rs`): described below.
- **Liveness** (`liveness.rs`): on Linux, direct `/proc` reads for open file descriptors, PID and start time. On macOS and Windows, `sysinfo` with timestamp heuristics and no open-file detection. `exec_name_matches` checks the process name, the executable basename and a bounded entrypoint prefix (the basename of `argv[0]`, of a non-option `argv[1]` without whitespace, or the module after `-m`); nothing after the entrypoint is inspected or kept. A positional first argument can be mistaken for an entrypoint.

### `crates/convoylens`

A standalone CLI on the same adapters. The default mode (`--doctor`) prints the diagnostics report, `--bench` runs a cold scan and two warm scans against an in-memory cache and prints timings, `--json` prints the metadata-only `CollectionSnapshot` with the home as `~` and external locations as origin labels, and `--home <dir>` scans an isolated home. It loads custom locations from `settings.json` through the same start-up check as the desktop app and never writes. A custom panic hook prints only `file:line:column`.

### `apps/desktop`

- **`src-tauri/src/lib.rs`** runs all collect, query, export, pricing and location commands through `tauri::async_runtime::spawn_blocking` and shares `Arc<CollectionSnapshot>`. Scans are single-flight: a refresh lock lets concurrent callers reuse one scan. **Refresh Prices** fetches the catalog outside the catalog's write lock, so views are not blocked by the network request. `export_view` and `pick_agent_location` open native dialogs in the backend; `remove_agent_location` takes a stored path and opens no dialog. All settings writes run under one lock.
- **File watcher.** `notify` (with `follow_symlinks` off) watches the derived watch targets. It accepts only real filesystem mutations (create, remove, data, rename). It ignores `Access` events and SQLite `-shm` reader locks, so ConvoyLens's own read-only scans cannot retrigger it. Events are debounced (400 ms quiet, 1.2 s maximum), and an adaptive 5 s / 15 s liveness heartbeat covers state changes that leave no file event. Every 15 s, and right after a location is added or removed, the watch sets are reconciled with the current targets, including `unwatch` of targets that disappeared. `sessions:updated` is emitted with the 16-character fingerprint when the session fingerprint **or** the discovery revision changed.
- **Frontend** (`src`): React 19, TypeScript and Tailwind CSS v4 inside an `ErrorBoundary`, with monotonic request sequencing for IPC calls, a virtualized keyboard-navigable tree (`@tanstack/react-virtual`), timeline, multi-tab inspector, Projects, Analytics and Sources views, and accessible dialogs and menus. A synthetic preview payload (`lib/syntheticPreview.ts`) is used only in tests and in a plain browser without the Tauri backend.
- **Window and permissions.** The main window runs with `"incognito": true` under a restrictive Content Security Policy (`connect-src` limited to `'self'` and Tauri IPC). The capability set grants `core:default` and `opener:allow-reveal-item-in-dir` only. The webview has no dialog permission.

## Finding stores

### Scan environment

`ScanEnv` bundles everything an adapter may use to find stores: the scanned home, the path conventions (`HostOs`: Linux, macOS or Windows), the platform data and config folders, the values of the allowlisted environment variables (`ENV_ALLOWLIST`) and the custom locations.

- `ScanEnv::real(home)` reads the allowlist once. On macOS and Windows the platform folders come from the OS; on Linux they are derived from the home, and `XDG_*` values are separate, additive candidates.
- `ScanEnv::isolated(home)` (CLI `--home`, `CONVOYLENS_HOME`, tests) reads no variable and derives the platform folders from the home.
- Tests use `with_os`, `with_var` (allowlisted names only) and `with_custom` instead of changing the process environment. `with_os` only simulates the candidate strings of another system, not its file system.

Variable values and custom locations go through `check_user_path` before anything touches the file system: absolute, local, no `.` or `..`, no network or device syntax. A refused value is reported by name only.

### Candidates, admission and deduplication

1. **Candidates.** Each adapter's `location_candidates(&ScanEnv)` is pure and returns `LocationCandidate { path, origin, role }` in priority order. Origins are `Default`, `PlatformDefault`, `Env(NAME)` and `Custom`. Roles fix what a location is: `AgentRoot`, `DataRoot`, `SqliteDir`, `EditorUserRoot` (folders) and `SqliteFile`, `AnalyticsFile` (single files). Sources are additive; a variable never replaces the default.
2. **Root rule.** Variable and custom roots that are, or resolve into, a denylisted folder are removed from the scan environment (`ScanEnv::without_denied_roots`) and reported as rejected.
3. **Admission.** Every folder and file below a location is admitted relative to the location's root (`admit_dir`, `admit_file`, `list_dir`, `walk_files`, `open_sqlite_readonly`); single-file locations use `admit_explicit_file`. For T3 Code the root is the configured base folder, and `userdata` is admitted below it.
4. **Physical deduplication.** Only admitted paths are deduplicated, by device and inode on Unix and by the normalized comparison key elsewhere (`PhysicalDedup`). A refused alias can never hide a valid file, and the same file is not parsed twice when its identity can be determined; a file whose identity cannot be read is always accepted.
5. **Domain deduplication.** Duplicate handling inside an adapter is adapter-specific. Records with the same public session ID are resolved by a fixed priority, for example location order, newer format or newer `updated_at`, depending on the adapter, and competing records are not added up. The one exception is Aider: matching session IDs across its legacy default log files are summed for compatibility, while a competing explicit log keeps only the first.
6. **Stores with status.** `collect` returns `AdapterOutput { sessions, warnings, stores }`. Each store found gets exactly one `StoreReport` with `Recognized`, `RecognizedEmpty`, `UnknownFormat`, `Unreadable` or `Rejected`. The status is decided before sessions are built; an `UnknownFormat` store yields no sessions and exactly one warning per scan. Warm scans report the same status as cold scans: it comes from the cached per-file state or a cheap schema check, never from malformed-line counters alone.

`detect(&ScanEnv)` is a cheap probe that returns `Presence::Absent` or `Presence::Indicators`. With indicators the registry always calls `collect`, so a store with an unknown format is reported instead of counted as absent. An adapter that reports stores counts as detected when at least one store is recognized or it produced sessions.

### Derived target sets

From the candidates the registry derives separate sets:

| Set | Content |
|---|---|
| Location reports | Every candidate, deduplicated, with status `Exists`, `Missing` or `Rejected` (shown in **Sources**). |
| Protected roots | Every candidate, existing or not, plus the static monitored roots from `paths.rs`; for single-file locations the file itself. The data directory and export targets may not overlap them. |
| Recursive watches | Existing folders inside an adapter's own locations with no link in between; never the home, an ancestor of it or a file-system root. |
| Non-recursive watches | Folders such as the folder of a SQLite database, a single-file location itself, or the parent folder of a single-file location when it is not the home or a root. |
| Open-file index roots (Linux) | Recursive plus non-recursive watch targets. |

### Discovery revision

`discovery_revision` is an FNV-1a hash over each adapter's ID, detection, session count, detail, locations, stores and the warnings, without durations. The desktop sends an update when either the session fingerprint or this revision changes, so **Sources** refreshes when a store changes status even if no session changed.

## Data flow

1. The watcher, the heartbeat, a location change or a manual refresh (`F5`) triggers a collection on a blocking thread.
2. `AdapterRegistry::collect_snapshot_with_env` applies the root rule, indexes open files (Linux) and runs every adapter in parallel. Adapters consult the metadata cache and skip unchanged data where they can. (`collect_snapshot(home, …)` is the isolated variant for tests.)
3. Sessions are normalized and validated. Links between sources are resolved. Warnings and details are redacted: the home becomes `~` at the output boundaries, external location roots become origin labels. The result is an immutable snapshot with a fingerprint and a discovery revision.
4. `query_view` filters the snapshot, builds the display tree and analytics, and returns them over IPC together with the source health (locations and stores per adapter). The frontend renders the result.
5. **Refresh Prices** (user-triggered) fetches the OpenRouter catalog, stores `openrouter-prices.json` in the data directory and recomputes estimates.

## Accounting rules

- **Input includes cache.** Each adapter maps its agent's semantics onto `input_tokens = fresh input + cache read + cache write` and counts reasoning once.
- **Cache ≤ input.** Adapters that sum records check each record (`checked_record_cache`): cache counters that the record's input does not cover are dropped with a content-free warning. As a safety net, the registry clears the cache counters of a session and its per-model rows if their cache still exceeds their input.
- **Per-model merge.** Where an agent writes both live usage and a final summary (GitHub Copilot CLI), values are merged per model and field (the summary wins where present), and sums and hourly buckets come from the merged values.
- **Wrappers.** A session that mirrors the usage of the sessions it drives (a T3 Code thread with `wraps` links to Codex or Claude Code sessions) is left out of multi-session sums only if every `wraps` link it emitted resolves to a measured, non-wrapping session in the same set; otherwise it counts in full. The same rule (`usage::covering_targets`) applies to global aggregates and to tree, project and frontend sums. With partial coverage the covered share can count twice. Only emitted links are checked: if a wrapper's reference to a session is missing or cut off at the link limit, it can be treated as fully covered, and a multi-session sum can then be too low.
- **No child sums.** A session's own totals never include its children; `subtree_tokens` is computed separately in the tree.

## Metadata cache

`cache.db` stores parsed metadata and counter states so restarts and tail-reads of growing JSONL files are cheap. It never stores transcripts, prompts or credentials.

- SQLite `application_id` is `0x434C4331` (`CLC1`), and `SCHEMA_VERSION` is 10. It is raised whenever the shape of a cached per-file state changes. A cache with an older version is rebuilt on the next start (one cold scan); a cache with a newer version is left untouched and the app falls back to an in-memory cache.
- Before SQLite checks the file for corruption, `application_id` and the schema version are read from the database header. Foreign databases, foreign non-SQLite files, symlinks, locked or unreadable files and `CLC1`-stamped caches whose version is newer or cannot be determined, corrupt ones included, are never modified or deleted; a cache without the stamp that contains only ConvoyLens tables counts as older. The cache falls back to in-memory mode. A foreign file, a newer cache and a damaged cache with an unconfirmed origin or version are reported with a sanitized, path-free note; symlinks and locked or unreadable files fall back without one. The user can delete `cache.db` to start fresh.
- Only a regular `cache.db` that is positively identified as a ConvoyLens cache (magic header plus `CLC1`, or a readable legacy schema) **and** whose version is not newer than `SCHEMA_VERSION` may be removed and rebuilt, for example once when SQLite reports it as corrupt.
- `DbSignature` fingerprints a SQLite source by the size, mtime and file identity of its database file and its `-wal` file, plus whether `-shm` exists, whether a `-journal` exists and whether it is non-empty. These decide how the database is opened. The `-shm` modification time is not part of it, because readers update it. Entries for files that no longer exist are pruned.
- A JSONL entry stores the read offset and a hash of the first 256 bytes. A cached state is continued only if the file kept its identity, grew, has the same prefix hash and has a line break right before the stored offset; anything else (truncation, replacement, same size with a new modification time) is read again from the start. An in-place edit behind the first 256 bytes that also grows the file can be mistaken for an append. An unterminated last line is re-read once it can be complete.

## Storage and write boundaries

`convoylens_core::paths` resolves the data directory in this order:

1. `CONVOYLENS_DATA_DIR`: an absolute local directory with no user-owned symlink components (root-owned OS symlinks such as macOS `/var` → `/private/var` are permitted) that is neither inside nor an ancestor of a monitored agent root. An invalid value yields `InvalidOverride`: the desktop app persists no settings, cache or price catalog and keeps that state in memory (an export the user chooses is still written); the CLI exits with an error. ConvoyLens never falls back to your real data.
2. An isolated home (`CONVOYLENS_HOME` or the CLI `--home` flag): `<home>/Data/convoylens`. In the desktop app, a home that is not a local path blocks scanning, custom location changes and exports altogether; the CLI exits with an error.
3. The OS default `dirs::data_local_dir()/convoylens`.

Defaults are `~/.local/share/convoylens` on Linux (or `$XDG_DATA_HOME/convoylens`), `~/Library/Application Support/convoylens` on macOS and `%LOCALAPPDATA%\convoylens` on Windows. The directory contains only `settings.json`, `openrouter-prices.json` and `cache.db`, plus SQLite's `cache.db-wal` and `cache.db-shm` while the cache is open and short-lived atomic temporary files used when settings and the price catalog are written. `settings.json` and the price catalog are read only as regular files that are not symbolic links, within a size limit (4 MiB and 64 MiB, `paths::read_data_file_to_string`); a hard link to a regular file is accepted, because the SQLite hard-link rule does not apply here. Anything else is treated as unreadable.

### Start-up with custom locations

Custom locations live in `settings.json`, inside the data directory they must not overlap. The start therefore runs in steps (`locations::custom::bootstrap_custom_locations`, shared by the desktop app and the CLI):

1. Check the data directory against the static and variable locations. On a conflict, `settings.json` is not read.
2. Read `settings.json` (read-only) and validate every custom location with the same check that adding one uses. Invalid entries are ignored with a warning and stay in the file.
3. Check the data directory against all roots, including those derived from custom locations.
4. Only then open the cache, the price catalog and the settings for writing.

Any conflict is fail-closed: the desktop app runs in memory mode, persists nothing in its data directory and names the agents whose custom locations caused it. Only the backend changes `agent_locations`, through `pick_agent_location` and `remove_agent_location`; a settings save from the UI keeps the stored list.

The one other write is an **export file** selected in the native save dialog, which the backend validates against symlinks (the destination and its immediate parent folder), monitored agent locations (custom ones included) and the data directory.

## Testing

- `crates/convoylens-core/tests` and `crates/convoylens-adapters/tests` use synthetic fixtures.
- **Golden home** (`golden_home.rs`): every adapter runs cold and warm against fixed synthetic homes, and the result must keep matching a stored reference (new fields are allowed, changed values are not).
- **Seam tests**: groups of adapters in one shared synthetic home, with all formats and variable overrides, collected cold and warm through the real registry.
- **Privacy kit** (`tests/common/kit.rs`, `privacy_kit_tests.rs`), the SQLite access tests (`sql_access_tests.rs`, `*_sql_access.rs`) and the structural admission test (`admission_tests.rs`). See [PRIVACY.md](PRIVACY.md#6-automated-privacy-tests).
- **Per-adapter portability tests** (`*_portability.rs`): candidates per `HostOs`, store status cold and warm, admission and WAL probes.
- Unit tests live next to `paths.rs`, `locations.rs`, `admit.rs`, `liveness.rs`, the CLI and the Tauri backend. The metadata cache is tested in `tests/infra_tests.rs`.
- The frontend is tested with Vitest and Testing Library.
- `./scripts/verify.sh` runs the full local gate. CI adds the MSRV job, macOS and Windows jobs, a Linux smoke test of the CLI on an empty home and the dependency audits.
