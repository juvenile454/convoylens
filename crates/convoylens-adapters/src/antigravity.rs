//! Read-only adapter for Google Antigravity local sessions (app, CLI and IDE data directories).
//!
//! Three bases, each scanned the same
//! way and each with its own profile in the public session ID:
//!
//! | Base | Profile |
//! |---|---|
//! | `~/.gemini/antigravity` (app 2.x, IDE < 2.0) | `default` (IDs unchanged) |
//! | `~/.gemini/antigravity-cli` (`agy`) | `cli` |
//! | `~/.gemini/antigravity-ide` (IDE >= 2.0, never observed on a real install) | `ide` |
//! | user-chosen location (`custom_candidates`) | by folder name as above, else `custom` |
//!
//! Never scanned: the migration copy `antigravity-backup`, the Electron profile
//! `~/.config/Antigravity*`, the IDE index `state.vscdb`, `~/.gemini/config/`.
//!
//! Strictly privacy-preserving:
//! - Reads ONLY allowlisted metadata columns from `conversation_summaries.db`
//!   (`conversation_id`, `title`, `step_count`, `last_modified_time`, `workspace_uris`,
//!   `status`, `source`, `agent_name`, `parent_conversation_id`, `not_fully_idle`,
//!   `killed`, `last_user_input_time`, and `app_data_dir` for the origin check only — only the
//!   decision is kept, never the value, and it is never output). NEVER reads `preview`,
//!   `raw_summary`, `conversations_fts*`, `user_body`,
//!   `agent_body`, `battle_id`, `winning_conversation_id` or `group_id`.
//! - Reads ONLY structural step timestamps/types/statuses/token counters from
//!   `brain/<id>/.system_generated/logs/transcript.jsonl` via strict typed allowlist —
//!   NEVER `content`, `thinking`, `tool_calls`, artifact markdown bodies, or OAuth files.
//! - Reads ONLY the model identifier (`top field 1 -> sub-field 19`) from small (`<= 16 KiB`)
//!   response-metadata rows in `conversations/<id>.db` (`gen_metadata`, strictly rejecting any
//!   request-snapshot row carrying top-level field 3) via `open_sqlite_readonly`. NEVER reads
//!   `steps`, `step_payload`, `executor_metadata`, `parent_references`, `trajectory_meta`,
//!   `trajectory_metadata_blob`, `battle_mode_infos` or request-snapshot prompt blobs.
//! - Never opens `history.jsonl`, `antigravity-oauth-token`, `plugin_data/*/token.json`,
//!   `settings.json`, `annotations/*.pbtxt`, `implicit/*.pb`, `installation_id` or `log/`.
//! - Verifies live/running status against OS open file descriptors (`presence/<id>.lock` and
//!   `conversations/<id>.db`) of the **same base**, held by live `language_server` /
//!   `antigravity` (CLI: also `agy`) processes. The process-name fallback
//!   (`any_process_matching`) applies to the default app base only.
//!
//! One conversation ID that appears in several bases is one session (CLI 1.3.5 copies app rows
//! into its own summaries DB). Its owner base is, in this order: the base with
//! `conversations/<id>.db`, else the one with `brain/<id>/`, else the one whose summary row does
//! not name a foreign `app_data_dir`, else the first base (default > cli > ide). Tokens, brain
//! data and the model come from the owner base only; nothing is ever summed across bases.

use crate::admit::{
    AdmittedFile, EntryKind, PhysicalDedup, Rejection, SchemaObject, admit_dir, admit_file,
    list_dir, schema_object, sqlite_error_category,
};
use crate::common::{
    Adapter, AdapterOutput, CollectContext, DbSignature, Presence, RawTimestamp, add_bucket,
    bucket_list, checked_record_cache, conservative_status, db_signature, decode_file_uri_for,
    file_mtime_epoch, is_safe_id_component, open_sqlite_readonly, parse_epoch_f64, parse_epoch_str,
    parse_raw_timestamp, read_jsonl_admitted, unknown_format_warning,
};
use crate::liveness::{OpenFileHolder, OpenFileIndex, any_process_matching};
use crate::locations::{HostOs, LocationCandidate, Origin, Role, ScanEnv, dedup_key};
use convoylens_core::model::{Relation, Session, Status, prefixed_id};
use convoylens_core::sources::{PathRef, StoreReport, StoreStatus};
use rayon::prelude::*;
use rusqlite::types::ValueRef;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const SOURCE: &str = "Antigravity";
const DEFAULT_PROFILE: &str = "default";
const CLI_PROFILE: &str = "cli";
const IDE_PROFILE: &str = "ide";
const CUSTOM_PROFILE: &str = "custom";
const MAX_SUMMARIES: usize = 5_000;
const MAX_GEN_METADATA_BLOB_BYTES: usize = 16_384;
const MAX_GEN_METADATA_SCAN_ROWS: i64 = 16;
const MAX_CONV_MODEL_CACHE_ENTRIES: usize = 4_096;
const RUNNING_FRESH_SECS: f64 = 180.0;
const MAX_FUTURE_SKEW_SECS: f64 = 60.0;

const SUMMARIES_DB: &str = "conversation_summaries.db";
const SUMMARIES_FORMAT: &str = "antigravity summaries";
const SUMMARIES_EXPECTED: &str = "conversation_summaries table with a conversation_id column";
const BRAIN_FORMAT: &str = "antigravity transcript logs";
const BRAIN_EXPECTED: &str = "brain/<id>/.system_generated/logs/transcript.jsonl with step \
    metadata records (type, created_at or token counters)";
const CONVERSATIONS_FORMAT: &str = "antigravity conversation databases";
const CONVERSATIONS_EXPECTED: &str = "conversations/<id>.db with a gen_metadata table";
const LEGACY_FORMAT: &str = "antigravity legacy protobuf conversations";

/// Strictly allowlisted columns from `conversation_summaries` — NEVER selects `preview` or
/// `raw_summary`. `app_data_dir` (the last one) only serves the origin check of copied rows.
const SUMMARY_COLUMNS: &[&str] = &[
    "conversation_id",
    "title",
    "step_count",
    "last_modified_time",
    "workspace_uris",
    "status",
    "source",
    "agent_name",
    "parent_conversation_id",
    "not_fully_idle",
    "killed",
    "last_user_input_time",
    "app_data_dir",
];
const APP_DATA_DIR_IDX: usize = 12;

pub struct AntigravityAdapter;

/// One Antigravity data directory with its profile.
#[derive(Debug, Clone)]
struct Base {
    dir: PathBuf,
    profile: &'static str,
    origin: Origin,
    role: Role,
}

impl Base {
    /// The app base at its default location: the only one that may use the process-name
    /// fallback for liveness (no evidence ties a process to the CLI or IDE base).
    fn is_default_app(&self) -> bool {
        self.profile == DEFAULT_PROFILE && self.origin == Origin::Default
    }

    fn candidate(&self) -> LocationCandidate {
        LocationCandidate::new(self.dir.clone(), self.origin.clone(), self.role)
    }

    /// Display label for the presence detail (`~/…`, or the origin label outside the home).
    fn label(&self, home: &Path) -> String {
        PathRef::new(&self.dir, home).display_shared(&self.origin)
    }
}

/// Profile of a user-chosen base, from its folder name; anything else is `custom`.
fn profile_of_dir(dir: &Path, os: HostOs) -> &'static str {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let is = |want: &str| {
        if os == HostOs::Windows {
            name.eq_ignore_ascii_case(want)
        } else {
            name == want
        }
    };
    if is("antigravity") {
        DEFAULT_PROFILE
    } else if is("antigravity-cli") {
        CLI_PROFILE
    } else if is("antigravity-ide") {
        IDE_PROFILE
    } else {
        CUSTOM_PROFILE
    }
}

