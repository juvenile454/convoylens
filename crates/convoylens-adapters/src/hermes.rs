//! Read-only adapter for Hermes profile `state.db` SQLite databases.
//!
//! Never reads `messages*` tables, `system_prompt`, `display_name`, `last_activity_description`,
//! `origin_json`, `chat_id`, or `user_id`.

use crate::admit::{
    EntryKind, PhysicalDedup, SchemaObject, list_dir, physical_id, rejection_to_sqlite,
    schema_object, sqlite_error_category,
};
use crate::common::{
    Adapter, AdapterOutput, CollectContext, DbSignature, Presence, db_signature,
    is_safe_id_component, open_sqlite_readonly, unknown_format_warning,
};
use crate::liveness::{exec_name_matches, inspect_pid};
use crate::locations::{HostOs, LocationCandidate, Role, ScanEnv, dedup_candidates};
use convoylens_core::model::{
    CostScope, ModelUsage, Relation, Session, Status, derive_project_from_cwd, prefixed_id,
};
use convoylens_core::sources::{StoreReport, StoreStatus};
use rusqlite::{Connection, types::ValueRef};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const SOURCE: &str = "Hermes";
const DEFAULT_PROFILE: &str = "default";
const STATE_DB: &str = "state.db";
const PROFILES_DIR: &str = "profiles";
/// Human-readable format name shown in the Sources view for a recognized store.
const STORE_FORMAT: &str = "Hermes state.db (sessions table)";
/// What an unrecognized `state.db` is missing (shown with the unknown-format warning).
const STORE_EXPECTED: &str = "a SQLite database with a sessions table that has an id column";
const RECENT_SECS: f64 = 300.0;
const MAX_SESSIONS_PER_DB: usize = 10_000;
const MAX_MODEL_USAGE_ROWS: usize = 5_000;
const IN_CHUNK: usize = 250;

const SESSION_FIELDS: &[&str] = &[
    "id",
    "source",
    "model",
    "parent_session_id",
    "started_at",
    "ended_at",
    "end_reason",
    "last_activity_at",
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "actual_cost_usd",
    "estimated_cost_usd",
    "cost_status",
    "title",
    "model_config",
    "cwd",
    "git_branch",
    "git_repo_root",
    "message_count",
    "tool_call_count",
    "api_call_count",
    "reasoning_tokens",
];

const USAGE_FIELDS: &[&str] = &[
    "session_id",
    "model",
    "task",
    "api_call_count",
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "reasoning_tokens",
    "actual_cost_usd",
    "estimated_cost_usd",
    "cost_status",
    "last_seen",
];

pub struct HermesAdapter;

impl HermesAdapter {
    /// Hermes homes in priority order: `HERMES_HOME`, then the Windows platform
    /// default `%LOCALAPPDATA%\hermes`, then `~/.hermes`, then user-chosen locations.
    ///
    /// Upstream resolves the home as `HERMES_HOME` → platform default (`~/.hermes` on
    /// Linux/macOS, `%LOCALAPPDATA%\hermes` on Windows). ConvoyLens scans the platform default
    /// *and* `~/.hermes` on Windows, because WSL-style or migrated setups can use either.
    fn raw_roots(env: &ScanEnv) -> Vec<LocationCandidate> {
        let mut roots = Vec::new();
        roots.extend(env.env_candidate("HERMES_HOME", Role::AgentRoot));
        if env.os() == HostOs::Windows {
            roots.push(LocationCandidate::at_platform(
                env.data_local_dir().join("hermes"),
                Role::AgentRoot,
            ));
        }
        roots.push(LocationCandidate::at_default(
            env.home().join(".hermes"),
            Role::AgentRoot,
        ));
        roots.extend(
            env.custom_candidates("hermes")
                .into_iter()
                .filter(|c| !c.role.is_file()),
        );
        roots
    }

    /// [`Self::raw_roots`] without places that point to the same directory (first one wins).
    fn roots(env: &ScanEnv) -> Vec<LocationCandidate> {
        dedup_candidates(Self::raw_roots(env))
    }
}

