//! Read-only adapter for Cursor composer metadata (`state.vscdb`). Cursor ≥ 3 support is
//! **experimental**: Cursor is closed source and every layout fact below comes from secondary
//! sources (field reports for Cursor 3.24–3.26).
//!
//! Three generations of the composer index are recognized, per `User` directory
//! (`<config_dir>/Cursor/User`):
//! - **Gen 3** (≥ 3.24): table `composerHeaders` in `globalStorage/state.vscdb`.
//! - **Gen 2** (3.0): `ItemTable` key `composer.composerHeaders` (`allComposers`) in
//!   `globalStorage/state.vscdb`.
//! - **Gen 0** (≤ 2.6): `ItemTable` key `composer.composerData` (`allComposers`) in every
//!   `workspaceStorage/<id>/state.vscdb`; from 3.0 on that key holds selection IDs only.
//!
//! **Closed SQL list** (statically checked by `admission_tests`): only the statements in the
//! `SQL_*` constants below run. The global database also holds conversation content and
//! credentials; the adapter never reads any table other than `ItemTable` and
//! `composerHeaders`, never any `ItemTable` key other than the two composer index keys (exact
//! `key = '…'` match, no `LIKE`, ranges or `OR`), and never `SELECT *`.
//!
//! **Allowlist of `value` fields** (typed structs, every other field is skipped with
//! `IgnoredAny` and never materialized): `composerId`, `name` (session title),
//! `createdAt`, `lastUpdatedAt`, `unifiedMode`, `totalLinesAdded`, `totalLinesRemoved`,
//! `filesChangedCount`, `isArchived`, `workspaceIdentifier.id`, `workspaceIdentifier.uri.fsPath`,
//! `workspaceIdentifier.uri.scheme` (only to drop non-`file` workspaces such as `vscode-remote`,
//! whose `fsPath` is a remote path).
//! `subtitle`, tracked repositories, agent locations, plans and drafts are never read.
//!
//! Never opened: `state.vscdb.backup`, `conversation-search.db`,
//! `anysphere.cursor-agent-host/data.sqlite`, `storage.json`, `settings.json`.
//! Tokens, cost and model stay `None` (only stored in the conversation tables or unknown).

use crate::admit::{
    EntryKind, PhysicalDedup, SchemaObject, admit_dir, list_dir, schema_object,
    sqlite_error_category,
};
use crate::common::{
    Adapter, AdapterOutput, CollectContext, DbSignature, Presence, RawTimestamp,
    conservative_status, db_signature, decode_file_uri_for, is_safe_id_component,
    open_sqlite_readonly, parse_epoch_f64, parse_epoch_str, parse_raw_timestamp, read_json_typed,
    unknown_format_warning,
};
use crate::locations::{HostOs, LocationCandidate, Role, ScanEnv, dedup_candidates};
use convoylens_core::model::{Session, Status, prefixed_id};
use convoylens_core::sources::{Origin, StoreReport, StoreStatus};
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, types::ValueRef};
use serde::Deserialize;
use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer};
use serde::de::{self, IgnoredAny, IntoDeserializer, MapAccess, SeqAccess, Visitor};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const SOURCE: &str = "Cursor";
const ADAPTER_ID: &str = "cursor";
const DEFAULT_PROFILE: &str = "default";
/// Product folder (`nameShort`) below the platform config directory.
const PRODUCT_DIR: &str = "Cursor";
const USER_DIR: &str = "User";
const GLOBAL_STORAGE: &str = "globalStorage";
const WORKSPACE_STORAGE: &str = "workspaceStorage";
const STATE_DB: &str = "state.vscdb";
const WORKSPACE_JSON: &str = "workspace.json";
const MAX_WORKSPACE_JSON_BYTES: u64 = 128 * 1024;

/// Largest single `composerHeaders.value` that is read (1 MiB per header value).
pub const MAX_HEADER_VALUE_BYTES: i64 = 1024 * 1024;
/// Largest single index value (`composer.composerHeaders`, `composer.composerData`) that is
/// read: the whole Gen-2 index is one value (32 MiB, size checked in SQL
/// before reading).
pub const MAX_INDEX_VALUE_BYTES: i64 = 32 * 1024 * 1024;
/// At most this many composers per index (10,000 rows); the most recent ones are kept.
pub const MAX_HEADER_ROWS: usize = 10_000;
/// Longest accepted `workspaceIdentifier.uri.fsPath` (characters).
const MAX_FS_PATH_CHARS: usize = 4096;

// ---------------------------------------------------------------------------------------------
// Closed SQL list (each string must be in `admission_tests::CURSOR_SQL_ALLOWLIST`). Table
// presence is resolved through `admit::schema_object` (case-insensitive like SQLite; a view or
// virtual table under an expected name is an unknown format).
// ---------------------------------------------------------------------------------------------

const SQL_HEADER_COLUMNS: &str = "PRAGMA table_info(composerHeaders)";
/// Gen 0: byte size of the workspace composer list, checked before reading it.
const SQL_GEN0_SIZE: &str =
    "SELECT octet_length(value) FROM ItemTable WHERE key = 'composer.composerData'";
/// Gen 0: the workspace composer list (positive control of the static allowlist test).
const SQL_GEN0_VALUE: &str = "SELECT value FROM ItemTable WHERE key = 'composer.composerData'";
/// Gen 2: byte size of the global composer index, checked before reading it.
const SQL_GEN2_SIZE: &str =
    "SELECT octet_length(value) FROM ItemTable WHERE key = 'composer.composerHeaders'";
/// Gen 2: the global composer index, guarded by the same size limit inside the statement.
const SQL_GEN2_VALUE: &str = "SELECT value FROM ItemTable WHERE key = 'composer.composerHeaders' \
     AND octet_length(value) <= ?1";
/// Gen 3, full schema.
const SQL_GEN3_FULL: &str = "SELECT composerId, createdAt, lastUpdatedAt, isArchived, \
     isSubagent, workspaceId, value FROM composerHeaders \
     WHERE ifnull(octet_length(value), 0) <= ?1 \
     ORDER BY lastUpdatedAt DESC, composerId LIMIT ?2";
/// Gen 3, reduced schema with `lastUpdatedAt`: the other optional columns read as `NULL`.
const SQL_GEN3_BY_UPDATED: &str = "SELECT composerId, NULL AS createdAt, lastUpdatedAt, \
     NULL AS isArchived, NULL AS isSubagent, NULL AS workspaceId, value FROM composerHeaders \
     WHERE ifnull(octet_length(value), 0) <= ?1 \
     ORDER BY lastUpdatedAt DESC, composerId LIMIT ?2";
/// Gen 3, minimal schema (required columns `composerId`, `value` only).
const SQL_GEN3_MINIMAL: &str = "SELECT composerId, NULL AS createdAt, NULL AS lastUpdatedAt, \
     NULL AS isArchived, NULL AS isSubagent, NULL AS workspaceId, value FROM composerHeaders \
     WHERE ifnull(octet_length(value), 0) <= ?1 \
     ORDER BY composerId LIMIT ?2";
