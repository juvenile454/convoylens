//! Read-only adapter for T3 Code desktop threads.
//!
//! **Locations.** T3 Code keeps its state in `<base>/userdata`, where `<base>` is
//! `T3CODE_HOME` or `~/.t3` on every OS. Candidates in priority
//! order: `T3CODE_HOME/userdata` (variable, real home only), `~/.t3/userdata` (default),
//! `<custom>/userdata` (user-chosen base folders, read exactly like
//! `T3CODE_HOME`). `server-runtime.json` (liveness) is read from the same location.
//!
//! **Admission root.** The location is the base folder as configured (`~/.t3`,
//! `T3CODE_HOME`, the custom base); `userdata` is derived from it and admitted *below* it
//! (`admit_dir(base, base/userdata)`) for reading, watching and detection. A `userdata` that is
//! a link or reparse point is refused and reported as a `Rejected` store; the base itself may
//! be a link (root policy).
//!
//! **Stores and decision matrix.** Per location there are up to two databases:
//! `statev2.sqlite` (V2, T3 Code ≥ 0.1.0) and `state.sqlite` (V1 layout). On its first V2 start T3
//! copies `state.sqlite` to `statev2.sqlite` and never touches the old file again.
//!
//! | State                                              | Result                                                    |
//! |----------------------------------------------------|-----------------------------------------------------------|
//! | V2 complete (all required tables and columns)      | V2 reader; a V1 file beside it is a legacy copy, not read |
//! | V2 complete but without threads                    | `RecognizedEmpty`; V1 is **not** shown as current         |
//! | V2 partial/unreadable/refused, V1 valid            | V1 fallback, note "stale (pre-migration copy)" + warning  |
//! | Only V1                                            | V1 reader (unchanged behaviour)                           |
//! | No known schema                                    | `UnknownFormat` (one warning per store)                   |
//!
//! **Privacy.** Message, item, event, activity, runtime-request, context, node, checkpoint,
//! subagent and auth tables are never read. The V2 JSON documents are never selected or
//! deserialized as a whole: SQLite extracts a closed list of typed paths (`json_extract` /
//! `json_type` on the three V2 projection tables listed in `V2_THREADS_SQL`,
//! `V2_PROVIDER_THREADS_SQL` and `V2_TURN_USAGE_SQL`); text values are kept only as safe IDs
//! or as short model/effort labels. The V1 JSON columns (`model_selection_json`,
//! `runtime_payload_json`, `resume_cursor_json`) use the same SQL-side path extraction. Thread
//! titles come from the `title` column exactly as in V1; titles inside JSON are never read.
//! `tests/t3_portability.rs` checks the SQL statically, `tests/t3_sql_access.rs` with the
//! SQLite authorizer.

use crate::admit::{
    PhysicalDedup, Rejection, SchemaObject, admit_dir, schema_object, sqlite_error_category,
};
use crate::common::{
    Adapter, AdapterOutput, CollectContext, DbSignature, Presence, RECENT_FALLBACK_SECS,
    checked_record_cache, db_signature, is_safe_id_component, open_sqlite_readonly,
    parse_epoch_f64, parse_epoch_str, read_json_typed, unknown_format_warning,
};
use crate::liveness::inspect_pid;
use crate::locations::{LocationCandidate, Role, ScanEnv, admission_root, dedup_key};
use convoylens_core::model::{Session, SessionLink, Status, prefixed_id};
use convoylens_core::sources::{StoreReport, StoreStatus};
use rusqlite::{Connection, types::ValueRef};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const SOURCE: &str = "T3 Code";
const ADAPTER_ID: &str = "t3-code";
const ENV_HOME: &str = "T3CODE_HOME";
const DEFAULT_BASE: &str = ".t3";
const USERDATA: &str = "userdata";
const V1_DB: &str = "state.sqlite";
const V2_DB: &str = "statev2.sqlite";
const RUNTIME_FILE: &str = "server-runtime.json";

const FORMAT_V1: &str = "T3 Code V1 (state.sqlite)";
const FORMAT_V2: &str = "T3 Code V2 (statev2.sqlite)";
const EXPECTED_V1: &str = "T3 Code V1 state.sqlite with a projection_threads table";
const EXPECTED_V2: &str = "T3 Code V2 statev2.sqlite with the orchestration_v2 projection tables";
const NOTE_STALE: &str = "stale (pre-migration copy)";
const NOTE_LEGACY: &str =
    "legacy pre-migration copy; superseded by statev2.sqlite, its threads are not shown";
const UNREADABLE_DETAIL: &str = "SQLite database could not be opened or read";

const MAX_THREADS: usize = 2_000;
const IN_CHUNK: usize = 250;
const MAX_RUNTIME_JSON_BYTES: u64 = 128 * 1024;
/// Longest model or reasoning-effort label kept (characters); longer texts become `None`.
const MAX_LABEL_CHARS: usize = 128;
/// Most `wraps` links kept per thread.
const MAX_LINKS: usize = 8;

/// V2 run states counted as running (the shell's active states).
const ACTIVE_RUN_STATES: [&str; 4] = ["preparing", "starting", "running", "waiting"];

/// Required V2 tables and columns (all present since migration 055;
/// `projection_projects` is the V1 project table that V2 keeps using). A `statev2.sqlite`
/// missing any of them is "partial" (`UnknownFormat`).
const V2_REQUIRED: &[(&str, &[&str])] = &[
    (
        "orchestration_v2_projection_threads",
        &[
            "thread_id",
            "project_id",
            "title",
            "default_provider",
            "created_at",
            "updated_at",
            "archived_at",
            "deleted_at",
            "payload_json",
        ],
    ),
    (
        "orchestration_v2_projection_runs",
        &[
            "thread_id",
            "ordinal",
            "status",
            "requested_at",
            "completed_at",
        ],
    ),
    (
        "orchestration_v2_projection_provider_threads",
        &["thread_id", "updated_at", "payload_json"],
    ),
    (
        "orchestration_v2_projection_provider_turns",
        &["thread_id", "payload_json"],
    ),
    (
        "projection_projects",
        &["project_id", "title", "workspace_root"],
    ),
];

/// Optional V2 table: V1 threads imported into V2. Used only to find the frozen V1
/// `wraps` link of imported threads (they have no V2 provider threads).
const V2_LEGACY_IMPORTS: &str = "orchestration_v2_legacy_imports";

// ------------------------------------------------------------------------------------------
// V2 SQL — closed JSON path list. Every use of the V2 JSON column is `json_valid(…)`,
// `json_type(…, '<path>')` or `json_extract(…, '<path>')` with a path from this list:
//   threads:          $.modelSelection.model, $.modelSelection.options, $.lineage.parentThreadId
//   provider_threads: $.nativeThreadRef.nativeId, $.nativeThreadRef.driver,
//                     $.nativeThreadRef.strength
//   provider_turns:   $.turnTokenUsage.{usageStatus, inputTokens, outputTokens,
//                     cachedInputTokens, cacheCreationTokens, reasoningTokens}
// `?1` is a JSON array of thread IDs.
// ------------------------------------------------------------------------------------------

/// Newest V2 threads. Columns: thread_id, project_id, title, created_at, updated_at,
/// archived_at, deleted_at, default_provider, model, effort, parent thread id.
const V2_THREADS_SQL: &str = "SELECT thread_id, project_id, title, created_at, updated_at, archived_at, deleted_at, default_provider, \
CASE WHEN json_valid(payload_json) THEN CASE WHEN json_type(payload_json, '$.modelSelection.model') = 'text' THEN json_extract(payload_json, '$.modelSelection.model') END END, \
CASE WHEN json_valid(payload_json) THEN CASE json_type(payload_json, '$.modelSelection.options') \
WHEN 'array' THEN (SELECT json_extract(o.value, '$.value') FROM json_each(json_extract(payload_json, '$.modelSelection.options')) AS o WHERE CASE WHEN o.type = 'object' THEN json_type(o.value, '$.id') = 'text' AND json_extract(o.value, '$.id') IN ('reasoningEffort', 'effort', 'reasoning_effort') AND json_type(o.value, '$.value') = 'text' AND trim(json_extract(o.value, '$.value'), char(32, 9, 10, 11, 12, 13)) <> '' ELSE 0 END ORDER BY o.key LIMIT 1) \
WHEN 'object' THEN CASE \
WHEN json_type(json_extract(payload_json, '$.modelSelection.options'), '$.reasoningEffort') = 'text' AND trim(json_extract(json_extract(payload_json, '$.modelSelection.options'), '$.reasoningEffort'), char(32, 9, 10, 11, 12, 13)) <> '' THEN json_extract(json_extract(payload_json, '$.modelSelection.options'), '$.reasoningEffort') \
WHEN json_type(json_extract(payload_json, '$.modelSelection.options'), '$.reasoning_effort') = 'text' AND trim(json_extract(json_extract(payload_json, '$.modelSelection.options'), '$.reasoning_effort'), char(32, 9, 10, 11, 12, 13)) <> '' THEN json_extract(json_extract(payload_json, '$.modelSelection.options'), '$.reasoning_effort') \
WHEN json_type(json_extract(payload_json, '$.modelSelection.options'), '$.effort') = 'text' AND trim(json_extract(json_extract(payload_json, '$.modelSelection.options'), '$.effort'), char(32, 9, 10, 11, 12, 13)) <> '' THEN json_extract(json_extract(payload_json, '$.modelSelection.options'), '$.effort') \
END END END, \
CASE WHEN json_valid(payload_json) THEN CASE WHEN json_type(payload_json, '$.lineage.parentThreadId') = 'text' THEN json_extract(payload_json, '$.lineage.parentThreadId') END END \
FROM orchestration_v2_projection_threads ORDER BY updated_at DESC LIMIT ?1";

