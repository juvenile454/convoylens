# Adding a New Agent or Harness Adapter

ConvoyLens uses an `Adapter` trait, so a new AI coding agent or harness is typically one new file of a few hundred lines of Rust, plus a handful of registrations and its tests. Read [PRIVACY.md](PRIVACY.md) first: the privacy contract is the hard part, not the plumbing.

Before you start, check the agent's storage format and where it lives on Linux, macOS and Windows. Use the agent's own source code or documentation, pinned to a commit or version, and say in your pull request what is evidenced and what is an assumption. If you cannot describe the format without real user content, build a **synthetic** sample file instead. Never commit real agent logs.

## 1. Implement the `Adapter` trait

Create `crates/convoylens-adapters/src/<your_agent>.rs`. The trait lives in `crates/convoylens-adapters/src/common.rs`:

| Method | Purpose |
|---|---|
| `id()` | Stable lowercase slug, for example `"my-agent"`. |
| `display_name()` | Name shown in the UI and stored in `Session.source`. |
| `accent_color()` | Hex color used only for badges, stripes and bars. |
| `location_candidates(env)` | Every place the adapter looks, in priority order, as `LocationCandidate { path, origin, role }`. **Pure:** no file system access. Used for **Sources**, protected roots and deduplication. |
| `watch_roots(env)` | Folders the file watcher follows recursively and that are scanned for open files. They must lie inside your own locations; the registry drops anything else, and never watches the home, an ancestor of it or a file-system root. |
| `watch_dirs_non_recursive(env)` | Optional. Folders to watch non-recursively, for example the folder of a SQLite database and its WAL. |
| `detect(env)` | Cheap probe: `Presence::Absent`, or `Presence::Indicators { detail }` when something worth collecting exists (a matching database name, a session folder). With indicators the registry always calls `collect`. |
| `collect(ctx)` | Returns `AdapterOutput { sessions, warnings, stores }`. Must be strictly read-only and open files only through the admission module. |

### Locations and roles

Build the candidates from `ScanEnv`, never from `std::env` or `dirs`:

- **Default** locations below `env.home()` (`LocationCandidate::at_default`) and **platform** locations below `env.data_local_dir()` or `env.config_dir()` (`LocationCandidate::at_platform`). Follow `env.os()`: return only the candidates of the scanned system.
- **Environment variables** through `env.env_candidate(NAME, role)` or `env.var_path(NAME)`. The variable must be on `ENV_ALLOWLIST` in `locations.rs`, with an upstream source for its meaning. Values are already validated (absolute, local, normalized); do not add your own path checks. Variables are additive: the default stays a candidate.
- **Custom locations** through `env.custom_candidates(ADAPTER_ID)`, filtered to the roles your adapter gives a meaning to. Add exactly those roles to `CUSTOM_LOCATION_ROLES` in `locations.rs`; read a custom location the same way as the matching variable.

| Role | Kind | Meaning |
|---|---|---|
| `AgentRoot` | folder | The agent's home folder, like `~/.claude` or `CODEX_HOME` |
| `DataRoot` | folder | The agent's data folder, like `~/.local/share/opencode` or `~/.gemini/tmp` |
| `SqliteDir` | folder | A folder that holds the agent's SQLite database |
| `EditorUserRoot` | folder | An editor's `…/User` folder with `globalStorage` and `workspaceStorage` |
| `SqliteFile` | file | A single SQLite database (`.db`, `.sqlite`, `.sqlite3`) |
| `AnalyticsFile` | file | A single log file (`.jsonl`, `.json`, `.log`) |

Never read an agent's configuration file to find a location. If a location can only be set there, document that users add it as a custom location.

### Minimal skeleton