/// Gen 3: number of header values above the per-value limit (skipped, counted only).
const SQL_GEN3_OVERSIZED: &str =
    "SELECT count(*) FROM composerHeaders WHERE octet_length(value) > ?1";

/// Required `composerHeaders` columns (Gen 3).
const GEN3_REQUIRED: [&str; 2] = ["composerId", "value"];
/// Optional `composerHeaders` columns (Gen 3), read as `NULL` when missing.
const GEN3_OPTIONAL: [&str; 5] = [
    "createdAt",
    "lastUpdatedAt",
    "isArchived",
    "isSubagent",
    "workspaceId",
];

// Store formats and notes (Sources view). Never paths.
const FORMAT_GEN3: &str = "Cursor composerHeaders table (3.24+, experimental)";
const FORMAT_GEN2: &str = "Cursor composer.composerHeaders index (3.0+, experimental)";
const FORMAT_PRE3: &str = "Cursor global state database (pre-3.0)";
const FORMAT_GEN0: &str = "Cursor workspace composer lists (composer.composerData)";
const EXPECTED_GLOBAL: &str = "a Cursor state.vscdb with a composerHeaders table \
     (composerId, value) or the composer.composerHeaders index in ItemTable";
const EXPECTED_WORKSPACE: &str = "workspaceStorage/<id>/state.vscdb with an ItemTable table";
const NOTE_STALE: &str = "stale (pre-migration index)";
const NOTE_NO_INDEX: &str = "no composer index (pre-3.0 layout)";
const NOTE_REDUCED: &str = "reduced composerHeaders schema (optional columns missing)";
const NOTE_INDEX_TOO_LARGE: &str = "composer index too large";

/// Generation of a composer record; the derived order is the priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Generation {
    Gen0,
    Gen2,
    Gen3,
}

pub struct CursorAdapter;

impl CursorAdapter {
    /// Cursor `User` directories for the OS of `env`, in priority order:
    /// - Linux: `~/.config/Cursor/User`, then `$XDG_CONFIG_HOME/Cursor/User` (additive; the
    ///   XDG rule is inferred from VS Code/Electron);
    /// - macOS: `~/Library/Application Support/Cursor/User` (`config_dir`, platform default);
    /// - Windows: `%APPDATA%\Cursor\User` (Roaming `config_dir`, platform default);
    /// - then custom locations with role `EditorUserRoot`.
    ///
    /// Not scanned: `~/.cursor-server` (chats stay on the UI machine), `~/.cursor/*`
    /// (out of scope), Flatpak/Snap (not documented).
    fn raw_roots(env: &ScanEnv) -> Vec<LocationCandidate> {
        let user_dir = |base: &Path| base.join(PRODUCT_DIR).join(USER_DIR);
        let mut roots = Vec::new();
        match env.os() {
            HostOs::Linux => {
                roots.push(LocationCandidate::at_default(
                    user_dir(&env.home().join(".config")),
                    Role::EditorUserRoot,
                ));
                roots.extend(
                    env.env_candidate("XDG_CONFIG_HOME", Role::EditorUserRoot)
                        .map(|c| LocationCandidate {
                            path: user_dir(&c.path),
                            ..c
                        }),
                );
            }
            HostOs::Macos | HostOs::Windows => roots.push(LocationCandidate::at_platform(
                user_dir(env.config_dir()),
                Role::EditorUserRoot,
            )),
        }
        roots.extend(
            env.custom_candidates(ADAPTER_ID)
                .into_iter()
                .filter(|c| c.role == Role::EditorUserRoot),
        );
        roots
    }

    /// [`Self::raw_roots`] without places that point to the same directory (first one wins).
    fn roots(env: &ScanEnv) -> Vec<LocationCandidate> {
        dedup_candidates(Self::raw_roots(env))
    }
}

impl Adapter for CursorAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        SOURCE
    }

    fn accent_color(&self) -> &'static str {
        "#9fb5d1"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        // Not deduplicated here: the registry deduplicates for its reports.
        Self::raw_roots(env)
    }

    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        Self::roots(env)
            .into_iter()
            .map(|c| c.path.join(WORKSPACE_STORAGE))
            .filter(|p| p.is_dir())
            .collect()
    }

    fn watch_dirs_non_recursive(&self, env: &ScanEnv) -> Vec<PathBuf> {
        // The global database and its `-wal` live directly in `globalStorage`; the extension
        // folders below it are not watched.
        Self::roots(env)
            .into_iter()
            .map(|c| c.path.join(GLOBAL_STORAGE))
            .filter(|p| p.is_dir())
            .collect()
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        // Indicators only; the store status carries the result. A global database entry
        // counts even when it is a link or the wrong type: `collect` then reports it.
        for candidate in Self::roots(env) {
            let ws = candidate.path.join(WORKSPACE_STORAGE);
            if ws.is_dir() {
                return Presence::indicators(Some(ws.to_string_lossy().into_owned()));
            }
            let global = global_db_path(&candidate.path);
            if std::fs::symlink_metadata(&global).is_ok() {
                return Presence::indicators(Some(global.to_string_lossy().into_owned()));
            }
        }
        Presence::Absent
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let mut out = AdapterOutput::default();
        let mut physical = PhysicalDedup::default();
        let mut records: Vec<Record> = Vec::new();
        // Admission before deduplication: only lexically equal
        // roots are merged here; aliases are dropped after admission by the physical identity
        // of the global database and the workspace folder.
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let roots: Vec<LocationCandidate> = Self::raw_roots(ctx.env)
            .into_iter()
            .filter(|c| seen.insert(c.path.clone()))
            .collect();
        let root_paths: Vec<PathBuf> = roots.iter().map(|c| c.path.clone()).collect();

        for (index, candidate) in roots.into_iter().enumerate() {
            let root = candidate.path.as_path();
            collect_global(
                ctx,
                index,
                root,
                &candidate.origin,
                &mut physical,
                &mut out,
                &mut records,
            );
            collect_workspaces(
                ctx,
                index,
                root,
                &candidate.origin,
                &mut physical,
                &mut out,
                &mut records,
            );
        }

        out.sessions = build_sessions(records, ctx.now, &root_paths, ctx.env.os());
        out
    }
}

fn global_db_path(user_root: &Path) -> PathBuf {
    user_root.join(GLOBAL_STORAGE).join(STATE_DB)
}

// ---------------------------------------------------------------------------------------------
// Typed allowlist of `value` JSON (every other field is skipped without being materialized).
// ---------------------------------------------------------------------------------------------

/// An allowlisted field of the expected type, or `None` for a value of any other JSON type.
/// Keeps one odd field from discarding the whole header. Implemented as a streaming visitor
/// (not `#[serde(untagged)]`, which would buffer the whole value): a value of another type is
/// skipped in place with `IgnoredAny`, so nothing outside the allowlist is ever materialized.
struct Loose<T>(Option<T>);

impl<T> Loose<T> {
    fn into_option(self) -> Option<T> {
        self.0
    }
}