/// Provider threads of the selected app threads (oldest first). Columns: thread_id,
/// updated_at, native id, driver, strength.
const V2_PROVIDER_THREADS_SQL: &str = "SELECT thread_id, updated_at, \
CASE WHEN json_valid(payload_json) THEN CASE WHEN json_type(payload_json, '$.nativeThreadRef.nativeId') = 'text' THEN json_extract(payload_json, '$.nativeThreadRef.nativeId') END END, \
CASE WHEN json_valid(payload_json) THEN CASE WHEN json_type(payload_json, '$.nativeThreadRef.driver') = 'text' THEN json_extract(payload_json, '$.nativeThreadRef.driver') END END, \
CASE WHEN json_valid(payload_json) THEN CASE WHEN json_type(payload_json, '$.nativeThreadRef.strength') = 'text' THEN json_extract(payload_json, '$.nativeThreadRef.strength') END END \
FROM orchestration_v2_projection_provider_threads WHERE thread_id IN (SELECT value FROM json_each(?1)) ORDER BY updated_at ASC";

/// Per-turn token usage of the selected threads (upstream: input includes cache
/// reads/writes, output includes reasoning). Columns: thread_id, usageStatus, input, output,
/// cached input, cache creation, reasoning — numbers only when JSON type `integer`.
const V2_TURN_USAGE_SQL: &str = "SELECT thread_id, \
CASE WHEN json_valid(payload_json) THEN CASE WHEN json_type(payload_json, '$.turnTokenUsage.usageStatus') = 'text' THEN json_extract(payload_json, '$.turnTokenUsage.usageStatus') END END, \
CASE WHEN json_valid(payload_json) THEN CASE WHEN json_type(payload_json, '$.turnTokenUsage.inputTokens') = 'integer' THEN json_extract(payload_json, '$.turnTokenUsage.inputTokens') END END, \
CASE WHEN json_valid(payload_json) THEN CASE WHEN json_type(payload_json, '$.turnTokenUsage.outputTokens') = 'integer' THEN json_extract(payload_json, '$.turnTokenUsage.outputTokens') END END, \
CASE WHEN json_valid(payload_json) THEN CASE WHEN json_type(payload_json, '$.turnTokenUsage.cachedInputTokens') = 'integer' THEN json_extract(payload_json, '$.turnTokenUsage.cachedInputTokens') END END, \
CASE WHEN json_valid(payload_json) THEN CASE WHEN json_type(payload_json, '$.turnTokenUsage.cacheCreationTokens') = 'integer' THEN json_extract(payload_json, '$.turnTokenUsage.cacheCreationTokens') END END, \
CASE WHEN json_valid(payload_json) THEN CASE WHEN json_type(payload_json, '$.turnTokenUsage.reasoningTokens') = 'integer' THEN json_extract(payload_json, '$.turnTokenUsage.reasoningTokens') END END \
FROM orchestration_v2_projection_provider_turns WHERE thread_id IN (SELECT value FROM json_each(?1))";

/// Latest run (highest ordinal) per selected thread; columns only. Columns: thread_id,
/// status, requested_at, completed_at.
const V2_LATEST_RUN_SQL: &str = "SELECT thread_id, status, requested_at, completed_at FROM (\
SELECT thread_id, status, requested_at, completed_at, \
ROW_NUMBER() OVER (PARTITION BY thread_id ORDER BY ordinal DESC) AS _rn \
FROM orchestration_v2_projection_runs WHERE thread_id IN (SELECT value FROM json_each(?1))\
) WHERE _rn = 1";

/// Selected threads that were imported from V1 (column only).
const V2_LEGACY_IMPORTS_SQL: &str = "SELECT thread_id FROM orchestration_v2_legacy_imports \
WHERE thread_id IN (SELECT value FROM json_each(?1))";

// V1 plain columns (projected when present, `NULL` otherwise).
const V1_THREAD_FIELDS: &[&str] = &[
    "thread_id",
    "project_id",
    "title",
    "created_at",
    "updated_at",
    "deleted_at",
    "archived_at",
];
const SESSION_FIELDS: &[&str] = &[
    "thread_id",
    "status",
    "provider_name",
    "provider_instance_id",
    "active_turn_id",
    "updated_at",
];
const TURN_FIELDS: &[&str] = &[
    "thread_id",
    "turn_id",
    "state",
    "requested_at",
    "started_at",
    "completed_at",
];
const PROJECT_FIELDS: &[&str] = &["project_id", "title", "workspace_root"];

pub struct T3Adapter;

/// The configured base folder of the store folder `dir` (`<base>/userdata`): every access below
/// it is admitted under the base, so a `userdata` link is refused
/// ([`crate::locations::admission_root`]).
fn location_base(dir: &Path) -> &Path {
    admission_root(ADAPTER_ID, dir)
}

impl T3Adapter {
    /// Location candidates in priority order (pure): `T3CODE_HOME/userdata`, the default
    /// `~/.t3/userdata`, then `<custom>/userdata` for user-chosen custom bases
    /// (`Role::DataRoot`: a custom location names the same base folder as
    /// `T3CODE_HOME` and is read exactly like it).
    fn roots(env: &ScanEnv) -> Vec<LocationCandidate> {
        let mut out = Vec::new();
        let bases = env.env_candidate(ENV_HOME, Role::DataRoot).into_iter();
        let custom = env
            .custom_candidates(ADAPTER_ID)
            .into_iter()
            .filter(|c| c.role == Role::DataRoot);
        let userdata =
            |c: LocationCandidate| LocationCandidate::new(c.path.join(USERDATA), c.origin, c.role);
        out.extend(bases.map(userdata));
        out.push(LocationCandidate::at_default(
            env.home().join(DEFAULT_BASE).join(USERDATA),
            Role::DataRoot,
        ));
        out.extend(custom.map(userdata));
        out
    }
}

impl Adapter for T3Adapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        SOURCE
    }

    fn accent_color(&self) -> &'static str {
        "#ee82b4"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        Self::roots(env)
    }

    fn watch_roots(&self, _env: &ScanEnv) -> Vec<PathBuf> {
        // Watch `userdata` non-recursively so sibling caches/subdirectories don't flood watches.
        vec![]
    }

    fn watch_dirs_non_recursive(&self, env: &ScanEnv) -> Vec<PathBuf> {
        // `userdata` is watched only when it is admitted below its base folder (no
        // link or reparse point), exactly like it is read.
        let mut out: Vec<PathBuf> = Self::roots(env)
            .into_iter()
            .map(|c| c.path)
            .filter(|p| admit_dir(location_base(p), p).is_ok())
            .collect();
        out.dedup();
        out
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        for candidate in Self::roots(env) {
            let dir = &candidate.path;
            if std::fs::symlink_metadata(dir).is_err() {
                continue;
            }
            if admit_dir(location_base(dir), dir).is_err() {
                // A refused `userdata` (link, special file) is an indicator so `collect`
                // reports it as `Rejected`; nothing is probed through it.
                return Presence::indicators(Some(dir.to_string_lossy().into_owned()));
            }
            for name in [V2_DB, V1_DB] {
                let db = dir.join(name);
                if db.is_file() {
                    return Presence::indicators(Some(db.to_string_lossy().into_owned()));
                }
            }
        }
        Presence::Absent
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let mut out = AdapterOutput::default();
        let mut physical = PhysicalDedup::default();
        let mut seen_ids: HashSet<String> = HashSet::new();
        // Admission before deduplication: a refused `userdata` alias never displaces
        // an admitted location reaching the same folder.
        let mut admitted_keys: HashSet<PathBuf> = HashSet::new();
        let mut refused: HashSet<PathBuf> = HashSet::new();
        for candidate in Self::roots(ctx.env) {
            let dir = candidate.path.as_path();
            if std::fs::symlink_metadata(dir).is_err() {
                continue;
            }
            let root = location_base(dir);
            match admit_dir(root, dir) {
                Ok(()) => {
                    if admitted_keys.insert(dedup_key(dir)) {
                        collect_location(
                            &candidate,
                            root,
                            ctx,
                            &mut physical,
                            &mut seen_ids,
                            &mut out,
                        );
                    }
                }
                Err(rejection) => {
                    if refused.insert(dir.to_path_buf()) {
                        out.stores.push(StoreReport::new(
                            dir,
                            ctx.home,
                            candidate.origin.clone(),
                            StoreStatus::Rejected {
                                reason: rejection.reason().to_string(),
                            },
                        ));
                    }
                }
            }
        }
        out.sessions.sort_by(|a, b| {
            b.updated_at
                .unwrap_or(0.0)
                .total_cmp(&a.updated_at.unwrap_or(0.0))
                .then_with(|| b.id.cmp(&a.id))
        });
        out
    }
}

