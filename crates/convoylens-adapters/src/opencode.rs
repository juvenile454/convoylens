//! Read-only adapter for OpenCode local session storage.
//!
//! **Locations.** OpenCode keeps
//! its data in `$XDG_DATA_HOME/opencode`, else `~/.local/share/opencode` — on every OS (there is
//! no `Library/…` or `AppData/…` branch upstream, so those old guesses are gone). Candidates in
//! priority order (pure, no file access):
//! 1. `~/.local/share/opencode` (default, `DataRoot`, every OS),
//! 2. `$XDG_DATA_HOME/opencode` (variable, `DataRoot`, every OS, real home only),
//! 3. `OPENCODE_DB` (variable, `SqliteFile`): absolute values only. A relative value has no base
//!    and is refused by `ScanEnv` before any access (reported by name);
//!    `:memory:` selects no file and is neither a candidate nor a warning,
//! 4. custom locations with the roles `DataRoot` (≙ `~/.local/share/opencode`) or `SqliteFile`
//!    (other roles are ignored).
//!
//! **Stores.** Per data directory: `opencode.db` and every
//! `opencode-<channel>.db` (channel characters `[A-Za-z0-9._-]`; `opencode-next.db` is an
//! ordinary channel store), plus the legacy JSON storage `storage/`. SQLite
//! sidecars, `auth.json`, `log/`, `snapshot/`, `repos/` and everything else are ignored. An
//! explicit `SqliteFile` location must pass `admit_explicit_file`. Admission always comes before
//! `PhysicalDedup`, so a database reached twice (e.g. `OPENCODE_DB` naming `opencode.db`) is
//! read once and a refused alias never hides a valid file. Every database and every JSON storage
//! gets exactly one `StoreReport`. The format class is part of the in-process cache entry
//! (`opencode_db_cache`), so cold and warm runs report the same status.
//!
//! Decision matrix per database (real tables only: `sqlite_master` + `PRAGMA table_info`):
//!
//! | State | Result |
//! |---|---|
//! | `session_v2` complete | v2 reader; with a valid `session` too the format is "v1+v2" and v1 rows are read only for IDs missing in `session_v2` (background migration) |
//! | `session_v2` complete, no rows, no v1 rows | `RecognizedEmpty` |
//! | only `session` with `id` | v1 reader (unchanged) |
//! | `session_v2` incomplete, `session` valid | v1 fallback, note "v2 schema not recognized", one unknown-format warning |
//! | `session_v2` incomplete, no valid `session` | `UnknownFormat`, no sessions |
//! | no table | `RecognizedEmpty` |
//! | tables, but neither `session` nor `session_v2` | `UnknownFormat` (upstream aborts here too) |
//! | open or SQL fails | `Unreadable` (fixed category, never SQL text) |
//! | admission refused | `Rejected` |
//!
//! Required columns: `session_v2(id, time_created, time_updated)` and `session(id)`; every
//! other column is optional (`NULL AS …`, minimal schemas work).
//!
//! **Privacy.** Plain columns are projected by name, never `SELECT *`. JSON columns are never
//! selected as a whole: SQLite evaluates `json_valid`, `json_type` and `json_extract` on a closed
//! path list (`session_v2.model`: `$.id`, `$.providerID`; `session_message.data`:
//! `V2_MESSAGE_COLUMNS`; v1 `message.data`: `V1_MESSAGE_FILTER`, `V1_MESSAGE_COLUMNS`).
//! Text leaves SQLite only as a model/provider ID, agent name or session title; IDs and names
//! are length-limited. Never read: the tables `session_part`, `part`, `session_inbox`,
//! `session_asset`, `instruction_*`, `blob*`, `codemode_repl_*`, `event`, `kv`, `artifact`,
//! `automation`, `todo`, `project`, `account`, `credential`, `env_secret`, `control_account`;
//! the columns `summary_diffs`, `metadata`, `revert`, `permission`, `share_url`,
//! `fork_boundary`, `slug`, `path`; and `auth.json`. Titles (`title`) are read in v1 and v2
//! alike (short session titles, `docs/PRIVACY.md`). The legacy JSON files are
//! deserialized into typed allowlist structs. `tests/opencode_portability.rs` checks the SQL
//! statically, `tests/opencode_sql_access.rs` with the SQLite authorizer.
//!
//! **Accounting.** v1 is unchanged. v2: `input = tokens_input + cache_read +
//! cache_write` (upstream input excludes the cache), `output = tokens_output +
//! tokens_reasoning` (upstream output excludes reasoning), reasoning is informational; cost is
//! recorded with own scope. Upstream counters default to 0: when all five token values are
//! 0 they count as missing (`None`), and a cost of 0 is `None` (precedent: Codex `tokens_used`).
//! Totals, per-model usage and buckets come from one source per session, never mixed: the
//! `assistant`/`compaction` rows of `session_message` when any of them carries a counter, else
//! the `session_v2` columns (totals only, no buckets, one per-model entry from
//! `session_v2.model`). Usage is never summed over child sessions (upstream adds it to the own
//! session only). Status is conservative by timestamp; `time_busy`, `time_idle`,
//! `idle_outcome` and `time_archived` are not evaluated (semantics unconfirmed).
//!
//! **Deduplication.** Public IDs are `opencode:default:<id>` for every database, channel
//! and JSON file; `Session.path` is the file that provided the row. Inside one database v2 wins.
//! Across stores: newer format first (v2 > v1 > JSON), then `updated_at`, then the
//! smaller path. The earlier "SQLite before JSON storage" priority is part of this rule.

use crate::admit::{
    AdmittedFile, EntryKind, PhysicalDedup, PhysicalId, Rejection, SchemaObject,
    admit_explicit_file, admit_file, list_dir, physical_id, schema_object, sqlite_error_category,
};
use crate::common::{
    Adapter, AdapterOutput, CollectContext, DbSignature, Presence, RawTimestamp, add_bucket,
    bucket_list, checked_record_cache, conservative_status, db_signature, file_mtime_epoch,
    is_safe_id_component, open_sqlite_readonly, parse_epoch_f64, parse_epoch_str,
    parse_raw_timestamp, read_json_typed, unknown_format_warning,
};
use crate::locations::{LocationCandidate, Origin, Role, ScanEnv, dedup_candidates};
use convoylens_core::model::{CostScope, ModelUsage, Relation, Session, prefixed_id};
use convoylens_core::sources::{StoreReport, StoreStatus};
use rayon::prelude::*;
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const SOURCE: &str = "OpenCode";
const ADAPTER_ID: &str = "opencode";
const DEFAULT_PROFILE: &str = "default";
const ENV_DB: &str = "OPENCODE_DB";
const ENV_XDG_DATA: &str = "XDG_DATA_HOME";
const APP_DIR: &str = "opencode";
const MAIN_DB: &str = "opencode.db";
/// Database names probed directly besides the directory listing (which skips links), so a link
/// or special file with one of the documented names is reported as rejected.
const KNOWN_DB_NAMES: [&str; 3] = ["opencode.db", "opencode-next.db", "opencode-local.db"];
const MAX_SQLITE_SESSIONS: usize = 5_000;
const MAX_JSON_BYTES: u64 = 2 * 1024 * 1024;
/// Longest model/provider label or agent name kept (characters); longer texts become `None`.
const MAX_LABEL_CHARS: usize = 128;

const FORMAT_V1: &str = "OpenCode SQLite v1 (session table)";
const FORMAT_V2: &str = "OpenCode SQLite v2 (session_v2 table)";
const FORMAT_V1_V2: &str = "OpenCode SQLite v1+v2 (migration in progress)";
const FORMAT_NO_TABLES: &str = "OpenCode SQLite (no tables yet)";
const FORMAT_JSON: &str = "OpenCode JSON storage (legacy)";
const EXPECTED_DB: &str = "OpenCode SQLite database with a session_v2 or session table";
const EXPECTED_V2: &str = "OpenCode session_v2 table with id, time_created and time_updated";
const EXPECTED_JSON: &str = "OpenCode JSON session files under storage/session";
const NOTE_V2_UNRECOGNIZED: &str = "v2 schema not recognized";
const NOTE_V1_UNRECOGNIZED: &str = "legacy session table not recognized";
const NOTE_MESSAGES_UNRECOGNIZED: &str = "session_message not recognized; session totals only";

/// v1 `session` columns (projected when present, `NULL` otherwise; unchanged since v1).
const SESSION_DB_COLUMNS: &[&str] = &[
    "id",
    "parent_id",
    "title",
    "directory",
    "version",
    "time_created",
    "time_updated",
    "summary_additions",
    "summary_deletions",
    "summary_files",
];

/// Required `session_v2` columns (all `NOT NULL`).
const V2_REQUIRED: [&str; 3] = ["id", "time_created", "time_updated"];

/// Plain `session_v2` columns (projected when present, `NULL` otherwise).
const V2_SESSION_FIELDS: [&str; 17] = [
    "id",
    "parent_id",
    "title",
    "directory",
    "version",
    "agent",
    "time_created",
    "time_updated",
    "summary_additions",
    "summary_deletions",
    "summary_files",
    "tokens_input",
    "tokens_output",
    "tokens_reasoning",
    "tokens_cache_read",
    "tokens_cache_write",
    "cost",
];