impl AntigravityAdapter {
    /// Every base in priority order (default, cli, ide, then user-chosen), not yet
    /// deduplicated. No environment variable exists for the data directory.
    fn raw_bases(env: &ScanEnv) -> Vec<Base> {
        let gemini = env.home().join(".gemini");
        let mut bases: Vec<Base> = [
            ("antigravity", DEFAULT_PROFILE),
            ("antigravity-cli", CLI_PROFILE),
            ("antigravity-ide", IDE_PROFILE),
        ]
        .into_iter()
        .map(|(dir, profile)| Base {
            dir: gemini.join(dir),
            profile,
            origin: Origin::Default,
            role: Role::DataRoot,
        })
        .collect();
        bases.extend(
            env.custom_candidates("antigravity")
                .into_iter()
                .filter(|c| !c.role.is_file())
                .map(|c| Base {
                    profile: profile_of_dir(&c.path, env.os()),
                    dir: c.path,
                    origin: c.origin,
                    role: c.role,
                }),
        );
        bases
    }

    /// [`Self::raw_bases`] without places that point to the same directory (first one wins).
    fn bases(env: &ScanEnv) -> Vec<Base> {
        let mut seen = HashSet::new();
        Self::raw_bases(env)
            .into_iter()
            .filter(|b| seen.insert(dedup_key(&b.dir)))
            .collect()
    }
}