// ------------------------------------------------------------------------------------------
// Decision matrix per location
// ------------------------------------------------------------------------------------------

fn present(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Lazily evaluated server liveness of one location.
struct Liveness<'a> {
    root: &'a Path,
    dir: &'a Path,
    value: Option<(bool, Option<String>)>,
}

impl Liveness<'_> {
    fn get(&mut self) -> (bool, Option<String>) {
        self.value
            .get_or_insert_with(|| server_live(self.root, self.dir))
            .clone()
    }
}

/// Read one admitted store folder `candidate.path` (`<base>/userdata`). Every file access is
/// admitted below `root`, the configured base folder, never below `userdata`
/// itself.
fn collect_location(
    candidate: &LocationCandidate,
    root: &Path,
    ctx: &CollectContext<'_>,
    physical: &mut PhysicalDedup,
    seen_ids: &mut HashSet<String>,
    out: &mut AdapterOutput,
) {
    let dir = candidate.path.as_path();
    let v2_path = dir.join(V2_DB);
    let v1_path = dir.join(V1_DB);
    // A database reached through two locations is read once. Admission comes
    // first: a refused alias (e.g. `statev2.sqlite` linking to `state.sqlite`)
    // is reported but never claims the physical identity of the file it points to.
    let mut claim = |path: &Path| {
        present(path) && (db_signature(root, path).is_err() || physical.first_visit(path))
    };
    let v2_present = claim(&v2_path);
    let v1_present = claim(&v1_path);
    if !v2_present && !v1_present {
        return;
    }
    let mut live = Liveness {
        root,
        dir,
        value: None,
    };
    let report = |path: &Path, status: StoreStatus| {
        StoreReport::new(path, ctx.home, candidate.origin.clone(), status)
    };

    let mut v2_usable = false;
    if v2_present {
        match load_db(root, &v2_path, DbKind::V2) {
            Ok(db) => match &db.content {
                DbContent::V2(data) => {
                    v2_usable = true;
                    let (is_live, pid) = if data.threads.is_empty() {
                        (false, None)
                    } else {
                        live.get()
                    };
                    let sessions = v2_sessions(data, &v2_path, is_live, pid.as_deref(), ctx.now);
                    push_sessions(out, seen_ids, sessions);
                    out.warnings.extend(data.warnings.iter().cloned());
                    out.stores.push(report(
                        &v2_path,
                        recognized(FORMAT_V2, data.threads.is_empty()),
                    ));
                }
                DbContent::Unknown { missing } => {
                    let store = report(
                        &v2_path,
                        StoreStatus::UnknownFormat {
                            expected: EXPECTED_V2.to_string(),
                        },
                    )
                    .with_note(missing_note(missing));
                    out.warnings
                        .push(unknown_format_warning(SOURCE, &store, EXPECTED_V2));
                    out.stores.push(store);
                }
                DbContent::V1(_) => {}
            },
            Err(err) => {
                out.warnings.push(err.warning(&v2_path));
                out.stores.push(report(&v2_path, err.status()));
            }
        }
    }

    if !v1_present {
        return;
    }
    if v2_usable {
        // Matrix rows 1/2: V2 is current; the V1 file is T3's pre-migration copy.
        // It is not opened and its threads are never shown as current.
        out.stores.push(
            report(
                &v1_path,
                StoreStatus::Recognized {
                    format: FORMAT_V1.to_string(),
                },
            )
            .with_note(NOTE_LEGACY),
        );
        return;
    }
    // Matrix rows 3/4/5: V1 fallback (stale when a statev2.sqlite exists) or V1 only.
    let fallback = v2_present;
    match load_db(root, &v1_path, DbKind::V1) {
        Ok(db) => match &db.content {
            DbContent::V1(data) => {
                let (is_live, pid) = if data.threads.is_empty() {
                    (false, None)
                } else {
                    live.get()
                };
                let mut sessions = v1_sessions(data, &v1_path, is_live, pid.as_deref(), ctx.now);
                let mut store = report(&v1_path, recognized(FORMAT_V1, data.threads.is_empty()));
                if fallback {
                    for s in &mut sessions {
                        s.evidence
                            .push_str("; stale pre-migration copy (statev2.sqlite not usable)");
                    }
                    store = store.with_note(NOTE_STALE);
                    out.warnings.push(format!(
                        "T3 Code: {} is not usable; showing the stale pre-migration copy {} instead",
                        v2_path.display(),
                        v1_path.display()
                    ));
                }
                push_sessions(out, seen_ids, sessions);
                out.warnings.extend(data.warnings.iter().cloned());
                out.stores.push(store);
            }
            DbContent::Unknown { missing } => {
                let store = report(
                    &v1_path,
                    StoreStatus::UnknownFormat {
                        expected: EXPECTED_V1.to_string(),
                    },
                )
                .with_note(missing_note(missing));
                out.warnings
                    .push(unknown_format_warning(SOURCE, &store, EXPECTED_V1));
                out.stores.push(store);
            }
            DbContent::V2(_) => {}
        },
        Err(err) => {
            out.warnings.push(err.warning(&v1_path));
            out.stores.push(report(&v1_path, err.status()));
        }
    }
}

fn recognized(format: &str, empty: bool) -> StoreStatus {
    if empty {
        StoreStatus::RecognizedEmpty {
            format: format.to_string(),
        }
    } else {
        StoreStatus::Recognized {
            format: format.to_string(),
        }
    }
}

fn missing_note(missing: &[String]) -> String {
    const SHOWN: usize = 4;
    let mut note = format!(
        "missing {}",
        missing
            .iter()
            .take(SHOWN)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    );
    if missing.len() > SHOWN {
        note.push_str(&format!(" and {} more", missing.len() - SHOWN));
    }
    note
}

/// Add sessions whose T3 thread was not produced by a higher-priority location yet. The key is
/// the thread ID, not the public ID: a copy of the same database under another location can
/// carry another project path (and so another profile segment), but it is the same thread.
/// Thread IDs are unique within one database.
fn push_sessions(out: &mut AdapterOutput, seen_ids: &mut HashSet<String>, sessions: Vec<Session>) {
    for s in sessions {
        let prefix = prefixed_id(SOURCE, &s.profile, "");
        let thread_id = s.id.strip_prefix(&prefix).unwrap_or(&s.id).to_string();
        if seen_ids.insert(thread_id) {
            out.sessions.push(s);
        }
    }
}

// ------------------------------------------------------------------------------------------
// Loading (in-process cache keyed by database path + signature)
// ------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum DbKind {
    V1,
    V2,
}

enum LoadError {
    Rejected(Rejection),
    Sqlite(rusqlite::Error),
}

impl LoadError {
    fn warning(&self, path: &Path) -> String {
        // Only fixed texts: the admission reason or the error class. A SQLite
        // message can quote names taken from the database (`malformed database schema (…)`).
        let reason = match self {
            Self::Rejected(r) => r.reason(),
            Self::Sqlite(e) => sqlite_error_category(e),
        };
        format!("T3 Code store unreadable ({}): {reason}", path.display())
    }

    fn status(&self) -> StoreStatus {
        match self {
            Self::Rejected(r) => StoreStatus::Rejected {
                reason: r.reason().to_string(),
            },
            Self::Sqlite(_) => StoreStatus::Unreadable {
                detail: UNREADABLE_DETAIL.to_string(),
            },
        }
    }
}

impl From<rusqlite::Error> for LoadError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}

enum DbContent {
    V1(V1Data),
    V2(V2Data),
    /// No known schema; `missing` lists absent tables/columns (names only).
    Unknown {
        missing: Vec<String>,
    },
}

struct CachedT3Db {
    sig: DbSignature,
    content: DbContent,
}