/// Required `session_message` columns for message counters.
const V2_MESSAGE_REQUIRED: [&str; 3] = ["session_id", "type", "data"];

// ------------------------------------------------------------------------------------------
// Closed JSON path list. Every use of a JSON column is `json_valid(<col>)`,
// `json_type(<col>, '<path>')` or `json_extract(<col>, '<path>')`:
//   session_v2.model:          $.id, $.providerID
//   session_message.data (v2): $.tokens.{input, output, reasoning, cache.read, cache.write},
//                              $.cost, $.model.{id, providerID}, $.time.{created, completed}
//   message.data (v1):         $.role, $.modelID, $.providerID, $.cost,
//                              $.tokens.{input, output, reasoning, cache.read, cache.write},
//                              $.time.{created, updated, completed}; type checks only (never
//                              extracted): $, $.tokens, $.tokens.cache, $.time
// `?1` is a JSON array of session IDs.
// ------------------------------------------------------------------------------------------

/// `session_v2.model` (`{id, providerID, variant?}`): model ID and provider ID as text.
const V2_MODEL_COLUMNS: &str = "CASE WHEN json_valid(model) THEN CASE WHEN json_type(model, '$.id') = 'text' THEN json_extract(model, '$.id') END END, \
CASE WHEN json_valid(model) THEN CASE WHEN json_type(model, '$.providerID') = 'text' THEN json_extract(model, '$.providerID') END END";

/// Placeholder when `session_v2` has no `model` column.
const NO_MODEL_COLUMNS: &str = "NULL, NULL";

/// Counters of one `assistant`/`compaction` row of `session_message`. Columns: input,
/// output, reasoning, cache read, cache write (JSON integers only), cost (number), model ID,
/// provider ID (text), created, completed (numbers). Rows are pre-filtered by `json_valid`.
const V2_MESSAGE_COLUMNS: &str = "CASE WHEN json_type(data, '$.tokens.input') = 'integer' THEN json_extract(data, '$.tokens.input') END, \
CASE WHEN json_type(data, '$.tokens.output') = 'integer' THEN json_extract(data, '$.tokens.output') END, \
CASE WHEN json_type(data, '$.tokens.reasoning') = 'integer' THEN json_extract(data, '$.tokens.reasoning') END, \
CASE WHEN json_type(data, '$.tokens.cache.read') = 'integer' THEN json_extract(data, '$.tokens.cache.read') END, \
CASE WHEN json_type(data, '$.tokens.cache.write') = 'integer' THEN json_extract(data, '$.tokens.cache.write') END, \
CASE WHEN json_type(data, '$.cost') IN ('integer', 'real') THEN json_extract(data, '$.cost') END, \
CASE WHEN json_type(data, '$.model.id') = 'text' THEN json_extract(data, '$.model.id') END, \
CASE WHEN json_type(data, '$.model.providerID') = 'text' THEN json_extract(data, '$.model.providerID') END, \
CASE WHEN json_type(data, '$.time.created') IN ('integer', 'real') THEN json_extract(data, '$.time.created') END, \
CASE WHEN json_type(data, '$.time.completed') IN ('integer', 'real') THEN json_extract(data, '$.time.completed') END";

/// v1 `message.data` rows that the former typed reader accepted: a JSON object whose
/// `role`/`modelID`/`providerID` are text, `cost` a number, `tokens`/`tokens.cache`/`time`
/// objects and every token counter a non-negative integer (absent or `null` is fine). Rows that
/// fail are skipped like before. `json_valid` guards every other JSON call (CASE order).
const V1_MESSAGE_FILTER: &str = "CASE WHEN json_valid(data) THEN json_type(data, '$') = 'object' \
AND coalesce(json_type(data, '$.role'), 'null') IN ('text', 'null') \
AND coalesce(json_type(data, '$.modelID'), 'null') IN ('text', 'null') \
AND coalesce(json_type(data, '$.providerID'), 'null') IN ('text', 'null') \
AND coalesce(json_type(data, '$.cost'), 'null') IN ('integer', 'real', 'null') \
AND coalesce(json_type(data, '$.tokens'), 'null') IN ('object', 'null') \
AND coalesce(json_type(data, '$.tokens.cache'), 'null') IN ('object', 'null') \
AND coalesce(json_type(data, '$.time'), 'null') IN ('object', 'null') \
AND (coalesce(json_type(data, '$.tokens.input'), 'null') = 'null' OR (json_type(data, '$.tokens.input') = 'integer' AND json_extract(data, '$.tokens.input') >= 0)) \
AND (coalesce(json_type(data, '$.tokens.output'), 'null') = 'null' OR (json_type(data, '$.tokens.output') = 'integer' AND json_extract(data, '$.tokens.output') >= 0)) \
AND (coalesce(json_type(data, '$.tokens.reasoning'), 'null') = 'null' OR (json_type(data, '$.tokens.reasoning') = 'integer' AND json_extract(data, '$.tokens.reasoning') >= 0)) \
AND (coalesce(json_type(data, '$.tokens.cache.read'), 'null') = 'null' OR (json_type(data, '$.tokens.cache.read') = 'integer' AND json_extract(data, '$.tokens.cache.read') >= 0)) \
AND (coalesce(json_type(data, '$.tokens.cache.write'), 'null') = 'null' OR (json_type(data, '$.tokens.cache.write') = 'integer' AND json_extract(data, '$.tokens.cache.write') >= 0)) \
ELSE 0 END";

/// Values of one accepted v1 message. Columns: is assistant (0/1), model ID, provider ID, cost,
/// input, output, reasoning, cache read, cache write, completed, updated, created.
const V1_MESSAGE_COLUMNS: &str = "coalesce(json_extract(data, '$.role') = 'assistant', 0), \
json_extract(data, '$.modelID'), \
json_extract(data, '$.providerID'), \
json_extract(data, '$.cost'), \
json_extract(data, '$.tokens.input'), \
json_extract(data, '$.tokens.output'), \
json_extract(data, '$.tokens.reasoning'), \
json_extract(data, '$.tokens.cache.read'), \
json_extract(data, '$.tokens.cache.write'), \
CASE WHEN json_type(data, '$.time.completed') IN ('integer', 'real', 'text') THEN json_extract(data, '$.time.completed') END, \
CASE WHEN json_type(data, '$.time.updated') IN ('integer', 'real', 'text') THEN json_extract(data, '$.time.updated') END, \
CASE WHEN json_type(data, '$.time.created') IN ('integer', 'real', 'text') THEN json_extract(data, '$.time.created') END";

/// `session_message` rows whose `data` is a JSON object (`json_valid` guards `json_type`).
const V2_VALID_DATA: &str =
    "CASE WHEN json_valid(data) THEN json_type(data, '$') = 'object' ELSE 0 END";

/// User and assistant messages per selected v2 session (`data` only type-checked).
const V2_MESSAGE_COUNT_SQL: &str = "SELECT session_id, COUNT(*) FROM session_message \
WHERE type IN ('user', 'assistant') AND session_id IN (SELECT value FROM json_each(?1)) \
AND CASE WHEN json_valid(data) THEN json_type(data, '$') = 'object' ELSE 0 END GROUP BY session_id";

pub struct OpenCodeAdapter;

impl OpenCodeAdapter {
    /// Location candidates in priority order (pure, no file system access; see module docs).
    fn candidates(env: &ScanEnv) -> Vec<LocationCandidate> {
        let mut out = vec![LocationCandidate::at_default(
            env.home().join(".local").join("share").join(APP_DIR),
            Role::DataRoot,
        )];
        if let Some(c) = env.env_candidate(ENV_XDG_DATA, Role::DataRoot) {
            out.push(LocationCandidate::new(
                c.path.join(APP_DIR),
                c.origin,
                Role::DataRoot,
            ));
        }
        if let Some(c) = env.env_candidate(ENV_DB, Role::SqliteFile) {
            out.push(c);
        }
        out.extend(
            env.custom_candidates(ADAPTER_ID)
                .into_iter()
                .filter(|c| matches!(c.role, Role::DataRoot | Role::SqliteFile)),
        );
        out
    }
}

