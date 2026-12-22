//! Read-only parallel adapter for Codex CLI rollout logs (`rollout-*.jsonl` and the cold
//! `rollout-*.jsonl.zst` form) and the versioned local state database (`state_<N>.sqlite`).
//!
//! Strictly omits `title`, `first_user_message`, `preview`, `config.toml` and `auth.json`.
//! The other databases Codex keeps (`thread_history_1`, `turn_metadata_1`, `goals_1`,
//! `memories_1`, `queue_1`, `logs_2`) are never opened: they hold message items, UI caches or
//! log lines and no metadata that the state database and the rollouts do not already provide.
//!
//! Stores are, per Codex home (`~/.codex`, `CODEX_HOME` and custom
//! `AgentRoot` locations), the home itself and — paired with `CODEX_HOME` of the same
//! environment, else with `~/.codex` — the directory named by `CODEX_SQLITE_HOME`; custom
//! `SqliteDir` locations pair with the last home (see `Layout::new`). Per store directory the
//! highest numbered `state_<N>.sqlite` with the required `threads` columns is read; a newer file
//! that is not recognized is reported as `UnknownFormat` and the next older compatible file is
//! used.

use crate::admit::{
    EntryKind, PhysicalId, Rejection, SchemaObject, admit_dir, admit_file, admit_sqlite, list_dir,
    physical_id, schema_object, sqlite_error_category, sqlite_open_refusal, walk_files,
};
use crate::cache::MetadataCache;
use crate::common::{
    Adapter, AdapterOutput, CheckedCache, CollectContext, DbSignature, Presence, RawTimestamp,
    add_bucket, bucket_list, checked_record_cache, conservative_status, contains_bytes,
    db_signature, open_sqlite_readonly, parse_epoch_f64, parse_epoch_str, parse_raw_timestamp,
    read_jsonl_incremental, unknown_format_warning,
};
use crate::locations::{LocationCandidate, Origin, Role, ScanEnv};
use convoylens_core::model::{ModelUsage, RateLimit, Relation, Session, Status, prefixed_id};
use convoylens_core::sources::{StoreReport, StoreStatus};
use rayon::prelude::*;
use rusqlite::types::ValueRef;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const SOURCE: &str = "Codex";
const ADAPTER_ID: &str = "codex";
const DEFAULT_PROFILE: &str = "default";
const MAX_DB_THREADS: usize = 10_000;
/// Rollout line limit (same as the shared JSONL reader).
const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;
/// What a `state_<N>.sqlite` must offer to be read (see `schema_is_usable`).
const EXPECTED_STATE_DB: &str = "Codex state database with a threads table (id, updated_at)";
/// Version of `state_<N>.sqlite` that Codex compiles in today (upstream pin `74c67da`).
const KNOWN_STATE_DB_VERSION: u64 = 5;

/// Strictly whitelisted columns from `threads` — NEVER selects `title`, `first_user_message`, or `preview`.
const DB_COLUMNS: &[&str] = &[
    "id",
    "updated_at",
    "updated_at_ms",
    "created_at",
    "created_at_ms",
    "model",
    "archived",
    "tokens_used",
    "rollout_path",
    "name",
    "cwd",
    "git_branch",
    "thread_source",
    "agent_nickname",
    "agent_role",
    "reasoning_effort",
    "cli_version",
];

/// Limits for reading a cold `.jsonl.zst` rollout (decompression-bomb protection).
#[derive(Debug, Clone, Copy)]
struct ZstLimits {
    /// Largest compressed file that is read.
    compressed: u64,
    /// Most decoded bytes read from one file.
    decompressed: u64,
    /// Longest decoded line.
    line: usize,
    /// Largest zstd window the decoder may allocate.
    window: u64,
}

// Observed on a real Codex home: the largest rollout was 82 MiB compressed / 135 MiB
// decoded (ratio ~1.6), so the compressed cap must not be tighter than the decoded one. Decoding
// streams line by line (memory is bounded by `window` + `line`); the caps only bound time.
const ZST_LIMITS: ZstLimits = ZstLimits {
    compressed: 512 * 1024 * 1024,
    decompressed: 512 * 1024 * 1024,
    line: MAX_LINE_BYTES,
    window: 32 * 1024 * 1024,
};

pub struct CodexAdapter;

/// One Codex home: where `sessions/` and `archived_sessions/` live.
#[derive(Debug, Clone)]
struct HomeSpec {
    root: PathBuf,
    origin: Origin,
}

/// One directory that may hold `state_<N>.sqlite` files (a home itself or `CODEX_SQLITE_HOME`).
#[derive(Debug, Clone)]
struct DbDirSpec {
    dir: PathBuf,
    origin: Origin,
    /// Index into [`Layout::homes`] this directory belongs to.
    home: usize,
}

/// The pure (no file system access) arrangement of homes and state database directories.
#[derive(Debug, Clone)]
struct Layout {
    homes: Vec<HomeSpec>,
    db_dirs: Vec<DbDirSpec>,
}

impl Layout {
    /// `~/.codex` (default), `CODEX_HOME`, then custom `AgentRoot` locations (each a
    /// Codex home exactly like `CODEX_HOME`). `CODEX_SQLITE_HOME` belongs to the `CODEX_HOME`
    /// of the same environment, otherwise to `~/.codex`; custom `SqliteDir` locations (exactly
    /// like `CODEX_SQLITE_HOME`) belong to the last home, i.e. the last custom home if there is
    /// one, otherwise the home `CODEX_SQLITE_HOME` belongs to. The directory of a home is listed
    /// after its state database directories, because Codex reads the state database from there.
    /// A home spelled like an earlier one, or a state database directory spelled like its own
    /// home, is dropped; physical aliases are deduplicated in `collect`.
    fn new(env: &ScanEnv) -> Self {
        let mut homes = vec![HomeSpec {
            root: env.home().join(".codex"),
            origin: Origin::Default,
        }];
        if let Some(c) = env.env_candidate("CODEX_HOME", Role::AgentRoot)
            && c.path != homes[0].root
        {
            homes.push(HomeSpec {
                root: c.path,
                origin: c.origin,
            });
        }
        let paired = homes.len() - 1;
        let custom = env.custom_candidates(ADAPTER_ID);
        for c in custom.iter().filter(|c| c.role == Role::AgentRoot) {
            if !homes.iter().any(|h| h.root == c.path) {
                homes.push(HomeSpec {
                    root: c.path.clone(),
                    origin: c.origin.clone(),
                });
            }
        }
        let custom_paired = homes.len() - 1;
        let sqlite = env.env_candidate("CODEX_SQLITE_HOME", Role::SqliteDir);
        let mut db_dirs = Vec::new();
        for (index, home) in homes.iter().enumerate() {
            let mut extra: Vec<&LocationCandidate> = Vec::new();
            if index == paired {
                extra.extend(&sqlite);
            }
            if index == custom_paired {
                extra.extend(custom.iter().filter(|c| c.role == Role::SqliteDir));
            }
            for s in extra {
                if s.path != home.root {
                    db_dirs.push(DbDirSpec {
                        dir: s.path.clone(),
                        origin: s.origin.clone(),
                        home: index,
                    });
                }
            }
            db_dirs.push(DbDirSpec {
                dir: home.root.clone(),
                origin: home.origin.clone(),
                home: index,
            });
        }
        Self { homes, db_dirs }
    }
}