fn t3_db_cache() -> &'static Mutex<HashMap<PathBuf, Arc<CachedT3Db>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<CachedT3Db>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load_db(root: &Path, database: &Path, kind: DbKind) -> Result<Arc<CachedT3Db>, LoadError> {
    let sig_before = db_signature(root, database).map_err(LoadError::Rejected)?;
    let cache_key = database.to_path_buf();
    let cached_hit = {
        let guard = t3_db_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&cache_key)
            .filter(|c| c.sig == sig_before)
            .cloned()
    };
    if let Some(hit) = cached_hit {
        return Ok(hit);
    }

    let conn = open_sqlite_readonly(root, database)?;
    let names: &[&str] = match kind {
        DbKind::V1 => &V1_READ_TABLES,
        DbKind::V2 => &V2_READ_TABLES,
    };
    let (tables, other) = table_set(&conn, names)?;
    let content = if !other.is_empty() {
        DbContent::Unknown { missing: other }
    } else {
        match kind {
            DbKind::V1 => read_v1(&conn, &tables)?,
            DbKind::V2 => read_v2(&conn, &tables)?,
        }
    };
    drop(conn);

    let sig_after = db_signature(root, database);
    let entry = Arc::new(CachedT3Db {
        sig: sig_before.clone(),
        content,
    });
    if sig_after.as_ref() == Ok(&sig_before) {
        let mut guard = t3_db_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(cache_key, Arc::clone(&entry));
    }
    Ok(entry)
}

// ------------------------------------------------------------------------------------------
// SQL helpers
// ------------------------------------------------------------------------------------------

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Tables of a V1 `state.sqlite` this adapter reads.
const V1_READ_TABLES: [&str; 5] = [
    "projection_threads",
    "projection_turns",
    "projection_thread_sessions",
    "projection_projects",
    "provider_session_runtime",
];

/// Tables of a V2 `statev2.sqlite` this adapter reads (including the copied V1 tables used for
/// the frozen link of imported threads).
const V2_READ_TABLES: [&str; 8] = [
    "orchestration_v2_projection_threads",
    "orchestration_v2_projection_runs",
    "orchestration_v2_projection_provider_threads",
    "orchestration_v2_projection_provider_turns",
    "projection_projects",
    V2_LEGACY_IMPORTS,
    "projection_thread_sessions",
    "provider_session_runtime",
];

/// Presence of the tables this adapter reads, resolved like SQLite resolves names
/// (case-insensitive, `admit::schema_object`): the ordinary tables by their canonical
/// lower-case name, and the names that are a view or virtual table (such a store
/// is an unknown format, never a silent fallback).
fn table_set(
    conn: &Connection,
    names: &[&str],
) -> rusqlite::Result<(HashSet<String>, Vec<String>)> {
    let mut tables = HashSet::new();
    let mut other = Vec::new();
    for &name in names {
        match schema_object(conn, name)? {
            SchemaObject::Table => {
                tables.insert(name.to_string());
            }
            SchemaObject::Absent => {}
            SchemaObject::Other => other.push(format!("table {name} (view or virtual table)")),
        }
    }
    Ok((tables, other))
}

fn column_set(conn: &Connection, table: &str) -> rusqlite::Result<HashSet<String>> {
    let sql = format!("PRAGMA table_info({})", quote_ident(table));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
    Ok(rows.flatten().collect())
}

fn build_projection(cols: &HashSet<String>, fields: &[&str]) -> String {
    fields
        .iter()
        .map(|&f| {
            if cols.contains(f) {
                format!("{} AS {}", quote_ident(f), quote_ident(f))
            } else {
                format!("NULL AS {}", quote_ident(f))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// SQL: the text at `path` inside the JSON column `col`, or `NULL` (invalid JSON, other type).
fn sql_json_text(col: &str, path: &str) -> String {
    format!(
        "CASE WHEN json_valid({col}) THEN CASE WHEN json_type({col}, '{path}') = 'text' \
         THEN json_extract({col}, '{path}') END END"
    )
}

/// SQL: the reasoning effort from a T3 `ModelSelection.options` value at `path` inside the JSON
/// column `col`: list form `[{id, value}]` (first entry with id
/// `reasoningEffort`/`effort`/`reasoning_effort` and a non-blank text value) or the older
/// object form (`reasoningEffort`, then `reasoning_effort`, then `effort`). Only that text
/// value leaves SQLite.
fn sql_json_effort(col: &str, path: &str) -> String {
    const WS: &str = "char(32, 9, 10, 11, 12, 13)";
    let opts = format!("json_extract({col}, '{path}')");
    let object_key = |key: &str| {
        format!(
            "WHEN json_type({opts}, '$.{key}') = 'text' AND trim(json_extract({opts}, '$.{key}'), {WS}) <> '' \
             THEN json_extract({opts}, '$.{key}')"
        )
    };
    format!(
        "CASE WHEN json_valid({col}) THEN CASE json_type({col}, '{path}') \
         WHEN 'array' THEN (SELECT json_extract(o.value, '$.value') FROM json_each({opts}) AS o \
         WHERE CASE WHEN o.type = 'object' THEN json_type(o.value, '$.id') = 'text' \
         AND json_extract(o.value, '$.id') IN ('reasoningEffort', 'effort', 'reasoning_effort') \
         AND json_type(o.value, '$.value') = 'text' \
         AND trim(json_extract(o.value, '$.value'), {WS}) <> '' ELSE 0 END ORDER BY o.key LIMIT 1) \
         WHEN 'object' THEN CASE {} {} {} END END END",
        object_key("reasoningEffort"),
        object_key("reasoning_effort"),
        object_key("effort"),
    )
}

/// JSON array text of `ids` for the `json_each(?1)` filters.
fn ids_param(ids: &[&str]) -> String {
    serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string())
}

fn chunk_params(chunk: &[&str]) -> Vec<rusqlite::types::Value> {
    chunk
        .iter()
        .map(|id| rusqlite::types::Value::Text((*id).to_string()))
        .collect()
}

fn val_str(r: &rusqlite::Row<'_>, idx: usize) -> Option<String> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Text(b) => std::str::from_utf8(b)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string),
        ValueRef::Integer(i) => Some(i.to_string()),
        _ => None,
    }
}

/// A text value only (no number coercion), for values extracted from JSON.
fn val_text(r: &rusqlite::Row<'_>, idx: usize) -> Option<String> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Text(b) => std::str::from_utf8(b).ok().map(str::to_string),
        _ => None,
    }
}

fn val_epoch(r: &rusqlite::Row<'_>, idx: usize) -> Option<f64> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Integer(i) => parse_epoch_f64(i as f64),
        ValueRef::Real(f) => parse_epoch_f64(f),
        ValueRef::Text(b) => std::str::from_utf8(b).ok().and_then(parse_epoch_str),
        _ => None,
    }
}

fn val_count(r: &rusqlite::Row<'_>, idx: usize) -> Option<u64> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Integer(i) => u64::try_from(i).ok(),
        _ => None,
    }
}

/// A model or reasoning-effort label: trimmed, non-empty, short, no control characters.
fn clean_label(raw: Option<String>) -> Option<String> {
    let raw = raw?;
    let t = raw.trim();
    (!t.is_empty() && t.chars().count() <= MAX_LABEL_CHARS && !t.chars().any(char::is_control))
        .then(|| t.to_string())
}

/// An identifier (thread/session ID from JSON): one safe path segment, else `None`.
fn clean_id(raw: Option<String>) -> Option<String> {
    raw.filter(|s| is_safe_id_component(s))
}

// ------------------------------------------------------------------------------------------
// V1 reader (`state.sqlite`)
// ------------------------------------------------------------------------------------------

struct ThreadRow {
    thread_id: String,
    project_id: Option<String>,
    title: Option<String>,
    created_at: Option<f64>,
    updated_at: Option<f64>,
    deleted_at: Option<f64>,
    archived_at: Option<f64>,
    selected_model: Option<String>,
    selected_reasoning_effort: Option<String>,
    latest_user_message_at: Option<f64>,
}

struct ThreadSessionRow {
    status: Option<String>,
    provider_name: Option<String>,
    provider_instance_id: Option<String>,
    updated_at: Option<f64>,
}

struct TurnRow {
    state: Option<String>,
    requested_at: Option<f64>,
    started_at: Option<f64>,
    completed_at: Option<f64>,
}

struct ProjectRow {
    title: Option<String>,
    workspace_root: Option<String>,
}

struct RuntimeRow {
    last_seen_at: Option<f64>,
    payload_model: Option<String>,
    payload_reasoning_effort: Option<String>,
    cursor_session_id: Option<String>,
    cursor_thread_id: Option<String>,
    cursor_resume: Option<String>,
}

struct V1Data {
    has_turns: bool,
    threads: Vec<ThreadRow>,
    sessions_by_thread: HashMap<String, ThreadSessionRow>,
    turns_by_thread: HashMap<String, TurnRow>,
    projects: HashMap<String, ProjectRow>,
    runtime_by_thread: HashMap<String, RuntimeRow>,
    warnings: Vec<String>,
}