impl Adapter for OpenCodeAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        SOURCE
    }

    fn accent_color(&self) -> &'static str {
        "#58d19e"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        Self::candidates(env)
    }

    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        for c in dedup_candidates(Self::candidates(env)) {
            if c.role.is_file() {
                continue;
            }
            for sub in ["session", "message"] {
                let dir = c.path.join("storage").join(sub);
                if dir.is_dir() {
                    roots.push(dir);
                }
            }
        }
        roots
    }

    fn watch_dirs_non_recursive(&self, env: &ScanEnv) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for c in dedup_candidates(Self::candidates(env)) {
            let dir = if c.role.is_file() {
                match c.path.parent() {
                    Some(parent) => parent.to_path_buf(),
                    None => continue,
                }
            } else {
                c.path
            };
            if dir.is_dir() && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        dirs
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        for c in dedup_candidates(Self::candidates(env)) {
            let found = if c.role.is_file() {
                std::fs::symlink_metadata(&c.path).is_ok()
            } else {
                c.path.is_dir()
                    && (!db_files(&c.path).is_empty()
                        || c.path.join("storage").join("session").is_dir())
            };
            if found {
                return Presence::indicators(Some(c.path.to_string_lossy().into_owned()));
            }
        }
        Presence::Absent
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let mut out = AdapterOutput::default();
        let mut visited = Visited::default();
        let mut picked: HashMap<String, (RowKind, Session)> = HashMap::new();

        // Admission before deduplication: only lexically equal
        // candidates are merged here; aliases are recognized after admission by their physical
        // identity, so a refused alias never displaces an admitted location.
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();
        for candidate in Self::candidates(ctx.env) {
            if !seen_paths.insert(candidate.path.clone()) {
                continue;
            }
            if candidate.role.is_file() {
                collect_explicit_db(&candidate, ctx, &mut visited, &mut picked, &mut out);
            } else if candidate.path.is_dir() && visited.physical.first_visit(&candidate.path) {
                collect_data_root(&candidate, ctx, &mut visited, &mut picked, &mut out);
            }
        }

        let mut sessions: Vec<Session> = picked.into_values().map(|(_, s)| s).collect();
        sessions.sort_by(|a, b| {
            b.updated_at
                .unwrap_or(0.0)
                .total_cmp(&a.updated_at.unwrap_or(0.0))
                .then_with(|| a.id.cmp(&b.id))
        });
        out.sessions = sessions;
        out
    }
}

// ------------------------------------------------------------------------------------------
// Stores per location
// ------------------------------------------------------------------------------------------

/// Format rank of the store a session row came from (v2 > v1 > JSON).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RowKind {
    Json,
    V1,
    V2,
}

/// Keep the better of two rows with the same public ID: newer format, then newer `updated_at`,
/// then the smaller path (deterministic). Rows are never merged or summed.
fn offer(picked: &mut HashMap<String, (RowKind, Session)>, kind: RowKind, session: Session) {
    let better = match picked.get(&session.id) {
        None => true,
        Some((old_kind, old)) => kind
            .cmp(old_kind)
            .then_with(|| {
                session
                    .updated_at
                    .unwrap_or(0.0)
                    .total_cmp(&old.updated_at.unwrap_or(0.0))
            })
            .then_with(|| old.path.cmp(&session.path))
            .is_gt(),
    };
    if better {
        picked.insert(session.id.clone(), (kind, session));
    }
}