```rust
use crate::common::{Adapter, AdapterOutput, CollectContext, Presence};
use crate::locations::{LocationCandidate, Role, ScanEnv};
use std::path::PathBuf;

const SOURCE: &str = "My Agent";
const ADAPTER_ID: &str = "my-agent";
/// Must be on `locations::ENV_ALLOWLIST`, with an upstream source for its meaning.
const ENV_HOME: &str = "MY_AGENT_HOME";

pub struct MyAgentAdapter;

impl MyAgentAdapter {
    /// Pure: default, then variable, then custom locations (additive).
    fn candidates(env: &ScanEnv) -> Vec<LocationCandidate> {
        let mut out = vec![LocationCandidate::at_default(
            env.home().join(".my-agent"),
            Role::AgentRoot,
        )];
        out.extend(env.env_candidate(ENV_HOME, Role::AgentRoot));
        out.extend(
            env.custom_candidates(ADAPTER_ID)
                .into_iter()
                .filter(|c| c.role == Role::AgentRoot),
        );
        out
    }
}

impl Adapter for MyAgentAdapter {
    fn id(&self) -> &'static str { ADAPTER_ID }
    fn display_name(&self) -> &'static str { SOURCE }
    fn accent_color(&self) -> &'static str { "#7dd3fc" }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        Self::candidates(env)
    }

    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        Self::candidates(env)
            .into_iter()
            .map(|c| c.path.join("sessions"))
            .filter(|dir| dir.is_dir())
            .collect()
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        if Self::candidates(env).iter().any(|c| c.path.join("sessions").is_dir()) {
            Presence::indicators(None)
        } else {
            Presence::Absent
        }
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let mut out = AdapterOutput::default();
        // For each candidate of `ctx.env` (the registry already removed refused roots):
        // 1. Admit the store folder below the candidate (`admit::admit_dir(root, &store)`).
        //    `Missing` → skip; any other rejection → `StoreStatus::Rejected { reason }`.
        // 2. List files with `admit::list_dir` / `admit::walk_files`, then skip physical
        //    repeats with `admit::PhysicalDedup::first_visit` (admission first, dedup second).
        // 3. Parse with `read_jsonl_incremental(ADAPTER_ID, root, &file, ctx.cache, …)` into
        //    typed allowlist structs.
        // 4. Decide the store status BEFORE building sessions. `UnknownFormat` → push
        //    `unknown_format_warning(SOURCE, &store, expected)` and no sessions from that store.
        // 5. Build one `Session::new(prefixed_id(SOURCE, "default", &raw_id), SOURCE, "default",
        //    path)` per session, fill only the counters you really have.
        // 6. Push exactly one `StoreReport::new(&store, ctx.home, candidate.origin.clone(),
        //    status)` per store found to `out.stores`.
        let _ = ctx;
        out
    }
}
```

Use the shared helpers rather than reading files by hand. A structural test fails the build if an adapter source calls `File::open`, `read_dir`, `WalkDir`, `Connection::open`, `std::env::var` or `dirs::` directly.

- **Admission** (`admit.rs`): `admit_dir`, `admit_file`, `list_dir`, `walk_files`, `open_file` take the location root and refuse links below it, special files and denylisted names. `admit_explicit_file` checks single-file locations. `PhysicalDedup` skips the same file reached twice.
- **SQLite:** `open_sqlite_readonly(root, path)` is the **only** way to open an agent's database. It handles WAL databases, refuses hard-linked sidecars on Unix and installs the read guard. Look up every table you expect with `schema_object` (case-insensitive); a view or virtual table under an expected name means an unknown format, not "absent", so report `UnknownFormat`. Project named columns only, never `SELECT *`; if metadata sits in a JSON column, prefer extracting a closed list of paths with `json_extract`/`json_type`, and otherwise parse the selected value only into a typed allowlist struct. Missing optional columns read as `NULL AS …`, so a minimal schema keeps working.
- **Readers** (`common.rs`): `read_jsonl_incremental` streams JSONL with a byte-level pre-filter and uses the metadata cache so unchanged files cost almost nothing. `read_json_typed` reads a size-bounded JSON file straight into a typed struct.
- **Counters:** `checked_record_cache` drops a record's cache counters when its input does not cover them; call it on every record you sum. `conservative_status`, `parse_raw_timestamp`, `add_bucket` and `bucket_list` cover status, timestamps and usage buckets.
- [`copilot.rs`](../crates/convoylens-adapters/src/copilot.rs) and [`grok.rs`](../crates/convoylens-adapters/src/grok.rs) are compact examples of a JSONL adapter with locations and store status.

## 2. Follow the data and privacy contract

1. **Typed allowlists.** Define private `#[derive(Deserialize)]` structs with only metadata and numeric fields. Transcript-style files may be read only through such strict allowlist structs: prompt text, message bodies, reasoning text, tool output, system prompts and credentials must not exist on them and are never retained. Do not parse into an untyped `serde_json::Value`. Skip unwanted nested values with `serde::de::IgnoredAny`.
2. **Do not open files that hold secrets.** Pure auth, key, secret, configuration and history files are never opened, even if you would ignore their content. Never look for them during a scan, and add their exact names (or a pattern for versioned names) to the central denylist in `admit.rs` if they are not covered yet, so they are also refused when a user selects one as a custom location. List them in [PRIVACY.md](PRIVACY.md#fields-and-files-convoylens-must-not-retain). Keep any short session title to a documented field and list it in [PRIVACY.md](PRIVACY.md#short-session-titles).
3. **Store status before sessions.** Report every store you find, including empty, unknown, unreadable and rejected ones. Define required fields per format: a file without a single recognized record yields no session. An `UnknownFormat` store yields no sessions and exactly one warning per scan. Cold and warm scans must report the same status, so keep what decides the status in the cached state.
4. **Admission before deduplication.** A refused alias must never hide a valid file, and a refused newer format must never fall back silently to an older one; report it as `Rejected`.
5. **Deterministic priority.** When the same session ID appears in several files or formats, pick one winner by a fixed priority (for example newer format first, then newer `updated_at`, then path) and never sum competing records. (Aider's legacy default logs are a compatibility exception; do not copy it.)
6. **Honest nulls.** A missing counter stays `None`. Never turn "unknown" into `0`.
7. **Normalized input tokens.** `Session.input_tokens` must include `cache_read_tokens + cache_write_tokens`, and cache read plus cache write may not exceed input. Do not add `reasoning_tokens` again if the agent already counts them inside `output_tokens`.
8. **Own totals only.** Never add child or subagent tokens to a parent row. `convoylens-core` computes `subtree_tokens` for the tree. Emit `wraps` links only with a reliable target ID; the wrapper rule in `usage.rs` decides how sums treat them.
9. **Conservative status.** Set `Status::Active` only on positive evidence: a live process, an open file (Linux) or an unexpired lease. Otherwise use `conservative_status(...)`. If you check a process, use `liveness::inspect_pid` and `liveness::exec_name_matches`. They inspect only the process name, the executable basename and a bounded entrypoint prefix, and keep no argument text; pick a needle that a positional argument is unlikely to contain.
10. **Non-fatal errors.** Catch per-file errors and push a short, sanitized string into `AdapterOutput.warnings`. A warning may name a file (the registry redacts the home and external locations), and JSON parse errors must go through `sanitize_json_err` (category, line and column only). SQLite errors go through the shared SQLite error-category helper in the adapters crate; never format a `rusqlite::Error` into a warning, a store reason or a detail. A warning must never contain file content or a raw parser error that could quote it. The registry also isolates panics in `detect` and `collect`, but do not rely on that.
11. **Bounded work.** Cap file sizes, line lengths, decompressed sizes and row counts. Agent stores can be large or hostile.
12. **Never write** into a monitored agent's directory, and do not touch the network.

## 3. Register the adapter

1. Export the module in `crates/convoylens-adapters/src/lib.rs`.
2. Add `Box::new(MyAgentAdapter)` to `AdapterRegistry::all()` in `crates/convoylens-adapters/src/registry.rs`.
3. Add the display name to `SOURCE_ORDER` in `crates/convoylens-core/src/model.rs`.
4. Mirror it in `SOURCE_ORDER` and `DEFAULT_SOURCE_COLORS` in `apps/desktop/src/lib/format.ts`. Optionally add role hints for **Sources** to `ADAPTER_ROLE_HINT` in `apps/desktop/src/views/SourcesView.tsx`.
5. Add the agent's default locations to the static monitored roots in `crates/convoylens-core/src/paths.rs` (`MONITORED_DOTDIRS` or `MONITORED_EXTRA_PATHS`). The registry protects every candidate anyway; the static list also covers start-up checks.
6. Add new variables to `ENV_ALLOWLIST` and the adapter's roles to `CUSTOM_LOCATION_ROLES` in `locations.rs`.
7. Update the expected adapter count in the existing registry tests and `EXPECTED_ADAPTERS` plus the success message of the CLI smoke test in `.github/workflows/ci.yml`, and add the agent to the support table in the [README](../README.md), to the tables in [SUPPORTED_AGENTS.md](SUPPORTED_AGENTS.md) (locations, formats and evidence) and to the title and forbidden-field lists in [PRIVACY.md](PRIVACY.md).

## 4. Test it

Tests use **synthetic fixtures only**. Say so in a comment, and do not present synthetic output as live output. Shared fixtures and helpers live in `crates/convoylens-adapters/tests/common/`; `kit.rs` holds the privacy test kit. Add a `tests/<your_agent>_portability.rs` and cover:

1. **Parsing:** a fixture that produces the sessions you expect, including honest `None` values, cache split and any parent/child relations.
2. **Locations:** the candidates for each `HostOs` (`ScanEnv::isolated(..).with_os(..)`), with and without the variable (`with_var`) and a custom location (`with_custom`). Tests that compare exact path strings are `#[cfg(unix)]`; no test may touch a network path.
3. **Store status:** every status your adapter can report, with the same result cold and warm (persistent `MetadataCache`), and exactly one warning for an unknown format.
4. **Admission:** a link below the location, a denylisted file next to your store and, for single-file locations, a wrong extension; all must be refused and never opened.
5. **Corrupt input:** truncated, oversized or malformed files must yield a warning and no panic.
6. **Privacy canaries (mandatory):** plant a unique canary string in **every** forbidden prompt, message, system-prompt and credential field and file of your fixture, and run `kit::collect_channels` (cold and warm with a persistent cache). Assert with `kit::assert_absent` that no canary appears in the snapshot, warnings, doctor report, CLI JSON, or `cache.db` and its WAL file.
7. **Non-access (SQLite):** add your database to `sqlite_dbs` in `privacy_kit_tests.rs` and your forbidden tables and columns to `DENIED` in `sql_access_tests.rs`, and add a `tests/<your_agent>_sql_access.rs` with exactly one `#[test]` that records reads with `admit::sql_access_log` and includes a negative control.
8. **Read-only SQLite:** a WAL probe with `kit::set_wal_state` for each WAL state, asserting with `kit::dir_inventory` that the directory listing is unchanged.
9. **Custom locations:** each role you add to `CUSTOM_LOCATION_ROLES` needs a fixture in `custom_location_roles_read.rs`; the test fails for a role that is offered but not read.

`golden_home.rs` must stay green: existing reference values may not change, new fields are allowed. Then run the full gate:

```sh
./scripts/verify.sh
```

An adapter pull request without privacy canaries will not be merged. See [CONTRIBUTING.md](../CONTRIBUTING.md) for the rest of the checklist.