fn read_v1(conn: &Connection, tables: &HashSet<String>) -> rusqlite::Result<DbContent> {
    if !tables.contains("projection_threads") {
        return Ok(DbContent::Unknown {
            missing: vec!["table projection_threads".to_string()],
        });
    }
    let thread_cols = column_set(conn, "projection_threads")?;
    if !thread_cols.contains("thread_id") {
        return Ok(DbContent::Unknown {
            missing: vec!["column projection_threads.thread_id".to_string()],
        });
    }

    let mut warnings = Vec::new();
    let mut proj = build_projection(&thread_cols, V1_THREAD_FIELDS);
    if thread_cols.contains("model_selection_json") {
        let col = quote_ident("model_selection_json");
        proj.push_str(&format!(
            ", {} AS _model, {} AS _effort",
            sql_json_text(&col, "$.model"),
            sql_json_effort(&col, "$.options")
        ));
    } else {
        proj.push_str(", NULL AS _model, NULL AS _effort");
    }
    proj.push_str(&format!(
        ", {}",
        if thread_cols.contains("latest_user_message_at") {
            quote_ident("latest_user_message_at")
        } else {
            "NULL".to_string()
        }
    ));
    // Never use `COALESCE(col, '') DESC`: in SQLite TEXT sorts higher than numeric epochs!
    let order_sql = if thread_cols.contains("updated_at") {
        format!("{} DESC", quote_ident("updated_at"))
    } else if thread_cols.contains("created_at") {
        format!("{} DESC", quote_ident("created_at"))
    } else {
        "1".to_string()
    };
    let sql = format!("SELECT {proj} FROM projection_threads ORDER BY {order_sql} LIMIT ?1");
    let mut threads = Vec::new();
    {
        let mut stmt = conn.prepare(&sql)?;
        let mut iter = stmt.query([MAX_THREADS as i64])?;
        while let Some(r) = iter.next()? {
            let Some(tid) = val_str(r, 0) else { continue };
            threads.push(ThreadRow {
                thread_id: tid,
                project_id: val_str(r, 1),
                title: val_str(r, 2),
                created_at: val_epoch(r, 3),
                updated_at: val_epoch(r, 4),
                deleted_at: val_epoch(r, 5),
                archived_at: val_epoch(r, 6),
                selected_model: clean_label(val_text(r, 7)),
                selected_reasoning_effort: clean_label(val_text(r, 8)),
                latest_user_message_at: val_epoch(r, 9),
            });
        }
    }
    if threads.len() == MAX_THREADS {
        warnings.push(format!(
            "T3 Code threads limited to {MAX_THREADS} newest rows"
        ));
    }

    let thread_ids: Vec<&str> = threads.iter().map(|t| t.thread_id.as_str()).collect();
    let project_ids: Vec<&str> = threads
        .iter()
        .filter_map(|t| t.project_id.as_deref())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let sessions_by_thread = load_v1_sessions(conn, tables, &thread_ids)?;
    let has_turns = tables.contains("projection_turns");
    let turns_by_thread = load_v1_turns(conn, tables, &thread_ids)?;
    let projects = load_projects(conn, tables, &project_ids)?;
    let runtime_by_thread = load_v1_runtime(conn, tables, &thread_ids, true)?;

    Ok(DbContent::V1(V1Data {
        has_turns,
        threads,
        sessions_by_thread,
        turns_by_thread,
        projects,
        runtime_by_thread,
        warnings,
    }))
}

/// Scoped child-table query: fetch ONLY rows belonging to the selected threads.
fn load_v1_sessions(
    conn: &Connection,
    tables: &HashSet<String>,
    thread_ids: &[&str],
) -> rusqlite::Result<HashMap<String, ThreadSessionRow>> {
    let mut out = HashMap::new();
    if thread_ids.is_empty() || !tables.contains("projection_thread_sessions") {
        return Ok(out);
    }
    let cols = column_set(conn, "projection_thread_sessions")?;
    if !cols.contains("thread_id") {
        return Ok(out);
    }
    let proj = build_projection(&cols, SESSION_FIELDS);
    let order_sql = if cols.contains("updated_at") {
        format!(" ORDER BY {} ASC", quote_ident("updated_at"))
    } else {
        String::new()
    };
    for chunk in thread_ids.chunks(IN_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT {proj} FROM projection_thread_sessions WHERE thread_id IN ({placeholders}){order_sql}"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut iter = stmt.query(rusqlite::params_from_iter(chunk_params(chunk)))?;
        while let Some(r) = iter.next()? {
            let Some(tid) = val_str(r, 0) else { continue };
            out.insert(
                tid,
                ThreadSessionRow {
                    status: val_str(r, 1),
                    provider_name: val_str(r, 2),
                    provider_instance_id: val_str(r, 3),
                    updated_at: val_epoch(r, 5),
                },
            );
        }
    }
    Ok(out)
}

fn load_v1_turns(
    conn: &Connection,
    tables: &HashSet<String>,
    thread_ids: &[&str],
) -> rusqlite::Result<HashMap<String, TurnRow>> {
    let mut out = HashMap::new();
    if thread_ids.is_empty() || !tables.contains("projection_turns") {
        return Ok(out);
    }
    let cols = column_set(conn, "projection_turns")?;
    if !cols.contains("thread_id") {
        return Ok(out);
    }
    let proj = build_projection(&cols, TURN_FIELDS);
    let mut order_parts = Vec::new();
    for c in ["requested_at", "started_at", "completed_at"] {
        if cols.contains(c) {
            order_parts.push(format!("{} DESC", quote_ident(c)));
        }
    }
    let win_order = if order_parts.is_empty() {
        "1".to_string()
    } else {
        order_parts.join(", ")
    };
    for chunk in thread_ids.chunks(IN_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT thread_id, turn_id, state, requested_at, started_at, completed_at FROM (\
                 SELECT {proj}, ROW_NUMBER() OVER (PARTITION BY thread_id ORDER BY {win_order}) AS _rn \
                 FROM projection_turns WHERE thread_id IN ({placeholders})\
             ) WHERE _rn = 1"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut iter = stmt.query(rusqlite::params_from_iter(chunk_params(chunk)))?;
        while let Some(r) = iter.next()? {
            let Some(tid) = val_str(r, 0) else { continue };
            out.insert(
                tid,
                TurnRow {
                    state: val_str(r, 2),
                    requested_at: val_epoch(r, 3),
                    started_at: val_epoch(r, 4),
                    completed_at: val_epoch(r, 5),
                },
            );
        }
    }
    Ok(out)
}

/// Projects (V1 and V2 both use `projection_projects`).
fn load_projects(
    conn: &Connection,
    tables: &HashSet<String>,
    project_ids: &[&str],
) -> rusqlite::Result<HashMap<String, ProjectRow>> {
    let mut out = HashMap::new();
    if project_ids.is_empty() || !tables.contains("projection_projects") {
        return Ok(out);
    }
    let cols = column_set(conn, "projection_projects")?;
    if !cols.contains("project_id") {
        return Ok(out);
    }
    let proj = build_projection(&cols, PROJECT_FIELDS);
    for chunk in project_ids.chunks(IN_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql =
            format!("SELECT {proj} FROM projection_projects WHERE project_id IN ({placeholders})");
        let mut stmt = conn.prepare(&sql)?;
        let mut iter = stmt.query(rusqlite::params_from_iter(chunk_params(chunk)))?;
        while let Some(r) = iter.next()? {
            let Some(pid) = val_str(r, 0) else { continue };
            out.insert(
                pid,
                ProjectRow {
                    title: val_str(r, 1),
                    workspace_root: val_str(r, 2),
                },
            );
        }
    }
    Ok(out)
}