impl Adapter for CodexAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        SOURCE
    }

    fn accent_color(&self) -> &'static str {
        "#7a8cf5"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        let mut out = vec![LocationCandidate::at_default(
            env.home().join(".codex"),
            Role::AgentRoot,
        )];
        out.extend(env.env_candidate("CODEX_HOME", Role::AgentRoot));
        out.extend(env.env_candidate("CODEX_SQLITE_HOME", Role::SqliteDir));
        // Only the roles the layout gives meaning to (`Layout::new`).
        out.extend(
            env.custom_candidates(ADAPTER_ID)
                .into_iter()
                .filter(|c| matches!(c.role, Role::AgentRoot | Role::SqliteDir)),
        );
        out
    }

    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for home in Layout::new(env).homes {
            for sub in ["sessions", "archived_sessions"] {
                let dir = home.root.join(sub);
                if dir.is_dir() {
                    out.push(dir);
                }
            }
        }
        out
    }

    fn watch_dirs_non_recursive(&self, env: &ScanEnv) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for spec in Layout::new(env).db_dirs {
            if spec.dir.is_dir() && !out.contains(&spec.dir) {
                out.push(spec.dir);
            }
        }
        out
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        let layout = Layout::new(env);
        for home in &layout.homes {
            let has_rollouts = ["sessions", "archived_sessions"]
                .iter()
                .any(|sub| home.root.join(sub).is_dir());
            if has_rollouts {
                return Presence::indicators(Some(detail_for(home)));
            }
        }
        for spec in &layout.db_dirs {
            if has_state_db(&spec.dir) {
                let home = &layout.homes[spec.home];
                return Presence::indicators(Some(detail_for(home)));
            }
        }
        Presence::Absent
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let layout = Layout::new(ctx.env);
        let mut out = AdapterOutput::default();

        // Physical dedup: an alias of a home or a store directory is read once.
        let mut home_slot: HashMap<PhysicalId, usize> = HashMap::new();
        let mut kept_home: Vec<Option<usize>> = Vec::new();
        for (i, home) in layout.homes.iter().enumerate() {
            kept_home.push(match physical_id(&home.root) {
                Some(id) => {
                    let slot = *home_slot.entry(id).or_insert(i);
                    Some(slot)
                }
                None => None,
            });
        }

        // State databases: one result per distinct directory.
        let mut dir_slot: HashMap<PhysicalId, usize> = HashMap::new();
        let mut dir_results: Vec<DirResult> = Vec::new();
        let mut home_dirs: HashMap<usize, Vec<usize>> = HashMap::new();
        for spec in &layout.db_dirs {
            let Some(id) = physical_id(&spec.dir) else {
                continue;
            };
            let home = kept_home[spec.home].unwrap_or(spec.home);
            if let Some(&existing) = dir_slot.get(&id) {
                let list = home_dirs.entry(home).or_default();
                if !list.contains(&existing) {
                    list.push(existing);
                }
                continue;
            }
            let mut result = read_db_dir(spec, ctx.home);
            result.home = home;
            dir_slot.insert(id, dir_results.len());
            home_dirs.entry(home).or_default().push(dir_results.len());
            out.warnings.extend(result.warnings.iter().cloned());
            out.stores.extend(result.reports.iter().cloned());
            dir_results.push(result);
        }
        let dbs = DbLookup {
            dirs: &dir_results,
            home_dirs: &home_dirs,
        };

        // Rollout files of every distinct home.
        let mut rollout_dirs: Vec<RolloutDir> = Vec::new();
        let mut file_dedup = crate::admit::PhysicalDedup::default();
        for (i, home) in layout.homes.iter().enumerate() {
            if kept_home[i] != Some(i) {
                continue;
            }
            for (sub, archived) in [("sessions", false), ("archived_sessions", true)] {
                let dir = home.root.join(sub);
                match admit_dir(&home.root, &dir) {
                    Ok(()) => {}
                    Err(Rejection::Missing) => continue,
                    // A refused rollout folder (link, file, …) is reported, never skipped
                    // silently. Its files are not read.
                    Err(rejection) => {
                        out.warnings.push(format!(
                            "Codex rollout folder not read ({rejection}): {}",
                            dir.display()
                        ));
                        let report = StoreReport::new(
                            &dir,
                            ctx.home,
                            home.origin.clone(),
                            StoreStatus::Rejected {
                                reason: rejection.reason().to_string(),
                            },
                        );
                        out.stores.push(if archived {
                            report.with_note("archived sessions (finished)")
                        } else {
                            report
                        });
                        continue;
                    }
                }
                let files = list_rollouts(&home.root, &dir)
                    .into_iter()
                    .filter(|f| file_dedup.first_visit(&f.path))
                    .collect();
                rollout_dirs.push(RolloutDir {
                    home: i,
                    root: home.root.clone(),
                    dir,
                    archived,
                    origin: home.origin.clone(),
                    files,
                });
            }
        }

        // Parse every rollout (plain and compressed) in parallel across CPU cores.
        let work: Vec<(usize, &RolloutFile)> = rollout_dirs
            .iter()
            .enumerate()
            .flat_map(|(d, rd)| rd.files.iter().map(move |f| (d, f)))
            .collect();
        let parsed: Vec<Parsed> = work
            .par_iter()
            .map(|&(d, file)| parse_rollout(d, &rollout_dirs[d], file, ctx.cache))
            .collect();

        // Rollout stores: one report per sessions folder.
        for (d, rd) in rollout_dirs.iter().enumerate() {
            let mine: Vec<&Parsed> = parsed.iter().filter(|p| p.dir == d).collect();
            let report = rollout_store_report(rd, &mine, ctx.home);
            if let StoreStatus::UnknownFormat { expected } = &report.status {
                out.warnings
                    .push(unknown_format_warning(SOURCE, &report, expected));
            }
            out.stores.push(report);
        }

        let roots: Vec<PathBuf> = layout.homes.iter().map(|h| h.root.clone()).collect();
        let mut rows: HashMap<String, (Session, RowMeta)> = HashMap::new();
        let mut rollout_ids: HashSet<String> = HashSet::new();

        for p in parsed {
            if let Some(w) = &p.warning {
                out.warnings.push(w.clone());
            }
            if p.skipped {
                continue;
            }
            if p.malformed > 0 {
                out.warnings.push(format!(
                    "Codex skipped {} malformed/partial record(s): {}",
                    p.malformed,
                    p.file.path.display()
                ));
            }
            let state = &p.state;
            let Some(session_id) = state.session_id.clone().filter(|s| !s.is_empty()) else {
                out.warnings.push(format!(
                    "Codex rollout has no session ID: {}",
                    p.file.path.display()
                ));
                continue;
            };
            let rd = &rollout_dirs[p.dir];
            rollout_ids.insert(session_id.clone());

            let hit = dbs.find(rd.home, &session_id);
            let db = hit.as_ref().map(|h| h.row);
            let mut updated = state.updated_at;
            if let Some(d) = db {
                for cand in [d.updated_at_ms, d.updated_at].into_iter().flatten() {
                    updated = Some(updated.map_or(cand, |u| u.max(cand)));
                }
            }

            let mut row = Session::new(
                prefixed_id(SOURCE, DEFAULT_PROFILE, &session_id),
                SOURCE,
                DEFAULT_PROFILE,
                p.file.path.to_string_lossy(),
            );
            row.updated_at = updated;

            let edge_parent = hit.as_ref().and_then(|h| h.edge_parent.cloned());
            let has_edge = edge_parent.is_some();
            let parent = state.parent.clone().or(edge_parent);
            row.parent_id = parent
                .as_deref()
                .filter(|p| *p != session_id)
                .map(|p| prefixed_id(SOURCE, DEFAULT_PROFILE, p));

            row.model = state
                .model
                .clone()
                .or_else(|| db.and_then(|d| d.model.clone()));

            let model_usage = build_model_usage(state);
            let dropped = dropped_response_caches(state);
            if dropped > 0 {
                out.warnings.push(format!(
                    "Codex: cache counters of {dropped} response record(s) not covered by their \
                     input were dropped: {}",
                    p.file.path.display()
                ));
            }
            if let Some(ref total) = state.cumulative {
                row.input_tokens = total.input_tokens;
                row.output_tokens = total.output_tokens;
                row.cache_read_tokens = total.cache_read_tokens;
                row.cache_write_tokens = total.cache_write_tokens;
                row.reasoning_tokens = total.reasoning_tokens;
            } else if !state.responses.is_empty() {
                let summed = sum_response_usage(state);
                row.input_tokens = summed.input_tokens;
                row.output_tokens = summed.output_tokens;
                row.cache_read_tokens = summed.cache_read_tokens;
                row.cache_write_tokens = summed.cache_write_tokens;
                row.reasoning_tokens = summed.reasoning_tokens;
            }
            if let Some(ref req) = state.last_request {
                row.context_tokens = req.total_tokens;
            }
            row.context_limit = state.context_limit;

            if !model_usage.is_empty() {
                if model_usage.len() > 1 {
                    row.mixed_model = true;
                }
                row.model_usage = Some(model_usage);
            }

            let archived = rd.archived || db.is_some_and(|d| d.archived == Some(true));
            let (st, ev) = conservative_status(updated, ctx.now, false, state.completed);
            row.status = st;
            row.evidence = ev;

            let mut buckets = BTreeMap::new();
            if !state.responses.is_empty() {
                for entry in state.responses.values() {
                    if let Some(tok) = entry.usage.total_tokens {
                        add_bucket(&mut buckets, entry.first_seen, tok);
                    }
                }
            } else {
                buckets = state.event_buckets.clone();
            }
            row.usage_buckets = bucket_list(&buckets);
            row.rate_limit = state.rate_limit.clone();

            // Only a plain rollout can be held open by a running Codex; a cold `.zst` is a
            // finished, read-only representation (Codex never appends to it).
            if !p.file.compressed && !archived {
                let canon =
                    std::fs::canonicalize(&p.file.path).unwrap_or_else(|_| p.file.path.clone());
                if let Some(holder) = ctx.open_files.get(&canon).and_then(|hs| {
                    hs.iter()
                        .find(|h| h.comm.to_ascii_lowercase().contains("codex"))
                }) {
                    row.live = Some(true);
                    if state.running {
                        row.status = Status::Active;
                        row.evidence = format!(
                            "rollout open by {} (PID {}); turn running",
                            holder.comm, holder.pid
                        );
                    } else {
                        row.evidence.push_str(&format!(
                            "; rollout open by {} (PID {})",
                            holder.comm, holder.pid
                        ));
                    }
                }
            }

            apply_meta(
                &mut row,
                state,
                db,
                has_edge,
                &session_id,
                parent.as_deref(),
            );
            if archived {
                row.status = Status::Ended;
                row.evidence = "rollout archived by Codex (moved to archived_sessions)".to_string();
            }

            let meta = RowMeta {
                home: rd.home,
                rank: hit.as_ref().map_or(0, |h| h.version),
                key: p.file.path.to_string_lossy().into_owned(),
                has_rollout: true,
            };
            merge_row(&mut rows, session_id, row, meta);
        }

        // Threads that only exist in a state database (no readable rollout anywhere).
        for result in &dir_results {
            let Some(sel) = &result.selected else {
                continue;
            };
            let home = result.home;
            let mut ids: Vec<&String> = sel.snap.threads.keys().collect();
            ids.sort();
            for session_id in ids {
                if rollout_ids.contains(session_id) {
                    continue;
                }
                let db = &sel.snap.threads[session_id];
                let path = db_only_path(db, &sel.path, &roots);
                let mut row = Session::new(
                    prefixed_id(SOURCE, DEFAULT_PROFILE, session_id),
                    SOURCE,
                    DEFAULT_PROFILE,
                    path.to_string_lossy(),
                );
                row.updated_at = db.updated_at_ms.or(db.updated_at);
                let parent = sel.snap.parents.get(session_id).cloned();
                let has_edge = parent.is_some();
                row.parent_id = parent
                    .as_deref()
                    .filter(|p| *p != session_id.as_str())
                    .map(|p| prefixed_id(SOURCE, DEFAULT_PROFILE, p));
                row.model = db.model.clone();
                let (st, ev) = conservative_status(row.updated_at, ctx.now, false, false);
                row.status = st;
                row.evidence = format!("{ev}; state DB has no normalized token breakdown");
                apply_meta(
                    &mut row,
                    &CodexFileState::default(),
                    Some(db),
                    has_edge,
                    session_id,
                    parent.as_deref(),
                );
                if db.archived == Some(true) {
                    row.status = Status::Ended;
                    row.evidence = "thread archived by Codex (state database)".to_string();
                }
                let meta = RowMeta {
                    home,
                    rank: sel.version,
                    key: sel.path.to_string_lossy().into_owned(),
                    has_rollout: false,
                };
                merge_row(&mut rows, session_id.clone(), row, meta);
            }
        }

        let mut sessions: Vec<Session> = rows.into_values().map(|(row, _)| row).collect();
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

/// Display detail of a home for the Sources view (`~/.codex` for the default home; other
/// locations are shown by their path and redacted centrally).
fn detail_for(home: &HomeSpec) -> String {
    match home.origin {
        Origin::Default => "~/.codex".to_string(),
        _ => home.root.to_string_lossy().into_owned(),
    }
}