fn loose<T>(field: Option<Loose<T>>) -> Option<T> {
    field.and_then(Loose::into_option)
}

/// JSON shape of an allowlisted field type: objects and arrays are only descended into when
/// the field expects one; otherwise they are skipped without buffering.
trait FieldShape {
    const MAP: bool = false;
    const SEQ: bool = false;
}

impl FieldShape for String {}
impl FieldShape for u64 {}
impl FieldShape for bool {}
impl<T> FieldShape for Vec<T> {
    const SEQ: bool = true;
}
impl FieldShape for RawHeader {
    const MAP: bool = true;
}
impl FieldShape for RawWorkspaceIdentifier {
    const MAP: bool = true;
}
impl FieldShape for RawUri {
    const MAP: bool = true;
}

impl<'de, T: Deserialize<'de> + FieldShape> Deserialize<'de> for Loose<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(LooseVisitor(PhantomData))
    }
}

struct LooseVisitor<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de> + FieldShape> Visitor<'de> for LooseVisitor<T> {
    type Value = Loose<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(Loose(
            T::deserialize(IntoDeserializer::<'de, E>::into_deserializer(v)).ok(),
        ))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(Loose(
            T::deserialize(IntoDeserializer::<'de, E>::into_deserializer(v)).ok(),
        ))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(Loose(
            T::deserialize(IntoDeserializer::<'de, E>::into_deserializer(v)).ok(),
        ))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(Loose(
            T::deserialize(IntoDeserializer::<'de, E>::into_deserializer(v)).ok(),
        ))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(Loose(
            T::deserialize(IntoDeserializer::<'de, E>::into_deserializer(v)).ok(),
        ))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(Loose(None))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        if T::SEQ {
            return T::deserialize(SeqAccessDeserializer::new(seq)).map(|v| Loose(Some(v)));
        }
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Loose(None))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        if T::MAP {
            return T::deserialize(MapAccessDeserializer::new(map)).map(|v| Loose(Some(v)));
        }
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Loose(None))
    }
}

#[derive(Deserialize)]
struct RawWorkspaceJson {
    #[serde(default)]
    folder: Option<String>,
}

/// `{allComposers: [...]}` of Gen 0 (`composer.composerData`) and Gen 2
/// (`composer.composerHeaders`). From 3.0 on the Gen-0 key has no `allComposers`; that is
/// not an error.
#[derive(Deserialize)]
struct RawComposerList {
    #[serde(rename = "allComposers", default)]
    all_composers: Option<Loose<Vec<Loose<RawHeader>>>>,
}

#[derive(Deserialize)]
struct RawHeader {
    #[serde(rename = "composerId", default)]
    composer_id: Option<Loose<String>>,
    #[serde(default)]
    name: Option<Loose<String>>,
    #[serde(rename = "createdAt", default)]
    created_at: Option<RawTimestamp>,
    #[serde(rename = "lastUpdatedAt", default)]
    last_updated_at: Option<RawTimestamp>,
    #[serde(rename = "unifiedMode", default)]
    unified_mode: Option<Loose<String>>,
    #[serde(rename = "totalLinesAdded", default)]
    total_lines_added: Option<Loose<u64>>,
    #[serde(rename = "totalLinesRemoved", default)]
    total_lines_removed: Option<Loose<u64>>,
    #[serde(rename = "filesChangedCount", default)]
    files_changed_count: Option<Loose<u64>>,
    #[serde(rename = "isArchived", default)]
    is_archived: Option<Loose<bool>>,
    #[serde(rename = "workspaceIdentifier", default)]
    workspace_identifier: Option<Loose<RawWorkspaceIdentifier>>,
}

#[derive(Deserialize)]
struct RawWorkspaceIdentifier {
    #[serde(default)]
    id: Option<Loose<String>>,
    #[serde(default)]
    uri: Option<Loose<RawUri>>,
}

#[derive(Deserialize)]
struct RawUri {
    #[serde(rename = "fsPath", default)]
    fs_path: Option<Loose<String>>,
    /// URI scheme of the workspace; anything but `file` is not a local path.
    #[serde(default)]
    scheme: Option<Loose<String>>,
}

/// Column values of a Gen-3 row (`composerHeaders`); `None` where the column is missing.
#[derive(Default)]
struct HeaderColumns {
    created_at: Option<f64>,
    updated_at: Option<f64>,
    is_archived: Option<bool>,
    is_subagent: Option<bool>,
    workspace_id: Option<String>,
}

/// One composer, normalized to the allowlisted fields.
#[derive(Debug, Clone)]
struct Header {
    composer_id: String,
    name: Option<String>,
    created_at: Option<f64>,
    updated_at: Option<f64>,
    unified_mode: Option<String>,
    lines_added: Option<u64>,
    lines_removed: Option<u64>,
    files_changed: Option<u64>,
    is_archived: bool,
    is_subagent: bool,
    /// `workspaceIdentifier.uri.fsPath` of a `file` workspace (raw, length-limited). Decoded
    /// with the scan's path conventions only when used ([`resolve_cwd`]), so the in-memory
    /// cache never holds a value decoded for another `HostOs`.
    workspace_path: Option<String>,
    /// `workspaceIdentifier.id` / `composerHeaders.workspaceId` (single safe path segment).
    workspace_id: Option<String>,
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.trim().is_empty())
}

/// Normalize a header. Column values (Gen 3) take precedence over the same field in `value`
/// (they are the indexed copy); `value` fills what the columns do not carry.
fn normalize_header(
    id_column: Option<String>,
    raw: Option<RawHeader>,
    cols: HeaderColumns,
) -> Option<Header> {
    let (json_id, name, created, updated, mode, added, removed, files, archived, ws) = match raw {
        Some(r) => (
            loose(r.composer_id),
            loose(r.name),
            parse_raw_timestamp(r.created_at.as_ref()),
            parse_raw_timestamp(r.last_updated_at.as_ref()),
            loose(r.unified_mode),
            loose(r.total_lines_added),
            loose(r.total_lines_removed),
            loose(r.files_changed_count),
            loose(r.is_archived),
            loose(r.workspace_identifier),
        ),
        None => (None, None, None, None, None, None, None, None, None, None),
    };
    let composer_id = non_empty(id_column.or(json_id))?;
    let (ws_id, ws_path) = match ws {
        Some(w) => (
            loose(w.id),
            loose(w.uri).and_then(|u| {
                let local = loose(u.scheme).is_none_or(|s| s.eq_ignore_ascii_case("file"));
                loose(u.fs_path).filter(|_| local)
            }),
        ),
        None => (None, None),
    };
    let created_at = cols.created_at.or(created);
    let workspace_id = cols
        .workspace_id
        .or(ws_id)
        .filter(|id| is_safe_id_component(id));
    let workspace_path = ws_path.filter(|p| p.chars().count() <= MAX_FS_PATH_CHARS);
    Some(Header {
        composer_id,
        name: non_empty(name),
        created_at,
        updated_at: cols.updated_at.or(updated).or(created_at),
        unified_mode: mode.filter(|s| !s.is_empty()),
        lines_added: added,
        lines_removed: removed,
        files_changed: files,
        is_archived: cols.is_archived == Some(true) || archived == Some(true),
        is_subagent: cols.is_subagent == Some(true),
        workspace_path,
        workspace_id,
    })
}