impl Adapter for AntigravityAdapter {
    fn id(&self) -> &'static str {
        "antigravity"
    }

    fn display_name(&self) -> &'static str {
        SOURCE
    }

    fn accent_color(&self) -> &'static str {
        "#a3e635"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        // Not deduplicated here: the registry deduplicates for its reports.
        Self::raw_bases(env).iter().map(Base::candidate).collect()
    }

    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        Self::bases(env)
            .iter()
            .flat_map(|b| {
                ["brain", "presence", "conversations"]
                    .into_iter()
                    .map(|sub| b.dir.join(sub))
            })
            .filter(|p| p.is_dir())
            .collect()
    }

    fn watch_dirs_non_recursive(&self, env: &ScanEnv) -> Vec<PathBuf> {
        Self::bases(env)
            .into_iter()
            .map(|b| b.dir)
            .filter(|p| p.is_dir())
            .collect()
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        // Any entry counts (also a link or a wrong type): `collect` then reports it as
        // rejected instead of silently showing nothing.
        let found: Vec<String> = Self::bases(env)
            .iter()
            .filter(|b| {
                [SUMMARIES_DB, "brain", "conversations"]
                    .iter()
                    .any(|name| std::fs::symlink_metadata(b.dir.join(name)).is_ok())
            })
            .map(|b| b.label(env.home()))
            .collect();
        if found.is_empty() {
            Presence::Absent
        } else {
            Presence::indicators(Some(found.join(", ")))
        }
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let mut out = AdapterOutput::default();

        // Phase 1 — per base, in priority order: summaries, brain, conversation listing, live
        // holders. Admission first, then physical dedup: only
        // lexically equal bases are merged up front; an alias of a base, the same summaries
        // file and the same transcript (hard link) are read once per run.
        let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
        let mut physical = PhysicalDedup::default();
        let mut scans: Vec<BaseScan> = Vec::new();
        for base in Self::raw_bases(ctx.env) {
            if !seen_dirs.insert(base.dir.clone()) {
                continue;
            }
            if admit_dir(&base.dir, &base.dir).is_err() || !physical.first_visit(&base.dir) {
                continue;
            }
            scans.push(scan_base(ctx, base, &mut physical, &mut out));
        }

        // Phase 2 — one session per raw conversation ID (sorted: deterministic order of reads
        // and warnings, `discovery_revision`) and its owner base.
        let mut all_ids: BTreeSet<String> = BTreeSet::new();
        for scan in &scans {
            all_ids.extend(scan.summary_idx.keys().cloned());
            all_ids.extend(scan.brain.keys().cloned());
        }
        let conv_paths: Vec<BTreeMap<String, PathBuf>> = scans
            .iter()
            .map(|scan| conversation_db_paths(scan, &all_ids))
            .collect();
        let owners: BTreeMap<&str, usize> = all_ids
            .iter()
            .map(|id| (id.as_str(), owner_of(id, &scans, &conv_paths)))
            .collect();

        // Phase 3 — the model comes from the owner base's `conversations/<id>.db` only.
        let jobs: Vec<(usize, &str, &PathBuf)> = owners
            .iter()
            .filter_map(|(&id, &owner)| conv_paths[owner].get(id).map(|db| (owner, id, db)))
            .collect();
        let results: Vec<ModelRead<'_>> = jobs
            .par_iter()
            .map(|&(owner, id, db)| {
                let read = read_conversation_model_cached(&scans[owner].base.dir, db)
                    .map_err(|e| sqlite_error_category(&e).to_string());
                (owner, id, db, read)
            })
            .collect();
        let mut model_map: HashMap<&str, String> = HashMap::new();
        let mut conv_ok = vec![0usize; scans.len()];
        let mut conv_failed = vec![0usize; scans.len()];
        let mut conv_unknown: Vec<Vec<&PathBuf>> = vec![Vec::new(); scans.len()];
        for (owner, id, db, read) in results {
            match read {
                Ok(ConvModel::Read(model)) => {
                    conv_ok[owner] += 1;
                    if let Some(m) = model {
                        model_map.insert(id, m);
                    }
                }
                Ok(ConvModel::Unknown) => conv_unknown[owner].push(db),
                Err(category) => {
                    conv_failed[owner] += 1;
                    out.warnings.push(format!(
                        "Antigravity conversation DB unreadable ({}): {category}",
                        db.display()
                    ));
                }
            }
        }

        // Phase 4 — sessions.
        let mut fallback_any_live: Option<bool> = None;
        for (&conv_id, &owner_idx) in &owners {
            let owner = &scans[owner_idx];
            let profile = owner.base.profile;
            // The owner's own summary row; else the first copy (metadata only, with a note).
            let own_row = owner.row(conv_id);
            let copy = if own_row.is_none() {
                scans
                    .iter()
                    .enumerate()
                    .find_map(|(i, s)| s.row(conv_id).map(|r| (i, r)))
            } else {
                None
            };
            let sum: Option<&SummaryRow> = own_row.or(copy.map(|(_, r)| r));
            let brain_entry = owner.brain.get(conv_id);

            let path = brain_entry
                .map(|e| e.path.clone())
                .or_else(|| {
                    let provider = if own_row.is_some() {
                        Some(owner)
                    } else {
                        copy.map(|(i, _)| &scans[i])
                    };
                    provider.map(|s| s.summaries_db.clone())
                })
                .or_else(|| conv_paths[owner_idx].get(conv_id).cloned())
                .unwrap_or_else(|| owner.summaries_db.clone());

            let mut row = Session::new(
                prefixed_id(SOURCE, profile, conv_id),
                SOURCE,
                profile,
                path.to_string_lossy(),
            );
            row.model = model_map.get(conv_id).cloned();

            let mut started_at = brain_entry.and_then(|e| e.state.started_at);
            let mut updated_at =
                brain_entry.and_then(|e| e.state.updated_at.or_else(|| file_mtime_epoch(&e.path)));

            if let Some(s) = sum {
                row.title = s.title.clone();
                row.agent_name = s.agent_name.clone();
                // Parent links only to a session that exists, under the profile of that
                // session's owner base; `""` (the column default) means no parent.
                if let Some(pid) = s.parent_conversation_id.as_deref()
                    && !pid.is_empty()
                    && pid != conv_id
                    && let Some(&parent_owner) = owners.get(pid)
                {
                    row.parent_id =
                        Some(prefixed_id(SOURCE, scans[parent_owner].base.profile, pid));
                    row.relation = Some(Relation::Subagent);
                }
                row.cwd = s.workspace_cwd.clone();
                row.channel = Some(classify_channel(s.source.as_deref()));

                if let Some(lm) = s.last_modified_time {
                    updated_at = Some(updated_at.map_or(lm, |u| u.max(lm)));
                }
                if let Some(lu) = s.last_user_input_time {
                    if started_at.is_none() {
                        started_at = Some(lu);
                    }
                    updated_at = Some(updated_at.map_or(lu, |u| u.max(lu)));
                }
                if let Some(steps) = s.step_count.filter(|&n| n > 0) {
                    row.message_count = Some(steps);
                }
            } else {
                let channel = if profile == CLI_PROFILE { "cli" } else { "ide" };
                row.channel = Some(channel.to_string());
            }

            let mut has_tokens = false;
            if let Some(entry) = brain_entry {
                let st = &entry.state;
                if row.message_count.is_none() && st.user_steps + st.planner_steps > 0 {
                    row.message_count = Some(st.user_steps.saturating_add(st.planner_steps));
                }
                if st.planner_steps > 0 {
                    row.api_call_count = Some(st.planner_steps);
                }
                if st.error_steps > 0 {
                    row.error_count = Some(st.error_steps);
                }
                if !st.step_usage.is_empty() || !st.fallback_usage.is_empty() {
                    has_tokens = true;
                    let mut in_sum = 0u64;
                    let mut out_sum = 0u64;
                    let mut cr_sum: Option<u64> = None;
                    let mut cw_sum: Option<u64> = None;
                    let mut buckets: BTreeMap<i64, u64> = BTreeMap::new();
                    let mut latest_step: Option<(u64, u64)> = None;

                    for u in st.step_usage.values().chain(st.fallback_usage.iter()) {
                        // Whether the reported input already includes the cache is not
                        // documented; the established rule (input + cache) stays.
                        let norm_in = u
                            .direct_input
                            .saturating_add(u.cache_read.unwrap_or(0))
                            .saturating_add(u.cache_write.unwrap_or(0));
                        // Per-record cache check before summing. A step
                        // always carries its direct input, so the normalized input covers the
                        // cache and nothing is dropped; the check keeps the rule uniform.
                        let checked =
                            checked_record_cache(Some(norm_in), u.cache_read, u.cache_write);
                        in_sum = in_sum.saturating_add(norm_in);
                        out_sum = out_sum.saturating_add(u.output);
                        if let Some(cr) = checked.cache_read {
                            cr_sum = Some(cr_sum.unwrap_or(0).saturating_add(cr));
                        }
                        if let Some(cw) = checked.cache_write {
                            cw_sum = Some(cw_sum.unwrap_or(0).saturating_add(cw));
                        }

                        let step_total = norm_in.saturating_add(u.output);
                        add_bucket(&mut buckets, u.at.or(updated_at), step_total);
                        if latest_step.is_none_or(|(best_seq, _)| u.seq >= best_seq) {
                            latest_step = Some((u.seq, step_total));
                        }
                    }

                    row.input_tokens = Some(in_sum);
                    row.output_tokens = Some(out_sum);
                    row.cache_read_tokens = cr_sum;
                    row.cache_write_tokens = cw_sum;
                    row.context_tokens = latest_step.map(|(_, ctx_tok)| ctx_tok);
                    row.usage_buckets = bucket_list(&buckets);
                }
            }

            // Check live conversation WAL mtime too (owner base; only when conv_id is a safe
            // single path segment)
            if is_safe_id_component(conv_id) {
                let wal_path = owner
                    .base
                    .dir
                    .join("conversations")
                    .join(format!("{conv_id}.db-wal"));
                if let Some(wal_mtime) = file_mtime_epoch(&wal_path) {
                    updated_at = Some(updated_at.map_or(wal_mtime, |u| u.max(wal_mtime)));
                }
            }

            row.started_at = started_at;
            row.updated_at = updated_at;

            let tok_note = if has_tokens {
                ""
            } else {
                "; no local transcript token log"
            };

            // Honest live / running status determination (guard against future-skewed timestamps!)
            let holder = owner.holders.get(conv_id);
            let status_running =
                sum.is_some_and(|s| s.status.as_deref() == Some("CASCADE_RUN_STATUS_RUNNING"));
            let not_fully_idle = sum.is_some_and(|s| s.not_fully_idle);
            let db_running = status_running || not_fully_idle;
            let db_killed = sum.is_some_and(|s| s.killed);
            let fresh_activity = updated_at.is_some_and(|u| {
                let age = ctx.now - u;
                (-MAX_FUTURE_SKEW_SECS..=RUNNING_FRESH_SECS).contains(&age)
            });

            let db_run_reason = if status_running {
                "CASCADE_RUN_STATUS_RUNNING"
            } else {
                "not_fully_idle"
            };

            if let Some(h) = holder {
                row.live = Some(true);
                if db_running || fresh_activity {
                    row.status = Status::Active;
                    let reason = if db_running {
                        db_run_reason
                    } else {
                        "active conversation WAL update"
                    };
                    row.evidence = format!(
                        "Antigravity {} (PID {}) holding lock; {reason}{tok_note}",
                        h.comm, h.pid
                    );
                } else {
                    let (st, ev) = conservative_status(updated_at, ctx.now, false, false);
                    row.status = st;
                    row.evidence = format!(
                        "{ev}; Antigravity {} (PID {}) open{tok_note}",
                        h.comm, h.pid
                    );
                }
            } else if db_running && fresh_activity {
                // Holders are per base; only the app base may fall back to a global process
                // name match (nothing ties a process to the CLI or IDE base).
                let any_live = if owner.fd_any_live {
                    true
                } else if owner.base.is_default_app() {
                    *fallback_any_live
                        .get_or_insert_with(|| any_process_matching(is_antigravity_comm))
                } else {
                    false
                };
                if any_live {
                    row.live = Some(true);
                    row.status = Status::Active;
                    row.evidence = format!("Antigravity process live; {db_run_reason}{tok_note}");
                } else if db_killed {
                    row.status = Status::Ended;
                    row.evidence = format!("recorded killed in Antigravity summaries{tok_note}");
                } else {
                    let (st, ev) = conservative_status(updated_at, ctx.now, false, false);
                    row.status = st;
                    row.evidence = format!("{ev}{tok_note}");
                }
            } else if db_killed {
                row.status = Status::Ended;
                row.evidence = format!("recorded killed in Antigravity summaries{tok_note}");
            } else {
                let (st, ev) = conservative_status(updated_at, ctx.now, false, false);
                row.status = st;
                row.evidence = format!("{ev}{tok_note}");
            }
            if copy.is_some() {
                row.evidence
                    .push_str("; summary metadata from a copy in another Antigravity base");
            }

            out.sessions.push(row);
        }

        // Store reports: per base summaries, brain, conversations (status after the sessions
        // are known).
        for (i, scan) in scans.iter_mut().enumerate() {
            let convs = conversations_report(
                ctx,
                scan,
                conv_ok[i],
                conv_failed[i],
                &conv_unknown[i],
                &mut out.warnings,
            );
            out.stores.extend(
                [
                    scan.summaries_report.take(),
                    scan.brain_report.take(),
                    convs,
                ]
                .into_iter()
                .flatten(),
            );
        }

        out.sessions.sort_by(|a, b| {
            b.updated_at
                .unwrap_or(0.0)
                .total_cmp(&a.updated_at.unwrap_or(0.0))
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }
}

/// Result of reading one owner conversation database: (owner base, raw ID, database path,
/// model or the content-free error category).
type ModelRead<'a> = (usize, &'a str, &'a PathBuf, Result<ConvModel, String>);

/// What one conversation database yielded.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ConvModel {
    /// `gen_metadata` is a table (or absent): the model, if one was found.
    Read(Option<String>),
    /// `gen_metadata` is a view or virtual table: unknown format, nothing read.
    Unknown,
}

/// What to do with one brain folder (decided serially: admission, then physical dedup).
enum BrainJob {
    Read(Box<AdmittedFile>),
    NoTranscript,
    Refused(Rejection),
}

/// What the transcript of a brain folder turned out to be (from the cached state only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TranscriptKind {
    /// At least one recognized step metadata record.
    Recognized,
    /// A readable transcript without any recognized record (no session from it).
    Unrecognized,
    /// The transcript could not be read (refused or I/O error; warned).
    Failed,
    /// No transcript file in the folder.
    Missing,
}

/// A brain folder: its transcript path (or the folder), the parsed state and what the
/// transcript turned out to be.
struct BrainEntry {
    path: PathBuf,
    state: AntigravityFileState,
    kind: TranscriptKind,
}