/// `provider_session_runtime`: last-seen time, model/effort (only `with_payload`) and resume
/// IDs, each extracted by SQLite from a fixed JSON path (never the whole JSON value).
fn load_v1_runtime(
    conn: &Connection,
    tables: &HashSet<String>,
    thread_ids: &[&str],
    with_payload: bool,
) -> rusqlite::Result<HashMap<String, RuntimeRow>> {
    let mut out = HashMap::new();
    if thread_ids.is_empty() || !tables.contains("provider_session_runtime") {
        return Ok(out);
    }
    let cols = column_set(conn, "provider_session_runtime")?;
    if !cols.contains("thread_id") {
        return Ok(out);
    }
    let last_seen = if cols.contains("last_seen_at") {
        quote_ident("last_seen_at")
    } else {
        "NULL".to_string()
    };
    let cursor = |path: &str| {
        if cols.contains("resume_cursor_json") {
            sql_json_text(&quote_ident("resume_cursor_json"), path)
        } else {
            "NULL".to_string()
        }
    };
    let (payload_model, selection_model, selection_effort) =
        if with_payload && cols.contains("runtime_payload_json") {
            let col = quote_ident("runtime_payload_json");
            (
                sql_json_text(&col, "$.model"),
                sql_json_text(&col, "$.modelSelection.model"),
                sql_json_effort(&col, "$.modelSelection.options"),
            )
        } else {
            ("NULL".into(), "NULL".into(), "NULL".into())
        };
    let proj = format!(
        "thread_id, {last_seen}, {}, {}, {}, {payload_model}, {selection_model}, {selection_effort}",
        cursor("$.sessionId"),
        cursor("$.threadId"),
        cursor("$.resume"),
    );
    let order_sql = if cols.contains("last_seen_at") {
        format!(" ORDER BY {} ASC", quote_ident("last_seen_at"))
    } else {
        String::new()
    };
    for chunk in thread_ids.chunks(IN_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT {proj} FROM provider_session_runtime WHERE thread_id IN ({placeholders}){order_sql}"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut iter = stmt.query(rusqlite::params_from_iter(chunk_params(chunk)))?;
        while let Some(r) = iter.next()? {
            let Some(tid) = val_str(r, 0) else { continue };
            let payload_model = clean_label(val_text(r, 5));
            let selection_model = clean_label(val_text(r, 6));
            out.insert(
                tid,
                RuntimeRow {
                    last_seen_at: val_epoch(r, 1),
                    payload_model: payload_model.or(selection_model),
                    payload_reasoning_effort: clean_label(val_text(r, 7)),
                    cursor_session_id: clean_id(val_text(r, 2)),
                    cursor_thread_id: clean_id(val_text(r, 3)),
                    cursor_resume: clean_id(val_text(r, 4)),
                },
            );
        }
    }
    Ok(out)
}