/// Sort by `lastUpdatedAt` (newest first, missing last), then ID; keep at most
/// [`MAX_HEADER_ROWS`]. Returns `true` when entries were dropped.
fn limit_headers(headers: &mut Vec<Header>) -> bool {
    headers.sort_by(|a, b| {
        cmp_updated_desc(a.updated_at, b.updated_at).then_with(|| a.composer_id.cmp(&b.composer_id))
    });
    let truncated = headers.len() > MAX_HEADER_ROWS;
    headers.truncate(MAX_HEADER_ROWS);
    truncated
}

/// Newest first; a missing time sorts after every known time.
fn cmp_updated_desc(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => y.total_cmp(&x),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Parse an `{allComposers}` list (Gen 0 / Gen 2). `Err` only when the value is not JSON of
/// the expected outer shape; unusable entries are counted in the second tuple element.
fn parse_composer_list(bytes: &[u8]) -> Result<(Vec<Header>, usize), serde_json::Error> {
    let parsed: RawComposerList = serde_json::from_slice(bytes)?;
    let mut headers = Vec::new();
    let mut skipped = 0usize;
    for entry in loose(parsed.all_composers).unwrap_or_default() {
        match entry
            .into_option()
            .and_then(|raw| normalize_header(None, Some(raw), HeaderColumns::default()))
        {
            Some(h) => headers.push(h),
            None => skipped += 1,
        }
    }
    Ok((headers, skipped))
}

// ---------------------------------------------------------------------------------------------
// SQLite helpers
// ---------------------------------------------------------------------------------------------

/// Column names of `composerHeaders`, lower-cased (SQLite resolves column names
/// case-insensitively; compare with [`has_column`]).
fn header_columns(conn: &Connection) -> rusqlite::Result<HashSet<String>> {
    let mut stmt = conn.prepare(SQL_HEADER_COLUMNS)?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
    rows.map(|c| c.map(|c| c.to_ascii_lowercase())).collect()
}

fn has_column(columns: &HashSet<String>, name: &str) -> bool {
    columns.contains(&name.to_ascii_lowercase())
}

/// Byte size of an index value: `None` = key absent, `Some(None)` = `NULL` value.
fn value_size(conn: &Connection, sql: &str) -> rusqlite::Result<Option<Option<i64>>> {
    conn.query_row(sql, [], |r| r.get::<_, Option<i64>>(0))
        .optional()
}

fn value_bytes(v: ValueRef<'_>) -> Option<Vec<u8>> {
    match v {
        ValueRef::Text(b) | ValueRef::Blob(b) => Some(b.to_vec()),
        _ => None,
    }
}

fn col_text(v: ValueRef<'_>) -> Option<String> {
    match v {
        ValueRef::Text(b) => std::str::from_utf8(b)
            .ok()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        ValueRef::Integer(i) => Some(i.to_string()),
        _ => None,
    }
}

fn col_epoch(v: ValueRef<'_>) -> Option<f64> {
    match v {
        ValueRef::Integer(i) => parse_epoch_f64(i as f64),
        ValueRef::Real(f) => parse_epoch_f64(f),
        ValueRef::Text(b) => parse_epoch_str(std::str::from_utf8(b).ok()?),
        _ => None,
    }
}

fn col_flag(v: ValueRef<'_>) -> Option<bool> {
    match v {
        ValueRef::Integer(i) => Some(i != 0),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Global database (`globalStorage/state.vscdb`): Gen 3 / Gen 2 decision matrix
// ---------------------------------------------------------------------------------------------

/// What a readable global database turned out to be. Cached together with the headers, so a
/// cache hit reports the same store status as a cold read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GlobalLayout {
    /// Gen 3: `composerHeaders` with the required columns (`reduced`: optional ones missing).
    Table { reduced: bool },
    /// Gen 2: no `composerHeaders` table, `ItemTable` key `composer.composerHeaders`.
    Index,
    /// `composerHeaders` lacks required columns, but the Gen-2 key exists: the stale
    /// pre-migration index is used (with a note and a warning).
    StaleIndex,
    /// `ItemTable` without a composer index key: pre-3.0 layout.
    NoIndex,
    /// `composerHeaders` lacks required columns and there is no Gen-2 key.
    IncompleteTable,
    /// Neither `ItemTable` nor `composerHeaders`.
    Unknown,
    /// The Gen-2 index exceeds [`MAX_INDEX_VALUE_BYTES`].
    IndexTooLarge,
    /// The Gen-2 index is not JSON of the expected shape.
    IndexMalformed,
}

struct GlobalRead {
    sig: DbSignature,
    layout: GlobalLayout,
    headers: Vec<Header>,
    warnings: Vec<String>,
}

impl GlobalRead {
    /// Store status (decided before any session is built).
    fn status(&self) -> (StoreStatus, Option<&'static str>) {
        let recognized = |format: &str| {
            let format = format.to_string();
            if self.headers.is_empty() {
                StoreStatus::RecognizedEmpty { format }
            } else {
                StoreStatus::Recognized { format }
            }
        };
        match self.layout {
            GlobalLayout::Table { reduced } => {
                (recognized(FORMAT_GEN3), reduced.then_some(NOTE_REDUCED))
            }
            GlobalLayout::Index => (recognized(FORMAT_GEN2), None),
            GlobalLayout::StaleIndex => (recognized(FORMAT_GEN2), Some(NOTE_STALE)),
            GlobalLayout::NoIndex => (
                StoreStatus::RecognizedEmpty {
                    format: FORMAT_PRE3.to_string(),
                },
                Some(NOTE_NO_INDEX),
            ),
            GlobalLayout::IncompleteTable | GlobalLayout::Unknown => (
                StoreStatus::UnknownFormat {
                    expected: EXPECTED_GLOBAL.to_string(),
                },
                None,
            ),
            GlobalLayout::IndexTooLarge => (
                StoreStatus::Unreadable {
                    detail: "composer index exceeds the 32 MiB limit".to_string(),
                },
                Some(NOTE_INDEX_TOO_LARGE),
            ),
            GlobalLayout::IndexMalformed => (
                StoreStatus::Unreadable {
                    detail: "composer index is not valid JSON".to_string(),
                },
                None,
            ),
        }
    }

    /// Sessions only come from a recognized layout.
    fn yields_sessions(&self) -> bool {
        matches!(
            self.layout,
            GlobalLayout::Table { .. } | GlobalLayout::Index | GlobalLayout::StaleIndex
        )
    }

    fn generation(&self) -> Generation {
        match self.layout {
            GlobalLayout::Table { .. } => Generation::Gen3,
            _ => Generation::Gen2,
        }
    }
}

fn global_cache() -> &'static Mutex<HashMap<PathBuf, Arc<GlobalRead>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<GlobalRead>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[allow(clippy::too_many_arguments)]
fn collect_global(
    ctx: &CollectContext<'_>,
    index: usize,
    root: &Path,
    origin: &Origin,
    physical: &mut PhysicalDedup,
    out: &mut AdapterOutput,
    records: &mut Vec<Record>,
) {
    let db = global_db_path(root);
    if std::fs::symlink_metadata(&db).is_err() {
        return;
    }
    let report = |status: StoreStatus| StoreReport::new(&db, ctx.home, origin.clone(), status);
    // Admission first: a rejected file is never opened, cached or deduplicated.
    let sig = match db_signature(root, &db) {
        Ok(sig) => sig,
        Err(rejection) => {
            out.warnings.push(format!(
                "Cursor state database not read ({}): {rejection}",
                db.display()
            ));
            out.stores.push(report(StoreStatus::Rejected {
                reason: rejection.reason().to_string(),
            }));
            return;
        }
    };
    if !physical.first_visit(&db) {
        return;
    }
    let read = match load_global(root, &db, sig) {
        Ok(read) => read,
        Err(exc) => {
            let detail = sqlite_error_category(&exc);
            out.warnings.push(format!(
                "Cursor state database unreadable ({}): {detail}",
                db.display()
            ));
            out.stores.push(report(StoreStatus::Unreadable {
                detail: detail.to_string(),
            }));
            return;
        }
    };
    let (status, note) = read.status();
    let mut store = report(status);
    if let Some(note) = note {
        store = store.with_note(note);
    }
    if matches!(store.status, StoreStatus::UnknownFormat { .. }) {
        out.warnings
            .push(unknown_format_warning(SOURCE, &store, EXPECTED_GLOBAL));
    }
    out.warnings.extend(read.warnings.iter().cloned());
    if read.yields_sessions() {
        let generation = read.generation();
        records.extend(read.headers.iter().map(|h| Record {
            generation,
            header: h.clone(),
            db: db.clone(),
            candidate: index,
            cwd: None,
        }));
    }
    out.stores.push(store);
}

fn load_global(root: &Path, db: &Path, sig: DbSignature) -> rusqlite::Result<Arc<GlobalRead>> {
    {
        let guard = global_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.get(db)
            && hit.sig == sig
        {
            return Ok(Arc::clone(hit));
        }
    }
    let conn = open_sqlite_readonly(root, db)?;
    let (layout, headers, warnings) = read_global(&conn, db)?;
    drop(conn);
    let entry = Arc::new(GlobalRead {
        sig: sig.clone(),
        layout,
        headers,
        warnings,
    });
    if db_signature(root, db).as_ref() == Ok(&sig) {
        let mut guard = global_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(db.to_path_buf(), Arc::clone(&entry));
    }
    Ok(entry)
}

/// The decision matrix of the global database. Table names resolve like SQLite
/// resolves them (`admit::schema_object`, case-insensitive). A view or virtual table named
/// `composerHeaders` or `ItemTable` is an unknown format: no fallback to the older generation
/// and no read through it.
fn read_global(
    conn: &Connection,
    db: &Path,
) -> rusqlite::Result<(GlobalLayout, Vec<Header>, Vec<String>)> {
    let mut warnings = Vec::new();
    let item_table = schema_object(conn, "ItemTable")?;
    let header_table = schema_object(conn, "composerHeaders")?;
    if item_table == SchemaObject::Other || header_table == SchemaObject::Other {
        return Ok((GlobalLayout::Unknown, Vec::new(), warnings));
    }
    let has_item_table = item_table == SchemaObject::Table;
    let has_header_table = header_table == SchemaObject::Table;

    if has_header_table {
        let columns = header_columns(conn)?;
        if GEN3_REQUIRED.iter().all(|c| has_column(&columns, c)) {
            let all_optional = GEN3_OPTIONAL.iter().all(|c| has_column(&columns, c));
            let sql = if all_optional {
                SQL_GEN3_FULL
            } else if has_column(&columns, "lastUpdatedAt") {
                SQL_GEN3_BY_UPDATED
            } else {
                SQL_GEN3_MINIMAL
            };
            let headers = read_gen3(conn, sql, db, &mut warnings)?;
            return Ok((
                GlobalLayout::Table {
                    reduced: !all_optional,
                },
                headers,
                warnings,
            ));
        }
        // Required columns missing: never a silent fallback.
        if has_item_table && value_size(conn, SQL_GEN2_SIZE)?.is_some() {
            warnings.push(format!(
                "Cursor: the composerHeaders table in {} lacks the required columns \
                 (composerId, value); showing the stale pre-migration composer index instead",
                db.display()
            ));
            let (layout, headers) = read_gen2(conn, db, &mut warnings)?;
            let layout = match layout {
                GlobalLayout::Index => GlobalLayout::StaleIndex,
                other => other,
            };
            return Ok((layout, headers, warnings));
        }
        return Ok((GlobalLayout::IncompleteTable, Vec::new(), warnings));
    }

    if has_item_table {
        if value_size(conn, SQL_GEN2_SIZE)?.is_none() {
            return Ok((GlobalLayout::NoIndex, Vec::new(), warnings));
        }
        let (layout, headers) = read_gen2(conn, db, &mut warnings)?;
        return Ok((layout, headers, warnings));
    }
    Ok((GlobalLayout::Unknown, Vec::new(), warnings))
}

/// Gen 3: rows of `composerHeaders` (closed projection, per-value size limit in SQL, at most
/// [`MAX_HEADER_ROWS`] rows, newest first).
fn read_gen3(
    conn: &Connection,
    sql: &str,
    db: &Path,
    warnings: &mut Vec<String>,
) -> rusqlite::Result<Vec<Header>> {
    let oversized: i64 =
        conn.query_row(SQL_GEN3_OVERSIZED, [MAX_HEADER_VALUE_BYTES], |r| r.get(0))?;
    if oversized > 0 {
        warnings.push(format!(
            "Cursor: skipped {oversized} composer header(s) in {} larger than 1 MiB",
            db.display()
        ));
    }
    let fetch_limit = i64::try_from(MAX_HEADER_ROWS + 1).unwrap_or(i64::MAX);
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query(rusqlite::params![MAX_HEADER_VALUE_BYTES, fetch_limit])?;
    let mut headers = Vec::new();
    let mut fetched = 0usize;
    let mut malformed = 0usize;
    while let Some(row) = rows.next()? {
        fetched += 1;
        if fetched > MAX_HEADER_ROWS {
            break;
        }
        let id = col_text(row.get_ref(0)?);
        let cols = HeaderColumns {
            created_at: col_epoch(row.get_ref(1)?),
            updated_at: col_epoch(row.get_ref(2)?),
            is_archived: col_flag(row.get_ref(3)?),
            is_subagent: col_flag(row.get_ref(4)?),
            workspace_id: col_text(row.get_ref(5)?),
        };
        let raw = match value_bytes(row.get_ref(6)?) {
            // Belt and braces: the statement already limits the size.
            Some(bytes) if bytes.len() as u64 > MAX_HEADER_VALUE_BYTES as u64 => {
                malformed += 1;
                continue;
            }
            Some(bytes) => match serde_json::from_slice::<RawHeader>(&bytes) {
                Ok(raw) => Some(raw),
                Err(_) => {
                    malformed += 1;
                    None
                }
            },
            None => None,
        };
        match normalize_header(id, raw, cols) {
            Some(h) => headers.push(h),
            None => malformed += 1,
        }
    }
    if fetched > MAX_HEADER_ROWS {
        warnings.push(format!(
            "Cursor: {} holds more than {MAX_HEADER_ROWS} composer headers; \
             only the {MAX_HEADER_ROWS} most recent are shown",
            db.display()
        ));
    }
    if malformed > 0 {
        warnings.push(format!(
            "Cursor: {malformed} composer header(s) in {} could not be parsed",
            db.display()
        ));
    }
    Ok(headers)
}

/// Gen 2: the `composer.composerHeaders` index (size checked in SQL before reading).
fn read_gen2(
    conn: &Connection,
    db: &Path,
    warnings: &mut Vec<String>,
) -> rusqlite::Result<(GlobalLayout, Vec<Header>)> {
    let size = value_size(conn, SQL_GEN2_SIZE)?.flatten().unwrap_or(0);
    if size > MAX_INDEX_VALUE_BYTES {
        warnings.push(format!(
            "Cursor: the composer index in {} exceeds the 32 MiB limit and was not read",
            db.display()
        ));
        return Ok((GlobalLayout::IndexTooLarge, Vec::new()));
    }
    let bytes: Option<Vec<u8>> = conn
        .query_row(SQL_GEN2_VALUE, [MAX_INDEX_VALUE_BYTES], |r| {
            Ok(value_bytes(r.get_ref(0)?))
        })
        .optional()?
        .flatten();
    let Some(bytes) = bytes else {
        // NULL value, or the key vanished / grew past the limit between the two statements.
        return Ok((GlobalLayout::Index, Vec::new()));
    };
    match parse_composer_list(&bytes) {
        Ok((mut headers, skipped)) => {
            if skipped > 0 {
                warnings.push(format!(
                    "Cursor: {skipped} composer index entr(ies) in {} could not be parsed",
                    db.display()
                ));
            }
            if limit_headers(&mut headers) {
                warnings.push(format!(
                    "Cursor: the composer index in {} holds more than {MAX_HEADER_ROWS} \
                     composers; only the {MAX_HEADER_ROWS} most recent are shown",
                    db.display()
                ));
            }
            Ok((GlobalLayout::Index, headers))
        }
        Err(e) => {
            warnings.push(format!(
                "Cursor: the composer index in {} is malformed ({})",
                db.display(),
                crate::common::sanitize_json_err(&e)
            ));
            Ok((GlobalLayout::IndexMalformed, Vec::new()))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Workspace databases (`workspaceStorage/*/state.vscdb`): Gen 0
// ---------------------------------------------------------------------------------------------

struct CachedWorkspaceDb {
    sig: DbSignature,
    headers: Vec<Header>,
    warnings: Vec<String>,
    /// `ItemTable` is a view or virtual table: unknown format, nothing read.
    unknown: bool,
}

/// One workspace database: path, `workspace.json` folder, read result (or warning).
type WorkspaceResult = (
    PathBuf,
    Option<String>,
    Result<Arc<CachedWorkspaceDb>, String>,
);

fn workspace_cache() -> &'static Mutex<HashMap<PathBuf, Arc<CachedWorkspaceDb>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<CachedWorkspaceDb>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn read_workspace_cwd(root: &Path, path: &Path, os: HostOs) -> Option<String> {
    let parsed: RawWorkspaceJson = read_json_typed(root, path, MAX_WORKSPACE_JSON_BYTES).ok()?;
    decode_file_uri_for(parsed.folder.as_deref()?, os)
}

#[allow(clippy::too_many_arguments)]
fn collect_workspaces(
    ctx: &CollectContext<'_>,
    index: usize,
    root: &Path,
    origin: &Origin,
    physical: &mut PhysicalDedup,
    out: &mut AdapterOutput,
    records: &mut Vec<Record>,
) {
    let ws_root = root.join(WORKSPACE_STORAGE);
    if std::fs::symlink_metadata(&ws_root).is_err() {
        return;
    }
    let report = |status: StoreStatus| StoreReport::new(&ws_root, ctx.home, origin.clone(), status);
    if let Err(rejection) = admit_dir(root, &ws_root) {
        out.warnings.push(format!(
            "Cursor workspace storage not read ({}): {rejection}",
            ws_root.display()
        ));
        out.stores.push(report(StoreStatus::Rejected {
            reason: rejection.reason().to_string(),
        }));
        return;
    }
    if !physical.first_visit(&ws_root) {
        return;
    }
    let entries = match list_dir(root, &ws_root) {
        Ok(entries) => entries,
        Err(_) => {
            out.warnings.push(format!(
                "Cursor workspace storage unreadable ({}): directory could not be listed",
                ws_root.display()
            ));
            out.stores.push(report(StoreStatus::Unreadable {
                detail: "directory could not be listed".to_string(),
            }));
            return;
        }
    };

    // Admission before deduplication: rejected databases count as unreadable.
    let mut total = 0usize;
    let mut failed = 0usize;
    let mut admitted: Vec<(PathBuf, PathBuf, DbSignature)> = Vec::new();
    for (ws_dir, kind) in entries {
        if kind != EntryKind::Dir {
            continue;
        }
        let db = ws_dir.join(STATE_DB);
        if std::fs::symlink_metadata(&db).is_err() {
            continue;
        }
        match db_signature(root, &db) {
            Ok(sig) => {
                if physical.first_visit(&db) {
                    total += 1;
                    admitted.push((ws_dir, db, sig));
                }
            }
            Err(rejection) => {
                total += 1;
                failed += 1;
                out.warnings.push(format!(
                    "Cursor workspace DB not read ({}): {rejection}",
                    db.display()
                ));
            }
        }
    }

    let results: Vec<WorkspaceResult> = admitted
        .into_par_iter()
        .map(|(ws_dir, db, sig)| {
            let cwd = read_workspace_cwd(root, &ws_dir.join(WORKSPACE_JSON), ctx.env.os());
            let read = load_workspace_db(root, &db, sig);
            (db, cwd, read)
        })
        .collect();

    let mut composers = 0usize;
    let mut unknown: Vec<PathBuf> = Vec::new();
    for (db, cwd, read) in results {
        match read {
            Ok(cached) if cached.unknown => unknown.push(db),
            Ok(cached) => {
                out.warnings.extend(cached.warnings.iter().cloned());
                composers += cached.headers.len();
                records.extend(cached.headers.iter().map(|h| Record {
                    generation: Generation::Gen0,
                    header: h.clone(),
                    db: db.clone(),
                    candidate: index,
                    cwd: cwd.clone(),
                }));
            }
            Err(warning) => {
                failed += 1;
                out.warnings.push(warning);
            }
        }
    }

    let format = FORMAT_GEN0.to_string();
    // Every database an unknown format: one store warning, no per-database warnings.
    if !unknown.is_empty() && failed == 0 && unknown.len() == total {
        let store = report(StoreStatus::UnknownFormat {
            expected: EXPECTED_WORKSPACE.to_string(),
        })
        .with_note(format!("{total} workspace database(s)"));
        out.warnings
            .push(unknown_format_warning(SOURCE, &store, EXPECTED_WORKSPACE));
        out.stores.push(store);
        return;
    }
    for db in &unknown {
        out.warnings.push(format!(
            "Cursor workspace DB not recognized (ItemTable is not a table): {}",
            db.display()
        ));
    }
    let failed = failed + unknown.len();
    let status = if total > 0 && failed == total {
        StoreStatus::Unreadable {
            detail: "no workspace database could be read".to_string(),
        }
    } else if composers > 0 {
        StoreStatus::Recognized { format }
    } else {
        StoreStatus::RecognizedEmpty { format }
    };
    let note = if failed > 0 {
        format!("{total} workspace database(s), {failed} unreadable")
    } else {
        format!("{total} workspace database(s)")
    };
    out.stores.push(report(status).with_note(note));
}

fn load_workspace_db(
    root: &Path,
    db: &Path,
    sig: DbSignature,
) -> Result<Arc<CachedWorkspaceDb>, String> {
    {
        let guard = workspace_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.get(db)
            && hit.sig == sig
        {
            return Ok(Arc::clone(hit));
        }
    }
    let unreadable = |e: &rusqlite::Error| {
        format!(
            "Cursor workspace DB unreadable ({}): {}",
            db.display(),
            sqlite_error_category(e)
        )
    };
    let conn = open_sqlite_readonly(root, db).map_err(|e| unreadable(&e))?;
    let read = read_gen0(&conn, db).map_err(|e| unreadable(&e))?;
    drop(conn);
    let unknown = read.is_none();
    let (headers, warnings) = read.unwrap_or_default();
    let entry = Arc::new(CachedWorkspaceDb {
        sig: sig.clone(),
        headers,
        warnings,
        unknown,
    });
    if db_signature(root, db).as_ref() == Ok(&sig) {
        let mut guard = workspace_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(db.to_path_buf(), Arc::clone(&entry));
    }
    Ok(entry)
}

/// Gen 0: the workspace `composer.composerData` list. Missing `ItemTable`, missing key or a
/// list without `allComposers` (Cursor ≥ 3.0 keeps selection IDs only) is not an error. An
/// `ItemTable` that is a view or virtual table is an unknown format (`None`).
#[allow(clippy::type_complexity)]
fn read_gen0(conn: &Connection, db: &Path) -> rusqlite::Result<Option<(Vec<Header>, Vec<String>)>> {
    let mut warnings = Vec::new();
    match schema_object(conn, "ItemTable")? {
        SchemaObject::Table => {}
        SchemaObject::Absent => return Ok(Some((Vec::new(), warnings))),
        SchemaObject::Other => return Ok(None),
    }
    let Some(size) = value_size(conn, SQL_GEN0_SIZE)? else {
        return Ok(Some((Vec::new(), warnings)));
    };
    if size.unwrap_or(0) > MAX_INDEX_VALUE_BYTES {
        warnings.push(format!(
            "Cursor: the composer list in {} exceeds the 32 MiB limit and was not read",
            db.display()
        ));
        return Ok(Some((Vec::new(), warnings)));
    }
    // Real Cursor `state.vscdb` stores `ItemTable.value` as BLOB or TEXT.
    let bytes: Option<Vec<u8>> = conn
        .query_row(SQL_GEN0_VALUE, [], |r| Ok(value_bytes(r.get_ref(0)?)))
        .optional()?
        .flatten();
    let Some(bytes) = bytes else {
        return Ok(Some((Vec::new(), warnings)));
    };
    if bytes.len() as u64 > MAX_INDEX_VALUE_BYTES as u64 {
        warnings.push(format!(
            "Cursor: the composer list in {} exceeds the 32 MiB limit and was not read",
            db.display()
        ));
        return Ok(Some((Vec::new(), warnings)));
    }
    match parse_composer_list(&bytes) {
        Ok((mut headers, skipped)) => {
            if skipped > 0 {
                warnings.push(format!(
                    "Cursor: {skipped} composer entr(ies) in {} could not be parsed",
                    db.display()
                ));
            }
            if limit_headers(&mut headers) {
                warnings.push(format!(
                    "Cursor: the composer list in {} holds more than {MAX_HEADER_ROWS} \
                     composers; only the {MAX_HEADER_ROWS} most recent are shown",
                    db.display()
                ));
            }
            Ok(Some((headers, warnings)))
        }
        Err(e) => {
            warnings.push(format!(
                "Cursor composer metadata malformed ({}): {}",
                db.display(),
                crate::common::sanitize_json_err(&e)
            ));
            Ok(Some((Vec::new(), warnings)))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Deduplication and sessions
// ---------------------------------------------------------------------------------------------

/// One composer as found in one database.
struct Record {
    generation: Generation,
    header: Header,
    /// The database the record came from (`Session.path`).
    db: PathBuf,
    /// Index of the location candidate (priority order).
    candidate: usize,
    /// Gen 0: `folder` of the workspace's `workspace.json`.
    cwd: Option<String>,
}

/// Priority: higher generation, then newer `lastUpdatedAt`, then the location candidate
/// order, then the database path. `Less` = `a` wins.
fn cmp_priority(a: &Record, b: &Record) -> Ordering {
    b.generation
        .cmp(&a.generation)
        .then_with(|| cmp_updated_desc(a.header.updated_at, b.header.updated_at))
        .then_with(|| a.candidate.cmp(&b.candidate))
        .then_with(|| a.db.cmp(&b.db))
}

/// `cwd` of a Gen-2/3 record: `workspaceIdentifier.uri.fsPath`, else
/// `workspaceStorage/<workspaceIdentifier.id>/workspace.json` → `folder` of the same `User`
/// directory (the id is a single safe path segment; that it is an MD5 of the path is
/// undocumented and not used).
fn resolve_cwd(
    record: &Record,
    roots: &[PathBuf],
    memo: &mut HashMap<(usize, String), Option<String>>,
    os: HostOs,
) -> Option<String> {
    if let Some(path) = record
        .header
        .workspace_path
        .as_deref()
        .and_then(|p| decode_file_uri_for(p, os))
    {
        return Some(path);
    }
    let id = record.header.workspace_id.as_ref()?;
    let root = roots.get(record.candidate)?;
    memo.entry((record.candidate, id.clone()))
        .or_insert_with(|| {
            read_workspace_cwd(
                root,
                &root.join(WORKSPACE_STORAGE).join(id).join(WORKSPACE_JSON),
                os,
            )
        })
        .clone()
}

/// One session per `composerId`; `roots` are the `User` directories in candidate order.
fn build_sessions(records: Vec<Record>, now: f64, roots: &[PathBuf], os: HostOs) -> Vec<Session> {
    let mut by_id: HashMap<String, Vec<Record>> = HashMap::new();
    for r in records {
        by_id
            .entry(r.header.composer_id.clone())
            .or_default()
            .push(r);
    }
    let mut memo = HashMap::new();
    let mut sessions = Vec::with_capacity(by_id.len());
    for (_, mut group) in by_id {
        group.sort_by(cmp_priority);
        let winner = &group[0];
        // Fields are never mixed across generations; the only exception is the working
        // directory, which falls back to the best Gen-0 record of the same composer (its
        // `workspace.json`), because Gen 2/3 headers may lack `workspaceIdentifier`.
        let cwd = match winner.generation {
            Generation::Gen0 => winner.cwd.clone(),
            _ => resolve_cwd(winner, roots, &mut memo, os).or_else(|| {
                group
                    .iter()
                    .filter(|r| r.generation == Generation::Gen0)
                    .find_map(|r| r.cwd.clone())
            }),
        };
        sessions.push(session_from(winner, cwd, now));
    }
    sessions
        .sort_by(|a, b| cmp_updated_desc(a.updated_at, b.updated_at).then_with(|| a.id.cmp(&b.id)));
    sessions
}

fn session_from(record: &Record, cwd: Option<String>, now: f64) -> Session {
    let h = &record.header;
    let mut row = Session::new(
        prefixed_id(SOURCE, DEFAULT_PROFILE, &h.composer_id),
        SOURCE,
        DEFAULT_PROFILE,
        record.db.to_string_lossy(),
    );
    row.title = h.name.clone();
    row.started_at = h.created_at;
    row.updated_at = h.updated_at;
    row.cwd = cwd;
    row.channel = h.unified_mode.clone().or_else(|| Some("ide".to_string()));
    row.lines_added = h.lines_added;
    row.lines_removed = h.lines_removed;
    row.files_touched = h.files_changed;
    // A subagent composer is its own session without a parent link: the parent fields are
    // only stored in the conversation tables, which are never read.
    if h.is_subagent {
        row.agent_type = Some("subagent".to_string());
    }
    if h.is_archived {
        row.status = Status::Idle;
        row.evidence = "archived Cursor composer; local state DB has no token breakdown".into();
    } else {
        let (st, ev) = conservative_status(h.updated_at, now, false, false);
        row.status = st;
        row.evidence = format!("{ev}; Cursor local state DB has no token breakdown");
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(json: &str) -> Option<Header> {
        let raw: RawHeader = serde_json::from_str(json).unwrap();
        normalize_header(None, Some(raw), HeaderColumns::default())
    }

    /// SYNTHETIC: allowlisted fields of an unexpected JSON type are skipped one by one; the
    /// header itself survives.
    #[test]
    fn odd_field_types_are_skipped_individually() {
        let h = header(
            r#"{"composerId":"a","name":{"x":[1,2]},"totalLinesAdded":-3,
                "totalLinesRemoved":2.5,"filesChangedCount":7,"isArchived":"yes",
                "workspaceIdentifier":"str","unifiedMode":[1,{"y":2}],"lastUpdatedAt":1700000000000,
                "subtitle":{"deep":[{"deeper":"SYNTHETIC"}]}}"#,
        )
        .unwrap();
        assert_eq!(h.composer_id, "a");
        assert_eq!(h.name, None);
        assert_eq!(h.lines_added, None);
        assert_eq!(h.lines_removed, None);
        assert_eq!(h.files_changed, Some(7));
        assert!(!h.is_archived);
        assert_eq!(h.workspace_path, None);
        assert_eq!(h.unified_mode, None);
        assert_eq!(h.updated_at, Some(1_700_000_000.0));
        // A header without any id is dropped.
        assert!(header(r#"{"name":"SYNTHETIC"}"#).is_none());
        // Workspace identifier: fsPath (length-limited) and a safe id only.
        let h = header(r#"{"composerId":"b","workspaceIdentifier":{"id":"../x","uri":{"fsPath":"/p","scheme":"file"}}}"#)
            .unwrap();
        assert_eq!(h.workspace_path.as_deref(), Some("/p"));
        assert_eq!(h.workspace_id, None);
        let long = "/a".repeat(MAX_FS_PATH_CHARS);
        let h = header(&format!(
            r#"{{"composerId":"c","workspaceIdentifier":{{"uri":{{"fsPath":"{long}"}}}}}}"#
        ))
        .unwrap();
        assert_eq!(h.workspace_path, None);
    }

    #[test]
    fn composer_lists_tolerate_missing_or_odd_entries() {
        let (h, skipped) =
            parse_composer_list(br#"{"selectedComposerIds":["a"],"hasMigratedComposerData":true}"#)
                .unwrap();
        assert!(h.is_empty() && skipped == 0);
        let (h, skipped) = parse_composer_list(br#"{"allComposers":"not a list"}"#).unwrap();
        assert!(h.is_empty() && skipped == 0);
        let (h, skipped) =
            parse_composer_list(br#"{"allComposers":[{"composerId":"a"},7,null,{"name":"x"}]}"#)
                .unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(skipped, 3);
        assert!(parse_composer_list(b"not json").is_err());
    }

    fn record(generation: Generation, updated: Option<f64>, candidate: usize, db: &str) -> Record {
        Record {
            generation,
            header: Header {
                composer_id: "x".into(),
                name: None,
                created_at: None,
                updated_at: updated,
                unified_mode: None,
                lines_added: None,
                lines_removed: None,
                files_changed: None,
                is_archived: false,
                is_subagent: false,
                workspace_path: None,
                workspace_id: None,
            },
            db: PathBuf::from(db),
            candidate,
            cwd: None,
        }
    }

    #[test]
    fn priority_is_generation_then_update_time_then_location_then_path() {
        let mut v = [
            record(Generation::Gen0, Some(9.0), 0, "/a"),
            record(Generation::Gen2, Some(5.0), 0, "/a"),
            record(Generation::Gen3, Some(1.0), 1, "/b"),
            record(Generation::Gen3, Some(1.0), 0, "/c"),
            record(Generation::Gen3, Some(1.0), 0, "/b"),
            record(Generation::Gen3, None, 0, "/a"),
            record(Generation::Gen3, Some(2.0), 2, "/z"),
        ];
        v.sort_by(cmp_priority);
        let order: Vec<(Generation, Option<f64>, usize, String)> = v
            .iter()
            .map(|r| {
                (
                    r.generation,
                    r.header.updated_at,
                    r.candidate,
                    r.db.to_string_lossy().into_owned(),
                )
            })
            .collect();
        assert_eq!(
            order,
            vec![
                (Generation::Gen3, Some(2.0), 2, "/z".into()),
                (Generation::Gen3, Some(1.0), 0, "/b".into()),
                (Generation::Gen3, Some(1.0), 0, "/c".into()),
                (Generation::Gen3, Some(1.0), 1, "/b".into()),
                (Generation::Gen3, None, 0, "/a".into()),
                (Generation::Gen2, Some(5.0), 0, "/a".into()),
                (Generation::Gen0, Some(9.0), 0, "/a".into()),
            ]
        );
    }
}