/// Everything read from one base before sessions are built.
struct BaseScan {
    base: Base,
    summaries_db: PathBuf,
    summaries: Option<Arc<CachedSummariesDb>>,
    /// Raw conversation ID -> index into `summaries.rows` (first row wins).
    summary_idx: HashMap<String, usize>,
    brain: BTreeMap<String, BrainEntry>,
    /// The admitted `conversations/` folder (`None` when missing or refused).
    convs_dir: Option<PathBuf>,
    /// Regular `*.db` / `*.pb` files in `conversations/`.
    any_db: bool,
    pb_files: usize,
    holders: HashMap<String, OpenFileHolder>,
    fd_any_live: bool,
    summaries_report: Option<StoreReport>,
    brain_report: Option<StoreReport>,
    /// Set when `conversations/` itself was refused or could not be listed.
    convs_report: Option<StoreReport>,
}

impl BaseScan {
    fn row(&self, conv_id: &str) -> Option<&SummaryRow> {
        let idx = *self.summary_idx.get(conv_id)?;
        self.summaries.as_ref().and_then(|s| s.rows.get(idx))
    }

    /// Whether the summary row for `conv_id` here is the base's own (not a copy): decided when
    /// the row was read ([`SummaryRow::own_origin`]).
    fn row_is_own(&self, conv_id: &str) -> bool {
        self.row(conv_id).is_some_and(|r| r.own_origin)
    }

    /// Whether this base would show sessions of its own (summaries rows or brain folders).
    fn has_metadata(&self) -> bool {
        self.summaries.as_ref().is_some_and(|s| !s.rows.is_empty()) || !self.brain.is_empty()
    }
}

/// Owner base of `conv_id` (index into `scans`), see the module documentation.
fn owner_of(conv_id: &str, scans: &[BaseScan], conv_paths: &[BTreeMap<String, PathBuf>]) -> usize {
    conv_paths
        .iter()
        .position(|p| p.contains_key(conv_id))
        .or_else(|| scans.iter().position(|s| s.brain.contains_key(conv_id)))
        .or_else(|| scans.iter().position(|s| s.row_is_own(conv_id)))
        .or_else(|| scans.iter().position(|s| s.row(conv_id).is_some()))
        .unwrap_or(0)
}

/// `conversations/<id>.db` of every ID in `ids` that exists in this base (a link or other
/// refused entry counts as present: the read then reports it instead of skipping it).
fn conversation_db_paths(scan: &BaseScan, ids: &BTreeSet<String>) -> BTreeMap<String, PathBuf> {
    let Some(dir) = scan.convs_dir.as_ref() else {
        return BTreeMap::new();
    };
    ids.iter()
        .filter(|id| is_safe_id_component(id))
        .filter_map(|id| {
            let db = dir.join(format!("{id}.db"));
            std::fs::symlink_metadata(&db)
                .ok()
                .map(|_| (id.clone(), db))
        })
        .collect()
}