impl Adapter for HermesAdapter {
    fn id(&self) -> &'static str {
        "hermes"
    }

    fn display_name(&self) -> &'static str {
        SOURCE
    }

    fn accent_color(&self) -> &'static str {
        "#4fc3e8"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        // Not deduplicated here: the registry deduplicates for its reports.
        Self::raw_roots(env)
    }

    fn watch_roots(&self, _env: &ScanEnv) -> Vec<PathBuf> {
        // Never watch a Hermes home recursively — it can hold 16k+ cache/venv/scratch dirs.
        // Instead watch only the exact directories holding `state.db` / `state.db-wal` non-recursively.
        vec![]
    }

    fn watch_dirs_non_recursive(&self, env: &ScanEnv) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        for candidate in Self::roots(env) {
            let root = candidate.path;
            if !root.is_dir() {
                continue;
            }
            dirs.push(root.clone());
            let profiles_dir = root.join(PROFILES_DIR);
            if profiles_dir.is_dir() {
                dirs.push(profiles_dir.clone());
                dirs.extend(profile_dirs(&root, &profiles_dir).unwrap_or_default());
            }
        }
        dirs
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        // A `state.db` entry counts as an indicator even when it is a link or the wrong type:
        // `collect` then reports it as rejected instead of silently showing nothing.
        let mut seen = HashSet::new();
        let mut count = 0usize;
        for candidate in Self::roots(env) {
            let root = candidate.path;
            let mut dbs = vec![root.join(STATE_DB)];
            let profiles_dir = root.join(PROFILES_DIR);
            if profiles_dir.is_dir() {
                dbs.extend(
                    profile_dirs(&root, &profiles_dir)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|d| d.join(STATE_DB)),
                );
            }
            for db in dbs {
                if std::fs::symlink_metadata(&db).is_ok() {
                    // The same physical store reached through two locations counts once.
                    let fresh = physical_id(&db).is_none_or(|id| seen.insert(id));
                    count += usize::from(fresh);
                }
            }
        }
        if count > 0 {
            Presence::indicators(Some(format!("{count} profile store(s)")))
        } else {
            Presence::Absent
        }
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let mut out = AdapterOutput::default();
        // Dedup by file identity and by public session ID (priority order).
        let mut visited = PhysicalDedup::default();
        // public session ID -> label of the store that provided it.
        let mut owners: HashMap<String, String> = HashMap::new();

        for candidate in Self::roots(ctx.env) {
            let root = candidate.path.clone();
            let root_profile = root_profile_name(&root, ctx.env.os());
            let mut spots: Vec<(String, PathBuf)> = vec![(root_profile, root.join(STATE_DB))];
            let profiles_dir = root.join(PROFILES_DIR);
            if profiles_dir.is_dir() {
                match profile_dirs(&root, &profiles_dir) {
                    Ok(dirs) => spots.extend(dirs.into_iter().filter_map(|d| {
                        let name = d.file_name()?.to_str()?.to_string();
                        Some((name, d.join(STATE_DB)))
                    })),
                    Err(exc) => out.warnings.push(format!(
                        "Hermes profiles unavailable at {}: {exc}",
                        profiles_dir.display()
                    )),
                }
            }

            for (profile, db_path) in spots {
                if std::fs::symlink_metadata(&db_path).is_err() {
                    continue;
                }
                let report = |status: StoreStatus| {
                    StoreReport::new(&db_path, ctx.home, candidate.origin.clone(), status)
                };
                // Admission first: a rejected file is never opened, cached or deduplicated.
                let sig = match db_signature(&root, &db_path) {
                    Ok(sig) => sig,
                    Err(rejection) => {
                        out.warnings.push(unreadable_warning(
                            &profile,
                            &db_path,
                            &rejection_to_sqlite(rejection),
                        ));
                        out.stores.push(report(StoreStatus::Rejected {
                            reason: rejection.reason().to_string(),
                        }));
                        continue;
                    }
                };
                if !visited.first_visit(&db_path) {
                    continue;
                }
                match collect_database(&profile, &root, &db_path, sig, ctx.home, ctx.now) {
                    Ok(read) => {
                        let store = match read.layout {
                            Layout::Unknown => {
                                let store = report(StoreStatus::UnknownFormat {
                                    expected: STORE_EXPECTED.to_string(),
                                });
                                out.warnings.push(unknown_format_warning(
                                    SOURCE,
                                    &store,
                                    STORE_EXPECTED,
                                ));
                                store
                            }
                            Layout::Known { empty, note } => {
                                let format = STORE_FORMAT.to_string();
                                let status = if empty {
                                    StoreStatus::RecognizedEmpty { format }
                                } else {
                                    StoreStatus::Recognized { format }
                                };
                                match note {
                                    Some(note) => report(status).with_note(note),
                                    None => report(status),
                                }
                            }
                        };
                        out.warnings.extend(read.warnings);
                        let label = store.path.display_shared(&store.origin);
                        let mut collisions = 0usize;
                        let mut winner: Option<String> = None;
                        for session in read.sessions {
                            if let Some(first) = owners.get(&session.id) {
                                collisions += 1;
                                winner.get_or_insert_with(|| first.clone());
                            } else {
                                owners.insert(session.id.clone(), label.clone());
                                out.sessions.push(session);
                            }
                        }
                        if collisions > 0 {
                            out.warnings.push(format!(
                                "Hermes: {collisions} session ID(s) in {label} (profile {profile}) \
                                 also exist in {}; kept the entries from the higher-priority \
                                 location",
                                winner.unwrap_or_default()
                            ));
                        }
                        out.stores.push(store);
                    }
                    Err(exc) => {
                        // One warning per store: unknown format (not a SQLite file) or unreadable.
                        let store = report(error_status(&exc));
                        out.warnings.push(match store.status {
                            StoreStatus::UnknownFormat { .. } => {
                                unknown_format_warning(SOURCE, &store, STORE_EXPECTED)
                            }
                            _ => unreadable_warning(&profile, &db_path, &exc),
                        });
                        out.stores.push(store);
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

fn unreadable_warning(profile: &str, db_path: &Path, exc: &rusqlite::Error) -> String {
    format!(
        "Hermes {profile} store unreadable ({}): {}",
        db_path.display(),
        sqlite_error_category(exc)
    )
}

/// Store status of a database that could not be read. `SQLITE_NOTADB` means the file is not a
/// SQLite database at all (unknown format, not an I/O problem). Details carry no path.
fn error_status(exc: &rusqlite::Error) -> StoreStatus {
    match exc {
        rusqlite::Error::SqliteFailure(err, _) if err.code == rusqlite::ErrorCode::NotADatabase => {
            StoreStatus::UnknownFormat {
                expected: STORE_EXPECTED.to_string(),
            }
        }
        _ => StoreStatus::Unreadable {
            detail: "state.db could not be opened read-only".to_string(),
        },
    }
}

/// Profile name of a Hermes home: a root that ends in `…/profiles/<name>` (profile activation
/// sets `HERMES_HOME` to that directory) is the profile `<name>`; every other root is the
/// default profile. Pure (lexical); on Windows the `profiles` segment matches case-insensitively.
fn root_profile_name(root: &Path, os: HostOs) -> String {
    let name = root.file_name().and_then(|n| n.to_str());
    let parent = root
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str());
    match (parent, name) {
        (Some(parent), Some(name)) if is_profiles_dir_name(parent, os) && is_profile_name(name) => {
            name.to_string()
        }
        _ => DEFAULT_PROFILE.to_string(),
    }
}

fn is_profiles_dir_name(name: &str, os: HostOs) -> bool {
    if os == HostOs::Windows {
        name.eq_ignore_ascii_case(PROFILES_DIR)
    } else {
        name == PROFILES_DIR
    }
}

/// Hermes profile names never start with `.` (`profiles/.deleted/` holds tombstones) and are a
/// single safe path segment.
fn is_profile_name(name: &str) -> bool {
    !name.starts_with('.') && is_safe_id_component(name)
}

/// Strictly typed allowlist for Hermes session metadata — NEVER stores raw `model_config` JSON.
#[derive(Clone, Default)]
struct RawSession {
    id: String,
    source: Option<String>,
    model: Option<String>,
    parent_session_id: Option<String>,
    started_at: Option<f64>,
    ended_at: Option<f64>,
    end_reason: Option<String>,
    last_activity_at: Option<f64>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    actual_cost_usd: Option<f64>,
    estimated_cost_usd: Option<f64>,
    cost_status: Option<String>,
    title: Option<String>,
    delegate_from: Option<String>,
    branched_from: Option<String>,
    cwd: Option<String>,
    git_branch: Option<String>,
    git_repo_root: Option<String>,
    message_count: Option<u64>,
    tool_call_count: Option<u64>,
    api_call_count: Option<u64>,
    reasoning_tokens: Option<u64>,
    reasoning_effort: Option<String>,
    context_tokens: Option<u64>,
    context_limit: Option<u64>,
}

impl RawSession {
    fn sort_timestamp(&self) -> f64 {
        self.last_activity_at
            .or(self.ended_at)
            .or(self.started_at)
            .unwrap_or(0.0)
    }
}

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Tables this adapter reads. Their presence is resolved like SQLite resolves names
/// (case-insensitive, `admit::schema_object`).
const READ_TABLES: [&str; 4] = [
    "sessions",
    "session_turn_leases",
    "async_delegations",
    "session_model_usage",
];

/// The tables of [`READ_TABLES`] that exist as ordinary tables (by their canonical lower-case
/// name), or `None` if one of them is a view or virtual table: such a store is an unknown
/// format (one warning), never a silent fallback.
fn table_set(conn: &Connection) -> rusqlite::Result<Option<HashSet<String>>> {
    let mut tables = HashSet::new();
    for name in READ_TABLES {
        match schema_object(conn, name)? {
            SchemaObject::Table => {
                tables.insert(name.to_string());
            }
            SchemaObject::Absent => {}
            SchemaObject::Other => return Ok(None),
        }
    }
    Ok(Some(tables))
}

fn column_set(conn: &Connection, table: &str) -> rusqlite::Result<HashSet<String>> {
    let sql = format!("PRAGMA table_info({})", quote_ident(table));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
    Ok(rows.flatten().collect())
}

fn col_str(row: &rusqlite::Row<'_>, idx: usize) -> Option<String> {
    match row.get_ref_unwrap(idx) {
        ValueRef::Text(bytes) => {
            let s = std::str::from_utf8(bytes).ok()?;
            (!s.is_empty()).then(|| s.to_string())
        }
        ValueRef::Integer(i) => Some(i.to_string()),
        _ => None,
    }
}

fn col_u64(row: &rusqlite::Row<'_>, idx: usize) -> Option<u64> {
    match row.get_ref_unwrap(idx) {
        ValueRef::Integer(i) if i >= 0 => Some(i as u64),
        ValueRef::Real(f) if f.is_finite() && f >= 0.0 => Some(f as u64),
        ValueRef::Text(b) => std::str::from_utf8(b).ok()?.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn col_f64(row: &rusqlite::Row<'_>, idx: usize) -> Option<f64> {
    match row.get_ref_unwrap(idx) {
        ValueRef::Real(f) if f.is_finite() => Some(f),
        ValueRef::Integer(i) => Some(i as f64),
        ValueRef::Text(b) => std::str::from_utf8(b)
            .ok()?
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite()),
        _ => None,
    }
}

/// What a readable `state.db` turned out to be (cached together with the rows, so a cache hit
/// reports the same store status as a cold read).
#[derive(Clone)]
enum Layout {
    /// No `sessions` table with an `id` column.
    Unknown,
    Known {
        /// The table exists but holds no readable session.
        empty: bool,
        note: Option<String>,
    },
}

/// Sessions and warnings of one readable database.
struct DbRead {
    sessions: Vec<Session>,
    warnings: Vec<String>,
    layout: Layout,
}

struct CachedHermesDb {
    sig: DbSignature,
    layout: Layout,
    min_lease_now: f64,
    sessions_map: HashMap<String, RawSession>,
    model_usage_map: HashMap<String, Vec<ModelUsage>>,
    turn_leases: Vec<(String, f64)>,
    delegations: Vec<(String, String, Option<u64>)>,
    warnings: Vec<String>,
}

fn hermes_db_cache() -> &'static Mutex<HashMap<PathBuf, Arc<CachedHermesDb>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<CachedHermesDb>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn eval_active_evidence(
    sessions: &HashMap<String, RawSession>,
    turn_leases: &[(String, f64)],
    delegations: &[(String, String, Option<u64>)],
    now: f64,
) -> HashMap<String, Vec<String>> {
    let mut evidence: HashMap<String, Vec<String>> = HashMap::new();

    let active_keys: HashSet<&str> = turn_leases
        .iter()
        .filter(|(_, exp)| *exp > now)
        .map(|(cid, _)| cid.as_str())
        .collect();
    if !active_keys.is_empty() {
        for (sid, s) in sessions {
            if s.ended_at.is_none()
                && active_keys.contains(conversation_key(sid, sessions).as_str())
            {
                evidence
                    .entry(sid.clone())
                    .or_default()
                    .push("unexpired turn lease".to_string());
            }
        }
    }

    for (pid_parent, state, owner_pid) in delegations {
        if let Some(parent_sess) = sessions.get(pid_parent)
            && parent_sess.ended_at.is_none()
            && hermes_pid_live(*owner_pid)
        {
            evidence
                .entry(pid_parent.clone())
                .or_default()
                .push(format!("{state} async delegation"));
        }
    }

    evidence
}

fn materialize_hermes_sessions(
    profile: &str,
    database: &Path,
    home: &Path,
    cached: &CachedHermesDb,
    now: f64,
) -> DbRead {
    let active = eval_active_evidence(
        &cached.sessions_map,
        &cached.turn_leases,
        &cached.delegations,
        now,
    );
    let sessions: Vec<Session> = cached
        .sessions_map
        .iter()
        .map(|(sid, raw)| {
            normalize_session(
                profile,
                database,
                home,
                raw,
                active.get(sid).map(Vec::as_slice).unwrap_or(&[]),
                cached.model_usage_map.get(sid).cloned(),
                now,
            )
        })
        .collect();
    DbRead {
        sessions,
        warnings: cached.warnings.clone(),
        layout: cached.layout.clone(),
    }
}

/// Profile directories under `profiles/` (admitted, no links; tombstone folders such as
/// `.deleted` and unsafe names are skipped).
fn profile_dirs(root: &Path, profiles_dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    Ok(list_dir(root, profiles_dir)?
        .into_iter()
        .filter(|(path, kind)| {
            *kind == EntryKind::Dir
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(is_profile_name)
        })
        .map(|(path, _)| path)
        .collect())
}

/// Read one admitted `state.db`. `sig_before` is the signature from the admission step of the
/// caller (it decides cache hits, so a rejected database is never served from the cache).
fn collect_database(
    profile: &str,
    root: &Path,
    database: &Path,
    sig_before: DbSignature,
    home: &Path,
    now: f64,
) -> Result<DbRead, rusqlite::Error> {
    let cache_key = database.to_path_buf();
    let cached_hit = {
        let guard = hermes_db_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&cache_key)
            .filter(|c| c.sig == sig_before && now >= c.min_lease_now)
            .cloned()
    };
    if let Some(cached) = cached_hit {
        return Ok(materialize_hermes_sessions(
            profile, database, home, &cached, now,
        ));
    }

    let conn = open_sqlite_readonly(root, database)?;
    let mut warnings = Vec::new();
    let unknown = || DbRead {
        sessions: vec![],
        warnings: vec![],
        layout: Layout::Unknown,
    };
    let Some(tables) = table_set(&conn)? else {
        return Ok(unknown());
    };
    if !tables.contains("sessions") {
        return Ok(unknown());
    }

    let columns = column_set(&conn, "sessions")?;
    if !columns.contains("id") {
        return Ok(unknown());
    }

    let projection = SESSION_FIELDS
        .iter()
        .map(|&f| {
            if columns.contains(f) {
                format!("{} AS {}", quote_ident(f), quote_ident(f))
            } else {
                format!("NULL AS {}", quote_ident(f))
            }
        })
        .collect::<Vec<_>>()
        .join(", ");

    let act_cols: Vec<&str> = ["last_activity_at", "ended_at", "started_at"]
        .into_iter()
        .filter(|c| columns.contains(*c))
        .collect();
    // Minimal contract `sessions(id)`: without any time column the rows are ordered by `id`
    // (`ORDER BY 0` is not a valid ordering term in SQLite).
    let order_expr = if act_cols.is_empty() {
        quote_ident("id")
    } else {
        format!("COALESCE({}, 0)", act_cols.join(", "))
    };
    let sql = format!("SELECT {projection} FROM sessions ORDER BY {order_expr} DESC LIMIT ?1");

    let mut stmt = conn.prepare(&sql)?;
    let mut raw_list = Vec::new();
    let mut rows_iter = stmt.query([MAX_SESSIONS_PER_DB as i64])?;
    while let Some(r) = rows_iter.next()? {
        let Some(id) = col_str(r, 0) else { continue };
        // Parse `model_config` directly into strict allowlist metadata (lineage, reasoning effort,
        // usage anchor, and context route limit) and discard the raw JSON immediately.
        let markers = parse_markers_from_row(r, 16);
        let reasoning_effort = markers
            .as_ref()
            .and_then(|m| m.reasoning_config.as_ref())
            .and_then(RawReasoningConfig::extract_effort);
        let context_tokens = markers
            .as_ref()
            .and_then(|m| m._usage_anchor.as_ref())
            .and_then(RawUsageAnchor::extract_context_tokens);
        let context_limit = markers
            .as_ref()
            .and_then(|m| m._context_route.as_ref())
            .and_then(RawContextRoute::extract_context_limit);
        raw_list.push(RawSession {
            id,
            source: col_str(r, 1),
            model: col_str(r, 2),
            parent_session_id: col_str(r, 3),
            started_at: col_f64(r, 4),
            ended_at: col_f64(r, 5),
            end_reason: col_str(r, 6),
            last_activity_at: col_f64(r, 7),
            input_tokens: col_u64(r, 8),
            output_tokens: col_u64(r, 9),
            cache_read_tokens: col_u64(r, 10),
            cache_write_tokens: col_u64(r, 11),
            actual_cost_usd: col_f64(r, 12),
            estimated_cost_usd: col_f64(r, 13),
            cost_status: col_str(r, 14),
            title: col_str(r, 15),
            delegate_from: markers.as_ref().and_then(|m| m._delegate_from.clone()),
            branched_from: markers.and_then(|m| m._branched_from),
            cwd: col_str(r, 17),
            git_branch: col_str(r, 18),
            git_repo_root: col_str(r, 19),
            message_count: col_u64(r, 20),
            tool_call_count: col_u64(r, 21),
            api_call_count: col_u64(r, 22),
            reasoning_tokens: col_u64(r, 23),
            reasoning_effort,
            context_tokens,
            context_limit,
        });
    }
    if raw_list.len() == MAX_SESSIONS_PER_DB {
        warnings.push(format!(
            "Hermes {profile} sessions limited to {MAX_SESSIONS_PER_DB} newest rows"
        ));
    }

    let sessions_map: HashMap<String, RawSession> =
        raw_list.into_iter().map(|s| (s.id.clone(), s)).collect();

    let (turn_leases, delegations) = read_active_records(&conn, &tables, now, &mut warnings);
    let model_usage_map = read_model_usage(&conn, &tables, &sessions_map, &mut warnings);

    let layout = Layout::Known {
        empty: sessions_map.is_empty(),
        note: (!columns.contains("input_tokens") && !columns.contains("output_tokens"))
            .then(|| "sessions table has no token counter columns".to_string()),
    };
    let sig_after = db_signature(root, database);
    let entry = Arc::new(CachedHermesDb {
        sig: sig_before.clone(),
        layout,
        min_lease_now: now,
        sessions_map,
        model_usage_map,
        turn_leases,
        delegations,
        warnings,
    });
    let result = materialize_hermes_sessions(profile, database, home, &entry, now);
    if sig_after.as_ref() == Ok(&sig_before) {
        let mut guard = hermes_db_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(cache_key, entry);
    }
    Ok(result)
}

#[allow(clippy::type_complexity)]
fn read_active_records(
    conn: &Connection,
    tables: &HashSet<String>,
    now: f64,
    warnings: &mut Vec<String>,
) -> (Vec<(String, f64)>, Vec<(String, String, Option<u64>)>) {
    let mut turn_leases = Vec::new();
    let mut delegations = Vec::new();

    if tables.contains("session_turn_leases") {
        match column_set(conn, "session_turn_leases") {
            Ok(cols) if cols.contains("conversation_id") && cols.contains("expires_at") => {
                match conn.prepare(
                    "SELECT conversation_id, expires_at FROM session_turn_leases WHERE expires_at > ?1 LIMIT ?2",
                ) {
                    Ok(mut stmt) => match stmt.query(rusqlite::params![now, MAX_SESSIONS_PER_DB as i64]) {
                        Ok(mut rows) => {
                            let mut count = 0usize;
                            loop {
                                match rows.next() {
                                    Ok(Some(r)) => {
                                        count += 1;
                                        if let (Some(cid), Some(exp)) = (col_str(r, 0), col_f64(r, 1)) {
                                            turn_leases.push((cid, exp));
                                        }
                                    }
                                    Ok(None) => break,
                                    Err(exc) => {
                                        warnings.push(format!("Hermes turn leases query interrupted: {}", sqlite_error_category(&exc)));
                                        break;
                                    }
                                }
                            }
                            if count == MAX_SESSIONS_PER_DB {
                                warnings.push(format!(
                                    "Hermes turn leases limited to {MAX_SESSIONS_PER_DB} rows"
                                ));
                            }
                        }
                        Err(exc) => warnings.push(format!("Hermes turn leases query failed: {}", sqlite_error_category(&exc))),
                    },
                    Err(exc) => warnings.push(format!("Hermes turn leases prepare failed: {}", sqlite_error_category(&exc))),
                }
            }
            Ok(_) => warnings.push("Hermes turn-lease table lacks required columns".to_string()),
            Err(exc) => warnings.push(format!("Hermes turn leases unreadable: {}", sqlite_error_category(&exc))),
        }
    }

    if tables.contains("async_delegations") {
        match column_set(conn, "async_delegations") {
            Ok(cols) if cols.contains("parent_session_id") && cols.contains("state") => {
                let pid_sql = if cols.contains("owner_pid") {
                    "owner_pid"
                } else {
                    "NULL"
                };
                let sql = format!(
                    "SELECT parent_session_id, state, {pid_sql} FROM async_delegations \
                     WHERE state IN ('running', 'finalizing') LIMIT ?1"
                );
                match conn.prepare(&sql) {
                    Ok(mut stmt) => match stmt.query([MAX_SESSIONS_PER_DB as i64]) {
                        Ok(mut rows) => {
                            let mut count = 0usize;
                            loop {
                                match rows.next() {
                                    Ok(Some(r)) => {
                                        count += 1;
                                        let Some(pid_parent) = col_str(r, 0) else {
                                            continue;
                                        };
                                        let state =
                                            col_str(r, 1).unwrap_or_else(|| "running".to_string());
                                        let owner_pid = col_u64(r, 2);
                                        delegations.push((pid_parent, state, owner_pid));
                                    }
                                    Ok(None) => break,
                                    Err(exc) => {
                                        warnings.push(format!(
                                            "Hermes async delegations query interrupted: {}",
                                            sqlite_error_category(&exc)
                                        ));
                                        break;
                                    }
                                }
                            }
                            if count == MAX_SESSIONS_PER_DB {
                                warnings.push(format!(
                                    "Hermes async delegations limited to {MAX_SESSIONS_PER_DB} rows"
                                ));
                            }
                        }
                        Err(exc) => {
                            warnings.push(format!(
                                "Hermes async delegations query failed: {}",
                                sqlite_error_category(&exc)
                            ));
                        }
                    },
                    Err(exc) => {
                        warnings.push(format!(
                            "Hermes async delegations prepare failed: {}",
                            sqlite_error_category(&exc)
                        ));
                    }
                }
            }
            Ok(_) => {
                warnings.push("Hermes async-delegation table lacks required columns".to_string());
            }
            Err(exc) => warnings.push(format!(
                "Hermes async delegations unreadable: {}",
                sqlite_error_category(&exc)
            )),
        }
    }

    (turn_leases, delegations)
}

fn read_model_usage(
    conn: &Connection,
    tables: &HashSet<String>,
    sessions: &HashMap<String, RawSession>,
    warnings: &mut Vec<String>,
) -> HashMap<String, Vec<ModelUsage>> {
    if sessions.is_empty() || !tables.contains("session_model_usage") {
        return HashMap::new();
    }
    let cols = match column_set(conn, "session_model_usage") {
        Ok(c) => c,
        Err(exc) => {
            warnings.push(format!(
                "Hermes model-usage schema unreadable: {}",
                sqlite_error_category(&exc)
            ));
            return HashMap::new();
        }
    };
    if !cols.contains("session_id") {
        warnings.push("Hermes model-usage table lacks session_id".to_string());
        return HashMap::new();
    }

    let projection = USAGE_FIELDS
        .iter()
        .map(|&f| {
            if cols.contains(f) {
                format!("{} AS {}", quote_ident(f), quote_ident(f))
            } else {
                format!("NULL AS {}", quote_ident(f))
            }
        })
        .collect::<Vec<_>>()
        .join(", ");

    let order = if cols.contains("last_seen") {
        "COALESCE(last_seen, 0) DESC"
    } else {
        "session_id"
    };
    let task_filter = if cols.contains("task") {
        " AND COALESCE(task, '') = ''"
    } else {
        ""
    };

    // Prioritize newest sessions first so `MAX_MODEL_USAGE_ROWS` never starves active/recent work.
    let mut all_ids: Vec<&String> = sessions.keys().collect();
    all_ids.sort_by(|a, b| {
        let ta = sessions.get(*a).map_or(0.0, RawSession::sort_timestamp);
        let tb = sessions.get(*b).map_or(0.0, RawSession::sort_timestamp);
        tb.total_cmp(&ta).then_with(|| a.cmp(b))
    });

    let mut result: HashMap<String, Vec<ModelUsage>> = HashMap::new();
    let mut remaining = MAX_MODEL_USAGE_ROWS;

    for chunk in all_ids.chunks(IN_CHUNK) {
        if remaining == 0 {
            break;
        }
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT {projection} FROM session_model_usage WHERE session_id IN ({placeholders}){task_filter} ORDER BY {order} LIMIT ?"
        );
        let mut stmt = match conn.prepare(&sql) {
            Ok(s) => s,
            Err(exc) => {
                warnings.push(format!(
                    "Hermes model-usage prepare failed: {}",
                    sqlite_error_category(&exc)
                ));
                break;
            }
        };
        let mut params: Vec<rusqlite::types::Value> = chunk
            .iter()
            .map(|id| rusqlite::types::Value::Text((*id).clone()))
            .collect();
        params.push(rusqlite::types::Value::Integer(remaining as i64));

        let mut rows = match stmt.query(rusqlite::params_from_iter(params)) {
            Ok(r) => r,
            Err(exc) => {
                warnings.push(format!(
                    "Hermes model-usage query failed: {}",
                    sqlite_error_category(&exc)
                ));
                break;
            }
        };
        loop {
            match rows.next() {
                Ok(Some(r)) => {
                    remaining = remaining.saturating_sub(1);
                    let Some(sid) = col_str(r, 0) else { continue };
                    let raw_input = col_u64(r, 4);
                    let cache_read = col_u64(r, 6);
                    let cache_write = col_u64(r, 7);
                    // Honest accounting: only compute total input when raw input_tokens is recorded.
                    let normalized_input = raw_input.map(|inp| {
                        inp.saturating_add(cache_read.unwrap_or(0))
                            .saturating_add(cache_write.unwrap_or(0))
                    });
                    let (cost_usd, cost_kind) =
                        recorded_cost(col_f64(r, 9), col_f64(r, 10), col_str(r, 11));
                    result.entry(sid).or_default().push(ModelUsage {
                        model: col_str(r, 1).unwrap_or_else(|| "unknown".to_string()),
                        input_tokens: normalized_input,
                        output_tokens: col_u64(r, 5),
                        cache_read_tokens: cache_read,
                        cache_write_tokens: cache_write,
                        reasoning_tokens: col_u64(r, 8),
                        api_call_count: col_u64(r, 3),
                        cost_usd,
                        cost_kind,
                    });
                }
                Ok(None) => break,
                Err(exc) => {
                    warnings.push(format!(
                        "Hermes model-usage query interrupted: {}",
                        sqlite_error_category(&exc)
                    ));
                    break;
                }
            }
        }
    }

    if remaining == 0 {
        warnings.push(format!(
            "Hermes model usage limited to {MAX_MODEL_USAGE_ROWS} rows"
        ));
    }
    result
}

fn normalize_session(
    profile: &str,
    database: &Path,
    home: &Path,
    raw: &RawSession,
    active: &[String],
    usage: Option<Vec<ModelUsage>>,
    now: f64,
) -> Session {
    // Honest accounting: only compute total input when raw input_tokens is recorded.
    let normalized_input = raw.input_tokens.map(|inp| {
        inp.saturating_add(raw.cache_read_tokens.unwrap_or(0))
            .saturating_add(raw.cache_write_tokens.unwrap_or(0))
    });

    let updated_at = raw.last_activity_at.or(raw.ended_at).or(raw.started_at);

    // Deduplicate active evidence preserving order
    let mut live_notes: Vec<&str> = Vec::new();
    for item in active {
        if !live_notes.contains(&item.as_str()) {
            live_notes.push(item.as_str());
        }
    }

    let (status, mut evidence) = if raw.ended_at.is_some() {
        (Status::Ended, "recorded ended_at".to_string())
    } else if !live_notes.is_empty() {
        (Status::Active, live_notes.join("; "))
    } else if let Some(u) = updated_at {
        if u >= now - RECENT_SECS {
            (Status::Recent, format!("activity within {RECENT_SECS:.0}s"))
        } else {
            (
                Status::Idle,
                "no unexpired turn lease or running delegation".to_string(),
            )
        }
    } else {
        (
            Status::Unknown,
            "no reliable activity timestamp".to_string(),
        )
    };

    if let Some(ref reason) = raw.end_reason {
        evidence.push_str(&format!("; end_reason {reason}"));
    }

    let (cost_usd, cost_kind) = recorded_cost(
        raw.actual_cost_usd,
        raw.estimated_cost_usd,
        raw.cost_status.clone(),
    );

    let project = raw
        .git_repo_root
        .as_deref()
        .and_then(|root| derive_project_from_cwd(root, Some(home)));

    let valid_parent = raw
        .parent_session_id
        .as_deref()
        .filter(|p| !p.is_empty() && *p != raw.id);

    let mut s = Session::new(
        prefixed_id(SOURCE, profile, &raw.id),
        SOURCE,
        profile,
        database.to_string_lossy(),
    );
    s.parent_id = valid_parent.map(|p| prefixed_id(SOURCE, profile, p));
    s.relation = valid_parent.map(|p| classify_relation(raw, p));
    s.model = raw.model.clone();
    s.title = raw.title.clone();
    s.updated_at = updated_at;
    s.started_at = raw.started_at;
    s.ended_at = raw.ended_at;
    s.status = status;
    s.live = (!live_notes.is_empty()).then_some(true);
    s.input_tokens = normalized_input;
    s.output_tokens = raw.output_tokens;
    s.cache_read_tokens = raw.cache_read_tokens;
    s.cache_write_tokens = raw.cache_write_tokens;
    s.context_tokens = raw.context_tokens;
    s.context_limit = raw.context_limit;
    s.cost_usd = cost_usd;
    s.cost_kind = cost_kind;
    s.cost_scope = cost_usd.map(|_| CostScope::Own);
    s.evidence = evidence;
    s.channel = raw.source.clone();
    s.cwd = raw.cwd.clone();
    s.git_branch = raw.git_branch.clone();
    s.project = project;
    s.message_count = raw.message_count;
    s.tool_call_count = raw.tool_call_count;
    s.api_call_count = raw.api_call_count;
    s.reasoning_tokens = raw.reasoning_tokens;
    s.reasoning_effort = raw.reasoning_effort.clone();
    if let Some(mu) = usage.filter(|u| !u.is_empty()) {
        let distinct_models: HashSet<&str> = mu
            .iter()
            .map(|m| m.model.trim())
            .filter(|m| !m.is_empty())
            .collect();
        if distinct_models.len() > 1 {
            s.mixed_model = true;
        }
        s.model_usage = Some(mu);
    }
    s
}

#[derive(serde::Deserialize)]
struct ModelConfigReasoning {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    effort: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum RawReasoningConfig {
    Obj(ModelConfigReasoning),
    Other(serde::de::IgnoredAny),
}

impl RawReasoningConfig {
    fn extract_effort(&self) -> Option<String> {
        let Self::Obj(rc) = self else {
            return None;
        };
        if rc.enabled == Some(false) {
            return Some("none".to_string());
        }
        rc.effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }
}

#[derive(serde::Deserialize)]
struct ModelConfigUsageAnchor {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum RawUsageAnchor {
    Obj(ModelConfigUsageAnchor),
    Other(serde::de::IgnoredAny),
}

impl RawUsageAnchor {
    fn extract_context_tokens(&self) -> Option<u64> {
        let Self::Obj(ua) = self else {
            return None;
        };
        let prompt = ua.prompt_tokens.filter(|&n| n > 0)?;
        Some(prompt.saturating_add(ua.completion_tokens.unwrap_or(0)))
    }
}

#[derive(serde::Deserialize)]
struct ModelConfigContextRoute {
    #[serde(default)]
    context_length: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum RawContextRoute {
    Obj(ModelConfigContextRoute),
    Other(serde::de::IgnoredAny),
}

impl RawContextRoute {
    fn extract_context_limit(&self) -> Option<u64> {
        let Self::Obj(cr) = self else {
            return None;
        };
        cr.context_length.filter(|&n| n > 0)
    }
}

#[derive(serde::Deserialize)]
struct ModelConfigMarkers {
    #[serde(default)]
    _delegate_from: Option<String>,
    #[serde(default)]
    _branched_from: Option<String>,
    #[serde(default)]
    reasoning_config: Option<RawReasoningConfig>,
    #[serde(default)]
    _usage_anchor: Option<RawUsageAnchor>,
    #[serde(default)]
    _context_route: Option<RawContextRoute>,
}

fn parse_markers_from_row(row: &rusqlite::Row<'_>, idx: usize) -> Option<ModelConfigMarkers> {
    let ValueRef::Text(bytes) = row.get_ref_unwrap(idx) else {
        return None;
    };
    serde_json::from_slice::<ModelConfigMarkers>(bytes).ok()
}

fn classify_relation(raw: &RawSession, parent: &str) -> Relation {
    if raw.source.as_deref() == Some("subagent") || raw.delegate_from.as_deref() == Some(parent) {
        return Relation::Subagent;
    }
    if raw.branched_from.as_deref() == Some(parent) {
        return Relation::Fork;
    }
    Relation::Continuation
}

fn is_explicit_fork_child(raw: &RawSession) -> bool {
    if raw.source.as_deref() == Some("tool") {
        return true;
    }
    if let Some(parent) = raw.parent_session_id.as_deref() {
        raw.branched_from.as_deref() == Some(parent) || raw.delegate_from.as_deref() == Some(parent)
    } else {
        raw.branched_from.is_some() || raw.delegate_from.is_some()
    }
}

fn conversation_key(session_id: &str, sessions: &HashMap<String, RawSession>) -> String {
    let mut current = sessions.get(session_id);
    let mut seen = HashSet::new();
    seen.insert(session_id.to_string());
    while let Some(cur) = current {
        let Some(ref pid) = cur.parent_session_id else {
            break;
        };
        if seen.contains(pid) || is_explicit_fork_child(cur) {
            break;
        }
        let Some(parent) = sessions.get(pid) else {
            break;
        };
        if parent.end_reason.as_deref() != Some("compression") {
            break;
        }
        seen.insert(pid.clone());
        current = Some(parent);
    }
    current
        .map(|s| s.id.clone())
        .unwrap_or_else(|| session_id.to_string())
}

fn recorded_cost(
    actual: Option<f64>,
    estimated: Option<f64>,
    status: Option<String>,
) -> (Option<f64>, Option<String>) {
    if let Some(a) = actual.filter(|c| c.is_finite() && *c >= 0.0) {
        (
            Some(a),
            Some(status.unwrap_or_else(|| "actual".to_string())),
        )
    } else if let Some(e) = estimated.filter(|c| c.is_finite() && *c >= 0.0) {
        (
            Some(e),
            Some(status.unwrap_or_else(|| "estimated".to_string())),
        )
    } else {
        (None, status)
    }
}

fn hermes_pid_live(pid_opt: Option<u64>) -> bool {
    let Some(pid_u64) = pid_opt else {
        return false;
    };
    let Ok(pid) = u32::try_from(pid_u64) else {
        return false;
    };
    if pid == 0 {
        return false;
    }
    let Some(info) = inspect_pid(pid) else {
        return false;
    };
    if !info.alive {
        return false;
    }
    info.comm
        .as_deref()
        .is_some_and(|c| c.to_ascii_lowercase().contains("hermes"))
        || exec_name_matches(pid, "hermes")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SYNTHETIC errors: SQLite messages that quote the statement never reach a warning. An
    /// `SQLITE_CANTOPEN` text is only kept when it is one of the fixed admission refusals
    /// (`admit::sqlite_open_refusal`); any other open text is reduced to its class.
    #[test]
    fn sqlite_errors_are_categorized_without_sql_text() {
        let failure = |code: i32, msg: &str| {
            rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), Some(msg.to_string()))
        };
        let schema = failure(
            rusqlite::ffi::SQLITE_ERROR,
            "1st ORDER BY term out of range in SELECT \"id\" FROM sessions ORDER BY 0",
        );
        assert_eq!(
            sqlite_error_category(&schema),
            "query failed (unsupported schema)"
        );
        let refused = failure(rusqlite::ffi::SQLITE_CANTOPEN, "no -shm index");
        assert_eq!(
            sqlite_error_category(&refused),
            "database could not be opened"
        );
        let corrupt = failure(rusqlite::ffi::SQLITE_CORRUPT, "SELECT x FROM sessions");
        assert_eq!(sqlite_error_category(&corrupt), "database is corrupt");
        let warning = unreadable_warning("default", Path::new("/synthetic/state.db"), &schema);
        assert!(!warning.contains("SELECT"), "{warning}");
        assert!(!warning.contains("ORDER BY"), "{warning}");
    }

    /// SYNTHETIC paths only; the helper is lexical and never touches the file system.
    #[test]
    fn profile_name_comes_from_a_profiles_root_only() {
        let linux = HostOs::Linux;
        let name = |p: &str, os| root_profile_name(Path::new(p), os);
        assert_eq!(name("/h/.hermes", linux), "default");
        assert_eq!(name("/h/.hermes/profiles/ops", linux), "ops");
        assert_eq!(name("/h/.hermes/profiles/ops/", linux), "ops");
        assert_eq!(name("/srv/data/profiles/work-2", linux), "work-2");
        // The profiles folder itself, deeper nesting and look-alikes are the default profile.
        assert_eq!(name("/h/.hermes/profiles", linux), "default");
        assert_eq!(name("/h/.hermes/profiles/ops/cache", linux), "default");
        assert_eq!(name("/h/.hermes/myprofiles/ops", linux), "default");
        // Tombstones (`.deleted`) and hidden names are no profiles.
        assert_eq!(name("/h/.hermes/profiles/.deleted", linux), "default");
        assert_eq!(name("/", linux), "default");
        // `Profiles` only matches case-insensitively under Windows conventions.
        assert_eq!(name("/h/hermes/Profiles/ops", linux), "default");
        assert_eq!(name("/h/hermes/Profiles/ops", HostOs::Windows), "ops");
        assert_eq!(name("/h/hermes/Profiles/ops", HostOs::Macos), "default");
    }

    #[test]
    fn profile_names_are_single_visible_segments() {
        for ok in ["ops", "work-2", "a b", "Ünï"] {
            assert!(is_profile_name(ok), "{ok}");
        }
        for bad in ["", ".deleted", ".hidden", "a/b", "a\\b", "..", "x\0y"] {
            assert!(!is_profile_name(bad), "{bad:?}");
        }
    }
}