// ---------------------------------------------------------------------------------------------
// Duplicate threads across homes
// ---------------------------------------------------------------------------------------------

/// What decides between two rows of the same thread ID.
#[derive(Debug, Clone)]
struct RowMeta {
    home: usize,
    /// Version of the state database that backed the row (`0`: none) — "newer format wins".
    rank: u64,
    /// Path key (tie-break, smaller wins).
    key: String,
    has_rollout: bool,
}

/// Keep exactly one row per thread ID (aggregates are never summed). Two rollouts of the same
/// home keep the established "richer snapshot" rule; for everything else the order is: newer
/// database format, then newer `updated_at`, then the smaller path key.
fn merge_row(
    rows: &mut HashMap<String, (Session, RowMeta)>,
    id: String,
    row: Session,
    meta: RowMeta,
) {
    let replace = match rows.get(&id) {
        None => true,
        Some((existing, em)) => {
            if em.has_rollout && meta.has_rollout && em.home == meta.home {
                should_replace_codex(existing, &row)
            } else {
                meta.rank
                    .cmp(&em.rank)
                    .then_with(|| {
                        row.updated_at
                            .unwrap_or(0.0)
                            .total_cmp(&existing.updated_at.unwrap_or(0.0))
                    })
                    .then_with(|| em.key.cmp(&meta.key))
                    .is_gt()
            }
        }
    };
    if replace {
        rows.insert(id, (row, meta));
    }
}

fn should_replace_codex(existing: &Session, candidate: &Session) -> bool {
    match (existing.input_tokens, candidate.input_tokens) {
        (None, Some(_)) => true,
        (Some(_), None) => false,
        (Some(ei), Some(ci)) => {
            let e_tot = ei.saturating_add(existing.output_tokens.unwrap_or(0));
            let c_tot = ci.saturating_add(candidate.output_tokens.unwrap_or(0));
            if c_tot != e_tot {
                return c_tot > e_tot;
            }
            candidate.updated_at.unwrap_or(0.0) >= existing.updated_at.unwrap_or(0.0)
        }
        (None, None) => {
            let e_rep = existing.total_tokens_reported.unwrap_or(0);
            let c_rep = candidate.total_tokens_reported.unwrap_or(0);
            if c_rep != e_rep {
                return c_rep > e_rep;
            }
            candidate.updated_at.unwrap_or(0.0) >= existing.updated_at.unwrap_or(0.0)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Rollout files (`.jsonl` and cold `.jsonl.zst`)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RolloutFile {
    path: PathBuf,
    compressed: bool,
}

struct RolloutDir {
    home: usize,
    root: PathBuf,
    dir: PathBuf,
    archived: bool,
    origin: Origin,
    files: Vec<RolloutFile>,
}

struct Parsed {
    dir: usize,
    file: RolloutFile,
    state: CodexFileState,
    malformed: usize,
    warning: Option<String>,
    /// The file produced no state at all (limit exceeded, undecodable, rejected).
    skipped: bool,
}

/// `Some(compressed)` for a file name Codex uses for a finished or running rollout.
/// Temporary and lock files (`.tmp`, `.lock`, `rollout-compress-locked-*`, hidden names such
/// as the `.rollout-materialize-*` copy) are never rollouts.
fn rollout_kind(path: &Path) -> Option<bool> {
    let name = path.file_name()?.to_str()?;
    if name.starts_with('.') || name.starts_with("rollout-compress-locked-") {
        return None;
    }
    if name.ends_with(".jsonl.zst") {
        return name.starts_with("rollout-").then_some(true);
    }
    name.ends_with(".jsonl").then_some(false)
}

/// Rollout files below `dir`. If `X.jsonl` and `X.jsonl.zst` both exist, the plain file wins
/// (Codex readers prefer it; a compressed file is only a cold copy, upstream).
fn list_rollouts(root: &Path, dir: &Path) -> Vec<RolloutFile> {
    let found: Vec<(PathBuf, bool)> = walk_files(root, dir, None)
        .into_iter()
        .filter_map(|p| rollout_kind(&p).map(|c| (p, c)))
        .collect();
    let plain: HashSet<&PathBuf> = found
        .iter()
        .filter(|(_, compressed)| !compressed)
        .map(|(p, _)| p)
        .collect();
    let keep: Vec<RolloutFile> = found
        .iter()
        .filter(|(p, compressed)| !compressed || !plain.contains(&plain_sibling(p)))
        .map(|(p, compressed)| RolloutFile {
            path: p.clone(),
            compressed: *compressed,
        })
        .collect();
    keep
}

/// `X.jsonl` for `X.jsonl.zst`.
fn plain_sibling(compressed: &Path) -> PathBuf {
    let mut name = compressed.as_os_str().to_os_string();
    let mut text = name.to_string_lossy().into_owned();
    if text.ends_with(".zst") {
        text.truncate(text.len() - 4);
        name = text.into();
    }
    PathBuf::from(name)
}

/// `X.jsonl.zst` for `X.jsonl`.
fn compressed_sibling(plain: &Path) -> PathBuf {
    let mut name = plain.as_os_str().to_os_string();
    name.push(".zst");
    PathBuf::from(name)
}

fn parse_rollout(
    dir: usize,
    rd: &RolloutDir,
    file: &RolloutFile,
    cache: Option<&MetadataCache>,
) -> Parsed {
    let (state, malformed, warning, skipped) = if file.compressed {
        match read_zst_rollout(&rd.root, &file.path, cache, &ZST_LIMITS) {
            Ok((state, malformed)) => (state, malformed, None, false),
            Err(ZstSkip::Missing) => (CodexFileState::default(), 0, None, true),
            Err(ZstSkip::Skipped(w)) => (CodexFileState::default(), 0, Some(w), true),
        }
    } else {
        let res = read_jsonl_incremental(
            "codex",
            &rd.root,
            &file.path,
            cache,
            CodexFileState::default,
            codex_line_filter,
            consume_codex_line,
        );
        (
            res.state,
            res.malformed,
            res.io_warning.map(|w| format!("Codex {w}")),
            false,
        )
    };
    Parsed {
        dir,
        file: file.clone(),
        state,
        malformed,
        warning,
        skipped,
    }
}

/// Status of one `sessions`/`archived_sessions` folder. `UnknownFormat` only if
/// files exist, were read, and none carries a recognizable `session_meta` record.
fn rollout_store_report(rd: &RolloutDir, parsed: &[&Parsed], home: &Path) -> StoreReport {
    let recognized = parsed
        .iter()
        .any(|p| p.state.session_id.as_deref().is_some_and(|s| !s.is_empty()));
    let readable = parsed.iter().any(|p| !p.skipped && p.warning.is_none());
    let status = if rd.files.is_empty() {
        StoreStatus::RecognizedEmpty {
            format: "Codex rollout JSONL files".to_string(),
        }
    } else if recognized {
        StoreStatus::Recognized {
            format: "Codex rollout JSONL files".to_string(),
        }
    } else if readable {
        StoreStatus::UnknownFormat {
            expected: "Codex rollout files starting with a session_meta record".to_string(),
        }
    } else {
        StoreStatus::Unreadable {
            detail: "rollout files could not be read".to_string(),
        }
    };
    let report = StoreReport::new(&rd.dir, home, rd.origin.clone(), status);
    if rd.archived {
        report.with_note("archived sessions (finished)")
    } else {
        report
    }
}

// ---------------------------------------------------------------------------------------------
// zstd rollouts (read only, never rewritten)
// ---------------------------------------------------------------------------------------------

/// Why a cold rollout produced no state.
enum ZstSkip {
    /// The file vanished between listing and reading.
    Missing,
    /// Not read; the message carries no file content.
    Skipped(String),
}

#[derive(Debug)]
enum ZstError {
    /// Not a zstd stream (or an unsupported frame).
    NotZstd,
    /// More decoded data than allowed.
    TooLarge,
    /// Truncated or corrupt stream, or an I/O error.
    Corrupt,
    /// A frame's content checksum does not match its decoded content.
    Checksum,
}

/// Marker error for the decoded-size limit.
#[derive(Debug)]
struct LimitExceeded;

impl std::fmt::Display for LimitExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("decoded size limit exceeded")
    }
}

impl std::error::Error for LimitExceeded {}

/// Marker error for a frame whose stored content checksum differs from the decoded content.
#[derive(Debug)]
struct ChecksumMismatch;

impl std::fmt::Display for ChecksumMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("zstd content checksum mismatch")
    }
}

impl std::error::Error for ChecksumMismatch {}

/// Decoded content of **every** frame of a zstd stream, in order (RFC 8878 §3.1: a stream may
/// hold several concatenated frames; `ruzstd::StreamingDecoder` reads only the first one).
/// Each frame that carries a content checksum is verified once it is fully drained; skippable
/// frames are skipped; anything after a frame that is not a frame is an error (never silently
/// dropped). The shared decoded-size limit is enforced by the [`CapReader`] around it; each
/// frame's announced size is checked against it before decoding.
struct ZstFrames<R: BufRead> {
    source: R,
    decoder: ruzstd::decoding::FrameDecoder,
    decompressed_limit: u64,
    /// A frame is initialized and not yet fully drained.
    in_frame: bool,
}

impl<R: BufRead> ZstFrames<R> {
    /// Read the first frame header. Leading skippable frames (RFC 8878 §3.1.2, accepted by
    /// `zstd -t`) are skipped first; their payload counts against the compressed-size limit.
    /// A stream without a zstd frame after them (or a truncated skippable frame) is `NotZstd`.
    fn new(mut source: R, limits: &ZstLimits) -> Result<Self, ZstError> {
        use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
        let mut decoder = ruzstd::decoding::FrameDecoder::new();
        decoder.set_max_window_size(limits.window);
        let mut skipped: u64 = 0;
        loop {
            match decoder.init(&mut source) {
                Ok(()) => break,
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => {
                    skipped = skipped.saturating_add(u64::from(length));
                    if skipped > limits.compressed {
                        return Err(ZstError::TooLarge);
                    }
                    let n = std::io::copy(
                        &mut (&mut source).take(u64::from(length)),
                        &mut std::io::sink(),
                    )
                    .map_err(|_| ZstError::NotZstd)?;
                    if n != u64::from(length) {
                        return Err(ZstError::NotZstd);
                    }
                }
                Err(_) => return Err(ZstError::NotZstd),
            }
        }
        // A frame that announces more than the limit is refused before any block is decoded.
        if decoder.content_size() > limits.decompressed {
            return Err(ZstError::TooLarge);
        }
        Ok(Self {
            source,
            decoder,
            decompressed_limit: limits.decompressed,
            in_frame: true,
        })
    }