fn scan_base(
    ctx: &CollectContext<'_>,
    base: Base,
    files: &mut PhysicalDedup,
    out: &mut AdapterOutput,
) -> BaseScan {
    let origin = base.origin.clone();
    let report =
        |path: &Path, status: StoreStatus| StoreReport::new(path, ctx.home, origin.clone(), status);
    let (holders, fd_any_live) = find_live_conversations(&base, ctx.open_files);

    // 1. Allowlisted metadata rows from conversation_summaries.db (cached by DbSignature).
    let summaries_db = base.dir.join(SUMMARIES_DB);
    let mut summaries: Option<Arc<CachedSummariesDb>> = None;
    let mut summaries_report: Option<StoreReport> = None;
    if std::fs::symlink_metadata(&summaries_db).is_ok() {
        match db_signature(&base.dir, &summaries_db) {
            Err(Rejection::Missing) => {}
            Err(rejection) => {
                out.warnings.push(format!(
                    "Antigravity summaries DB unreadable ({}): {}",
                    summaries_db.display(),
                    rejection.reason()
                ));
                summaries_report = Some(report(
                    &summaries_db,
                    StoreStatus::Rejected {
                        reason: rejection.reason().to_string(),
                    },
                ));
            }
            Ok(sig) if files.first_visit(&summaries_db) => {
                match read_summaries_cached(&base.dir, &summaries_db, sig, ctx.env.os()) {
                    Ok(cached) if cached.table_found => {
                        let format = SUMMARIES_FORMAT.to_string();
                        summaries_report = Some(report(
                            &summaries_db,
                            if cached.rows.is_empty() {
                                StoreStatus::RecognizedEmpty { format }
                            } else {
                                StoreStatus::Recognized { format }
                            },
                        ));
                        summaries = Some(cached);
                    }
                    Ok(_) => {
                        summaries_report = Some(unknown_summaries(&summaries_db, &report, out))
                    }
                    Err(rusqlite::Error::SqliteFailure(err, _))
                        if err.code == rusqlite::ErrorCode::NotADatabase =>
                    {
                        summaries_report = Some(unknown_summaries(&summaries_db, &report, out));
                    }
                    Err(e) => {
                        let category = sqlite_error_category(&e);
                        out.warnings.push(format!(
                            "Antigravity summaries DB unreadable ({}): {category}",
                            summaries_db.display()
                        ));
                        summaries_report = Some(report(
                            &summaries_db,
                            StoreStatus::Unreadable {
                                detail: format!("{SUMMARIES_DB}: {category}"),
                            },
                        ));
                    }
                }
            }
            Ok(_) => {}
        }
    }
    let mut summary_idx: HashMap<String, usize> = HashMap::new();
    if let Some(cached) = &summaries {
        for (i, row) in cached.rows.iter().enumerate() {
            summary_idx.entry(row.conversation_id.clone()).or_insert(i);
        }
    }

    // 2. Scan brain/<id> directories in parallel for step/error/started_at metadata.
    let brain_dir = base.dir.join("brain");
    let mut brain: BTreeMap<String, BrainEntry> = BTreeMap::new();
    let mut brain_report: Option<StoreReport> = None;
    match admit_dir(&base.dir, &brain_dir) {
        Err(Rejection::Missing) => {}
        Err(rejection) => {
            out.warnings.push(format!(
                "Antigravity brain folder not read ({rejection}): {}",
                brain_dir.display()
            ));
            brain_report = Some(report(
                &brain_dir,
                StoreStatus::Rejected {
                    reason: rejection.reason().to_string(),
                },
            ));
        }
        Ok(()) => match list_dir(&base.dir, &brain_dir) {
            Err(_) => {
                out.warnings.push(format!(
                    "Antigravity brain folder not read (cannot be listed): {}",
                    brain_dir.display()
                ));
                brain_report = Some(report(
                    &brain_dir,
                    StoreStatus::Unreadable {
                        detail: "brain folder could not be listed".to_string(),
                    },
                ));
            }
            Ok(entries) => {
                let conv_dirs: Vec<PathBuf> = entries
                    .into_iter()
                    .filter(|(_, kind)| *kind == EntryKind::Dir)
                    .map(|(p, _)| p)
                    .filter(|p| {
                        p.file_name()
                            .and_then(|s| s.to_str())
                            .is_some_and(|n| !n.starts_with('.') && is_safe_id_component(n))
                    })
                    .collect();

                // Admission, then the run's physical deduplication: a
                // transcript reached twice (hard link into another brain folder or base) is
                // parsed once; the later folder gets no entry of its own.
                let mut jobs: Vec<(String, PathBuf, BrainJob)> = Vec::new();
                for dir in conv_dirs {
                    let Some(conv_id) = dir.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let transcript = dir
                        .join(".system_generated")
                        .join("logs")
                        .join("transcript.jsonl");
                    let job = match admit_file(&base.dir, &transcript) {
                        // An empty transcript carries nothing: treated like a missing one.
                        Ok(file) if file.is_empty() => BrainJob::NoTranscript,
                        Ok(file) if files.first_visit(file.path()) => {
                            BrainJob::Read(Box::new(file))
                        }
                        Ok(_) => continue,
                        Err(Rejection::Missing) => BrainJob::NoTranscript,
                        Err(rejection) => BrainJob::Refused(rejection),
                    };
                    jobs.push((conv_id.to_string(), dir, job));
                }

                let parsed: Vec<(String, BrainEntry, Option<String>)> = jobs
                    .into_par_iter()
                    .map(|(conv_id, dir, job)| {
                        let transcript = dir
                            .join(".system_generated")
                            .join("logs")
                            .join("transcript.jsonl");
                        let (state, kind, malformed, io_warn) = match job {
                            BrainJob::Read(file) => {
                                let res = read_jsonl_admitted(
                                    "antigravity",
                                    &file,
                                    ctx.cache,
                                    AntigravityFileState::default,
                                    |_| true,
                                    consume_step_meta,
                                );
                                // Status from the parsed state only (never from `malformed`,
                                // which is 0 on a cache hit): cold and warm runs agree.
                                let kind = if res.io_warning.is_some() {
                                    TranscriptKind::Failed
                                } else if res.state.has_records() {
                                    TranscriptKind::Recognized
                                } else {
                                    TranscriptKind::Unrecognized
                                };
                                (res.state, kind, res.malformed, res.io_warning)
                            }
                            BrainJob::NoTranscript => (
                                AntigravityFileState::default(),
                                TranscriptKind::Missing,
                                0,
                                None,
                            ),
                            BrainJob::Refused(rejection) => (
                                AntigravityFileState::default(),
                                TranscriptKind::Failed,
                                0,
                                Some(format!("skipped a file: {rejection}")),
                            ),
                        };
                        let source_path = if kind == TranscriptKind::Missing {
                            dir.clone()
                        } else {
                            transcript
                        };
                        let warn = match kind {
                            TranscriptKind::Unrecognized => Some(format!(
                                "Antigravity transcript not recognized (no step metadata record): {}",
                                source_path.display()
                            )),
                            _ => io_warn.map(|w| format!("Antigravity {w}")).or_else(|| {
                                (malformed > 0).then(|| {
                                    format!(
                                        "Antigravity skipped {malformed} malformed step metadata record(s): {}",
                                        source_path.display()
                                    )
                                })
                            }),
                        };
                        (
                            conv_id,
                            BrainEntry {
                                path: source_path,
                                state,
                                kind,
                            },
                            warn,
                        )
                    })
                    .collect();

                // Status before sessions: a transcript without a
                // recognized record yields no session; a brain store whose transcripts are all
                // unrecognized is an unknown format with exactly one warning and no sessions.
                let recognized = parsed
                    .iter()
                    .any(|(_, e, _)| e.kind == TranscriptKind::Recognized);
                let unrecognized = parsed
                    .iter()
                    .any(|(_, e, _)| e.kind == TranscriptKind::Unrecognized);
                if !recognized && unrecognized {
                    let store = report(
                        &brain_dir,
                        StoreStatus::UnknownFormat {
                            expected: BRAIN_EXPECTED.to_string(),
                        },
                    );
                    out.warnings
                        .push(unknown_format_warning(SOURCE, &store, BRAIN_EXPECTED));
                    // Read problems stay visible; per-file format warnings are folded into the
                    // single store warning.
                    out.warnings.extend(
                        parsed
                            .iter()
                            .filter(|(_, e, _)| e.kind == TranscriptKind::Failed)
                            .filter_map(|(_, _, w)| w.clone()),
                    );
                    brain_report = Some(store);
                } else {
                    for (cid, entry, warn) in parsed {
                        if let Some(w) = warn {
                            out.warnings.push(w);
                        }
                        if entry.kind != TranscriptKind::Unrecognized {
                            brain.insert(cid, entry);
                        }
                    }
                    if !brain.is_empty() {
                        let format = BRAIN_FORMAT.to_string();
                        let status = if recognized {
                            StoreStatus::Recognized { format }
                        } else {
                            StoreStatus::RecognizedEmpty { format }
                        };
                        let note = if recognized {
                            None
                        } else if brain.values().any(|e| e.kind == TranscriptKind::Failed) {
                            Some("no recognized transcript records")
                        } else {
                            Some("no transcript logs")
                        };
                        let store = report(&brain_dir, status);
                        brain_report = Some(match note {
                            Some(n) => store.with_note(n),
                            None => store,
                        });
                    }
                }
            }
        },
    }

    // 3. conversations/: listed only (no file is opened here); the databases are read for the
    //    sessions this base owns, the status follows after the sessions are known.
    let convs_path = base.dir.join("conversations");
    let mut convs_dir = None;
    let mut convs_report = None;
    let mut any_db = false;
    let mut pb_files = 0usize;
    match admit_dir(&base.dir, &convs_path) {
        Err(Rejection::Missing) => {}
        Err(rejection) => {
            out.warnings.push(format!(
                "Antigravity conversations folder not read ({rejection}): {}",
                convs_path.display()
            ));
            convs_report = Some(report(
                &convs_path,
                StoreStatus::Rejected {
                    reason: rejection.reason().to_string(),
                },
            ));
        }
        Ok(()) => match list_dir(&base.dir, &convs_path) {
            Err(_) => {
                out.warnings.push(format!(
                    "Antigravity conversations folder not read (cannot be listed): {}",
                    convs_path.display()
                ));
                convs_report = Some(report(
                    &convs_path,
                    StoreStatus::Unreadable {
                        detail: "conversations folder could not be listed".to_string(),
                    },
                ));
            }
            Ok(entries) => {
                for (path, kind) in entries {
                    if kind != EntryKind::File {
                        continue;
                    }
                    match path.extension().and_then(|e| e.to_str()) {
                        Some("db") => any_db = true,
                        Some("pb") => pb_files += 1,
                        _ => {}
                    }
                }
                convs_dir = Some(convs_path);
            }
        },
    }

    BaseScan {
        base,
        summaries_db,
        summaries,
        summary_idx,
        brain,
        convs_dir,
        any_db,
        pb_files,
        holders,
        fd_any_live,
        summaries_report,
        brain_report,
        convs_report,
    }
}

/// The `UnknownFormat` store report plus its single warning for a summaries database.
fn unknown_summaries(
    db: &Path,
    report: &impl Fn(&Path, StoreStatus) -> StoreReport,
    out: &mut AdapterOutput,
) -> StoreReport {
    let store = report(
        db,
        StoreStatus::UnknownFormat {
            expected: SUMMARIES_EXPECTED.to_string(),
        },
    );
    out.warnings
        .push(unknown_format_warning(SOURCE, &store, SUMMARIES_EXPECTED));
    store
}

/// The `conversations/` store of one base. `ok`/`failed` count the conversation databases this
/// base owns (read ok / not readable); `unknown` lists owned databases whose `gen_metadata` is
/// a view or virtual table: with nothing else the store is an unknown format with exactly
/// one warning, otherwise each of them gets one warning.
fn conversations_report(
    ctx: &CollectContext<'_>,
    scan: &mut BaseScan,
    ok: usize,
    failed: usize,
    unknown: &[&PathBuf],
    warnings: &mut Vec<String>,
) -> Option<StoreReport> {
    if let Some(done) = scan.convs_report.take() {
        return Some(done);
    }
    let dir = scan.convs_dir.as_ref()?;
    if ok == 0 && failed == 0 && !unknown.is_empty() {
        let store = StoreReport::new(
            dir,
            ctx.home,
            scan.base.origin.clone(),
            StoreStatus::UnknownFormat {
                expected: CONVERSATIONS_EXPECTED.to_string(),
            },
        );
        warnings.push(unknown_format_warning(
            SOURCE,
            &store,
            CONVERSATIONS_EXPECTED,
        ));
        return Some(store);
    }
    for db in unknown {
        warnings.push(format!(
            "Antigravity conversation DB not recognized (gen_metadata is not a table): {}",
            db.display()
        ));
    }
    let mut notes: Vec<&str> = Vec::new();
    if scan.pb_files > 0 {
        notes.push("legacy .pb conversations not supported");
    }
    let status = if ok > 0 {
        StoreStatus::Recognized {
            format: CONVERSATIONS_FORMAT.to_string(),
        }
    } else if failed > 0 {
        StoreStatus::Unreadable {
            detail: "conversation databases could not be read".to_string(),
        }
    } else if scan.any_db {
        // Databases without a session: the layout without summaries and brain — there is
        // no reader for `trajectory_*`/`steps`.
        notes.insert(
            0,
            if scan.has_metadata() {
                "conversation DBs without matching sessions"
            } else {
                "conversation DBs present, not supported"
            },
        );
        StoreStatus::RecognizedEmpty {
            format: CONVERSATIONS_FORMAT.to_string(),
        }
    } else if scan.pb_files > 0 {
        StoreStatus::RecognizedEmpty {
            format: LEGACY_FORMAT.to_string(),
        }
    } else {
        return None;
    };
    let store = StoreReport::new(dir, ctx.home, scan.base.origin.clone(), status);
    Some(if notes.is_empty() {
        store
    } else {
        store.with_note(notes.join("; "))
    })
}