/// `true` for `opencode.db` and `opencode-<channel>.db` with channel characters
/// `[A-Za-z0-9._-]`. Sidecars (`-wal`, `-shm`, `-journal`) never match.
fn is_db_name(name: &str) -> bool {
    if name == MAIN_DB {
        return true;
    }
    name.strip_prefix("opencode-")
        .and_then(|rest| rest.strip_suffix(".db"))
        .is_some_and(|channel| {
            !channel.is_empty()
                && channel
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
}

/// Database files of a data directory: `opencode.db` first, then channel databases by name.
/// Plain entries come from `list_dir`; the documented names are also probed with `lstat`, so
/// links or directories with those names reach admission and are reported as rejected.
fn db_files(root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = KNOWN_DB_NAMES
        .iter()
        .map(|name| root.join(name))
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
        .collect();
    if let Ok(entries) = list_dir(root, root) {
        for (path, _) in entries {
            let matches = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_db_name);
            if matches && !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out.sort_by(|a, b| {
        let main = |p: &PathBuf| p.file_name().and_then(|n| n.to_str()) != Some(MAIN_DB);
        main(a).cmp(&main(b)).then_with(|| a.cmp(b))
    });
    out
}

/// Files and locations handled in one collection run.
#[derive(Default)]
struct Visited {
    /// Physical identities of admitted locations and files (consumed only after admission).
    physical: PhysicalDedup,
    /// Physical identities of the databases that were admitted and read (or tried).
    databases: HashSet<PhysicalId>,
    /// Database paths already reported as refused (the same path named again, e.g. by
    /// `OPENCODE_DB`, gets no second report).
    refused: HashSet<PathBuf>,
}

impl Visited {
    /// First visit of an admitted database (also recorded for [`Self::database_handled`]).
    fn first_database_visit(&mut self, db: &Path) -> bool {
        if !self.physical.first_visit(db) {
            return false;
        }
        if let Some(id) = physical_id(db) {
            self.databases.insert(id);
        }
        true
    }

    /// `true` if `path` is a plain file (not a link) whose physical database already has a
    /// store report from an earlier location (`OPENCODE_DB` naming the default database,
    /// valid or not, yields one report). Lookup only: nothing is consumed before admission.
    fn database_handled(&self, path: &Path) -> bool {
        self.refused.contains(path)
            || (std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
                && physical_id(path).is_some_and(|id| self.databases.contains(&id)))
    }
}

fn collect_data_root(
    candidate: &LocationCandidate,
    ctx: &CollectContext<'_>,
    visited: &mut Visited,
    picked: &mut HashMap<String, (RowKind, Session)>,
    out: &mut AdapterOutput,
) {
    let root = candidate.path.as_path();
    for db in db_files(root) {
        collect_database(root, &db, &candidate.origin, ctx, visited, picked, out);
    }

    // Legacy JSON storage: its own store, lower priority than every SQLite row.
    let session_dir = root.join("storage").join("session");
    if session_dir.is_dir() {
        let msg_root = root.join("storage").join("message");
        let storage = collect_json_storage(root, &session_dir, &msg_root, ctx, visited);
        let store_path = root.join("storage");
        let report = |status: StoreStatus| {
            StoreReport::new(&store_path, ctx.home, candidate.origin.clone(), status)
        };
        let format = FORMAT_JSON.to_string();
        let store = if !storage.sessions.is_empty() {
            report(StoreStatus::Recognized { format })
        } else if storage.files == 0 {
            report(StoreStatus::RecognizedEmpty { format })
        } else {
            report(StoreStatus::UnknownFormat {
                expected: EXPECTED_JSON.to_string(),
            })
        };
        if matches!(store.status, StoreStatus::UnknownFormat { .. }) {
            // Exactly one warning for a store without a recognized file.
            out.warnings
                .push(unknown_format_warning(SOURCE, &store, EXPECTED_JSON));
        } else {
            out.warnings.extend(storage.warnings);
            if storage.cache_dropped > 0 {
                out.warnings
                    .push(cache_dropped_warning(storage.cache_dropped, &store_path));
            }
        }
        out.stores.push(store);
        for s in storage.sessions {
            offer(picked, RowKind::Json, s);
        }
    }
}

/// One content-free warning per store whose records reported cache counters without a
/// covering input (`common::checked_record_cache`).
fn cache_dropped_warning(records: u64, store: &Path) -> String {
    format!(
        "OpenCode: cache counters of {records} record(s) without a covering input were ignored: {}",
        store.display()
    )
}

/// An explicit database location (`OPENCODE_DB`, custom `SqliteFile`): explicit admission
/// (extension, header, size, no link) before anything else.
fn collect_explicit_db(
    candidate: &LocationCandidate,
    ctx: &CollectContext<'_>,
    visited: &mut Visited,
    picked: &mut HashMap<String, (RowKind, Session)>,
    out: &mut AdapterOutput,
) {
    let path = candidate.path.as_path();
    if std::fs::symlink_metadata(path).is_err() || visited.database_handled(path) {
        return;
    }
    if let Err(rejection) = admit_explicit_file(path, Role::SqliteFile) {
        out.warnings.push(format!(
            "OpenCode SQLite store not read ({}): {}",
            path.display(),
            rejection.reason()
        ));
        out.stores.push(StoreReport::new(
            path,
            ctx.home,
            candidate.origin.clone(),
            StoreStatus::Rejected {
                reason: rejection.reason().to_string(),
            },
        ));
        return;
    }
    collect_database(path, path, &candidate.origin, ctx, visited, picked, out);
}

fn collect_database(
    root: &Path,
    db_path: &Path,
    origin: &Origin,
    ctx: &CollectContext<'_>,
    visited: &mut Visited,
    picked: &mut HashMap<String, (RowKind, Session)>,
    out: &mut AdapterOutput,
) {
    let report = |status: StoreStatus| StoreReport::new(db_path, ctx.home, origin.clone(), status);
    // Admission first: a refused file is reported, never opened, cached or deduplicated.
    let sig = match db_signature(root, db_path) {
        Ok(sig) => sig,
        Err(rejection) => {
            out.warnings.push(format!(
                "OpenCode SQLite store not read ({}): {}",
                db_path.display(),
                rejection.reason()
            ));
            out.stores.push(report(StoreStatus::Rejected {
                reason: rejection.reason().to_string(),
            }));
            visited.refused.insert(db_path.to_path_buf());
            return;
        }
    };
    if !visited.first_database_visit(db_path) {
        return;
    }
    let db = match load_db(root, db_path, sig) {
        Ok(db) => db,
        Err(exc) => {
            let category = sqlite_error_category(&exc);
            out.warnings.push(format!(
                "OpenCode SQLite store unreadable ({}): {category}",
                db_path.display()
            ));
            out.stores.push(report(StoreStatus::Unreadable {
                detail: category.to_string(),
            }));
            return;
        }
    };

    // Status before sessions: an unknown format yields no sessions.
    let empty = db.rows.is_empty();
    let recognized = |format: &str| {
        let format = format.to_string();
        if empty {
            StoreStatus::RecognizedEmpty { format }
        } else {
            StoreStatus::Recognized { format }
        }
    };
    let (status, expected_warning) = match &db.format {
        DbFormat::NoTables => (recognized(FORMAT_NO_TABLES), None),
        DbFormat::V1 => (recognized(FORMAT_V1), None),
        DbFormat::V2 => (recognized(FORMAT_V2), None),
        DbFormat::V1V2 => (recognized(FORMAT_V1_V2), None),
        DbFormat::V1Fallback => (recognized(FORMAT_V1), Some(EXPECTED_V2)),
        DbFormat::Unknown => (
            StoreStatus::UnknownFormat {
                expected: EXPECTED_DB.to_string(),
            },
            Some(EXPECTED_DB),
        ),
    };
    let mut store = report(status);
    if !db.notes.is_empty() {
        store = store.with_note(db.notes.join("; "));
    }
    if let Some(expected) = expected_warning {
        out.warnings
            .push(unknown_format_warning(SOURCE, &store, expected));
    }
    out.warnings.extend(db.warnings.iter().cloned());
    out.stores.push(store);
    if matches!(db.format, DbFormat::Unknown) {
        return;
    }
    let mut cache_dropped = 0u64;
    for r in &db.rows {
        offer(
            picked,
            r.kind,
            db_session(r, &db, db_path, ctx.now, &mut cache_dropped),
        );
    }
    if cache_dropped > 0 {
        out.warnings
            .push(cache_dropped_warning(cache_dropped, db_path));
    }
}

// Strict allowlist structs — prompt/content/parts fields do NOT exist!
#[derive(Deserialize)]
struct RawOpenCodeSession {
    #[serde(default)]
    id: Option<String>,
    #[serde(rename = "parentID", default)]
    parent_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    directory: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    time: Option<RawTime>,
    #[serde(default)]
    summary: Option<RawSummary>,
}

#[derive(Deserialize)]
struct RawTime {
    #[serde(default)]
    created: Option<RawTimestamp>,
    #[serde(default)]
    updated: Option<RawTimestamp>,
    #[serde(default)]
    completed: Option<RawTimestamp>,
}

#[derive(Deserialize)]
struct RawSummary {
    #[serde(default)]
    additions: Option<u64>,
    #[serde(default)]
    deletions: Option<u64>,
    #[serde(default)]
    files: Option<u64>,
}

#[derive(Deserialize)]
struct RawOpenCodeMessageMeta {
    #[serde(default)]
    role: Option<String>,
    #[serde(rename = "modelID", default)]
    model_id: Option<String>,
    #[serde(rename = "providerID", default)]
    provider_id: Option<String>,
    #[serde(default)]
    cost: Option<f64>,
    #[serde(default)]
    tokens: Option<RawTokens>,
    #[serde(default)]
    time: Option<RawTime>,
}

#[derive(Deserialize)]
struct RawTokens {
    #[serde(default)]
    input: Option<u64>,
    #[serde(default)]
    output: Option<u64>,
    #[serde(default)]
    reasoning: Option<u64>,
    #[serde(default)]
    cache: Option<RawCache>,
}

#[derive(Deserialize)]
struct RawCache {
    #[serde(default)]
    read: Option<u64>,
    #[serde(default)]
    write: Option<u64>,
}

// Strict cacheable DTOs (allowlisted metadata/counters only) for MetadataCache whole-file caching.
#[derive(Clone, Serialize, Deserialize)]
struct CachedOpenCodeSessionMeta {
    id: Option<String>,
    parent_id: Option<String>,
    title: Option<String>,
    directory: Option<String>,
    version: Option<String>,
    created_at: Option<f64>,
    updated_at: Option<f64>,
    additions: Option<u64>,
    deletions: Option<u64>,
    files: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
struct CachedOpenCodeMessageMeta {
    is_assistant: bool,
    model: Option<String>,
    cost: Option<f64>,
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    reasoning: Option<u64>,
    at: Option<f64>,
}

/// `provider/model` (or the bare model ID), or `None` when empty or longer than
/// [`MAX_LABEL_CHARS`].
fn model_label(provider: Option<&str>, model: Option<&str>) -> Option<String> {
    let label = match (provider, model) {
        (Some(p), Some(m)) if !p.is_empty() && !m.is_empty() => format!("{p}/{m}"),
        (_, Some(m)) if !m.is_empty() => m.to_string(),
        _ => return None,
    };
    (label.chars().count() <= MAX_LABEL_CHARS).then_some(label)
}

/// A short single-line label (agent name), or `None`.
fn short_label(text: Option<String>) -> Option<String> {
    text.filter(|t| t.chars().count() <= MAX_LABEL_CHARS && !t.chars().any(char::is_control))
}

impl From<RawOpenCodeMessageMeta> for CachedOpenCodeMessageMeta {
    fn from(msg: RawOpenCodeMessageMeta) -> Self {
        let model = model_label(msg.provider_id.as_deref(), msg.model_id.as_deref());
        let at = msg.time.as_ref().and_then(|tm| {
            parse_raw_timestamp(tm.completed.as_ref())
                .or_else(|| parse_raw_timestamp(tm.updated.as_ref()))
                .or_else(|| parse_raw_timestamp(tm.created.as_ref()))
        });
        let (input, output, cache_read, cache_write, reasoning) = match msg.tokens {
            Some(t) => (
                t.input,
                t.output,
                t.cache.as_ref().and_then(|c| c.read),
                t.cache.as_ref().and_then(|c| c.write),
                t.reasoning,
            ),
            None => (None, None, None, None, None),
        };
        Self {
            is_assistant: msg.role.as_deref() == Some("assistant"),
            model,
            cost: msg.cost.filter(|f| f.is_finite() && *f >= 0.0),
            input,
            output,
            cache_read,
            cache_write,
            reasoning,
            at,
        }
    }
}

#[derive(Default, Clone)]
struct ModelAcc {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    reasoning: Option<u64>,
}

impl ModelAcc {
    fn add(
        &mut self,
        inp: Option<u64>,
        out: Option<u64>,
        cr: Option<u64>,
        cw: Option<u64>,
        reas: Option<u64>,
    ) {
        if let Some(v) = inp {
            self.input = Some(self.input.unwrap_or(0).saturating_add(v));
        }
        if let Some(v) = out {
            self.output = Some(self.output.unwrap_or(0).saturating_add(v));
        }
        if let Some(v) = cr {
            self.cache_read = Some(self.cache_read.unwrap_or(0).saturating_add(v));
        }
        if let Some(v) = cw {
            self.cache_write = Some(self.cache_write.unwrap_or(0).saturating_add(v));
        }
        if let Some(v) = reas.filter(|&r| r > 0) {
            self.reasoning = Some(self.reasoning.unwrap_or(0).saturating_add(v));
        }
    }
}

#[derive(Default, Clone)]
struct MessageAgg {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    reasoning: u64,
    has_input: bool,
    has_output: bool,
    has_cache_read: bool,
    has_cache_write: bool,
    cost: f64,
    has_cost: bool,
    msg_count: u64,
    api_calls: u64,
    last_model: Option<String>,
    last_model_ts: Option<f64>,
    last_context: Option<u64>,
    last_context_ts: Option<f64>,
    by_model: BTreeMap<String, ModelAcc>,
    buckets: BTreeMap<i64, u64>,
    /// Records whose cache counters had no covering input and were dropped.
    cache_dropped: u64,
}

impl MessageAgg {
    fn consume(&mut self, msg: &CachedOpenCodeMessageMeta, fallback_ts: Option<f64>) {
        self.msg_count = self.msg_count.saturating_add(1);
        let at = msg.at.or(fallback_ts);

        if let Some(ref m) = msg.model {
            let take = match (self.last_model_ts, at) {
                (None, _) => true,
                (Some(prev), Some(cur)) => cur >= prev,
                (Some(_), None) => self.last_model.is_none(),
            };
            if take {
                self.last_model = Some(m.clone());
                if at.is_some() {
                    self.last_model_ts = at;
                }
            }
        }

        if let Some(c) = msg.cost {
            self.cost += c;
            self.has_cost = true;
        }
        if msg.is_assistant {
            self.api_calls = self.api_calls.saturating_add(1);
        }

        // Honest accounting: only report input/output/cache counters explicitly present.
        let norm_in = msg.input.map(|direct_in| {
            direct_in
                .saturating_add(msg.cache_read.unwrap_or(0))
                .saturating_add(msg.cache_write.unwrap_or(0))
        });
        // Per-record cache check before summing: a cache without a
        // reported input is not comparable and is dropped; the input is never invented.
        let checked = checked_record_cache(norm_in, msg.cache_read, msg.cache_write);
        if checked.dropped {
            self.cache_dropped = self.cache_dropped.saturating_add(1);
        }
        let (cache_read, cache_write) = (checked.cache_read, checked.cache_write);

        if let Some(ni) = norm_in {
            self.has_input = true;
            self.input = self.input.saturating_add(ni);
        }
        if let Some(o) = msg.output {
            self.has_output = true;
            self.output = self.output.saturating_add(o);
        }
        if let Some(cr) = cache_read {
            self.has_cache_read = true;
            self.cache_read = self.cache_read.saturating_add(cr);
        }
        if let Some(cw) = cache_write {
            self.has_cache_write = true;
            self.cache_write = self.cache_write.saturating_add(cw);
        }
        if let Some(r) = msg.reasoning {
            self.reasoning = self.reasoning.saturating_add(r);
        }

        let turn_total = norm_in.unwrap_or(0).saturating_add(msg.output.unwrap_or(0));
        if norm_in.is_some() || msg.output.is_some() {
            if turn_total > 0 {
                let take_ctx = match (self.last_context_ts, at) {
                    (None, _) => true,
                    (Some(prev), Some(cur)) => cur >= prev,
                    (Some(_), None) => self.last_context.is_none(),
                };
                if take_ctx {
                    self.last_context = Some(turn_total);
                    if at.is_some() {
                        self.last_context_ts = at;
                    }
                }
                add_bucket(&mut self.buckets, at, turn_total);
            }

            let mkey = msg.model.clone().unwrap_or_else(|| "unknown".to_string());
            self.by_model.entry(mkey).or_default().add(
                norm_in,
                msg.output,
                cache_read,
                cache_write,
                msg.reasoning,
            );
        }
    }

    /// `true` when any consumed message carried a token or cost counter.
    fn has_counters(&self) -> bool {
        self.has_input
            || self.has_output
            || self.has_cache_read
            || self.has_cache_write
            || self.has_cost
    }

    /// Counts and the last model only (no token, cost or bucket values).
    fn apply_counts(&self, row: &mut Session) {
        if self.api_calls > 0 {
            row.api_call_count = Some(self.api_calls);
        }
        if row.model.is_none() {
            row.model = self.last_model.clone();
        }
    }

    fn apply_to(&self, row: &mut Session) {
        if self.msg_count > 0 {
            row.message_count = Some(self.msg_count);
        }
        self.apply_counts(row);
        if self.has_input {
            row.input_tokens = Some(self.input);
        }
        if self.has_output {
            row.output_tokens = Some(self.output);
        }
        if self.has_cache_read {
            row.cache_read_tokens = Some(self.cache_read);
        }
        if self.has_cache_write {
            row.cache_write_tokens = Some(self.cache_write);
        }
        if self.reasoning > 0 {
            row.reasoning_tokens = Some(self.reasoning);
        }
        if self.has_input || self.has_output {
            row.context_tokens = self.last_context;
            row.usage_buckets = bucket_list(&self.buckets);
            if !self.by_model.is_empty() {
                if self.by_model.len() > 1 {
                    row.mixed_model = true;
                }
                row.model_usage = Some(
                    self.by_model
                        .iter()
                        .map(|(m, a)| ModelUsage {
                            model: m.clone(),
                            input_tokens: a.input,
                            output_tokens: a.output,
                            cache_read_tokens: a.cache_read,
                            cache_write_tokens: a.cache_write,
                            reasoning_tokens: a.reasoning,
                            ..ModelUsage::default()
                        })
                        .collect(),
                );
            }
        }
        if self.has_cost {
            row.cost_usd = Some(self.cost);
            row.cost_kind = Some("recorded".to_string());
            row.cost_scope = Some(CostScope::Own);
        }
    }
}

impl CachedOpenCodeSessionMeta {
    /// Required fields of a legacy session file: `id` (upstream
    /// `json-migration.ts` @ v1.2.0 `ffc000d` Z. 198 skips files without it) and `time.created`
    /// (`Session.Info` @ v1.2.0, `session/index.ts` Z. 136–138: `created: z.number()`). A file
    /// without them is not recognized and yields no session. `projectID` (also required by
    /// the migration) is not demanded: the folder name carries it (`storage.ts` Z. 81) and the
    /// established SYNTHETIC golden fixture has no such field.
    fn is_recognized(&self) -> bool {
        self.id.is_some() && self.created_at.is_some()
    }
}

fn read_session_file_cached(
    file: &AdmittedFile,
    ctx: &CollectContext<'_>,
) -> Result<CachedOpenCodeSessionMeta, String> {
    let path = file.path();
    if let Some(hit) = ctx.cache.and_then(|c| {
        c.get_file_cached::<CachedOpenCodeSessionMeta>("opencode-session", path, file.metadata())
    }) {
        return Ok(hit);
    }
    let raw: RawOpenCodeSession = read_json_typed(file.root(), path, MAX_JSON_BYTES)
        .map_err(|e| format!("OpenCode session malformed ({}): {e}", path.display()))?;
    let dto = CachedOpenCodeSessionMeta {
        id: raw.id.filter(|s| !s.is_empty()),
        parent_id: raw.parent_id.filter(|s| !s.is_empty()),
        title: raw.title.filter(|s| !s.trim().is_empty()),
        directory: raw.directory.filter(|s| !s.is_empty()),
        version: raw.version.filter(|s| !s.is_empty()),
        created_at: raw
            .time
            .as_ref()
            .and_then(|t| parse_raw_timestamp(t.created.as_ref())),
        updated_at: raw
            .time
            .as_ref()
            .and_then(|t| parse_raw_timestamp(t.updated.as_ref())),
        additions: raw.summary.as_ref().and_then(|s| s.additions),
        deletions: raw.summary.as_ref().and_then(|s| s.deletions),
        files: raw.summary.as_ref().and_then(|s| s.files),
    };
    if let Some(c) = ctx.cache {
        c.put_file_cached("opencode-session", path, file.metadata(), &dto);
    }
    Ok(dto)
}

fn read_message_file_cached(
    file: &AdmittedFile,
    ctx: &CollectContext<'_>,
) -> Option<CachedOpenCodeMessageMeta> {
    let path = file.path();
    if let Some(hit) = ctx.cache.and_then(|c| {
        c.get_file_cached::<CachedOpenCodeMessageMeta>("opencode-message", path, file.metadata())
    }) {
        return Some(hit);
    }
    let raw: RawOpenCodeMessageMeta = read_json_typed(file.root(), path, MAX_JSON_BYTES).ok()?;
    let dto = CachedOpenCodeMessageMeta::from(raw);
    if let Some(c) = ctx.cache {
        c.put_file_cached("opencode-message", path, file.metadata(), &dto);
    }
    Some(dto)
}

/// The legacy JSON storage of one data directory.
struct JsonStorage {
    sessions: Vec<Session>,
    /// One content-free warning per unusable session file (shown only next to a recognized
    /// file; an unknown store gets exactly one store warning instead).
    warnings: Vec<String>,
    /// Session files found (after physical deduplication).
    files: usize,
    /// Message records whose cache counters had no covering input.
    cache_dropped: u64,
}

fn is_json_file(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()) == Some("json")
}

/// `storage/session/<projectID>/<sessionID>.json` only: the documented glob
/// `session/*/*.json` (`json-migration.ts` @ v1.2.0 Z. 115) and the layout
/// `path.join(dir, "session", projectID, …)` (`storage/storage.ts` @ v1.2.0 Z. 81).
fn json_session_files(root: &Path, session_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for (project, kind) in list_dir(root, session_dir).unwrap_or_default() {
        if kind != EntryKind::Dir {
            continue;
        }
        for (file, fkind) in list_dir(root, &project).unwrap_or_default() {
            if fkind == EntryKind::File && is_json_file(&file) {
                out.push(file);
            }
        }
    }
    out
}

/// Sessions of the legacy JSON storage. Every session and message file passes admission and
/// then the run's physical deduplication, so a hard link is read once.
fn collect_json_storage(
    root: &Path,
    session_dir: &Path,
    msg_root: &Path,
    ctx: &CollectContext<'_>,
    visited: &mut Visited,
) -> JsonStorage {
    let mut warnings = Vec::new();
    let mut files = 0usize;
    let mut admitted: Vec<AdmittedFile> = Vec::new();
    for path in json_session_files(root, session_dir) {
        match admit_file(root, &path) {
            Ok(file) => {
                if visited.physical.first_visit(file.path()) {
                    files += 1;
                    admitted.push(file);
                }
            }
            Err(Rejection::Missing) => {}
            Err(r) => {
                files += 1;
                warnings.push(format!(
                    "OpenCode session not read ({}): {r}",
                    path.display()
                ));
            }
        }
    }

    let parsed: Vec<(PathBuf, Result<CachedOpenCodeSessionMeta, String>)> = admitted
        .par_iter()
        .map(|f| (f.path().to_path_buf(), read_session_file_cached(f, ctx)))
        .collect();

    // Recognized session files only. Rows with the same session ID are decided first,
    // with the priority of `offer` (newer `updated_at`, then the smaller path), so that only
    // the winner claims the shared message directory: a discarded duplicate never consumes
    // message files in the physical deduplication.
    let mut candidates: Vec<(PathBuf, String, CachedOpenCodeSessionMeta)> = Vec::new();
    for (path, res) in parsed {
        let raw = match res {
            Ok(raw) => raw,
            Err(w) => {
                warnings.push(w);
                continue;
            }
        };
        let Some(sid) = raw.id.clone().filter(|_| raw.is_recognized()) else {
            warnings.push(format!(
                "OpenCode session file not recognized ({})",
                path.display()
            ));
            continue;
        };
        candidates.push((path, sid, raw));
    }
    let updated = |path: &Path, raw: &CachedOpenCodeSessionMeta| {
        raw.updated_at
            .or(raw.created_at)
            .or_else(|| file_mtime_epoch(path))
            .unwrap_or(0.0)
    };
    let mut best: HashMap<String, usize> = HashMap::new();
    for (idx, (path, sid, raw)) in candidates.iter().enumerate() {
        let better = match best.get(sid) {
            None => true,
            Some(&old) => {
                let (old_path, _, old_raw) = &candidates[old];
                updated(path, raw)
                    .total_cmp(&updated(old_path, old_raw))
                    .then_with(|| old_path.cmp(path))
                    .is_gt()
            }
        };
        if better {
            best.insert(sid.clone(), idx);
        }
    }
    let mut winners: Vec<usize> = best.into_values().collect();
    winners.sort_by(|a, b| candidates[*a].0.cmp(&candidates[*b].0));
    let mut slots: Vec<Option<(PathBuf, String, CachedOpenCodeSessionMeta)>> =
        candidates.into_iter().map(Some).collect();

    // Then the winners' message files (admission, then physical deduplication).
    let mut rows: Vec<(
        PathBuf,
        String,
        CachedOpenCodeSessionMeta,
        Vec<AdmittedFile>,
    )> = Vec::new();
    for idx in winners {
        let Some((path, sid, raw)) = slots[idx].take() else {
            continue;
        };
        let mut messages = Vec::new();
        // Message metadata only when `sid` is a safe single path segment.
        if is_safe_id_component(&sid) {
            let msg_dir = msg_root.join(&sid);
            if msg_dir.is_dir() {
                for (p, kind) in list_dir(root, &msg_dir).unwrap_or_default() {
                    if kind == EntryKind::File
                        && is_json_file(&p)
                        && let Ok(file) = admit_file(root, &p)
                        && visited.physical.first_visit(file.path())
                    {
                        messages.push(file);
                    }
                }
            }
        }
        rows.push((path, sid, raw, messages));
    }

    let built: Vec<(Session, u64)> = rows
        .into_par_iter()
        .map(|(path, sid, raw, messages)| {
            let mut row = Session::new(
                prefixed_id(SOURCE, DEFAULT_PROFILE, &sid),
                SOURCE,
                DEFAULT_PROFILE,
                path.to_string_lossy(),
            );
            if let Some(pid) = raw.parent_id.filter(|s| s != &sid) {
                row.parent_id = Some(prefixed_id(SOURCE, DEFAULT_PROFILE, &pid));
                row.relation = Some(Relation::Subagent);
            }
            row.title = raw.title;
            row.cwd = raw.directory;
            row.client_version = raw.version;
            row.channel = Some("cli".to_string());
            row.started_at = raw.created_at;
            row.updated_at = raw
                .updated_at
                .or(raw.created_at)
                .or_else(|| file_mtime_epoch(&path));
            row.lines_added = raw.additions;
            row.lines_removed = raw.deletions;
            row.files_touched = raw.files;

            let mut agg = MessageAgg::default();
            for file in &messages {
                if let Some(meta) = read_message_file_cached(file, ctx) {
                    agg.consume(&meta, None);
                }
            }
            agg.apply_to(&mut row);

            let (st, ev) = conservative_status(row.updated_at, ctx.now, false, false);
            row.status = st;
            row.evidence = ev;
            (row, agg.cache_dropped)
        })
        .collect();

    let mut sessions = Vec::with_capacity(built.len());
    let mut cache_dropped = 0u64;
    for (row, dropped) in built {
        sessions.push(row);
        cache_dropped = cache_dropped.saturating_add(dropped);
    }
    JsonStorage {
        sessions,
        warnings,
        files,
        cache_dropped,
    }
}

// ------------------------------------------------------------------------------------------
// SQLite stores (in-process cache keyed by database path + signature)
// ------------------------------------------------------------------------------------------

/// `session_v2` counters (columns are `DEFAULT 0 NOT NULL` upstream; `None` = column absent).
#[derive(Default)]
struct ColumnUsage {
    input: Option<u64>,
    output: Option<u64>,
    reasoning: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    cost: Option<f64>,
}

struct DbSessionRow {
    kind: RowKind,
    id: String,
    parent_id: Option<String>,
    title: Option<String>,
    directory: Option<String>,
    version: Option<String>,
    /// v2 `agent` (agent name such as `build`), length-limited.
    agent: Option<String>,
    /// v2 `session_v2.model` as `provider/model`.
    model: Option<String>,
    created_at: Option<f64>,
    updated_at: Option<f64>,
    lines_added: Option<u64>,
    lines_removed: Option<u64>,
    files_touched: Option<u64>,
    /// v2 only.
    usage: Option<ColumnUsage>,
}

/// Format class of one database (decision matrix in the module docs).
enum DbFormat {
    NoTables,
    V1,
    V2,
    V1V2,
    /// `session_v2` incomplete, valid v1 `session` read instead.
    V1Fallback,
    Unknown,
}

struct CachedOpenCodeDb {
    sig: DbSignature,
    format: DbFormat,
    rows: Vec<DbSessionRow>,
    /// Message aggregates per session ID (v1 `message` or v2 `session_message`; the ID sets of
    /// v1 and v2 rows of one database are disjoint).
    aggs: HashMap<String, MessageAgg>,
    /// v2: user + assistant messages per session ID.
    message_counts: HashMap<String, u64>,
    /// Store notes (never paths).
    notes: Vec<String>,
    warnings: Vec<String>,
}

impl CachedOpenCodeDb {
    fn new(sig: DbSignature) -> Self {
        Self {
            sig,
            format: DbFormat::Unknown,
            rows: Vec::new(),
            aggs: HashMap::new(),
            message_counts: HashMap::new(),
            notes: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

fn opencode_db_cache() -> &'static Mutex<HashMap<PathBuf, Arc<CachedOpenCodeDb>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<CachedOpenCodeDb>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load_db(
    root: &Path,
    db_path: &Path,
    sig_before: DbSignature,
) -> rusqlite::Result<Arc<CachedOpenCodeDb>> {
    {
        let guard = opencode_db_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.get(db_path)
            && hit.sig == sig_before
        {
            return Ok(Arc::clone(hit));
        }
    }

    let conn = open_sqlite_readonly(root, db_path)?;
    let mut db = CachedOpenCodeDb::new(sig_before.clone());
    read_db(&conn, &mut db)?;
    drop(conn);

    let sig_after = db_signature(root, db_path);
    let entry = Arc::new(db);
    if sig_after.as_ref() == Ok(&sig_before) {
        let mut guard = opencode_db_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(db_path.to_path_buf(), Arc::clone(&entry));
    }
    Ok(entry)
}

/// Classify the database (decision matrix) and read the rows of its format.
///
/// Table presence is resolved like SQLite resolves names (`admit::schema_object`,
/// case-insensitive). A view or virtual table under one of the expected
/// names makes the database an unknown format: never a silent fallback to the older
/// generation and never a read through it.
fn read_db(conn: &Connection, db: &mut CachedOpenCodeDb) -> rusqlite::Result<()> {
    let mut objects: HashMap<&'static str, SchemaObject> = HashMap::new();
    for name in ["session_v2", "session", "session_message", "message"] {
        let object = schema_object(conn, name)?;
        if object == SchemaObject::Other {
            db.notes
                .push(format!("{name} is a view or virtual table, not a table"));
            db.format = DbFormat::Unknown;
            return Ok(());
        }
        objects.insert(name, object);
    }
    let is_table = |name: &str| objects.get(name) == Some(&SchemaObject::Table);
    let tables = Tables {
        session_message: is_table("session_message"),
        message: is_table("message"),
    };
    let v2_cols = match is_table("session_v2") {
        true => Some(column_set(conn, "session_v2")?),
        false => None,
    };
    let v1_cols = match is_table("session") {
        true => Some(column_set(conn, "session")?),
        false => None,
    };
    let v2_complete = v2_cols
        .as_ref()
        .map(|cols| V2_REQUIRED.iter().all(|c| cols.contains(*c)));
    let v1_valid = v1_cols.as_ref().is_some_and(|cols| cols.contains("id"));

    match (v2_complete, v1_valid) {
        (Some(true), _) => {
            let cols = v2_cols.as_ref().expect("session_v2 columns");
            read_v2(conn, &tables, cols, db)?;
            if let Some(v1) = v1_cols.as_ref().filter(|_| v1_valid) {
                read_v1(conn, &tables, v1, true, db)?;
                db.format = DbFormat::V1V2;
            } else {
                if v1_cols.is_some() {
                    db.notes.push(NOTE_V1_UNRECOGNIZED.to_string());
                }
                db.format = DbFormat::V2;
            }
        }
        (Some(false), true) => {
            let cols = v1_cols.as_ref().expect("session columns");
            read_v1(conn, &tables, cols, false, db)?;
            db.notes.push(NOTE_V2_UNRECOGNIZED.to_string());
            db.format = DbFormat::V1Fallback;
        }
        (Some(false), false) => {
            let cols = v2_cols.as_ref().expect("session_v2 columns");
            let missing: Vec<&str> = V2_REQUIRED
                .iter()
                .copied()
                .filter(|c| !cols.contains(*c))
                .collect();
            db.notes.push(format!(
                "missing session_v2 columns: {}",
                missing.join(", ")
            ));
            db.format = DbFormat::Unknown;
        }
        (None, true) => {
            let cols = v1_cols.as_ref().expect("session columns");
            read_v1(conn, &tables, cols, false, db)?;
            db.format = DbFormat::V1;
        }
        (None, false) => {
            if v1_cols.is_some() {
                db.notes.push("missing session column: id".to_string());
                db.format = DbFormat::Unknown;
            } else if !has_user_objects(conn)? {
                db.format = DbFormat::NoTables;
            } else {
                db.notes.push("no session_v2 or session table".to_string());
                db.format = DbFormat::Unknown;
            }
        }
    }
    Ok(())
}

/// Which optional tables exist as real tables (resolved through `schema_object`).
struct Tables {
    session_message: bool,
    message: bool,
}

/// `true` if the schema holds any table or view besides SQLite's internal ones.
fn has_user_objects(conn: &Connection) -> rusqlite::Result<bool> {
    let mut stmt =
        conn.prepare("SELECT name FROM sqlite_master WHERE type IN ('table', 'view')")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows
        .flatten()
        .any(|name| !name.to_ascii_lowercase().starts_with("sqlite_")))
}

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Column names of `table`, lower-cased: SQLite resolves column names case-insensitively, so
/// the checks below do too (all expected names are lower-case).
fn column_set(conn: &Connection, table: &str) -> rusqlite::Result<HashSet<String>> {
    let sql = format!("PRAGMA table_info({})", quote_ident(table));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
    Ok(rows.flatten().map(|c| c.to_ascii_lowercase()).collect())
}

/// Plain columns by name; absent optional columns become `NULL AS …`.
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

/// JSON array text of `ids` for the `json_each(?1)` filters.
fn ids_param(ids: &[String]) -> String {
    serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string())
}

/// v1 sessions (unchanged projection). With `exclude_v2`, only IDs missing in `session_v2`.
fn read_v1(
    conn: &Connection,
    tables: &Tables,
    cols: &HashSet<String>,
    exclude_v2: bool,
    db: &mut CachedOpenCodeDb,
) -> rusqlite::Result<()> {
    let proj = build_projection(cols, SESSION_DB_COLUMNS);
    let order_sql = if cols.contains("time_updated") {
        "\"time_updated\" DESC"
    } else if cols.contains("time_created") {
        "\"time_created\" DESC"
    } else {
        "1"
    };
    let filter = if exclude_v2 {
        " WHERE NOT EXISTS (SELECT 1 FROM session_v2 AS v2 WHERE v2.id = session.id)"
    } else {
        ""
    };
    let sql = format!("SELECT {proj} FROM session{filter} ORDER BY {order_sql} LIMIT ?1");
    let mut ids: Vec<String> = Vec::new();
    {
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query([MAX_SQLITE_SESSIONS as i64])?;
        let mut fetched = 0usize;
        while let Some(r) = rows.next()? {
            fetched += 1;
            let Some(id) = db_str(r, 0) else { continue };
            ids.push(id.clone());
            db.rows.push(DbSessionRow {
                kind: RowKind::V1,
                id,
                parent_id: db_str(r, 1),
                title: db_str(r, 2),
                directory: db_str(r, 3),
                version: db_str(r, 4),
                agent: None,
                model: None,
                created_at: db_epoch(r, 5),
                updated_at: db_epoch(r, 6),
                lines_added: db_u64(r, 7),
                lines_removed: db_u64(r, 8),
                files_touched: db_u64(r, 9),
                usage: None,
            });
        }
        if fetched == MAX_SQLITE_SESSIONS {
            db.warnings.push(format!(
                "OpenCode SQLite sessions limited to {MAX_SQLITE_SESSIONS} newest rows"
            ));
        }
    }

    // Message counters only for the fetched sessions, chronologically (never `part`).
    if ids.is_empty() || !tables.message {
        return Ok(());
    }
    let msg_cols = column_set(conn, "message")?;
    if !(msg_cols.contains("session_id") && msg_cols.contains("data")) {
        return Ok(());
    }
    let (time_col, order_sql) = if msg_cols.contains("time_created") {
        ("\"time_created\"", " ORDER BY \"time_created\" ASC")
    } else {
        ("NULL", "")
    };
    let sql = format!(
        "SELECT session_id, {V1_MESSAGE_COLUMNS}, {time_col} FROM message \
         WHERE session_id IN (SELECT value FROM json_each(?1)) AND {V1_MESSAGE_FILTER}{order_sql}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([ids_param(&ids)])?;
    while let Some(r) = rows.next()? {
        let Some(sid) = db_str(r, 0) else { continue };
        let dto = CachedOpenCodeMessageMeta {
            is_assistant: matches!(r.get_ref_unwrap(1), ValueRef::Integer(1)),
            model: model_label(val_text(r, 3).as_deref(), val_text(r, 2).as_deref()),
            cost: db_f64(r, 4).filter(|f| *f >= 0.0),
            input: val_count(r, 5),
            output: val_count(r, 6),
            reasoning: val_count(r, 7),
            cache_read: val_count(r, 8),
            cache_write: val_count(r, 9),
            at: db_epoch(r, 10)
                .or_else(|| db_epoch(r, 11))
                .or_else(|| db_epoch(r, 12)),
        };
        db.aggs
            .entry(sid)
            .or_default()
            .consume(&dto, db_epoch(r, 13));
    }
    Ok(())
}

/// v2 sessions, then (when `session_message` is recognized) their message counters.
fn read_v2(
    conn: &Connection,
    tables: &Tables,
    cols: &HashSet<String>,
    db: &mut CachedOpenCodeDb,
) -> rusqlite::Result<()> {
    let proj = build_projection(cols, &V2_SESSION_FIELDS);
    let model_cols = if cols.contains("model") {
        V2_MODEL_COLUMNS
    } else {
        NO_MODEL_COLUMNS
    };
    let sql = format!(
        "SELECT {proj}, {model_cols} FROM session_v2 ORDER BY \"time_updated\" DESC LIMIT ?1"
    );
    let mut ids: Vec<String> = Vec::new();
    {
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query([MAX_SQLITE_SESSIONS as i64])?;
        let mut fetched = 0usize;
        while let Some(r) = rows.next()? {
            fetched += 1;
            let Some(id) = db_str(r, 0) else { continue };
            ids.push(id.clone());
            db.rows.push(DbSessionRow {
                kind: RowKind::V2,
                id,
                parent_id: db_str(r, 1),
                title: db_str(r, 2),
                directory: db_str(r, 3),
                version: db_str(r, 4),
                agent: short_label(db_str(r, 5)),
                created_at: db_epoch(r, 6),
                updated_at: db_epoch(r, 7),
                lines_added: db_u64(r, 8),
                lines_removed: db_u64(r, 9),
                files_touched: db_u64(r, 10),
                usage: Some(ColumnUsage {
                    input: db_u64(r, 11),
                    output: db_u64(r, 12),
                    reasoning: db_u64(r, 13),
                    cache_read: db_u64(r, 14),
                    cache_write: db_u64(r, 15),
                    cost: db_f64(r, 16),
                }),
                model: model_label(val_text(r, 18).as_deref(), val_text(r, 17).as_deref()),
            });
        }
        if fetched == MAX_SQLITE_SESSIONS {
            db.warnings.push(format!(
                "OpenCode SQLite sessions limited to {MAX_SQLITE_SESSIONS} newest rows"
            ));
        }
    }

    if ids.is_empty() || !tables.session_message {
        return Ok(());
    }
    let msg_cols = column_set(conn, "session_message")?;
    if !V2_MESSAGE_REQUIRED.iter().all(|c| msg_cols.contains(*c)) {
        db.notes.push(NOTE_MESSAGES_UNRECOGNIZED.to_string());
        return Ok(());
    }
    let param = ids_param(&ids);
    {
        let mut stmt = conn.prepare(V2_MESSAGE_COUNT_SQL)?;
        let mut rows = stmt.query([&param])?;
        while let Some(r) = rows.next()? {
            if let (Some(sid), Some(n)) = (db_str(r, 0), val_count(r, 1)) {
                db.message_counts.insert(sid, n);
            }
        }
    }
    let (time_col, order_sql) = if msg_cols.contains("time_created") {
        ("\"time_created\"", " ORDER BY \"time_created\" ASC")
    } else {
        ("NULL", "")
    };
    let sql = format!(
        "SELECT session_id, {V2_MESSAGE_COLUMNS}, {time_col} FROM session_message \
         WHERE type IN ('assistant', 'compaction') \
         AND session_id IN (SELECT value FROM json_each(?1)) AND {V2_VALID_DATA}{order_sql}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([&param])?;
    while let Some(r) = rows.next()? {
        let Some(sid) = db_str(r, 0) else { continue };
        let dto = v2_message(
            [
                val_count(r, 1),
                val_count(r, 2),
                val_count(r, 3),
                val_count(r, 4),
                val_count(r, 5),
            ],
            db_f64(r, 6),
            model_label(val_text(r, 8).as_deref(), val_text(r, 7).as_deref()),
            db_epoch(r, 10).or_else(|| db_epoch(r, 9)),
        );
        db.aggs
            .entry(sid)
            .or_default()
            .consume(&dto, db_epoch(r, 11));
    }
    Ok(())
}

/// One v2 `assistant`/`compaction` message: `tokens = [input, output, reasoning, cache
/// read, cache write]` as stored upstream. ConvoyLens input includes the cache, output includes
/// reasoning; all-zero tokens and a zero cost are missing values.
fn v2_message(
    tokens: [Option<u64>; 5],
    cost: Option<f64>,
    model: Option<String>,
    at: Option<f64>,
) -> CachedOpenCodeMessageMeta {
    let [input, output, reasoning, cache_read, cache_write] =
        if all_zero(&tokens) { [None; 5] } else { tokens };
    CachedOpenCodeMessageMeta {
        is_assistant: true,
        model,
        cost: cost.filter(|c| c.is_finite() && *c > 0.0),
        input,
        output: output.map(|o| o.saturating_add(reasoning.unwrap_or(0))),
        cache_read,
        cache_write,
        reasoning,
        at,
    }
}

/// `true` when every value is absent or 0 (upstream defaults).
fn all_zero(values: &[Option<u64>]) -> bool {
    values.iter().all(|v| v.unwrap_or(0) == 0)
}

/// v2 session totals from the `session_v2` columns (no buckets; one per-model entry). The row
/// is one record for the cache check; returns `true` when its cache was dropped.
fn apply_column_usage(usage: &ColumnUsage, model: Option<&str>, row: &mut Session) -> bool {
    let tokens = [
        usage.input,
        usage.output,
        usage.reasoning,
        usage.cache_read,
        usage.cache_write,
    ];
    let mut dropped = false;
    if !all_zero(&tokens) {
        let input = usage.input.map(|i| {
            i.saturating_add(usage.cache_read.unwrap_or(0))
                .saturating_add(usage.cache_write.unwrap_or(0))
        });
        let checked = checked_record_cache(input, usage.cache_read, usage.cache_write);
        dropped = checked.dropped;
        let output = usage
            .output
            .map(|o| o.saturating_add(usage.reasoning.unwrap_or(0)));
        let reasoning = usage.reasoning.filter(|r| *r > 0);
        row.input_tokens = input;
        row.output_tokens = output;
        row.cache_read_tokens = checked.cache_read;
        row.cache_write_tokens = checked.cache_write;
        row.reasoning_tokens = reasoning;
        if let Some(m) = model
            && (input.is_some() || output.is_some())
        {
            row.model_usage = Some(vec![ModelUsage {
                model: m.to_string(),
                input_tokens: input,
                output_tokens: output,
                cache_read_tokens: checked.cache_read,
                cache_write_tokens: checked.cache_write,
                reasoning_tokens: reasoning,
                ..ModelUsage::default()
            }]);
        }
    }
    if let Some(cost) = usage.cost.filter(|c| c.is_finite() && *c > 0.0) {
        row.cost_usd = Some(cost);
        row.cost_kind = Some("recorded".to_string());
        row.cost_scope = Some(CostScope::Own);
    }
    dropped
}

/// One session row. `cache_dropped` counts the records of this row whose cache counters had no
/// covering input (one store warning).
fn db_session(
    r: &DbSessionRow,
    db: &CachedOpenCodeDb,
    db_path: &Path,
    now: f64,
    cache_dropped: &mut u64,
) -> Session {
    let mut row = Session::new(
        prefixed_id(SOURCE, DEFAULT_PROFILE, &r.id),
        SOURCE,
        DEFAULT_PROFILE,
        db_path.to_string_lossy(),
    );
    if let Some(ref pid) = r.parent_id
        && pid != &r.id
    {
        row.parent_id = Some(prefixed_id(SOURCE, DEFAULT_PROFILE, pid));
        row.relation = Some(Relation::Subagent);
    }
    row.title = r.title.clone();
    row.cwd = r.directory.clone();
    row.client_version = r.version.clone();
    row.started_at = r.created_at;
    row.updated_at = r.updated_at.or(r.created_at);
    row.lines_added = r.lines_added;
    row.lines_removed = r.lines_removed;
    row.files_touched = r.files_touched;
    row.channel = Some("cli".to_string());

    let agg = db.aggs.get(&r.id);
    match r.kind {
        RowKind::V2 => {
            row.agent_type = r.agent.clone();
            row.model = r.model.clone();
            // One source per session: message counters if any message carries one, else the
            // session columns (never mixed).
            match agg {
                Some(a) if a.has_counters() => {
                    *cache_dropped = cache_dropped.saturating_add(a.cache_dropped);
                    a.apply_to(&mut row);
                }
                _ => {
                    if let Some(a) = agg {
                        // Records whose cache counters were dropped still count for the store
                        // warning, even when no message counter remained.
                        *cache_dropped = cache_dropped.saturating_add(a.cache_dropped);
                        a.apply_counts(&mut row);
                    }
                    if let Some(usage) = &r.usage
                        && apply_column_usage(usage, r.model.as_deref(), &mut row)
                    {
                        *cache_dropped = cache_dropped.saturating_add(1);
                    }
                }
            }
            row.message_count = db.message_counts.get(&r.id).copied().filter(|n| *n > 0);
        }
        RowKind::V1 | RowKind::Json => {
            if let Some(a) = agg {
                *cache_dropped = cache_dropped.saturating_add(a.cache_dropped);
                a.apply_to(&mut row);
            }
        }
    }

    let (st, ev) = conservative_status(row.updated_at, now, false, false);
    row.status = st;
    row.evidence = ev;
    row
}

fn db_str(r: &rusqlite::Row<'_>, idx: usize) -> Option<String> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Text(b) => std::str::from_utf8(b)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string),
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

fn db_u64(r: &rusqlite::Row<'_>, idx: usize) -> Option<u64> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Integer(i) if i >= 0 => Some(i as u64),
        ValueRef::Real(f) if f.is_finite() && f >= 0.0 => Some(f as u64),
        _ => None,
    }
}

/// A non-negative integer only (JSON counters).
fn val_count(r: &rusqlite::Row<'_>, idx: usize) -> Option<u64> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Integer(i) => u64::try_from(i).ok(),
        _ => None,
    }
}

fn db_f64(r: &rusqlite::Row<'_>, idx: usize) -> Option<f64> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Integer(i) => Some(i as f64),
        ValueRef::Real(f) if f.is_finite() => Some(f),
        _ => None,
    }
}

fn db_epoch(r: &rusqlite::Row<'_>, idx: usize) -> Option<f64> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Integer(i) => parse_epoch_f64(i as f64),
        ValueRef::Real(f) => parse_epoch_f64(f),
        ValueRef::Text(b) => std::str::from_utf8(b).ok().and_then(parse_epoch_str),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_names_follow_the_channel_rule() {
        for ok in [
            "opencode.db",
            "opencode-local.db",
            "opencode-next.db",
            "opencode-my_branch.1-x.db",
        ] {
            assert!(is_db_name(ok), "{ok}");
        }
        for bad in [
            "opencode.db-wal",
            "opencode.db-shm",
            "opencode.db-journal",
            "opencode-local.db-wal",
            "opencode-.db",
            "opencode-a b.db",
            "opencode-ä.db",
            "opencode.sqlite",
            "auth.json",
            "Opencode.db",
        ] {
            assert!(!is_db_name(bad), "{bad}");
        }
    }

    #[test]
    fn labels_are_length_limited() {
        assert_eq!(
            model_label(Some("openai"), Some("gpt-5")).as_deref(),
            Some("openai/gpt-5")
        );
        assert_eq!(model_label(Some(""), Some("m")).as_deref(), Some("m"));
        assert_eq!(model_label(Some("p"), None), None);
        assert_eq!(model_label(None, Some(&"x".repeat(200))), None);
        assert_eq!(short_label(Some("build".into())).as_deref(), Some("build"));
        assert_eq!(short_label(Some("a\nb".into())), None);
    }

    #[test]
    fn v2_message_adds_cache_to_input_and_reasoning_to_output_and_zero_is_none() {
        let m = v2_message(
            [Some(100), Some(40), Some(10), Some(500), Some(20)],
            Some(0.5),
            None,
            None,
        );
        assert_eq!(m.output, Some(50));
        assert_eq!(m.reasoning, Some(10));
        let mut agg = MessageAgg::default();
        agg.consume(&m, Some(1_796_918_400.0));
        assert_eq!(agg.input, 620);
        let zero = v2_message([Some(0); 5], Some(0.0), None, None);
        assert!(zero.input.is_none() && zero.output.is_none() && zero.cost.is_none());
    }
}