    /// Start the next frame. `Ok(false)` at the end of the stream.
    fn next_frame(&mut self) -> std::io::Result<bool> {
        use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
        loop {
            if self.source.fill_buf()?.is_empty() {
                return Ok(false);
            }
            match self.decoder.reset(&mut self.source) {
                Ok(()) => {
                    if self.decoder.content_size() > self.decompressed_limit {
                        return Err(std::io::Error::other(LimitExceeded));
                    }
                    return Ok(true);
                }
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => {
                    let skipped = std::io::copy(
                        &mut (&mut self.source).take(u64::from(length)),
                        &mut std::io::sink(),
                    )?;
                    if skipped != u64::from(length) {
                        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
                    }
                }
                Err(e) => return Err(std::io::Error::other(e)),
            }
        }
    }
}

impl<R: BufRead> Read for ZstFrames<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use ruzstd::decoding::BlockDecodingStrategy;
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if !self.in_frame {
                if !self.next_frame()? {
                    return Ok(0);
                }
                self.in_frame = true;
            }
            while self.decoder.can_collect() == 0 && !self.decoder.is_finished() {
                self.decoder
                    .decode_blocks(&mut self.source, BlockDecodingStrategy::UptoBlocks(1))
                    .map_err(std::io::Error::other)?;
            }
            let n = self.decoder.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            // The frame is finished and drained: verify its checksum, then go on.
            if let Some(stored) = self.decoder.get_checksum_from_data()
                && self.decoder.get_calculated_checksum() != Some(stored)
            {
                return Err(std::io::Error::other(ChecksumMismatch));
            }
            self.in_frame = false;
        }
    }
}

/// Reader that fails once more than `limit` bytes were read through it.
struct CapReader<R> {
    inner: R,
    read: u64,
    limit: u64,
}

impl<R: Read> Read for CapReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.read > self.limit {
            return Err(std::io::Error::other(LimitExceeded));
        }
        // Never hand out more than the budget (+1 byte to notice the overrun).
        let room = (self.limit - self.read).saturating_add(1);
        let want = buf.len().min(usize::try_from(room).unwrap_or(usize::MAX));
        let n = self.inner.read(&mut buf[..want])?;
        self.read += n as u64;
        if self.read > self.limit {
            return Err(std::io::Error::other(LimitExceeded));
        }
        Ok(n)
    }
}

fn is_limit_error(err: &std::io::Error) -> bool {
    err.get_ref()
        .is_some_and(|inner| inner.is::<LimitExceeded>())
}

fn is_checksum_error(err: &std::io::Error) -> bool {
    err.get_ref()
        .is_some_and(|inner| inner.is::<ChecksumMismatch>())
}

/// One line (including its `\n`) into `buf`; `Ok(None)` at EOF, `Ok(Some(true))` if the line
/// exceeded `cap` bytes (its content is dropped, the rest of the line is consumed).
fn read_line_capped<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<Option<bool>> {
    buf.clear();
    let mut oversized = false;
    let mut any = false;
    loop {
        let avail = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if avail.is_empty() {
            return Ok(any.then_some(oversized));
        }
        any = true;
        let (chunk, done) = match memchr::memchr(b'\n', avail) {
            Some(pos) => (pos + 1, true),
            None => (avail.len(), false),
        };
        if !oversized {
            if buf.len() + chunk <= cap {
                buf.extend_from_slice(&avail[..chunk]);
            } else {
                oversized = true;
                buf.clear();
            }
        }
        reader.consume(chunk);
        if done {
            return Ok(Some(oversized));
        }
    }
}

/// Decode the whole zstd stream of `reader` (every frame, checksums verified) line by line with
/// the same allowlist processing as a plain rollout.
fn decode_zst_lines<R: Read>(
    reader: R,
    limits: &ZstLimits,
) -> Result<(CodexFileState, usize), ZstError> {
    let source = BufReader::with_capacity(64 * 1024, reader);
    let decoder = ZstFrames::new(source, limits)?;
    let capped = CapReader {
        inner: decoder,
        read: 0,
        limit: limits.decompressed,
    };
    let mut lines = BufReader::with_capacity(64 * 1024, capped);
    let mut state = CodexFileState::default();
    let mut malformed = 0usize;
    let mut buf = Vec::with_capacity(8 * 1024);
    loop {
        match read_line_capped(&mut lines, &mut buf, limits.line) {
            Err(e) if is_limit_error(&e) => return Err(ZstError::TooLarge),
            Err(e) if is_checksum_error(&e) => return Err(ZstError::Checksum),
            Err(_) => return Err(ZstError::Corrupt),
            Ok(None) => break,
            Ok(Some(true)) => malformed += 1,
            Ok(Some(false)) => {
                let line = buf.trim_ascii();
                if !line.is_empty()
                    && codex_line_filter(line)
                    && consume_codex_line(&mut state, line).is_err()
                {
                    malformed += 1;
                }
                if buf.capacity() > 256 * 1024 {
                    buf.clear();
                    buf.shrink_to(8 * 1024);
                }
            }
        }
    }
    Ok((state, malformed))
}

/// Read one cold rollout (`rollout-*.jsonl.zst`). Admission first; the file is only ever
/// opened for reading, never rewritten or materialized. The whole file is cached by its
/// identity (size, mtime) — no incremental offset, since a `.zst` is never appended to.
fn read_zst_rollout(
    root: &Path,
    path: &Path,
    cache: Option<&MetadataCache>,
    limits: &ZstLimits,
) -> Result<(CodexFileState, usize), ZstSkip> {
    let admitted = match admit_file(root, path) {
        Ok(a) => a,
        Err(Rejection::Missing) => return Err(ZstSkip::Missing),
        Err(rejection) => {
            return Err(ZstSkip::Skipped(format!(
                "Codex compressed rollout not read ({rejection}): {}",
                path.display()
            )));
        }
    };
    if admitted.len() > limits.compressed {
        return Err(ZstSkip::Skipped(format!(
            "Codex compressed rollout exceeds the {} MiB size limit and was skipped: {}",
            limits.compressed / (1024 * 1024),
            path.display()
        )));
    }
    if let Some(c) = cache
        && let Some(state) = c.get_file_cached::<CodexFileState>("codex", path, admitted.metadata())
    {
        return Ok((state, 0));
    }
    let file = match admitted.open() {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ZstSkip::Missing),
        Err(_) => {
            return Err(ZstSkip::Skipped(format!(
                "Codex compressed rollout could not be opened: {}",
                path.display()
            )));
        }
    };
    // Compressed bytes are bounded as well, should the file grow after admission.
    let bounded = file.take(limits.compressed.saturating_add(1));
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decode_zst_lines(bounded, limits)
    }));
    match decoded {
        Ok(Ok((state, malformed))) => {
            if let Some(c) = cache {
                c.put_file_cached("codex", path, admitted.metadata(), &state);
            }
            Ok((state, malformed))
        }
        Ok(Err(ZstError::TooLarge)) => Err(ZstSkip::Skipped(format!(
            "Codex compressed rollout exceeds the {} MiB decoded size limit and was skipped: {}",
            limits.decompressed / (1024 * 1024),
            path.display()
        ))),
        Ok(Err(ZstError::NotZstd)) => Err(ZstSkip::Skipped(format!(
            "Codex compressed rollout is not a readable zstd stream and was skipped: {}",
            path.display()
        ))),
        Ok(Err(ZstError::Checksum)) => Err(ZstSkip::Skipped(format!(
            "Codex compressed rollout failed its zstd content checksum (corrupt) and was skipped: {}",
            path.display()
        ))),
        Ok(Err(ZstError::Corrupt)) | Err(_) => Err(ZstSkip::Skipped(format!(
            "Codex compressed rollout is truncated or corrupt and was skipped: {}",
            path.display()
        ))),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct CodexUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    #[serde(default)]
    reasoning_tokens: Option<u64>,
    total_tokens: Option<u64>,
}

impl CodexUsage {
    fn size(&self) -> u64 {
        self.total_tokens.unwrap_or_else(|| {
            self.input_tokens
                .unwrap_or(0)
                .saturating_add(self.output_tokens.unwrap_or(0))
        })
    }