fn is_antigravity_comm(comm: &str) -> bool {
    let lower = comm.to_ascii_lowercase();
    lower.contains("language_server") || lower.contains("antigravity")
}

/// Process names that hold files of `profile`'s base: `language_server` / `antigravity`; the
/// CLI base additionally `agy` (name from the official docs; that the *holding* process
/// is called so is an assumption, hence only used as a file-descriptor holder).
fn holder_matches(profile: &str, comm: &str) -> bool {
    is_antigravity_comm(comm) || (profile == CLI_PROFILE && comm.eq_ignore_ascii_case("agy"))
}

/// Inspect OS open file descriptors under `presence/` and `conversations/` **of this base**
/// held by live Antigravity processes.
fn find_live_conversations(
    base: &Base,
    open_files: &OpenFileIndex,
) -> (HashMap<String, OpenFileHolder>, bool) {
    let pres_canon = std::fs::canonicalize(base.dir.join("presence"))
        .unwrap_or_else(|_| base.dir.join("presence"));
    let conv_canon = std::fs::canonicalize(base.dir.join("conversations"))
        .unwrap_or_else(|_| base.dir.join("conversations"));

    let mut holders: HashMap<String, OpenFileHolder> = HashMap::new();
    let mut any_live = false;

    for (path, path_holders) in open_files {
        let Some(holder) = path_holders
            .iter()
            .find(|h| holder_matches(base.profile, &h.comm))
        else {
            continue;
        };
        if path.starts_with(&pres_canon) {
            any_live = true;
            if let Some(name) = path.file_name().and_then(|s| s.to_str())
                && let Some(cid) = name.strip_suffix(".lock")
                && !cid.is_empty()
            {
                holders.insert(cid.to_string(), holder.clone());
            }
        } else if path.starts_with(&conv_canon) {
            any_live = true;
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                let cid = name
                    .strip_suffix(".db-wal")
                    .or_else(|| name.strip_suffix(".db-shm"))
                    .or_else(|| name.strip_suffix(".db"));
                if let Some(id) = cid
                    && !id.is_empty()
                {
                    holders
                        .entry(id.to_string())
                        .or_insert_with(|| holder.clone());
                }
            }
        }
    }

    (holders, any_live)
}

struct SummaryRow {
    conversation_id: String,
    title: Option<String>,
    step_count: Option<u64>,
    last_modified_time: Option<f64>,
    workspace_cwd: Option<String>,
    status: Option<String>,
    source: Option<String>,
    agent_name: Option<String>,
    parent_conversation_id: Option<String>,
    not_fully_idle: bool,
    killed: bool,
    last_user_input_time: Option<f64>,
    /// Outcome of the origin check, decided while the row is read: `app_data_dir` is empty or
    /// names the folder of the base that holds this summaries database. The raw value (it may
    /// hold a path) is never kept, not even in the process-wide summaries cache.
    own_origin: bool,
}

struct CachedSummariesDb {
    sig: DbSignature,
    /// Path conventions `workspace_cwd` was decoded with; a hit needs the same OS.
    os: HostOs,
    /// The `conversation_summaries` table with a `conversation_id` column exists.
    table_found: bool,
    rows: Vec<SummaryRow>,
}