fn v1_sessions(
    db: &V1Data,
    database: &Path,
    live: bool,
    live_pid: Option<&str>,
    now: f64,
) -> Vec<Session> {
    let mut out = Vec::with_capacity(db.threads.len());
    for thread in &db.threads {
        let sess = db.sessions_by_thread.get(&thread.thread_id);
        let turn = db.turns_by_thread.get(&thread.thread_id);
        let proj = thread
            .project_id
            .as_deref()
            .and_then(|p| db.projects.get(p));
        let rt = db.runtime_by_thread.get(&thread.thread_id);

        let profile = project_profile(proj);
        let model = thread
            .selected_model
            .clone()
            .or_else(|| rt.and_then(|r| r.payload_model.clone()));
        let reasoning_effort = thread
            .selected_reasoning_effort
            .clone()
            .or_else(|| rt.and_then(|r| r.payload_reasoning_effort.clone()));

        let updated_at = [
            thread.updated_at,
            thread.latest_user_message_at,
            thread.created_at,
            sess.and_then(|s| s.updated_at),
            turn.and_then(|t| t.completed_at),
            turn.and_then(|t| t.started_at),
            turn.and_then(|t| t.requested_at),
            rt.and_then(|r| r.last_seen_at),
            thread.deleted_at,
            thread.archived_at,
        ]
        .into_iter()
        .flatten()
        .reduce(f64::max);

        let session_status = sess.and_then(|s| s.status.as_deref());
        let turn_state = turn.and_then(|t| t.state.as_deref());
        let provider = sess
            .and_then(|s| {
                clean_label(s.provider_name.clone())
                    .or_else(|| clean_label(s.provider_instance_id.clone()))
            })
            .map(|p| format!("provider {p}"));

        let (status, evidence) = compute_status_v1(
            thread.deleted_at,
            thread.archived_at,
            updated_at,
            session_status,
            turn_state,
            db.has_turns,
            live,
            live_pid,
            provider.as_deref(),
            now,
        );

        let mut row = Session::new(
            prefixed_id(SOURCE, &profile, &thread.thread_id),
            SOURCE,
            &profile,
            database.to_string_lossy(),
        );
        row.model = model;
        row.reasoning_effort = reasoning_effort;
        row.title = thread.title.clone();
        row.updated_at = updated_at;
        row.started_at = thread.created_at;
        row.status = status;
        row.evidence = evidence;
        row.cwd = proj.and_then(|p| p.workspace_root.clone());
        row.channel = Some("desktop".to_string());
        row.links = build_links(sess.and_then(|s| s.provider_name.as_deref()), rt);
        if row.status == Status::Active {
            row.live = Some(true);
        }
        out.push(row);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn compute_status_v1(
    deleted_at: Option<f64>,
    archived_at: Option<f64>,
    updated_at: Option<f64>,
    session_status: Option<&str>,
    turn_state: Option<&str>,
    has_turns: bool,
    live: bool,
    live_pid: Option<&str>,
    provider: Option<&str>,
    now: f64,
) -> (Status, String) {
    let mut extras = Vec::new();
    if let Some(p) = provider {
        extras.push(p.to_string());
    }
    extras.push("T3 does not persist session-owned token totals".to_string());
    let suffix = format!("; {}", extras.join("; "));

    if deleted_at.is_some() {
        return (Status::Ended, format!("recorded deleted_at{suffix}"));
    }
    if archived_at.is_some() {
        return (Status::Idle, format!("recorded archived_at{suffix}"));
    }

    let is_live_sess = matches!(session_status, Some("running" | "starting"));
    let starting = session_status == Some("starting");
    let running_turn = turn_state == Some("running") && is_live_sess;

    if live && is_live_sess && (starting || running_turn || !has_turns) {
        let who = live_label(live_pid);
        let proof = if starting {
            format!("session starting; {who}")
        } else if running_turn {
            format!("running T3 turn; {who}")
        } else {
            format!("session {}; {who}", session_status.unwrap_or("running"))
        };
        return (Status::Active, format!("{proof}{suffix}"));
    }

    if is_live_sess && !live {
        let leftover = format!(
            "session {} without live t3code process",
            session_status.unwrap_or("running")
        );
        if updated_at.is_some_and(|u| now - u <= RECENT_FALLBACK_SECS) {
            return (Status::Recent, format!("{leftover}{suffix}"));
        }
        return (Status::Idle, format!("{leftover}{suffix}"));
    }

    if updated_at.is_some_and(|u| now - u <= RECENT_FALLBACK_SECS) {
        return (
            Status::Recent,
            format!("recent heuristic from recorded update time (<=1h; not live proof){suffix}"),
        );
    }
    if updated_at.is_some() {
        let label = match session_status {
            Some(st) => format!("session {st}"),
            None => "recorded thread activity; no live-session evidence".to_string(),
        };
        return (Status::Idle, format!("{label}{suffix}"));
    }
    (
        Status::Unknown,
        format!("no usable update time or live-session evidence{suffix}"),
    )
}

fn live_label(live_pid: Option<&str>) -> String {
    match live_pid {
        Some(pid) => format!("live t3code pid {pid}"),
        None => "live t3code process".to_string(),
    }
}

/// The V1 `wraps` link from the provider name and the resume cursor.
fn build_links(provider: Option<&str>, rt: Option<&RuntimeRow>) -> Option<Vec<SessionLink>> {
    let id = v1_link_target(provider, rt)?;
    Some(vec![SessionLink {
        kind: "wraps".to_string(),
        id,
    }])
}

fn v1_link_target(provider: Option<&str>, rt: Option<&RuntimeRow>) -> Option<String> {
    let rt = rt?;
    let sid = match provider? {
        "grok" => rt.cursor_session_id.as_deref()?,
        "codex" => rt.cursor_thread_id.as_deref()?,
        "claudeAgent" => rt.cursor_resume.as_deref()?,
        _ => return None,
    };
    wrapped_session_id(provider?, sid)
}

/// Public ID of the session a T3 thread wraps (same scheme for V1 and V2).
fn wrapped_session_id(driver: &str, native_id: &str) -> Option<String> {
    if !is_safe_id_component(native_id) {
        return None;
    }
    let prefix = match driver {
        "grok" => "grok:default:",
        "codex" => "codex:default:",
        "claudeAgent" => "claude-code:default:",
        _ => return None,
    };
    Some(format!("{prefix}{native_id}"))
}

// ------------------------------------------------------------------------------------------
// V2 reader (`statev2.sqlite`)
// ------------------------------------------------------------------------------------------

struct V2Thread {
    thread_id: String,
    project_id: Option<String>,
    title: Option<String>,
    created_at: Option<f64>,
    updated_at: Option<f64>,
    archived_at: Option<f64>,
    deleted_at: Option<f64>,
    /// Provider *instance* ID (not the driver).
    default_provider: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    parent_thread_id: Option<String>,
}

struct ProviderRef {
    updated_at: Option<f64>,
    native_id: Option<String>,
    driver: Option<String>,
    strength: Option<String>,
}

struct RunRow {
    status: Option<String>,
    requested_at: Option<f64>,
    completed_at: Option<f64>,
}

#[derive(Default)]
struct TurnUsage {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    reasoning: Option<u64>,
    /// A counted turn reported `partial` usage or lacked input/output.
    partial: bool,
}

fn add_opt(acc: &mut Option<u64>, value: Option<u64>) {
    if let Some(v) = value {
        *acc = Some(acc.unwrap_or(0).saturating_add(v));
    }
}

/// Frozen V1 link of an imported thread: provider name and resume cursor from the copied V1
/// tables inside `statev2.sqlite`.
struct LegacyLink {
    provider: Option<String>,
    runtime: RuntimeRow,
}

struct V2Data {
    threads: Vec<V2Thread>,
    projects: HashMap<String, ProjectRow>,
    provider_refs: HashMap<String, Vec<ProviderRef>>,
    latest_runs: HashMap<String, RunRow>,
    usage: HashMap<String, TurnUsage>,
    legacy_links: HashMap<String, LegacyLink>,
    warnings: Vec<String>,
}

/// Missing required V2 tables/columns (names only).
fn v2_missing(conn: &Connection, tables: &HashSet<String>) -> rusqlite::Result<Vec<String>> {
    let mut missing = Vec::new();
    for (table, cols) in V2_REQUIRED {
        if !tables.contains(*table) {
            missing.push(format!("table {table}"));
            continue;
        }
        let have = column_set(conn, table)?;
        missing.extend(
            cols.iter()
                .filter(|c| !have.contains(**c))
                .map(|c| format!("column {table}.{c}")),
        );
    }
    Ok(missing)
}

fn read_v2(conn: &Connection, tables: &HashSet<String>) -> rusqlite::Result<DbContent> {
    let missing = v2_missing(conn, tables)?;
    if !missing.is_empty() {
        return Ok(DbContent::Unknown { missing });
    }
    let mut warnings = Vec::new();

    let mut threads = Vec::new();
    {
        let mut stmt = conn.prepare(V2_THREADS_SQL)?;
        let mut iter = stmt.query([MAX_THREADS as i64])?;
        while let Some(r) = iter.next()? {
            let Some(tid) = val_str(r, 0) else { continue };
            threads.push(V2Thread {
                thread_id: tid,
                project_id: val_str(r, 1),
                title: val_str(r, 2),
                created_at: val_epoch(r, 3),
                updated_at: val_epoch(r, 4),
                archived_at: val_epoch(r, 5),
                deleted_at: val_epoch(r, 6),
                default_provider: clean_label(val_str(r, 7)),
                model: clean_label(val_text(r, 8)),
                effort: clean_label(val_text(r, 9)),
                parent_thread_id: clean_id(val_text(r, 10)),
            });
        }
    }
    if threads.len() == MAX_THREADS {
        warnings.push(format!(
            "T3 Code threads limited to {MAX_THREADS} newest rows"
        ));
    }

    let thread_ids: Vec<&str> = threads.iter().map(|t| t.thread_id.as_str()).collect();
    let project_ids: Vec<&str> = threads
        .iter()
        .filter_map(|t| t.project_id.as_deref())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let ids = ids_param(&thread_ids);

    let mut provider_refs: HashMap<String, Vec<ProviderRef>> = HashMap::new();
    let mut latest_runs: HashMap<String, RunRow> = HashMap::new();
    let mut usage: HashMap<String, TurnUsage> = HashMap::new();
    let mut legacy_links: HashMap<String, LegacyLink> = HashMap::new();
    if !thread_ids.is_empty() {
        let mut stmt = conn.prepare(V2_PROVIDER_THREADS_SQL)?;
        let mut iter = stmt.query([&ids])?;
        while let Some(r) = iter.next()? {
            let Some(tid) = val_str(r, 0) else { continue };
            provider_refs.entry(tid).or_default().push(ProviderRef {
                updated_at: val_epoch(r, 1),
                native_id: clean_id(val_text(r, 2)),
                driver: clean_label(val_text(r, 3)),
                strength: clean_label(val_text(r, 4)),
            });
        }
        drop(iter);
        drop(stmt);

        let mut stmt = conn.prepare(V2_LATEST_RUN_SQL)?;
        let mut iter = stmt.query([&ids])?;
        while let Some(r) = iter.next()? {
            let Some(tid) = val_str(r, 0) else { continue };
            latest_runs.insert(
                tid,
                RunRow {
                    status: clean_label(val_str(r, 1)),
                    requested_at: val_epoch(r, 2),
                    completed_at: val_epoch(r, 3),
                },
            );
        }
        drop(iter);
        drop(stmt);

        let mut stmt = conn.prepare(V2_TURN_USAGE_SQL)?;
        let mut iter = stmt.query([&ids])?;
        let mut cache_dropped = 0usize;
        while let Some(r) = iter.next()? {
            let Some(tid) = val_str(r, 0) else { continue };
            let status = val_text(r, 1);
            let partial = match status.as_deref() {
                Some("complete") => false,
                Some("partial") => true,
                // `unavailable`, unknown or missing status: the turn is not counted.
                _ => continue,
            };
            let input = val_count(r, 2);
            let output = val_count(r, 3);
            // Every turn passes the cache check before it is summed:
            // cache counters its input does not cover are dropped.
            let cache = checked_record_cache(input, val_count(r, 4), val_count(r, 5));
            cache_dropped += usize::from(cache.dropped);
            let acc = usage.entry(tid).or_default();
            acc.partial |= partial || input.is_none() || output.is_none();
            add_opt(&mut acc.input, input);
            add_opt(&mut acc.output, output);
            add_opt(&mut acc.cache_read, cache.cache_read);
            add_opt(&mut acc.cache_write, cache.cache_write);
            add_opt(&mut acc.reasoning, val_count(r, 6));
        }
        drop(iter);
        drop(stmt);
        if cache_dropped > 0 {
            warnings.push(format!(
                "T3 Code: cache counters of {cache_dropped} turn(s) not covered by their input \
                 were dropped"
            ));
        }

        if tables.contains(V2_LEGACY_IMPORTS)
            && column_set(conn, V2_LEGACY_IMPORTS)?.contains("thread_id")
        {
            let mut imported: Vec<String> = Vec::new();
            let mut stmt = conn.prepare(V2_LEGACY_IMPORTS_SQL)?;
            let mut iter = stmt.query([&ids])?;
            while let Some(r) = iter.next()? {
                if let Some(tid) = val_str(r, 0) {
                    imported.push(tid);
                }
            }
            drop(iter);
            drop(stmt);
            let imported: Vec<&str> = imported.iter().map(String::as_str).collect();
            let sessions = load_v1_sessions(conn, tables, &imported)?;
            // Only the resume cursor (link); the runtime payload is not needed here.
            let mut runtime = load_v1_runtime(conn, tables, &imported, false)?;
            for tid in imported {
                if let Some(rt) = runtime.remove(tid) {
                    legacy_links.insert(
                        tid.to_string(),
                        LegacyLink {
                            provider: sessions.get(tid).and_then(|s| s.provider_name.clone()),
                            runtime: rt,
                        },
                    );
                }
            }
        }
    }
    let projects = load_projects(conn, tables, &project_ids)?;

    Ok(DbContent::V2(V2Data {
        threads,
        projects,
        provider_refs,
        latest_runs,
        usage,
        legacy_links,
        warnings,
    }))
}

fn v2_sessions(
    db: &V2Data,
    database: &Path,
    live: bool,
    live_pid: Option<&str>,
    now: f64,
) -> Vec<Session> {
    let profiles: HashMap<&str, String> = db
        .threads
        .iter()
        .map(|t| {
            let proj = t.project_id.as_deref().and_then(|p| db.projects.get(p));
            (t.thread_id.as_str(), project_profile(proj))
        })
        .collect();

    let mut out = Vec::with_capacity(db.threads.len());
    for thread in &db.threads {
        let proj = thread
            .project_id
            .as_deref()
            .and_then(|p| db.projects.get(p));
        let profile = profiles
            .get(thread.thread_id.as_str())
            .cloned()
            .unwrap_or_else(|| "default".to_string());
        let refs = db.provider_refs.get(&thread.thread_id);
        let run = db.latest_runs.get(&thread.thread_id);
        let usage = db.usage.get(&thread.thread_id);

        let updated_at = [
            thread.updated_at,
            thread.created_at,
            run.and_then(|r| r.completed_at),
            run.and_then(|r| r.requested_at),
            refs.and_then(|v| v.iter().filter_map(|r| r.updated_at).reduce(f64::max)),
            thread.deleted_at,
            thread.archived_at,
        ]
        .into_iter()
        .flatten()
        .reduce(f64::max);

        let driver = refs.and_then(|v| v.iter().rev().find_map(|r| r.driver.clone()));
        let provider = match (&driver, &thread.default_provider) {
            (Some(d), _) => Some(format!("provider {d}")),
            (None, Some(instance)) => Some(format!("provider instance {instance}")),
            (None, None) => None,
        };
        let token_note = match usage {
            Some(u) if u.input.is_some() || u.output.is_some() => {
                let mut note =
                    "tokens from T3 turn usage (input includes cache; output includes reasoning)"
                        .to_string();
                if u.partial {
                    note.push_str("; some turns report partial usage");
                }
                note
            }
            _ => "no T3 turn token usage recorded".to_string(),
        };
        let (status, evidence) = compute_status_v2(
            thread.deleted_at,
            thread.archived_at,
            updated_at,
            run.and_then(|r| r.status.as_deref()),
            live,
            live_pid,
            provider.as_deref(),
            &token_note,
            now,
        );

        let mut row = Session::new(
            prefixed_id(SOURCE, &profile, &thread.thread_id),
            SOURCE,
            &profile,
            database.to_string_lossy(),
        );
        row.model = thread.model.clone();
        row.reasoning_effort = thread.effort.clone();
        row.title = thread.title.clone();
        row.updated_at = updated_at;
        row.started_at = thread.created_at;
        row.status = status;
        row.evidence = evidence;
        row.cwd = proj.and_then(|p| p.workspace_root.clone());
        row.channel = Some("desktop".to_string());
        row.links = v2_links(refs, db.legacy_links.get(&thread.thread_id));
        row.parent_id = thread
            .parent_thread_id
            .as_deref()
            .filter(|p| *p != thread.thread_id)
            .and_then(|p| profiles.get(p).map(|pp| prefixed_id(SOURCE, pp, p)));
        if let Some(u) = usage {
            row.input_tokens = u.input;
            row.output_tokens = u.output;
            row.reasoning_tokens = u.reasoning;
            // Upstream: input includes cache reads/writes. Keep cache counters only when
            // consistent with that (contract: cache never exceeds input).
            let cached = u
                .cache_read
                .unwrap_or(0)
                .saturating_add(u.cache_write.unwrap_or(0));
            if u.input.is_some_and(|i| cached <= i) {
                row.cache_read_tokens = u.cache_read;
                row.cache_write_tokens = u.cache_write;
            }
        }
        if row.status == Status::Active {
            row.live = Some(true);
        }
        out.push(row);
    }
    out
}

/// `wraps` links of a V2 thread: native thread references of its provider threads (newest
/// first, strength `strong`/`weak`), then the frozen V1 link of an imported thread.
fn v2_links(
    refs: Option<&Vec<ProviderRef>>,
    legacy: Option<&LegacyLink>,
) -> Option<Vec<SessionLink>> {
    let mut ids: Vec<String> = Vec::new();
    for r in refs.into_iter().flatten().rev() {
        if !matches!(r.strength.as_deref(), Some("strong" | "weak")) {
            continue;
        }
        let (Some(driver), Some(native)) = (r.driver.as_deref(), r.native_id.as_deref()) else {
            continue;
        };
        if let Some(id) = wrapped_session_id(driver, native)
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    if let Some(l) = legacy
        && let Some(id) = v1_link_target(l.provider.as_deref(), Some(&l.runtime))
        && !ids.contains(&id)
    {
        ids.push(id);
    }
    ids.truncate(MAX_LINKS);
    (!ids.is_empty()).then(|| {
        ids.into_iter()
            .map(|id| SessionLink {
                kind: "wraps".to_string(),
                id,
            })
            .collect()
    })
}

/// V2 status: "active" only with a live T3 server **and** a latest run in an active state;
/// otherwise conservative from timestamps.
#[allow(clippy::too_many_arguments)]
fn compute_status_v2(
    deleted_at: Option<f64>,
    archived_at: Option<f64>,
    updated_at: Option<f64>,
    run_status: Option<&str>,
    live: bool,
    live_pid: Option<&str>,
    provider: Option<&str>,
    token_note: &str,
    now: f64,
) -> (Status, String) {
    let mut extras = Vec::new();
    if let Some(p) = provider {
        extras.push(p.to_string());
    }
    extras.push(token_note.to_string());
    let suffix = format!("; {}", extras.join("; "));

    if deleted_at.is_some() {
        return (Status::Ended, format!("recorded deleted_at{suffix}"));
    }
    if archived_at.is_some() {
        return (Status::Idle, format!("recorded archived_at{suffix}"));
    }
    let active_run = run_status.filter(|s| ACTIVE_RUN_STATES.contains(s));
    if let Some(st) = active_run {
        if live {
            return (
                Status::Active,
                format!("latest run {st}; {}{suffix}", live_label(live_pid)),
            );
        }
        let leftover = format!("latest run {st} without live t3code process");
        if updated_at.is_some_and(|u| now - u <= RECENT_FALLBACK_SECS) {
            return (Status::Recent, format!("{leftover}{suffix}"));
        }
        return (Status::Idle, format!("{leftover}{suffix}"));
    }
    if updated_at.is_some_and(|u| now - u <= RECENT_FALLBACK_SECS) {
        return (
            Status::Recent,
            format!("recent heuristic from recorded update time (<=1h; not live proof){suffix}"),
        );
    }
    if updated_at.is_some() {
        let label = match run_status {
            Some(st) => format!("latest run {st}"),
            None => "recorded thread activity; no live-session evidence".to_string(),
        };
        return (Status::Idle, format!("{label}{suffix}"));
    }
    (
        Status::Unknown,
        format!("no usable update time or live-session evidence{suffix}"),
    )
}

// ------------------------------------------------------------------------------------------
// Shared
// ------------------------------------------------------------------------------------------

// Strict allowlist struct — NEVER deserialize arbitrary payloads into `serde_json::Value`.
#[derive(Deserialize)]
struct RawServerRuntime {
    #[serde(default)]
    pid: Option<u64>,
}

/// Liveness of the T3 server owning the store folder `dir` (`server-runtime.json`),
/// admitted below the location root `root`.
fn server_live(root: &Path, dir: &Path) -> (bool, Option<String>) {
    let path = dir.join(RUNTIME_FILE);
    let Ok(data) = read_json_typed::<RawServerRuntime>(root, &path, MAX_RUNTIME_JSON_BYTES) else {
        return (false, None);
    };
    let Some(pid_u64) = data.pid else {
        return (false, None);
    };
    let Ok(pid) = u32::try_from(pid_u64) else {
        return (false, None);
    };
    if pid == 0 {
        return (false, None);
    }
    let Some(info) = inspect_pid(pid) else {
        return (false, None);
    };
    if !info.alive {
        return (false, None);
    }
    if let Some(comm) = info.comm {
        let lower = comm.to_ascii_lowercase();
        if lower.starts_with("t3") || lower.contains("t3code") {
            return (true, Some(pid.to_string()));
        }
    }
    (false, None)
}

fn project_profile(project: Option<&ProjectRow>) -> String {
    if let Some(p) = project {
        if let Some(ref root) = p.workspace_root
            && let Some(name) = Path::new(root).file_name().and_then(|s| s.to_str())
            && !name.trim().is_empty()
        {
            return name.trim().to_string();
        }
        if let Some(ref title) = p.title
            && !title.trim().is_empty()
        {
            return title.trim().to_string();
        }
    }
    "default".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collapse(s: &str) -> String {
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The hand-written V2 thread query uses exactly the generated helper expressions, so the
    /// V1 and V2 readers extract model and effort the same way.
    #[test]
    fn v2_thread_sql_matches_the_shared_json_helpers() {
        let sql = collapse(V2_THREADS_SQL);
        for expr in [
            sql_json_text("payload_json", "$.modelSelection.model"),
            sql_json_effort("payload_json", "$.modelSelection.options"),
            sql_json_text("payload_json", "$.lineage.parentThreadId"),
        ] {
            assert!(sql.contains(&collapse(&expr)), "{expr}");
        }
        let sql = collapse(V2_PROVIDER_THREADS_SQL);
        for path in [
            "$.nativeThreadRef.nativeId",
            "$.nativeThreadRef.driver",
            "$.nativeThreadRef.strength",
        ] {
            assert!(sql.contains(&collapse(&sql_json_text("payload_json", path))));
        }
    }

    #[test]
    fn labels_and_ids_are_checked() {
        assert_eq!(clean_label(Some(" gpt-5 ".into())), Some("gpt-5".into()));
        assert_eq!(clean_label(Some("  ".into())), None);
        assert_eq!(clean_label(Some("x".repeat(MAX_LABEL_CHARS + 1))), None);
        assert_eq!(clean_label(Some("a\nb".into())), None);
        assert_eq!(clean_id(Some("g-1".into())), Some("g-1".into()));
        assert_eq!(clean_id(Some("../x".into())), None);
        assert_eq!(wrapped_session_id("codex", "a/b"), None);
        assert_eq!(wrapped_session_id("cursor", "x"), None);
        assert_eq!(
            wrapped_session_id("claudeAgent", "s-1").as_deref(),
            Some("claude-code:default:s-1")
        );
    }
}