    fn is_complete(&self) -> bool {
        self.input_tokens.is_some() && self.output_tokens.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ResponseEntry {
    model: Option<String>,
    usage: CodexUsage,
    first_seen: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct CodexFileState {
    session_id: Option<String>,
    root: Option<String>,
    parent: Option<String>,
    agent_name: Option<String>,
    agent_role: Option<String>,
    thread_source: Option<String>,
    spawned: bool,
    cwd: Option<String>,
    client_version: Option<String>,
    started_at: Option<f64>,
    model: Option<String>,
    models_by_turn: HashMap<String, String>,
    context_limit: Option<u64>,
    updated_at: Option<f64>,
    completed: bool,
    running: bool,
    rate_limit: Option<RateLimit>,
    last_request: Option<CodexUsage>,
    cumulative: Option<CodexUsage>,
    responses: HashMap<String, ResponseEntry>,
    #[serde(default)]
    event_buckets: BTreeMap<i64, u64>,
    #[serde(default)]
    event_max_total: u64,
}

/// Fast byte-level pre-filter: skip response_item/message payload lines without running JSON parser.
fn codex_line_filter(line: &[u8]) -> bool {
    contains_bytes(line, b"\"session_meta\"")
        || contains_bytes(line, b"\"turn_context\"")
        || contains_bytes(line, b"\"event_msg\"")
        || contains_bytes(line, b"\"token_usage_record\"")
}

// Strict typed allowlist structs — prompt/message content fields are physically omitted!
#[derive(Deserialize)]
struct RawCodexLine {
    #[serde(default)]
    timestamp: Option<RawTimestamp>,
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    payload: Option<RawCodexPayload>,
}

#[derive(Deserialize)]
struct RawCodexPayload {
    // session_meta fields
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    parent_thread_id: Option<String>,
    #[serde(default)]
    thread_source: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    cli_version: Option<String>,
    #[serde(default)]
    source: Option<RawSourceField>,

    // turn_context / event_msg / token_usage_record fields
    #[serde(default)]
    turn_id: Option<String>,
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    response_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    model_context_window: Option<u64>,
    #[serde(rename = "type", default)]
    event_type: Option<String>,
    #[serde(default)]
    completed_at: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    rate_limits: Option<RawRateLimits>,
    #[serde(default)]
    info: Option<RawTokenCountInfo>,
    #[serde(default)]
    usage: Option<RawCodexUsage>,
    #[serde(default)]
    turn_token_usage: Option<RawCodexUsage>,
    #[serde(default)]
    thread_token_usage: Option<RawCodexUsage>,
}

#[derive(Deserialize)]
struct RawTokenCountInfo {
    #[serde(default)]
    total_token_usage: Option<RawCodexUsage>,
    #[serde(default)]
    last_token_usage: Option<RawCodexUsage>,
    #[serde(default)]
    model_context_window: Option<u64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawSourceField {
    Obj {
        #[serde(default)]
        subagent: Option<RawSubagent>,
    },
    Other(#[allow(dead_code)] serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct RawSubagent {
    #[serde(default)]
    thread_spawn: Option<RawThreadSpawn>,
}

#[derive(Deserialize)]
struct RawThreadSpawn {
    #[serde(default)]
    parent_thread_id: Option<String>,
    #[serde(default)]
    agent_nickname: Option<String>,
    #[serde(default)]
    agent_role: Option<String>,
}

#[derive(Deserialize)]
struct RawRateLimits {
    #[serde(default)]
    primary: Option<RawRateLimitPrimary>,
    #[serde(default)]
    plan_type: Option<String>,
}

#[derive(Deserialize)]
struct RawRateLimitPrimary {
    #[serde(default)]
    used_percent: Option<f64>,
    #[serde(default)]
    window_minutes: Option<u64>,
    #[serde(default)]
    resets_at: Option<f64>,
}

#[derive(Deserialize)]
struct RawCodexUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    cached_input_tokens: Option<u64>,
    #[serde(default)]
    cache_write_input_tokens: Option<u64>,
    #[serde(default)]
    reasoning_output_tokens: Option<u64>,
    #[serde(default)]
    total_tokens: Option<u64>,
}

impl RawCodexUsage {
    fn into_usage(self) -> Option<CodexUsage> {
        if self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.cached_input_tokens.is_none()
            && self.cache_write_input_tokens.is_none()
            && self.reasoning_output_tokens.is_none()
            && self.total_tokens.is_none()
        {
            return None;
        }
        let total_tokens = self
            .total_tokens
            .or_else(|| Some(self.input_tokens?.saturating_add(self.output_tokens?)));
        Some(CodexUsage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cached_input_tokens,
            cache_write_tokens: self.cache_write_input_tokens,
            reasoning_tokens: self.reasoning_output_tokens,
            total_tokens,
        })
    }
}

fn update_cumulative(state: &mut CodexFileState, cumulative: CodexUsage) {
    let replace = match state.cumulative {
        None => true,
        Some(ref old) => {
            (cumulative.is_complete(), cumulative.size()) >= (old.is_complete(), old.size())
        }
    };
    if replace {
        state.cumulative = Some(cumulative);
    }
}

fn consume_codex_line(state: &mut CodexFileState, bytes: &[u8]) -> Result<(), ()> {
    let Ok(item) = serde_json::from_slice::<RawCodexLine>(bytes) else {
        return Err(());
    };
    let at = parse_raw_timestamp(item.timestamp.as_ref());
    if let Some(ts) = at {
        state.updated_at = Some(state.updated_at.map_or(ts, |u| u.max(ts)));
    }
    let Some(kind) = item.kind.as_deref() else {
        return Ok(());
    };
    let Some(payload) = item.payload else {
        return Ok(());
    };

    match kind {
        "session_meta" => {
            if state.session_id.is_some() {
                return Ok(());
            }
            state.session_id = payload
                .id
                .filter(|s| !s.is_empty())
                .or_else(|| payload.session_id.clone().filter(|s| !s.is_empty()));
            state.root = payload.session_id.filter(|s| !s.is_empty());
            if let Some(p) = payload.parent_thread_id.filter(|s| !s.is_empty()) {
                state.parent = Some(p);
            }
            if let Some(s) = payload.thread_source.filter(|s| !s.is_empty()) {
                state.thread_source = Some(s);
            }
            if let Some(c) = payload.cwd.filter(|s| !s.is_empty()) {
                state.cwd = Some(c);
            }
            if let Some(v) = payload.cli_version.filter(|s| !s.is_empty()) {
                state.client_version = Some(v);
            }
            if let Some(ts) = at {
                state.started_at = Some(state.started_at.map_or(ts, |s| s.min(ts)));
            }
            if let Some(RawSourceField::Obj {
                subagent:
                    Some(RawSubagent {
                        thread_spawn: Some(spawn),
                    }),
            }) = payload.source
            {
                state.spawned = true;
                if let Some(p) = spawn.parent_thread_id.filter(|s| !s.is_empty()) {
                    state.parent = Some(p);
                }
                if let Some(n) = spawn.agent_nickname.filter(|s| !s.is_empty()) {
                    state.agent_name = Some(n);
                }
                if let Some(r) = spawn.agent_role.filter(|s| !s.is_empty()) {
                    state.agent_role = Some(r);
                }
            }
        }
        "turn_context" => {
            if let Some(model) = payload.model.filter(|s| !s.is_empty()) {
                if let Some(turn) = payload.turn_id.filter(|s| !s.is_empty()) {
                    state.models_by_turn.insert(turn, model.clone());
                }
                state.model = Some(model);
            }
            if let Some(lim) = payload.model_context_window.filter(|&n| n > 0) {
                state.context_limit = Some(lim);
            }
        }
        "event_msg" => {
            let ev = payload.event_type.as_deref().unwrap_or("");
            if matches!(
                ev,
                "task_complete" | "turn_completed" | "agent_turn_completed"
            ) || payload.completed_at.is_some()
            {
                state.completed = true;
                state.running = false;
            }
            if matches!(ev, "task_started" | "agent_turn_started" | "user_message") {
                state.completed = false;
                state.running = true;
            }
            if ev == "token_count" {
                if let Some(rl) = payload.rate_limits
                    && let Some(p) = rl.primary
                    && let Some(used) = p.used_percent.filter(|f| f.is_finite())
                {
                    state.rate_limit = Some(RateLimit {
                        used_percent: used,
                        window_minutes: p.window_minutes,
                        resets_at: p.resets_at.filter(|f| f.is_finite()),
                        plan: rl.plan_type.filter(|s| !s.is_empty()),
                    });
                }
                if let Some(info) = payload.info {
                    if let Some(lim) = info.model_context_window.filter(|&n| n > 0) {
                        state.context_limit = Some(lim);
                    }
                    if let Some(last) = info.last_token_usage.and_then(RawCodexUsage::into_usage) {
                        state.last_request = Some(last);
                    }
                    if let Some(total) = info.total_token_usage.and_then(RawCodexUsage::into_usage)
                    {
                        let size = total.size();
                        if size > state.event_max_total {
                            let delta = size.saturating_sub(state.event_max_total);
                            add_bucket(&mut state.event_buckets, at.or(state.updated_at), delta);
                            state.event_max_total = size;
                        }
                        update_cumulative(state, total);
                    }
                }
            }
            if let Some(lim) = payload.model_context_window.filter(|&n| n > 0) {
                state.context_limit = Some(lim);
            }
        }
        "token_usage_record" => {
            if let (Some(thread), Some(sid)) =
                (payload.thread_id.as_deref(), state.session_id.as_deref())
                && thread != sid
            {
                return Ok(());
            }
            let model = payload
                .turn_id
                .as_deref()
                .and_then(|t| state.models_by_turn.get(t).cloned())
                .or_else(|| state.model.clone());

            let req = payload
                .usage
                .or(payload.turn_token_usage)
                .and_then(RawCodexUsage::into_usage);
            let cum = payload
                .thread_token_usage
                .and_then(RawCodexUsage::into_usage);

            if let Some(request) = req {
                state.last_request = Some(request.clone());
                if let Some(resp_id) = payload
                    .response_id
                    .filter(|s| !s.is_empty())
                    .or_else(|| payload.turn_id.filter(|s| !s.is_empty()))
                {
                    let first_seen = state
                        .responses
                        .get(&resp_id)
                        .and_then(|e| e.first_seen)
                        .or(at);
                    state.responses.insert(
                        resp_id,
                        ResponseEntry {
                            model,
                            usage: request,
                            first_seen,
                        },
                    );
                }
            }
            if let Some(cumulative) = cum {
                update_cumulative(state, cumulative);
            }
        }
        _ => {}
    }

    Ok(())
}

/// The cache counters of one response record that may be summed:
/// `None` when the record's input does not cover them (`common::checked_record_cache`).
fn checked_response_cache(usage: &CodexUsage) -> CheckedCache {
    checked_record_cache(
        usage.input_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens,
    )
}

/// Response records whose cache counters were dropped (one warning per rollout file).
fn dropped_response_caches(state: &CodexFileState) -> usize {
    state
        .responses
        .values()
        .filter(|e| checked_response_cache(&e.usage).dropped)
        .count()
}

fn sum_response_usage(state: &CodexFileState) -> CodexUsage {
    let mut input: Option<u64> = Some(0);
    let mut output: Option<u64> = Some(0);
    let mut cache_read: Option<u64> = Some(0);
    let mut cache_write: Option<u64> = Some(0);
    let mut reasoning: Option<u64> = None;

    for entry in state.responses.values() {
        let cache = checked_response_cache(&entry.usage);
        input = match (input, entry.usage.input_tokens) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            _ => None,
        };
        output = match (output, entry.usage.output_tokens) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            _ => None,
        };
        cache_read = match (cache_read, cache.cache_read) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            _ => None,
        };
        cache_write = match (cache_write, cache.cache_write) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            _ => None,
        };
        if let Some(r) = entry.usage.reasoning_tokens {
            reasoning = Some(reasoning.unwrap_or(0).saturating_add(r));
        }
    }

    let total_tokens = match (input, output) {
        (Some(i), Some(o)) => Some(i.saturating_add(o)),
        _ => None,
    };

    CodexUsage {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        reasoning_tokens: reasoning,
        total_tokens,
    }
}