fn summaries_db_cache() -> &'static Mutex<HashMap<PathBuf, Arc<CachedSummariesDb>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<CachedSummariesDb>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Read the allowlisted summary rows. `sig_before` comes from the admission of the caller.
fn read_summaries_cached(
    root: &Path,
    db_path: &Path,
    sig_before: DbSignature,
    os: HostOs,
) -> rusqlite::Result<Arc<CachedSummariesDb>> {
    {
        let guard = summaries_db_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.get(db_path)
            && hit.sig == sig_before
            && hit.os == os
        {
            return Ok(Arc::clone(hit));
        }
    }

    let conn = open_sqlite_readonly(root, db_path)?;
    // Resolved like SQLite resolves names (case-insensitive); a view or virtual table under the
    // name is not the summaries table and is never read. Column names are
    // compared case-insensitively as well.
    let cols: HashSet<String> =
        if schema_object(&conn, "conversation_summaries")? == SchemaObject::Table {
            let mut stmt = conn.prepare("PRAGMA table_info(conversation_summaries)")?;
            stmt.query_map([], |r| r.get::<_, String>(1))?
                .map(|c| c.map(|c| c.to_ascii_lowercase()))
                .collect::<rusqlite::Result<_>>()?
        } else {
            HashSet::new()
        };
    let mut rows = Vec::new();
    let table_found = cols.contains("conversation_id");
    // The summaries database lies directly in its base (`scan_base`), so the folder the origin
    // check compares with is fixed per cache key (`db_path`).
    let base_dir_name = db_path
        .parent()
        .and_then(|dir| dir.file_name())
        .and_then(|name| name.to_str());
    if table_found {
        let proj = SUMMARY_COLUMNS
            .iter()
            .map(|&c| {
                if cols.contains(c) {
                    format!("\"{c}\" AS \"{c}\"")
                } else {
                    format!("NULL AS \"{c}\"")
                }
            })
            .collect::<Vec<_>>()
            .join(", ");

        // Never use `COALESCE(col, '') DESC` — in SQLite TEXT sorts higher than numeric timestamps.
        let order = if cols.contains("last_modified_time") {
            "\"last_modified_time\" DESC"
        } else {
            "1"
        };
        let sql = format!("SELECT {proj} FROM conversation_summaries ORDER BY {order} LIMIT ?1");

        let mut stmt = conn.prepare(&sql)?;
        let mut iter = stmt.query([MAX_SUMMARIES as i64])?;
        while let Some(r) = iter.next()? {
            let Some(cid) = db_str(r, 0) else { continue };
            let workspace_cwd = db_str(r, 4)
                .as_deref()
                .and_then(|raw| first_workspace_path(raw, os));
            rows.push(SummaryRow {
                conversation_id: cid,
                title: db_str(r, 1),
                step_count: db_u64(r, 2),
                last_modified_time: db_epoch(r, 3),
                workspace_cwd,
                status: db_str(r, 5),
                source: db_str(r, 6),
                agent_name: db_str(r, 7),
                parent_conversation_id: db_str(r, 8),
                not_fully_idle: db_bool(r, 9),
                killed: db_bool(r, 10),
                last_user_input_time: db_epoch(r, 11),
                own_origin: is_own_origin(r, APP_DATA_DIR_IDX, base_dir_name),
            });
        }
    }

    let sig_after = db_signature(root, db_path);
    let entry = Arc::new(CachedSummariesDb {
        sig: sig_before.clone(),
        os,
        table_found,
        rows,
    });
    if sig_after.as_ref() == Ok(&sig_before) {
        let mut guard = summaries_db_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(db_path.to_path_buf(), Arc::clone(&entry));
    }
    Ok(entry)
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

/// The origin check of one summary row: its `app_data_dir` is absent, empty or exactly the
/// folder name of the base that holds the summaries database. The value format is not
/// documented, so nothing else counts as own. Only the decision is returned; the value itself
/// is compared in place and never copied.
fn is_own_origin(r: &rusqlite::Row<'_>, idx: usize, base_dir_name: Option<&str>) -> bool {
    let value = match r.get_ref_unwrap(idx) {
        ValueRef::Text(b) => std::str::from_utf8(b).ok().map(str::trim),
        _ => None,
    };
    value
        .filter(|v| !v.is_empty())
        .is_none_or(|v| base_dir_name.is_some_and(|n| v == n))
}

fn db_u64(r: &rusqlite::Row<'_>, idx: usize) -> Option<u64> {
    match r.get_ref_unwrap(idx) {
        ValueRef::Integer(i) if i >= 0 => Some(i as u64),
        _ => None,
    }
}

fn db_bool(r: &rusqlite::Row<'_>, idx: usize) -> bool {
    match r.get_ref_unwrap(idx) {
        ValueRef::Integer(i) => i != 0,
        ValueRef::Text(b) => matches!(std::str::from_utf8(b), Ok("1" | "true" | "TRUE")),
        _ => false,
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

fn first_workspace_path(raw: &str, os: HostOs) -> Option<String> {
    let uris: Vec<String> = serde_json::from_str(raw).ok()?;
    uris.iter().find_map(|uri| decode_file_uri_for(uri, os))
}

fn classify_channel(source: Option<&str>) -> String {
    match source {
        Some(s) if s.to_ascii_uppercase().contains("CLI") => "cli".to_string(),
        _ => "ide".to_string(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StepUsage {
    direct_input: u64,
    output: u64,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    at: Option<f64>,
    #[serde(default)]
    seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct AntigravityFileState {
    started_at: Option<f64>,
    updated_at: Option<f64>,
    user_steps: u64,
    planner_steps: u64,
    error_steps: u64,
    next_seq: u64,
    step_usage: HashMap<u64, StepUsage>,
    #[serde(default)]
    fallback_usage: Vec<StepUsage>,
}

impl AntigravityFileState {
    /// At least one transcript record was recognized (a timestamp, a user/planner/error step
    /// or token usage). Derived from the state only, so cold and warm runs agree.
    fn has_records(&self) -> bool {
        self.started_at.is_some()
            || self.updated_at.is_some()
            || self.user_steps + self.planner_steps + self.error_steps > 0
            || !self.step_usage.is_empty()
            || !self.fallback_usage.is_empty()
    }
}

// Strict allowlist: ONLY scalar metadata & token counters exist — serde skips all other fields
// (`content`, `thinking`, `tool_calls`, etc.) without allocating heap strings!
#[derive(Deserialize)]
struct RawStepMeta {
    #[serde(default)]
    step_index: Option<u64>,
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    created_at: Option<RawTimestamp>,
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    cache_read_tokens: Option<u64>,
    #[serde(default)]
    cache_write_tokens: Option<u64>,
}

fn record_step_tokens(
    state: &mut AntigravityFileState,
    step_index: Option<u64>,
    direct_in: Option<u64>,
    out: Option<u64>,
    cr: Option<u64>,
    cw: Option<u64>,
    at: Option<f64>,
) {
    let (Some(di), Some(o)) = (direct_in, out) else {
        return;
    };
    if di == 0 && o == 0 && cr.unwrap_or(0) == 0 && cw.unwrap_or(0) == 0 {
        return;
    }
    state.next_seq = state.next_seq.saturating_add(1);
    let seq = state.next_seq;
    match step_index {
        Some(idx) => {
            let first_at = state.step_usage.get(&idx).and_then(|u| u.at).or(at);
            state.step_usage.insert(
                idx,
                StepUsage {
                    direct_input: di,
                    output: o,
                    cache_read: cr,
                    cache_write: cw,
                    at: first_at,
                    seq,
                },
            );
        }
        None => {
            // Stored separately from `step_usage` so unindexed records can never collide with step_index 0.
            state.fallback_usage.push(StepUsage {
                direct_input: di,
                output: o,
                cache_read: cr,
                cache_write: cw,
                at,
                seq,
            });
        }
    }
}

fn consume_step_meta(state: &mut AntigravityFileState, bytes: &[u8]) -> Result<(), ()> {
    let Ok(step) = serde_json::from_slice::<RawStepMeta>(bytes) else {
        return Err(());
    };
    let ts = parse_raw_timestamp(step.created_at.as_ref());
    if let Some(t) = ts {
        state.started_at = Some(state.started_at.map_or(t, |s| s.min(t)));
        state.updated_at = Some(state.updated_at.map_or(t, |u| u.max(t)));
    }
    match step.kind.as_deref() {
        Some("USER_INPUT") => state.user_steps = state.user_steps.saturating_add(1),
        Some("PLANNER_RESPONSE") => {
            state.planner_steps = state.planner_steps.saturating_add(1);
            record_step_tokens(
                state,
                step.step_index,
                step.input_tokens,
                step.output_tokens,
                step.cache_read_tokens,
                step.cache_write_tokens,
                ts,
            );
        }
        _ => {}
    }
    if step.status.as_deref() == Some("ERROR") {
        state.error_steps = state.error_steps.saturating_add(1);
    }
    Ok(())
}

struct CachedConvModel {
    sig: DbSignature,
    model: ConvModel,
}

fn conv_model_cache() -> &'static Mutex<HashMap<PathBuf, CachedConvModel>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedConvModel>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Read the latest allowlisted model identifier from small (`<= 16 KiB`) response-metadata rows
/// in `conversations/<id>.db`'s `gen_metadata` table. Never selects `steps`, `step_payload`, or
/// large request-snapshot blobs. `gen_metadata` is resolved like SQLite resolves names; a view
/// or virtual table under that name is [`ConvModel::Unknown`] and never read.
fn read_conversation_model_cached(root: &Path, db_path: &Path) -> rusqlite::Result<ConvModel> {
    let sig_before = db_signature(root, db_path).map_err(crate::admit::rejection_to_sqlite)?;
    {
        let guard = conv_model_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.get(db_path)
            && hit.sig == sig_before
        {
            return Ok(hit.model.clone());
        }
    }

    let conn = open_sqlite_readonly(root, db_path)?;
    let object = schema_object(&conn, "gen_metadata")?;
    let cols: HashSet<String> = match object {
        SchemaObject::Table => match conn.prepare("PRAGMA table_info(gen_metadata)") {
            Ok(mut stmt) => stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map(|it| it.flatten().map(|c| c.to_ascii_lowercase()).collect())
                .unwrap_or_default(),
            Err(_) => HashSet::new(),
        },
        _ => HashSet::new(),
    };

    let mut model: Option<String> = None;
    if cols.contains("data") {
        let where_clause = if cols.contains("size") {
            "size > 0 AND size <= ?1 AND length(data) > 0 AND length(data) <= ?1"
        } else {
            "length(data) > 0 AND length(data) <= ?1"
        };
        let order_clause = if cols.contains("idx") {
            "\"idx\" DESC"
        } else {
            "rowid DESC"
        };
        let sql = format!(
            "SELECT data FROM gen_metadata WHERE {where_clause} ORDER BY {order_clause} LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query([
            MAX_GEN_METADATA_BLOB_BYTES as i64,
            MAX_GEN_METADATA_SCAN_ROWS,
        ])?;
        while let Some(r) = rows.next()? {
            if let ValueRef::Blob(bytes) = r.get_ref_unwrap(0)
                && let Some(found) = extract_gen_metadata_model(bytes)
            {
                model = Some(found);
                break;
            }
        }
    }

    let result = if object == SchemaObject::Other {
        ConvModel::Unknown
    } else {
        ConvModel::Read(model)
    };
    let sig_after = db_signature(root, db_path);
    if let Ok(sig_after) = sig_after
        && sig_after == sig_before
    {
        let mut guard = conv_model_cache().lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= MAX_CONV_MODEL_CACHE_ENTRIES && !guard.contains_key(db_path) {
            guard.clear();
        }
        guard.insert(
            db_path.to_path_buf(),
            CachedConvModel {
                sig: sig_after,
                model: result.clone(),
            },
        );
    }
    Ok(result)
}

/// Strictly allowlisted zero-copy protobuf extractor for Antigravity `gen_metadata` response rows:
/// - Rejects blobs larger than `MAX_GEN_METADATA_BLOB_BYTES`.
/// - Rejects any blob containing top-level field 3 (request-snapshot rows holding prompt history).
/// - Validates the entire wire framing before extracting ONLY `top field 1 -> sub-field 19`.
/// - Accepts ONLY strict ASCII model identifier strings (`is_valid_model_id`).
fn extract_gen_metadata_model(blob: &[u8]) -> Option<String> {
    if blob.is_empty() || blob.len() > MAX_GEN_METADATA_BLOB_BYTES {
        return None;
    }
    let mut pos = 0usize;
    let mut response_meta: Option<&[u8]> = None;
    while pos < blob.len() {
        let (field_num, wire_type, payload) = next_pb_field(blob, &mut pos)?;
        if field_num == 3 {
            // Top-level field 3 marks a request-snapshot blob (contains prompt/conversation text).
            return None;
        }
        if field_num == 1 {
            if wire_type != 2 {
                return None;
            }
            response_meta = Some(payload);
        }
    }

    let meta = response_meta?;
    let mut inner_pos = 0usize;
    let mut model: Option<String> = None;
    while inner_pos < meta.len() {
        let (sub_field, sub_wt, sub_payload) = next_pb_field(meta, &mut inner_pos)?;
        if sub_field == 19 {
            if sub_wt != 2 {
                return None;
            }
            let raw = std::str::from_utf8(sub_payload).ok()?;
            if !is_valid_model_id(raw) {
                return None;
            }
            model = Some(raw.to_string());
        }
    }
    model
}

fn is_valid_model_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/' | b'+'))
}

fn read_pb_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for step in 0..10 {
        let &b = buf.get(*pos)?;
        *pos += 1;
        if step == 9 && b > 1 {
            return None;
        }
        val |= u64::from(b & 0x7f) << shift;
        if (b & 0x80) == 0 {
            return Some(val);
        }
        shift += 7;
    }
    None
}

fn next_pb_field<'a>(buf: &'a [u8], pos: &mut usize) -> Option<(u32, u8, &'a [u8])> {
    let tag = read_pb_varint(buf, pos)?;
    let field_num = u32::try_from(tag >> 3).ok()?;
    if field_num == 0 {
        return None;
    }
    let wire_type = (tag & 7) as u8;
    match wire_type {
        0 => {
            read_pb_varint(buf, pos)?;
            Some((field_num, 0, &[]))
        }
        1 => {
            let end = pos.checked_add(8)?;
            let slice = buf.get(*pos..end)?;
            *pos = end;
            Some((field_num, 1, slice))
        }
        2 => {
            let len = usize::try_from(read_pb_varint(buf, pos)?).ok()?;
            let end = pos.checked_add(len)?;
            let slice = buf.get(*pos..end)?;
            *pos = end;
            Some((field_num, 2, slice))
        }
        5 => {
            let end = pos.checked_add(4)?;
            let slice = buf.get(*pos..end)?;
            *pos = end;
            Some((field_num, 5, slice))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SYNTHETIC: the process-wide summaries cache keeps only the origin decision,
    /// never the raw `app_data_dir` value (it may hold a path). The decisions are the same as
    /// before: absent/empty or the base's own folder name is own, anything else is a copy.
    #[test]
    fn summaries_cache_keeps_only_the_origin_decision() {
        const CANARY: &str = "CANARY_GRC_AGY_APP_DATA_DIR";
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("antigravity-ide");
        std::fs::create_dir_all(&base).unwrap();
        let db = base.join(SUMMARIES_DB);
        {
            let conn = crate::admit::open_test_fixture_db(&db);
            conn.execute_batch(
                "CREATE TABLE conversation_summaries (
                    conversation_id TEXT, title TEXT, last_modified_time INTEGER,
                    app_data_dir TEXT
                );",
            )
            .unwrap();
            let foreign = format!("/synthetic/{CANARY}/antigravity");
            for (id, app) in [
                ("c-null", None),
                ("c-empty", Some("  ")),
                ("c-own", Some("antigravity-ide")),
                ("c-own-padded", Some(" antigravity-ide\n")),
                ("c-other-base", Some("antigravity")),
                ("c-foreign", Some(foreign.as_str())),
            ] {
                conn.execute(
                    "INSERT INTO conversation_summaries VALUES (?1, 'Synthetic', 1, ?2)",
                    rusqlite::params![id, app],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO conversation_summaries VALUES ('c-blob', 'Synthetic', 1, ?1)",
                [CANARY.as_bytes()],
            )
            .unwrap();
        }
        let sig = db_signature(&base, &db).unwrap();
        let cached = read_summaries_cached(&base, &db, sig, HostOs::current()).unwrap();
        let own: BTreeMap<&str, bool> = cached
            .rows
            .iter()
            .map(|r| (r.conversation_id.as_str(), r.own_origin))
            .collect();
        let expected: BTreeMap<&str, bool> = [
            ("c-null", true),
            ("c-empty", true),
            ("c-own", true),
            ("c-own-padded", true),
            ("c-other-base", false),
            ("c-foreign", false),
            ("c-blob", true),
        ]
        .into_iter()
        .collect();
        assert_eq!(own, expected);
        for row in &cached.rows {
            let kept = [
                Some(row.conversation_id.as_str()),
                row.title.as_deref(),
                row.workspace_cwd.as_deref(),
                row.status.as_deref(),
                row.source.as_deref(),
                row.agent_name.as_deref(),
                row.parent_conversation_id.as_deref(),
            ];
            assert!(
                kept.iter().flatten().all(|v| !v.contains(CANARY)),
                "app_data_dir value retained"
            );
        }
    }

    fn push_varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn push_bytes_field(out: &mut Vec<u8>, field_num: u32, data: &[u8]) {
        push_varint(out, (u64::from(field_num) << 3) | 2);
        push_varint(out, data.len() as u64);
        out.extend_from_slice(data);
    }

    fn push_varint_field(out: &mut Vec<u8>, field_num: u32, v: u64) {
        push_varint(out, u64::from(field_num) << 3);
        push_varint(out, v);
    }

    fn make_response_blob(model: &str) -> Vec<u8> {
        let mut inner = Vec::new();
        push_varint_field(&mut inner, 3, 1535);
        push_bytes_field(&mut inner, 19, model.as_bytes());
        let mut top = Vec::new();
        push_bytes_field(&mut top, 2, b"\x26\x27");
        push_bytes_field(&mut top, 4, b"14384912-c128-4600-b436-1272c63b172d");
        push_bytes_field(&mut top, 1, &inner);
        top
    }

    #[test]
    fn extracts_model_from_valid_response_metadata_blob() {
        let blob = make_response_blob("gemini-4-neon");
        assert_eq!(
            extract_gen_metadata_model(&blob).as_deref(),
            Some("gemini-4-neon")
        );
        let claude = make_response_blob("claude-opus-5-5-high");
        assert_eq!(
            extract_gen_metadata_model(&claude).as_deref(),
            Some("claude-opus-5-5-high")
        );
    }

    #[test]
    fn rejects_request_snapshot_blob_with_top_field_3_before_or_after_field_1() {
        let mut inner = Vec::new();
        push_bytes_field(&mut inner, 19, b"should-never-extract");

        let mut before = Vec::new();
        push_bytes_field(&mut before, 3, b"request-config");
        push_bytes_field(&mut before, 1, &inner);
        assert_eq!(extract_gen_metadata_model(&before), None);

        let mut after = Vec::new();
        push_bytes_field(&mut after, 1, &inner);
        push_bytes_field(&mut after, 3, b"request-config");
        assert_eq!(extract_gen_metadata_model(&after), None);
    }

    #[test]
    fn rejects_oversized_malformed_or_freetext_blobs() {
        let freetext = make_response_blob("user prompt with spaces");
        assert_eq!(extract_gen_metadata_model(&freetext), None);

        let mut truncated = make_response_blob("gemini-4-neon");
        truncated.pop();
        assert_eq!(extract_gen_metadata_model(&truncated), None);

        let mut oversized = make_response_blob("gemini-4-neon");
        push_bytes_field(&mut oversized, 8, &vec![b'a'; MAX_GEN_METADATA_BLOB_BYTES]);
        assert_eq!(extract_gen_metadata_model(&oversized), None);
    }
}