fn build_model_usage(state: &CodexFileState) -> Vec<ModelUsage> {
    let mut grouped: BTreeMap<String, ([Option<u64>; 4], Option<u64>)> = BTreeMap::new();
    for entry in state.responses.values() {
        let name = entry
            .model
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown")
            .to_string();
        let (acc, reasoning) = grouped
            .entry(name)
            .or_insert(([Some(0), Some(0), Some(0), Some(0)], None));
        let cache = checked_response_cache(&entry.usage);
        let vals = [
            entry.usage.input_tokens,
            entry.usage.output_tokens,
            cache.cache_read,
            cache.cache_write,
        ];
        for i in 0..4 {
            acc[i] = match (acc[i], vals[i]) {
                (Some(a), Some(b)) => Some(a.saturating_add(b)),
                _ => None,
            };
        }
        if let Some(r) = entry.usage.reasoning_tokens {
            *reasoning = Some(reasoning.unwrap_or(0).saturating_add(r));
        }
    }
    grouped
        .into_iter()
        .map(|(model, (vals, reasoning_tokens))| ModelUsage {
            model,
            input_tokens: vals[0],
            output_tokens: vals[1],
            cache_read_tokens: vals[2],
            cache_write_tokens: vals[3],
            reasoning_tokens,
            ..ModelUsage::default()
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// State databases (`state_<N>.sqlite`)
// ---------------------------------------------------------------------------------------------

#[derive(Default, Clone)]
struct CodexDbRow {
    updated_at: Option<f64>,
    updated_at_ms: Option<f64>,
    created_at: Option<f64>,
    created_at_ms: Option<f64>,
    model: Option<String>,
    archived: Option<bool>,
    tokens_used: Option<u64>,
    rollout_path: Option<String>,
    name: Option<String>,
    cwd: Option<String>,
    git_branch: Option<String>,
    thread_source: Option<String>,
    agent_nickname: Option<String>,
    agent_role: Option<String>,
    reasoning_effort: Option<String>,
    cli_version: Option<String>,
}

#[derive(Default)]
struct CodexDbSnapshot {
    threads: HashMap<String, CodexDbRow>,
    parents: HashMap<String, String>,
    warnings: Vec<String>,
}

/// Outcome of reading one `state_<N>.sqlite`.
#[derive(Clone)]
enum StateDb {
    /// A readable `threads` table.
    Threads(Arc<CodexDbSnapshot>),
    /// A SQLite database, but without the required `threads` columns.
    Incompatible,
    /// SQLite reports that the file is not a database.
    NotDatabase,
    /// I/O error, corruption or lock; the text carries no path.
    Unreadable(&'static str),
    /// Refused by the admission rules; a fixed text without a path.
    Rejected(&'static str),
}

struct CachedCodexDb {
    sig: DbSignature,
    state: StateDb,
}

fn codex_db_cache() -> &'static Mutex<HashMap<PathBuf, CachedCodexDb>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedCodexDb>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

struct SelectedDb {
    version: u64,
    path: PathBuf,
    snap: Arc<CodexDbSnapshot>,
}

struct DirResult {
    home: usize,
    selected: Option<SelectedDb>,
    reports: Vec<StoreReport>,
    warnings: Vec<String>,
}

/// Parse `state_<N>.sqlite` (N: positive decimal without leading zeros).
fn state_db_version(name: &str) -> Option<u64> {
    let digits = name.strip_prefix("state_")?.strip_suffix(".sqlite")?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Highest `state_<N>.sqlite` version probed by name above the listed (or compiled-in) one,
/// so a newer database that `list_dir` skips (a link or a special file) is still found and
/// refused visibly instead of being passed over for an older file.
const STATE_DB_PROBE_ABOVE: u64 = 8;
/// Most names probed per directory (bounds the stat calls for absurd version numbers).
const STATE_DB_PROBE_MAX: u64 = 64;

/// The `state_<N>.sqlite` candidates of a directory, highest version first: every plain file
/// `list_dir` returns, plus every name probed (`lstat` only, through admission) that exists as
/// something else (link, special file) — those are refused later with a visible reason.
fn state_db_files(dir: &Path) -> Vec<(u64, PathBuf)> {
    // A directory that cannot be listed is still probed by name (as the compiled-in version
    // always was), so a refused database there keeps a visible reason.
    let entries = list_dir(dir, dir).unwrap_or_default();
    let mut files: Vec<(u64, PathBuf)> = entries
        .into_iter()
        .filter(|(_, kind)| *kind == EntryKind::File)
        .filter_map(|(path, _)| {
            let version = state_db_version(path.file_name()?.to_str()?)?;
            Some((version, path))
        })
        .collect();
    let top = files
        .iter()
        .map(|(v, _)| *v)
        .max()
        .unwrap_or(0)
        .max(KNOWN_STATE_DB_VERSION)
        .saturating_add(STATE_DB_PROBE_ABOVE);
    let lowest = top.saturating_sub(STATE_DB_PROBE_MAX - 1).max(1);
    for version in lowest..=top {
        if files.iter().any(|(v, _)| *v == version) {
            continue;
        }
        let path = dir.join(format!("state_{version}.sqlite"));
        if !matches!(admit_sqlite(dir, &path), Err(Rejection::Missing)) {
            files.push((version, path));
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    files
}

/// `true` if the directory holds a state database candidate: a `state_<N>.sqlite` plain file,
/// or a probed name as a link or special file (refused later with a visible reason).
fn has_state_db(dir: &Path) -> bool {
    !state_db_files(dir).is_empty()
}

/// Select the state database of one store directory: the highest version with the required
/// `threads` columns. Newer files that are not recognized are reported (`UnknownFormat`, one
/// warning each) and skipped; an older compatible file is used as the visible fallback. A
/// newer file that is merely unreadable or refused is reported and not replaced by an older
/// one (stale data would look current).
fn read_db_dir(spec: &DbDirSpec, home: &Path) -> DirResult {
    let mut res = DirResult {
        home: spec.home,
        selected: None,
        reports: Vec::new(),
        warnings: Vec::new(),
    };
    // Links and special files with a `state_<N>.sqlite` name are part of the candidates, so
    // a refused newer file stops the selection instead of being ignored.
    let versions = state_db_files(&spec.dir);

    let mut newer_unrecognized: Option<u64> = None;
    for (version, path) in versions {
        let mut warnings = Vec::new();
        match read_state_db(&spec.dir, &path, &mut warnings) {
            StateDb::Threads(snap) => {
                let format = format!("Codex state_{version}.sqlite (threads table)");
                let status = if snap.threads.is_empty() {
                    StoreStatus::RecognizedEmpty { format }
                } else {
                    StoreStatus::Recognized { format }
                };
                let mut report = StoreReport::new(&path, home, spec.origin.clone(), status);
                if let Some(newer) = newer_unrecognized {
                    report = report.with_note(format!(
                        "newer state_{newer}.sqlite is not recognized; this older version is used"
                    ));
                }
                res.reports.push(report);
                res.warnings.extend(warnings);
                res.selected = Some(SelectedDb {
                    version,
                    path,
                    snap,
                });
                break;
            }
            StateDb::Incompatible | StateDb::NotDatabase => {
                let report = StoreReport::new(
                    &path,
                    home,
                    spec.origin.clone(),
                    StoreStatus::UnknownFormat {
                        expected: EXPECTED_STATE_DB.to_string(),
                    },
                );
                res.warnings
                    .push(unknown_format_warning(SOURCE, &report, EXPECTED_STATE_DB));
                res.reports.push(report);
                newer_unrecognized.get_or_insert(version);
            }
            StateDb::Unreadable(detail) => {
                res.warnings.push(format!(
                    "Codex state database not read ({detail}): {}",
                    path.display()
                ));
                res.reports.push(StoreReport::new(
                    &path,
                    home,
                    spec.origin.clone(),
                    StoreStatus::Unreadable {
                        detail: detail.to_string(),
                    },
                ));
                break;
            }
            StateDb::Rejected(reason) => {
                res.warnings.push(format!(
                    "Codex state database not read ({reason}): {}",
                    path.display()
                ));
                res.reports.push(StoreReport::new(
                    &path,
                    home,
                    spec.origin.clone(),
                    StoreStatus::Rejected {
                        reason: reason.to_string(),
                    },
                ));
                break;
            }
        }
    }
    res
}

/// A found thread together with the database it came from.
struct DbHit<'a> {
    row: &'a CodexDbRow,
    version: u64,
    edge_parent: Option<&'a String>,
}

/// Lookup of thread rows across the selected state databases of all directories.
struct DbLookup<'a> {
    dirs: &'a [DirResult],
    home_dirs: &'a HashMap<usize, Vec<usize>>,
}

impl<'a> DbLookup<'a> {
    fn hit(&self, dir: usize, id: &str) -> Option<DbHit<'a>> {
        let sel = self.dirs[dir].selected.as_ref()?;
        let row = sel.snap.threads.get(id)?;
        Some(DbHit {
            row,
            version: sel.version,
            edge_parent: sel.snap.parents.get(id),
        })
    }

    /// The row of thread `id`: first from the store directories of the thread's own home
    /// (`CODEX_SQLITE_HOME` before the home itself), else the best row of any directory
    /// (newer database version, then newer `updated_at`, then the smaller path).
    fn find(&self, home: usize, id: &str) -> Option<DbHit<'a>> {
        if let Some(own) = self.home_dirs.get(&home) {
            for &dir in own {
                if let Some(hit) = self.hit(dir, id) {
                    return Some(hit);
                }
            }
        }
        let mut best: Option<(usize, DbHit<'a>)> = None;
        for dir in 0..self.dirs.len() {
            let Some(hit) = self.hit(dir, id) else {
                continue;
            };
            let better = best.as_ref().is_none_or(|(bd, b)| {
                hit.version
                    .cmp(&b.version)
                    .then_with(|| {
                        row_updated(hit.row)
                            .unwrap_or(0.0)
                            .total_cmp(&row_updated(b.row).unwrap_or(0.0))
                    })
                    .then_with(|| self.path_of(*bd).cmp(&self.path_of(dir)))
                    .is_gt()
            });
            if better {
                best = Some((dir, hit));
            }
        }
        best.map(|(_, hit)| hit)
    }

    fn path_of(&self, dir: usize) -> Option<&Path> {
        self.dirs[dir].selected.as_ref().map(|s| s.path.as_path())
    }
}

fn row_updated(row: &CodexDbRow) -> Option<f64> {
    row.updated_at_ms.or(row.updated_at)
}

/// The path shown for a thread that only exists in a state database: the rollout path the
/// database names, resolved to the existing `.jsonl` or `.jsonl.zst` file when it lies in one
/// of the scanned homes (admitted, never opened here); otherwise the path as recorded; if the
/// database names none, the actual state database file (the version that was read).
fn db_only_path(db: &CodexDbRow, db_path: &Path, roots: &[PathBuf]) -> PathBuf {
    let Some(recorded) = db.rollout_path.as_deref().map(PathBuf::from) else {
        return db_path.to_path_buf();
    };
    let sibling = match rollout_kind(&recorded) {
        Some(true) => plain_sibling(&recorded),
        Some(false) => compressed_sibling(&recorded),
        None => recorded.clone(),
    };
    for root in roots {
        if recorded.starts_with(root) {
            for candidate in [&recorded, &sibling] {
                if admit_file(root, candidate).is_ok() {
                    return candidate.clone();
                }
            }
        }
    }
    recorded
}

/// What `threads` must offer: an `id` and a timestamp to order and date the thread.
fn schema_is_usable(cols: &HashSet<String>) -> bool {
    cols.contains("id") && (cols.contains("updated_at") || cols.contains("updated_at_ms"))
}

fn is_refusal(message: &str) -> bool {
    message.contains("refus")
        || message.contains("cannot be resolved")
        || message.contains("immutably")
}

/// Map an SQLite error to a store state; the texts are fixed and never contain paths or text
/// of the SQLite message (an admission refusal comes from `admit::sqlite_open_refusal`).
fn classify_sqlite_error(err: &rusqlite::Error, fallback: &'static str) -> StateDb {
    use rusqlite::ErrorCode;
    if let Some(refusal) = sqlite_open_refusal(err).filter(|r| is_refusal(r)) {
        return StateDb::Rejected(refusal);
    }
    match err {
        rusqlite::Error::SqliteFailure(e, _) => match e.code {
            ErrorCode::NotADatabase => StateDb::NotDatabase,
            ErrorCode::DatabaseCorrupt => StateDb::Unreadable("database is corrupt"),
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => {
                StateDb::Unreadable("database is locked")
            }
            _ => StateDb::Unreadable(fallback),
        },
        _ => StateDb::Unreadable(fallback),
    }
}

/// Remember a result for as long as the database and its sidecars are unchanged.
fn finish_state_db(
    root: &Path,
    db_path: &Path,
    sig_before: DbSignature,
    state: StateDb,
) -> StateDb {
    if let Ok(sig_after) = db_signature(root, db_path)
        && sig_after == sig_before
    {
        let mut guard = codex_db_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(
            db_path.to_path_buf(),
            CachedCodexDb {
                sig: sig_after,
                state: state.clone(),
            },
        );
    }
    state
}

fn read_state_db(root: &Path, db_path: &Path, warnings: &mut Vec<String>) -> StateDb {
    let sig_before = match db_signature(root, db_path) {
        Ok(sig) => sig,
        Err(rejection) => return StateDb::Rejected(rejection.reason()),
    };
    {
        let guard = codex_db_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = guard.get(db_path)
            && cached.sig == sig_before
        {
            if let StateDb::Threads(snap) = &cached.state {
                warnings.extend(snap.warnings.iter().cloned());
            }
            return cached.state.clone();
        }
    }

    let conn = match open_sqlite_readonly(root, db_path) {
        Ok(c) => c,
        Err(exc) => {
            let state = classify_sqlite_error(&exc, "database could not be opened");
            return match state {
                StateDb::NotDatabase => finish_state_db(root, db_path, sig_before, state),
                other => other,
            };
        }
    };

    // Presence of `threads` and of the optional `thread_spawn_edges` table is resolved like
    // SQLite resolves names (case-insensitive, `admit::schema_object`); a view or virtual table
    // under either name is an unknown format and is never queried.
    let has_threads = match schema_object(&conn, "threads") {
        Ok(SchemaObject::Table) => true,
        Ok(SchemaObject::Absent) => false,
        Ok(SchemaObject::Other) => {
            return finish_state_db(root, db_path, sig_before, StateDb::Incompatible);
        }
        Err(exc) => {
            return match classify_sqlite_error(&exc, "database schema unreadable") {
                StateDb::NotDatabase => {
                    finish_state_db(root, db_path, sig_before, StateDb::NotDatabase)
                }
                other => other,
            };
        }
    };
    let has_edges = match schema_object(&conn, "thread_spawn_edges") {
        Ok(SchemaObject::Table) => true,
        Ok(SchemaObject::Absent) => false,
        Ok(SchemaObject::Other) => {
            return finish_state_db(root, db_path, sig_before, StateDb::Incompatible);
        }
        Err(exc) => {
            return match classify_sqlite_error(&exc, "database schema unreadable") {
                StateDb::NotDatabase => {
                    finish_state_db(root, db_path, sig_before, StateDb::NotDatabase)
                }
                other => other,
            };
        }
    };

    if !has_threads {
        return finish_state_db(root, db_path, sig_before, StateDb::Incompatible);
    }
    let cols: HashSet<String> = match conn.prepare("PRAGMA table_info(threads)") {
        Ok(mut stmt) => match stmt.query_map([], |r| r.get::<_, String>(1)) {
            Ok(it) => it.flatten().collect(),
            Err(exc) => {
                return match classify_sqlite_error(&exc, "threads table schema unreadable") {
                    StateDb::NotDatabase => {
                        finish_state_db(root, db_path, sig_before, StateDb::NotDatabase)
                    }
                    other => other,
                };
            }
        },
        Err(exc) => {
            return match classify_sqlite_error(&exc, "threads table schema unavailable") {
                StateDb::NotDatabase => {
                    finish_state_db(root, db_path, sig_before, StateDb::NotDatabase)
                }
                other => other,
            };
        }
    };
    if !schema_is_usable(&cols) {
        return finish_state_db(root, db_path, sig_before, StateDb::Incompatible);
    }

    let mut snap = CodexDbSnapshot::default();
    let projection = DB_COLUMNS
        .iter()
        .map(|&c| {
            if cols.contains(c) {
                c.to_string()
            } else {
                format!("NULL AS {c}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");

    let order_cols: Vec<&str> = ["updated_at_ms", "updated_at", "created_at_ms", "created_at"]
        .into_iter()
        .filter(|c| cols.contains(*c))
        .collect();
    let order_sql = if order_cols.is_empty() {
        "1".to_string()
    } else {
        format!("COALESCE({}, 0) DESC", order_cols.join(", "))
    };
    let sql = format!("SELECT {projection} FROM threads ORDER BY {order_sql} LIMIT ?1");

    match conn.prepare(&sql) {
        Ok(mut stmt) => match stmt.query([MAX_DB_THREADS as i64]) {
            Ok(mut rows) => {
                let mut count = 0usize;
                loop {
                    match rows.next() {
                        Ok(Some(r)) => {
                            count += 1;
                            let Some(id) = db_str(r, 0) else { continue };
                            snap.threads.insert(
                                id,
                                CodexDbRow {
                                    updated_at: db_epoch(r, 1),
                                    updated_at_ms: db_epoch(r, 2),
                                    created_at: db_epoch(r, 3),
                                    created_at_ms: db_epoch(r, 4),
                                    model: db_str(r, 5),
                                    archived: db_bool(r, 6),
                                    tokens_used: db_u64(r, 7),
                                    rollout_path: db_str(r, 8),
                                    name: db_str(r, 9),
                                    cwd: db_str(r, 10),
                                    git_branch: db_str(r, 11),
                                    thread_source: db_str(r, 12),
                                    agent_nickname: db_str(r, 13),
                                    agent_role: db_str(r, 14),
                                    reasoning_effort: db_str(r, 15),
                                    cli_version: db_str(r, 16),
                                },
                            );
                        }
                        Ok(None) => break,
                        Err(exc) => {
                            snap.warnings.push(format!(
                                "Codex threads query interrupted: {}",
                                sqlite_error_category(&exc)
                            ));
                            break;
                        }
                    }
                }
                if count == MAX_DB_THREADS {
                    snap.warnings.push(format!(
                        "Codex state database limited to {MAX_DB_THREADS} newest threads"
                    ));
                }
            }
            Err(exc) => {
                warnings.push(format!(
                    "Codex threads query failed: {}",
                    sqlite_error_category(&exc)
                ));
                return StateDb::Unreadable("threads table could not be queried");
            }
        },
        Err(exc) => {
            warnings.push(format!(
                "Codex threads prepare failed: {}",
                sqlite_error_category(&exc)
            ));
            return StateDb::Unreadable("threads table could not be queried");
        }
    }

    if has_edges {
        match conn.prepare("SELECT parent_thread_id, child_thread_id FROM thread_spawn_edges") {
            Ok(mut stmt) => match stmt.query([]) {
                Ok(mut rows) => {
                    while let Ok(Some(r)) = rows.next() {
                        if let (Some(p), Some(c)) = (db_str(r, 0), db_str(r, 1)) {
                            snap.parents.insert(c, p);
                        }
                    }
                }
                Err(exc) => snap.warnings.push(format!(
                    "Codex spawn-edges query failed: {}",
                    sqlite_error_category(&exc)
                )),
            },
            Err(exc) => snap.warnings.push(format!(
                "Codex spawn-edges prepare failed: {}",
                sqlite_error_category(&exc)
            )),
        }
    }

    warnings.extend(snap.warnings.iter().cloned());
    finish_state_db(root, db_path, sig_before, StateDb::Threads(Arc::new(snap)))
}

fn db_str(r: &rusqlite::Row<'_>, idx: usize) -> Option<String> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Text(b) => std::str::from_utf8(b)
            .ok()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        _ => None,
    }
}

fn db_bool(r: &rusqlite::Row<'_>, idx: usize) -> Option<bool> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Integer(i) => Some(i != 0),
        _ => None,
    }
}

fn db_u64(r: &rusqlite::Row<'_>, idx: usize) -> Option<u64> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Integer(i) if i >= 0 => Some(i as u64),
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

fn apply_meta(
    row: &mut Session,
    state: &CodexFileState,
    db: Option<&CodexDbRow>,
    has_edge: bool,
    session_id: &str,
    parent: Option<&str>,
) {
    let source_kind = state
        .thread_source
        .clone()
        .or_else(|| db.and_then(|d| d.thread_source.clone()));
    row.channel = source_kind.clone();
    row.agent_name = state
        .agent_name
        .clone()
        .or_else(|| db.and_then(|d| d.agent_nickname.clone()));
    row.agent_type = state
        .agent_role
        .clone()
        .or_else(|| db.and_then(|d| d.agent_role.clone()));
    row.cwd = state.cwd.clone().or_else(|| db.and_then(|d| d.cwd.clone()));
    row.git_branch = db.and_then(|d| d.git_branch.clone());
    row.reasoning_effort = db.and_then(|d| d.reasoning_effort.clone());
    row.client_version = state
        .client_version
        .clone()
        .or_else(|| db.and_then(|d| d.cli_version.clone()));
    row.started_at = state
        .started_at
        .or_else(|| db.and_then(|d| d.created_at_ms.or(d.created_at)));
    row.title = db.and_then(|d| d.name.clone());
    row.root_id = state
        .root
        .as_deref()
        .filter(|r| *r != session_id)
        .map(|r| prefixed_id(SOURCE, DEFAULT_PROFILE, r));

    let spawned = state.spawned || has_edge;
    if parent.is_some_and(|p| p != session_id)
        && (source_kind.as_deref() == Some("subagent") || spawned)
    {
        row.relation = Some(Relation::Subagent);
    }

    if row.input_tokens.is_none()
        && let Some(reported) = db.and_then(|d| d.tokens_used).filter(|&n| n > 0)
    {
        row.total_tokens_reported = Some(reported);
    }
}

#[cfg(test)]
mod tests {
    //! SYNTHETIC unit tests for the pure parts and the decoder limits.
    use super::*;
    use crate::locations::HostOs;
    use ruzstd::encoding::{CompressionLevel, compress_to_vec};

    #[test]
    fn state_db_versions_are_plain_positive_decimals() {
        assert_eq!(state_db_version("state_5.sqlite"), Some(5));
        assert_eq!(state_db_version("state_10.sqlite"), Some(10));
        assert_eq!(state_db_version("state_123456.sqlite"), Some(123_456));
        for bad in [
            "state_.sqlite",
            "state_0.sqlite",
            "state_05.sqlite",
            "state_5.sqlite-wal",
            "state_5.sqlite.bak",
            "state_5.db",
            "state_x.sqlite",
            "state_-1.sqlite",
            "state_99999999999999999999999.sqlite",
            "logs_2.sqlite",
            "State_5.sqlite",
        ] {
            assert_eq!(state_db_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn rollout_names_follow_the_upstream_conventions() {
        let kind =
            |name: &str| rollout_kind(Path::new("/x/sessions/2026/12/10").join(name).as_path());
        assert_eq!(kind("rollout-2026-12-10T10-00-00-abc.jsonl"), Some(false));
        assert_eq!(
            kind("rollout-2026-12-10T10-00-00-abc.jsonl.zst"),
            Some(true)
        );
        assert_eq!(kind("legacy-name.jsonl"), Some(false));
        for ignored in [
            "rollout-a.jsonl.zst.tmp",
            "rollout-a.jsonl.lock",
            "rollout-compress-locked-1.jsonl.zst",
            "rollout-compress-locked-1.tmp",
            ".rollout-materialize-1.jsonl",
            "other.zst",
            "notes.txt",
        ] {
            assert_eq!(kind(ignored), None, "{ignored}");
        }
        assert_eq!(
            plain_sibling(Path::new("/s/rollout-a.jsonl.zst")),
            Path::new("/s/rollout-a.jsonl")
        );
        assert_eq!(
            compressed_sibling(Path::new("/s/rollout-a.jsonl")),
            Path::new("/s/rollout-a.jsonl.zst")
        );
    }

    #[test]
    fn the_layout_is_pure_and_pairs_the_sqlite_home() {
        // Unix path strings: the simulated OS is pinned so the test is host-independent.
        let home = Path::new("/synthetic/home");
        let plain = Layout::new(&ScanEnv::isolated(home).with_os(HostOs::Linux));
        assert_eq!(plain.homes.len(), 1);
        assert_eq!(plain.db_dirs.len(), 1);
        assert_eq!(plain.db_dirs[0].dir, home.join(".codex"));

        let env = ScanEnv::isolated(home)
            .with_os(HostOs::Linux)
            .with_var("CODEX_SQLITE_HOME", "/synthetic/sqlite")
            .with_var("CODEX_HOME", "/synthetic/codex");
        let layout = Layout::new(&env);
        assert_eq!(layout.homes.len(), 2);
        let dirs: Vec<(PathBuf, usize)> = layout
            .db_dirs
            .iter()
            .map(|d| (d.dir.clone(), d.home))
            .collect();
        assert_eq!(
            dirs,
            vec![
                (home.join(".codex"), 0),
                (PathBuf::from("/synthetic/sqlite"), 1),
                (PathBuf::from("/synthetic/codex"), 1),
            ],
            "CODEX_SQLITE_HOME belongs to CODEX_HOME, listed before it"
        );

        // Without CODEX_HOME the sqlite home belongs to the default home.
        let env = ScanEnv::isolated(home)
            .with_os(HostOs::Linux)
            .with_var("CODEX_SQLITE_HOME", "/synthetic/sqlite");
        let dirs: Vec<(PathBuf, usize)> = Layout::new(&env)
            .db_dirs
            .iter()
            .map(|d| (d.dir.clone(), d.home))
            .collect();
        assert_eq!(
            dirs,
            vec![
                (PathBuf::from("/synthetic/sqlite"), 0),
                (home.join(".codex"), 0)
            ]
        );
        // CODEX_HOME equal to the default folder adds no second home.
        let same = ScanEnv::isolated(home)
            .with_os(HostOs::Linux)
            .with_var("CODEX_HOME", home.join(".codex").as_os_str());
        assert_eq!(Layout::new(&same).homes.len(), 1);
    }

    const TINY: ZstLimits = ZstLimits {
        compressed: 1024 * 1024,
        decompressed: 4096,
        line: 256,
        window: 1024 * 1024,
    };

    fn line(id: &str) -> String {
        format!(
            "{{\"timestamp\":1796917000,\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\"}}}}\n"
        )
    }

    fn encode(text: &str) -> Vec<u8> {
        compress_to_vec(text.as_bytes(), CompressionLevel::Fastest)
    }

    #[test]
    fn the_decoder_reads_lines_with_the_plain_allowlist_processing() {
        let text = format!(
            "{}   \n\n{{\"type\":\"session_meta\" not json}}\n",
            line("u-1")
        );
        let (state, malformed) = decode_zst_lines(encode(&text).as_slice(), &TINY).unwrap();
        assert_eq!(state.session_id.as_deref(), Some("u-1"));
        assert_eq!(malformed, 1, "only the broken record counts");
        // A final line without a newline is parsed too (a `.zst` is always finished).
        let unterminated = line("u-2").trim_end().to_string();
        let (state, _) = decode_zst_lines(encode(&unterminated).as_slice(), &TINY).unwrap();
        assert_eq!(state.session_id.as_deref(), Some("u-2"));
    }

    #[test]
    fn the_decoder_enforces_its_limits() {
        // Decoded size over the limit (also when the frame does not announce its size).
        let big = "x".repeat(TINY.decompressed as usize + 1);
        assert!(matches!(
            decode_zst_lines(encode(&big).as_slice(), &TINY),
            Err(ZstError::TooLarge)
        ));
        let many_lines = line("u-1").repeat(200);
        assert!(many_lines.len() as u64 > TINY.decompressed);
        assert!(matches!(
            decode_zst_lines(encode(&many_lines).as_slice(), &TINY),
            Err(ZstError::TooLarge)
        ));
        // Exactly at the limit is fine.
        let exact = format!(
            "{}{}",
            line("u-3"),
            "\n".repeat(TINY.decompressed as usize - line("u-3").len())
        );
        assert_eq!(exact.len() as u64, TINY.decompressed);
        assert!(decode_zst_lines(encode(&exact).as_slice(), &TINY).is_ok());
        // A line over the line limit is dropped (counted malformed), the rest is still read.
        let long = format!("{}\n{}", "y".repeat(TINY.line + 10), line("u-4"));
        let (state, malformed) = decode_zst_lines(encode(&long).as_slice(), &TINY).unwrap();
        assert_eq!((state.session_id.as_deref(), malformed), (Some("u-4"), 1));
        // Not zstd, empty and truncated input.
        assert!(matches!(
            decode_zst_lines(&b"plain text"[..], &TINY),
            Err(ZstError::NotZstd)
        ));
        assert!(matches!(
            decode_zst_lines(&b""[..], &TINY),
            Err(ZstError::NotZstd)
        ));
        let frame = encode(&line("u-5").repeat(10));
        assert!(matches!(
            decode_zst_lines(&frame[..frame.len() - 3], &TINY),
            Err(ZstError::Corrupt)
        ));
        // A frame whose window exceeds the allowance is refused before any decoding.
        let small_window = ZstLimits { window: 4, ..TINY };
        assert!(matches!(
            decode_zst_lines(encode(&line("u-6")).as_slice(), &small_window),
            Err(ZstError::NotZstd)
        ));
    }

    #[test]
    fn the_cap_reader_stops_after_its_budget() {
        let mut capped = CapReader {
            inner: &b"0123456789"[..],
            read: 0,
            limit: 4,
        };
        let mut sink = Vec::new();
        let err = capped.read_to_end(&mut sink).unwrap_err();
        assert!(is_limit_error(&err));
        assert!(sink.len() <= 5);
        let mut within = CapReader {
            inner: &b"0123"[..],
            read: 0,
            limit: 4,
        };
        let mut sink = Vec::new();
        within.read_to_end(&mut sink).unwrap();
        assert_eq!(sink, b"0123");
    }
}
