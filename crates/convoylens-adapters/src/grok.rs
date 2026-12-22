//! Read-only parallel adapter for Grok Build local sessions
//! (`<grok home>/sessions/<url-encoded cwd>/<session id>/updates.jsonl`).
//!
//! **Locations** (`xai-org/grok-build` @2bdd1d6, crate version 1.0.45;
//! later versions are not verified): `GROK_HOME` (non-empty value used verbatim as the Grok
//! home) in addition to `<home>/.grok`, plus user-chosen custom Grok homes (read
//! exactly like `GROK_HOME`); `sessions/` and `active_sessions.json` live below the
//! Grok home. Windows has no special folder (`%USERPROFILE%\.grok` = `<home>/.grok`).
//!
//! Strictly omits `session_summary`, `last_recap`, `last_turn_summary`, `chat_history.jsonl`,
//! `system_prompt.txt`, and `prompt_context.json`.

use crate::admit::{PhysicalDedup, admit_dir, admit_file, walk_files};
use crate::common::{
    Adapter, AdapterOutput, CollectContext, Presence, RawTimestamp, add_bucket, bucket_list,
    conservative_status, contains_bytes, file_mtime_epoch, parse_raw_timestamp, read_json_typed,
    read_jsonl_incremental, unknown_format_warning,
};
use crate::liveness::inspect_pid;
use crate::locations::{LocationCandidate, Origin, Role, ScanEnv, dedup_candidates};
use convoylens_core::model::{
    ModelUsage, Relation, Session, Status, derive_project_from_cwd, prefixed_id,
};
use convoylens_core::sources::{StoreReport, StoreStatus};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

const SOURCE: &str = "Grok";
const ADAPTER_ID: &str = "grok";
const DEFAULT_PROFILE: &str = "default";
const TURN_STALE_SECS: f64 = 900.0;
const MAX_SIDECAR_BYTES: u64 = 2 * 1024 * 1024;
/// Per-session sidecar files next to `updates.jsonl` (metadata only, typed allowlists).
const SIDECARS: [&str; 3] = ["summary.json", "signals.json", "resources_state.json"];
const MAX_REGISTRY_BYTES: u64 = 1024 * 1024;
/// The only environment variable of this adapter (allowlisted in `locations::ENV_ALLOWLIST`).
const ENV_GROK_HOME: &str = "GROK_HOME";
const SESSIONS_FORMAT: &str = "Grok Build sessions (updates.jsonl)";
const SESSIONS_EXPECTED: &str = "sessions/<cwd>/<session>/updates.jsonl";
const UPDATES_EXPECTED: &str = "ACP session updates with a sessionId in updates.jsonl";

pub struct GrokAdapter;

impl GrokAdapter {
    /// Grok homes in priority order: `GROK_HOME` (what Grok itself uses when it is set), then
    /// the default `<home>/.grok`, then user-chosen custom Grok homes (`Role::AgentRoot`,
    /// read exactly like `GROK_HOME`). Nothing hides the default.
    fn root_candidates(env: &ScanEnv) -> Vec<LocationCandidate> {
        env.env_candidate(ENV_GROK_HOME, Role::AgentRoot)
            .into_iter()
            .chain([LocationCandidate::at_default(
                env.home().join(".grok"),
                Role::AgentRoot,
            )])
            .chain(
                env.custom_candidates(ADAPTER_ID)
                    .into_iter()
                    .filter(|c| c.role == Role::AgentRoot),
            )
            .collect()
    }
}

impl Adapter for GrokAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        SOURCE
    }

    fn accent_color(&self) -> &'static str {
        "#c08cf0"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        Self::root_candidates(env)
    }

    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        Self::root_candidates(env)
            .into_iter()
            .map(|c| c.path.join("sessions"))
            .filter(|base| base.is_dir())
            .collect()
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        // Stat only. A `sessions` entry that exists but would be refused (link) still counts:
        // collect then reports it as `Rejected`.
        for c in Self::root_candidates(env) {
            let base = c.path.join("sessions");
            if std::fs::symlink_metadata(&base).is_ok() {
                return Presence::indicators(Some(match c.origin {
                    Origin::Default => "~/.grok/sessions".to_string(),
                    _ => base.to_string_lossy().into_owned(),
                }));
            }
        }
        Presence::Absent
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let mut warnings = Vec::new();
        let mut stores: Vec<StoreReport> = Vec::new();
        let mut registry: HashMap<String, Vec<u32>> = HashMap::new();

        /// One `updates.jsonl` to parse, with the Grok home it was found under.
        struct Job {
            root: PathBuf,
            store: usize,
            updates: PathBuf,
            /// Which sidecars (`summary.json`, `signals.json`, `resources_state.json`) are
            /// read for this session: each physical file once per run, decided after
            /// admission.
            sidecars: [bool; 3],
        }
        /// Per-store evidence for the store status.
        #[derive(Default)]
        struct StoreEvidence {
            recognized: bool,
            unreadable: bool,
            non_empty_unrecognized: bool,
            update_files: usize,
            other_files: usize,
        }
        let mut evidence: Vec<StoreEvidence> = Vec::new();
        let mut jobs: Vec<Job> = Vec::new();
        let mut physical = PhysicalDedup::default();

        // Every Grok home once (variable = default, aliases), then its `sessions` store.
        for candidate in dedup_candidates(Self::root_candidates(ctx.env)) {
            let root = candidate.path;
            let base = root.join("sessions");
            match admit_dir(&root, &base) {
                Ok(()) => {}
                Err(crate::admit::Rejection::Missing) => continue,
                Err(rejection) => {
                    stores.push(StoreReport::new(
                        &base,
                        ctx.home,
                        candidate.origin,
                        StoreStatus::Rejected {
                            reason: rejection.reason().to_string(),
                        },
                    ));
                    evidence.push(StoreEvidence::default());
                    continue;
                }
            }
            let store = stores.len();
            stores.push(StoreReport::new(
                &base,
                ctx.home,
                candidate.origin,
                StoreStatus::RecognizedEmpty {
                    format: SESSIONS_FORMAT.to_string(),
                },
            ));
            let mut ev = StoreEvidence::default();
            for p in walk_files(&root, &base, None) {
                match p.file_name().and_then(|n| n.to_str()) {
                    Some("updates.jsonl") => {
                        ev.update_files += 1;
                        // The same file under another name (hard link) is read once.
                        if physical.first_visit(&p) {
                            let dir = p.parent().unwrap_or_else(|| Path::new("."));
                            let sidecars = SIDECARS.map(|name| {
                                let sidecar = dir.join(name);
                                admit_file(&root, &sidecar).is_ok()
                                    && physical.first_visit(&sidecar)
                            });
                            jobs.push(Job {
                                root: root.clone(),
                                store,
                                updates: p,
                                sidecars,
                            });
                        }
                    }
                    // `.cwd` only records the original path of a long directory name.
                    Some(".cwd") => {}
                    _ => ev.other_files += 1,
                }
            }
            evidence.push(ev);
            for (sid, pids) in read_registry(&root) {
                registry.entry(sid).or_default().extend(pids);
            }
        }
        if jobs.is_empty() && stores.is_empty() {
            return AdapterOutput::default();
        }

        struct ParsedGrokSession {
            store: usize,
            updates: PathBuf,
            /// Size of `updates.jsonl` at admission (`None` if it was not admitted).
            len: Option<u64>,
            state: GrokFileState,
            malformed: usize,
            io_warn: Option<String>,
            summary: Option<RawGrokSummary>,
            signals: Option<RawGrokSignals>,
            reported: Vec<String>,
        }

        let parsed: Vec<ParsedGrokSession> = jobs
            .par_iter()
            .map(|job| {
                let (root, path) = (&job.root, &job.updates);
                let len = admit_file(root, path).ok().map(|f| f.len());
                let res = read_jsonl_incremental(
                    "grok",
                    root,
                    path,
                    ctx.cache,
                    GrokFileState::default,
                    grok_line_filter,
                    consume_grok_line,
                );
                let dir = path.parent().unwrap_or_else(|| Path::new("."));
                let [read_summary, read_signals, read_resources] = job.sidecars;
                let summary = read_summary
                    .then(|| {
                        read_json_typed::<RawGrokSummary>(
                            root,
                            &dir.join(SIDECARS[0]),
                            MAX_SIDECAR_BYTES,
                        )
                        .ok()
                    })
                    .flatten();
                let signals = read_signals
                    .then(|| {
                        read_json_typed::<RawGrokSignals>(
                            root,
                            &dir.join(SIDECARS[1]),
                            MAX_SIDECAR_BYTES,
                        )
                        .ok()
                    })
                    .flatten();
                let reported = if read_resources {
                    read_reported_completions(root, dir)
                } else {
                    Vec::new()
                };
                ParsedGrokSession {
                    store: job.store,
                    updates: path.clone(),
                    len,
                    state: res.state,
                    malformed: res.malformed,
                    io_warn: res.io_warning,
                    summary,
                    signals,
                    reported,
                }
            })
            .collect();

        let mut rows: HashMap<String, Session> = HashMap::new();
        let mut reports: HashMap<String, Vec<String>> = HashMap::new();

        // Store evidence comes from the (possibly cached) parser state, never from `malformed`
        // (it is 0 on a cache hit). It is settled before any session is built, so
        // a store reported as `UnknownFormat` materializes none of its rows.
        for item in &parsed {
            let ev = &mut evidence[item.store];
            if item.state.is_recognized() {
                ev.recognized = true;
            } else if item.io_warn.is_some() {
                ev.unreadable = true;
            } else if item.len != Some(0) {
                ev.non_empty_unrecognized = true;
            }
        }
        // One status per `sessions` store. Positive evidence wins over a read
        // problem, which wins over an unrecognized layout; a store without any file of the
        // known layout is empty, a store holding only other files has an unknown format.
        for (store, ev) in stores.iter_mut().zip(&evidence) {
            if matches!(store.status, StoreStatus::Rejected { .. }) {
                continue;
            }
            store.status = if ev.recognized {
                StoreStatus::Recognized {
                    format: SESSIONS_FORMAT.to_string(),
                }
            } else if ev.unreadable {
                StoreStatus::Unreadable {
                    detail: "session updates could not be read".to_string(),
                }
            } else if ev.update_files == 0 && ev.other_files > 0 {
                StoreStatus::UnknownFormat {
                    expected: SESSIONS_EXPECTED.to_string(),
                }
            } else if ev.non_empty_unrecognized {
                StoreStatus::UnknownFormat {
                    expected: UPDATES_EXPECTED.to_string(),
                }
            } else {
                StoreStatus::RecognizedEmpty {
                    format: SESSIONS_FORMAT.to_string(),
                }
            };
        }

        for item in parsed {
            let ParsedGrokSession {
                store,
                updates,
                len,
                state,
                malformed,
                io_warn,
                summary,
                signals,
                reported,
            } = item;

            let skip_unrecognized = !state.is_recognized() && io_warn.is_none() && len != Some(0);
            let unknown_store = matches!(stores[store].status, StoreStatus::UnknownFormat { .. });

            if let Some(w) = io_warn {
                warnings.push(format!("Grok {w}"));
            }
            if malformed > 0 {
                warnings.push(format!(
                    "Grok skipped {malformed} malformed/partial record(s): {}",
                    updates.display()
                ));
            }
            // A non-empty file in which no known line was understood is not shown as a
            // session (the store reports the unknown format); an empty one is a session that
            // has just started, unless its store as a whole is of an unknown format (its
            // warning says that no session from it is shown).
            if skip_unrecognized || unknown_store {
                continue;
            }
            let dir = updates.parent().unwrap_or_else(|| Path::new("."));
            let dir_name = dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let session_id = state.session_id.clone().unwrap_or(dir_name);
            if session_id.is_empty() {
                warnings.push(format!("Grok session has no ID: {}", updates.display()));
                continue;
            }

            let mut row = Session::new(
                prefixed_id(SOURCE, DEFAULT_PROFILE, &session_id),
                SOURCE,
                DEFAULT_PROFILE,
                updates.to_string_lossy(),
            );
            row.title = summary
                .as_ref()
                .and_then(|s| s.generated_title.as_deref())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            row.model = state
                .model
                .clone()
                .or_else(|| {
                    summary
                        .as_ref()
                        .and_then(|s| s.current_model_id.as_deref())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .or_else(|| {
                    signals
                        .as_ref()
                        .and_then(|s| s.primary_model_id.as_deref())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                });

            let summary_updated = summary.as_ref().and_then(|s| {
                parse_raw_timestamp(s.last_active_at.as_ref())
                    .or_else(|| parse_raw_timestamp(s.updated_at.as_ref()))
            });
            let modified = file_mtime_epoch(&updates);
            row.updated_at = [state.updated_at, summary_updated, modified]
                .into_iter()
                .flatten()
                .reduce(f64::max);

            let has_usage = state.latest_usage.is_some();
            let cancelled_before_response = !has_usage && state.cancelled_before_response();
            let unknown_prefix = if has_usage {
                ""
            } else if cancelled_before_response {
                "Grok turn cancelled before a response; no usage reported; token totals unknown; "
            } else {
                "Grok log has no completed usage record; token totals unknown; "
            };
            if let Some(ref usage) = state.latest_usage {
                row.input_tokens = usage.input_tokens;
                row.output_tokens = usage.output_tokens;
                row.cache_read_tokens = usage.cache_read_tokens;
                row.cache_write_tokens = usage.cache_write_tokens;
                if row.input_tokens.is_none() && row.output_tokens.is_none() {
                    row.total_tokens_reported = usage.total_tokens;
                }
                if !usage.model_usage.is_empty() {
                    if usage.model_usage.len() > 1 {
                        row.mixed_model = true;
                    }
                    row.model_usage = Some(usage.model_usage.clone());
                }
            } else if !cancelled_before_response {
                warnings.push(format!(
                    "Grok token totals unknown (no turn_completed usage): {}",
                    updates.display()
                ));
            }

            row.context_tokens = signals
                .as_ref()
                .and_then(|s| s.context_tokens_used)
                .or(state.stream_context);
            row.context_limit = signals.as_ref().and_then(|s| s.context_window_tokens);

            let (st, default_ev) =
                conservative_status(row.updated_at, ctx.now, false, state.completed);
            row.status = st;
            row.evidence = format!("{unknown_prefix}{default_ev}");

            apply_metadata(&mut row, summary.as_ref(), signals.as_ref(), ctx.home);
            row.usage_buckets = bucket_list(&state.buckets);

            // Live process check: registry first, then open_files fallback
            let mut holder: Option<(u32, String)> = None;
            if let Some(pids) = registry.get(&session_id) {
                for &pid in pids {
                    if let Some(info) = inspect_pid(pid)
                        && info.alive
                        && let Some(comm) = info.comm
                        && comm.to_ascii_lowercase().contains("grok")
                    {
                        holder = Some((pid, comm));
                        break;
                    }
                }
            }
            if holder.is_none() {
                let canon = std::fs::canonicalize(&updates).unwrap_or_else(|_| updates.clone());
                if let Some(h) = ctx.open_files.get(&canon).and_then(|hs| {
                    hs.iter()
                        .find(|h| h.comm.to_ascii_lowercase().contains("grok"))
                }) {
                    holder = Some((h.pid, h.comm.clone()));
                }
            }

            if let Some((pid, comm)) = holder {
                row.live = Some(true);
                let who = format!("Grok process PID {pid} ({comm}) open");
                if !state.running {
                    row.evidence.push_str(&format!("; {who}"));
                } else {
                    let last = state.turn_at.or(state.updated_at);
                    if last.is_some_and(|t| ctx.now - t <= TURN_STALE_SECS) {
                        row.status = Status::Active;
                        row.evidence = format!("{unknown_prefix}{who}; turn running");
                    } else {
                        row.evidence.push_str(&format!(
                            "; turn open but no update for >{TURN_STALE_SECS:.0}s"
                        ));
                    }
                }
            }

            // The same session id in two files: the newer one wins; on a tie the file found
            // first (higher-priority location, then path order) stays. Never summed.
            let replace = rows
                .get(&session_id)
                .is_none_or(|e| row.updated_at.unwrap_or(0.0) > e.updated_at.unwrap_or(0.0));
            if replace {
                rows.insert(session_id.clone(), row);
                reports.insert(session_id, reported);
            }
        }

        link_parents(&mut rows, &reports);

        let mut sessions: Vec<Session> = rows.into_values().collect();
        sessions.sort_by(|a, b| {
            b.updated_at
                .unwrap_or(0.0)
                .total_cmp(&a.updated_at.unwrap_or(0.0))
                .then_with(|| a.id.cmp(&b.id))
        });

        // The unknown-format warnings (exactly one per store and run).
        for store in &stores {
            if let StoreStatus::UnknownFormat { expected } = &store.status {
                warnings.push(unknown_format_warning(SOURCE, store, expected));
            }
        }

        AdapterOutput {
            sessions,
            warnings,
            stores,
        }
    }
}

// Strict typed allowlists for Grok sidecars — NEVER deserialize `session_summary`, `last_recap`,
// `last_turn_summary`, or arbitrary nested `info`/`state` blobs.
#[derive(Deserialize)]
struct RawGrokSummary {
    #[serde(default)]
    generated_title: Option<String>,
    #[serde(default)]
    current_model_id: Option<String>,
    #[serde(default)]
    last_active_at: Option<RawTimestamp>,
    #[serde(default)]
    updated_at: Option<RawTimestamp>,
    #[serde(default)]
    created_at: Option<RawTimestamp>,
    #[serde(default)]
    agent_name: Option<String>,
    #[serde(default)]
    session_kind: Option<String>,
    #[serde(default)]
    reasoning_effort: Option<String>,
    #[serde(default)]
    git_root_dir: Option<String>,
    #[serde(default)]
    head_branch: Option<String>,
    #[serde(default)]
    num_messages: Option<u64>,
    #[serde(default)]
    info: Option<RawGrokSummaryInfo>,
}

#[derive(Deserialize)]
struct RawGrokSummaryInfo {
    #[serde(default)]
    cwd: Option<String>,
}

#[derive(Deserialize)]
struct RawGrokSignals {
    #[serde(rename = "contextTokensUsed", default)]
    context_tokens_used: Option<u64>,
    #[serde(rename = "contextWindowTokens", default)]
    context_window_tokens: Option<u64>,
    #[serde(rename = "primaryModelId", default)]
    primary_model_id: Option<String>,
    #[serde(rename = "agentLinesAdded", default)]
    agent_lines_added: Option<u64>,
    #[serde(rename = "agentLinesRemoved", default)]
    agent_lines_removed: Option<u64>,
    #[serde(rename = "agentFilesTouched", default)]
    agent_files_touched: Option<u64>,
    #[serde(rename = "errorCount", default)]
    error_count: Option<u64>,
    #[serde(rename = "cancellationCount", default)]
    cancellation_count: Option<u64>,
    #[serde(rename = "compactionCount", default)]
    compaction_count: Option<u64>,
}

#[derive(Deserialize)]
struct RawGrokResourcesState {
    #[serde(default)]
    state: Option<RawGrokResourcesInner>,
}

#[derive(Deserialize)]
struct RawGrokResourcesInner {
    #[serde(rename = "grok_build.ReportedTaskCompletions", default)]
    reported_tasks: Option<RawReportedTasks>,
}

#[derive(Deserialize)]
struct RawReportedTasks {
    #[serde(default)]
    reported: Vec<String>,
}

#[derive(Deserialize)]
struct RawActiveSessionEntry {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(rename = "sessionId", default)]
    session_id_camel: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    pid: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GrokUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    total_tokens: Option<u64>,
    model_usage: Vec<ModelUsage>,
}

impl GrokUsage {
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

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct GrokFileState {
    session_id: Option<String>,
    updated_at: Option<f64>,
    turn_at: Option<f64>,
    model: Option<String>,
    stream_context: Option<u64>,
    latest_usage: Option<GrokUsage>,
    completed: bool,
    running: bool,
    buckets: BTreeMap<i64, u64>,
    max_total: Option<u64>,
    /// Number of `turn_completed` records seen.
    turns_completed: u32,
    /// `turn_completed` records whose `stop_reason` is `cancelled`.
    turns_cancelled: u32,
    /// Whether any agent-side update (message, thought, plan, tool call) was seen.
    agent_output: bool,
}

impl GrokFileState {
    /// At least one line of the known ACP update layout was understood. Derived from fields
    /// that were already part of the cached state, so a cache hit gives the same answer.
    fn is_recognized(&self) -> bool {
        self.session_id.is_some()
            || self.model.is_some()
            || self.latest_usage.is_some()
            || self.turns_completed > 0
            || self.agent_output
            || self.running
            || self.completed
    }

    /// Every completed turn was cancelled before the agent produced any output, so Grok had
    /// nothing to report as usage. Token totals stay unknown, but the gap is expected.
    fn cancelled_before_response(&self) -> bool {
        self.turns_completed > 0
            && self.turns_cancelled == self.turns_completed
            && !self.agent_output
    }
}

fn grok_line_filter(line: &[u8]) -> bool {
    contains_bytes(line, b"\"sessionUpdate\"") || contains_bytes(line, b"\"sessionId\"")
}

#[derive(Deserialize)]
struct RawGrokLine {
    #[serde(default)]
    timestamp: Option<RawTimestamp>,
    #[serde(default)]
    params: Option<RawGrokParams>,
}

#[derive(Deserialize)]
struct RawGrokParams {
    #[serde(rename = "sessionId", default)]
    session_id: Option<String>,
    #[serde(default)]
    update: Option<RawGrokUpdate>,
    #[serde(rename = "_meta", default)]
    meta: Option<RawGrokParamsMeta>,
}

#[derive(Deserialize)]
struct RawGrokParamsMeta {
    #[serde(rename = "totalTokens", default)]
    total_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct RawGrokUpdate {
    #[serde(rename = "sessionUpdate", default)]
    session_update: Option<String>,
    #[serde(rename = "_meta", default)]
    meta: Option<RawGrokUpdateMeta>,
    #[serde(default)]
    usage: Option<RawGrokUsage>,
    /// Enum-like turn outcome (`end_turn`, `cancelled`, ...); never free text.
    #[serde(alias = "stopReason", default)]
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct RawGrokUpdateMeta {
    #[serde(rename = "modelId", default)]
    model_id: Option<String>,
}

#[derive(Deserialize)]
struct RawGrokUsage {
    #[serde(rename = "inputTokens", default)]
    input_tokens: Option<u64>,
    #[serde(rename = "outputTokens", default)]
    output_tokens: Option<u64>,
    #[serde(rename = "cachedReadTokens", default)]
    cached_read_tokens: Option<u64>,
    #[serde(rename = "cacheCreationTokens", default)]
    cache_creation_tokens: Option<u64>,
    #[serde(rename = "totalTokens", default)]
    total_tokens: Option<u64>,
    #[serde(rename = "modelUsage", default)]
    model_usage: Option<BTreeMap<String, RawGrokModelUsage>>,
}

#[derive(Deserialize)]
struct RawGrokModelUsage {
    #[serde(rename = "inputTokens", default)]
    input_tokens: Option<u64>,
    #[serde(rename = "outputTokens", default)]
    output_tokens: Option<u64>,
    #[serde(rename = "cachedReadTokens", default)]
    cached_read_tokens: Option<u64>,
    #[serde(rename = "cacheCreationTokens", default)]
    cache_creation_tokens: Option<u64>,
}

impl RawGrokUsage {
    fn into_usage(self) -> Option<GrokUsage> {
        if self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.cached_read_tokens.is_none()
            && self.cache_creation_tokens.is_none()
            && self.total_tokens.is_none()
        {
            return None;
        }
        // Honest accounting: only derive total_tokens when both input and output are present.
        let total = self
            .total_tokens
            .or_else(|| match (self.input_tokens, self.output_tokens) {
                (Some(i), Some(o)) => Some(i.saturating_add(o)),
                _ => None,
            });
        let model_usage = self
            .model_usage
            .map(|map| {
                map.into_iter()
                    .filter(|(_, u)| {
                        u.input_tokens.is_some()
                            || u.output_tokens.is_some()
                            || u.cached_read_tokens.is_some()
                            || u.cache_creation_tokens.is_some()
                    })
                    .map(|(model, u)| ModelUsage {
                        model,
                        input_tokens: u.input_tokens,
                        output_tokens: u.output_tokens,
                        cache_read_tokens: u.cached_read_tokens,
                        cache_write_tokens: u.cache_creation_tokens,
                        ..ModelUsage::default()
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(GrokUsage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cached_read_tokens,
            cache_write_tokens: self.cache_creation_tokens,
            total_tokens: total,
            model_usage,
        })
    }
}

fn consume_grok_line(state: &mut GrokFileState, bytes: &[u8]) -> Result<(), ()> {
    let Ok(item) = serde_json::from_slice::<RawGrokLine>(bytes) else {
        return Err(());
    };
    let at = parse_raw_timestamp(item.timestamp.as_ref());
    if let Some(ts) = at {
        state.updated_at = Some(state.updated_at.map_or(ts, |u| u.max(ts)));
    }
    let Some(params) = item.params else {
        return Ok(());
    };
    if let Some(sid) = params.session_id.filter(|s| !s.is_empty()) {
        state.session_id = Some(sid);
    }
    if let Some(tok) = params.meta.and_then(|m| m.total_tokens) {
        state.stream_context = Some(tok);
    }
    let Some(update) = params.update else {
        return Ok(());
    };
    if let Some(model) = update
        .meta
        .and_then(|m| m.model_id)
        .filter(|s| !s.is_empty())
    {
        state.model = Some(model);
    }
    let kind = update.session_update.as_deref().unwrap_or("");
    if matches!(
        kind,
        "agent_thought_chunk" | "agent_message_chunk" | "tool_call" | "tool_call_update" | "plan"
    ) {
        state.agent_output = true;
    }
    if matches!(
        kind,
        "user_message_chunk"
            | "agent_thought_chunk"
            | "agent_message_chunk"
            | "tool_call"
            | "tool_call_update"
    ) {
        state.completed = false;
    }
    if matches!(
        kind,
        "user_message_chunk"
            | "agent_thought_chunk"
            | "agent_message_chunk"
            | "tool_call"
            | "tool_call_update"
            | "plan"
    ) {
        state.running = true;
        if let Some(ts) = at {
            state.turn_at = Some(state.turn_at.map_or(ts, |u| u.max(ts)));
        }
    } else if kind == "turn_completed" {
        state.running = false;
    }

    if kind != "turn_completed" {
        return Ok(());
    }
    state.completed = true;
    state.turns_completed = state.turns_completed.saturating_add(1);
    if update.stop_reason.as_deref() == Some("cancelled") {
        state.turns_cancelled = state.turns_cancelled.saturating_add(1);
    }
    if let Some(usage) = update.usage.and_then(RawGrokUsage::into_usage) {
        if let Some(total) = usage.total_tokens {
            let prev = state.max_total;
            if prev.is_none_or(|p| total > p) {
                let delta = total.saturating_sub(prev.unwrap_or(0));
                add_bucket(&mut state.buckets, at.or(state.updated_at), delta);
                state.max_total = Some(total);
            }
        }
        let replace = state.latest_usage.as_ref().is_none_or(|old| {
            (usage.is_complete(), usage.size()) >= (old.is_complete(), old.size())
        });
        if replace {
            state.latest_usage = Some(usage);
        }
    }
    Ok(())
}

fn read_registry(root: &Path) -> HashMap<String, Vec<u32>> {
    let path = root.join("active_sessions.json");
    let Ok(entries) =
        read_json_typed::<Vec<RawActiveSessionEntry>>(root, &path, MAX_REGISTRY_BYTES)
    else {
        return HashMap::new();
    };
    let mut out: HashMap<String, Vec<u32>> = HashMap::new();
    for entry in entries {
        let sid = entry
            .session_id
            .or(entry.session_id_camel)
            .or(entry.id)
            .filter(|s| !s.is_empty());
        let pid = entry.pid.and_then(|p| u32::try_from(p).ok());
        if let (Some(s), Some(p)) = (sid, pid) {
            out.entry(s).or_default().push(p);
        }
    }
    out
}

fn apply_metadata(
    row: &mut Session,
    summary: Option<&RawGrokSummary>,
    signals: Option<&RawGrokSignals>,
    home: &Path,
) {
    if let Some(s) = summary {
        if s.session_kind.as_deref() == Some("subagent") {
            row.relation = Some(Relation::Subagent);
        }
        row.agent_name = s
            .agent_name
            .as_deref()
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        row.reasoning_effort = s
            .reasoning_effort
            .as_deref()
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        if let Some(cwd) = s
            .info
            .as_ref()
            .and_then(|i| i.cwd.as_deref())
            .filter(|v| !v.is_empty())
        {
            row.cwd = Some(cwd.to_string());
        }
        if let Some(root) = s.git_root_dir.as_deref().filter(|v| !v.is_empty()) {
            row.project = derive_project_from_cwd(root, Some(home));
        }
        row.git_branch = s
            .head_branch
            .as_deref()
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        row.message_count = s.num_messages;
        row.started_at = parse_raw_timestamp(s.created_at.as_ref());
    }

    if let Some(sig) = signals {
        row.lines_added = sig.agent_lines_added;
        row.lines_removed = sig.agent_lines_removed;
        row.files_touched = sig.agent_files_touched;
        row.error_count = sig.error_count;
        row.cancel_count = sig.cancellation_count;
        row.compaction_count = sig.compaction_count;
    }
}

fn read_reported_completions(root: &Path, dir: &Path) -> Vec<String> {
    read_json_typed::<RawGrokResourcesState>(root, &dir.join(SIDECARS[2]), MAX_SIDECAR_BYTES)
        .ok()
        .and_then(|r| r.state)
        .and_then(|s| s.reported_tasks)
        .map(|t| t.reported.into_iter().filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

fn would_create_cycle(
    parents: &HashMap<String, String>,
    child: &str,
    candidate_parent: &str,
) -> bool {
    let mut cur = Some(candidate_parent);
    let mut seen = HashSet::new();
    while let Some(node) = cur {
        if node == child {
            return true;
        }
        if !seen.insert(node) {
            return true;
        }
        cur = parents.get(node).map(String::as_str);
    }
    false
}

fn link_parents(rows: &mut HashMap<String, Session>, reports: &HashMap<String, Vec<String>>) {
    let mut parent_order: Vec<&String> = reports.keys().collect();
    parent_order.sort_by(|a, b| {
        let ta = rows.get(*a).and_then(|r| r.updated_at).unwrap_or(0.0);
        let tb = rows.get(*b).and_then(|r| r.updated_at).unwrap_or(0.0);
        tb.total_cmp(&ta).then_with(|| a.cmp(b))
    });

    let mut parents: HashMap<String, String> = HashMap::new();
    for parent in parent_order {
        if let Some(children) = reports.get(parent) {
            for child in children {
                if child != parent
                    && rows.contains_key(child)
                    && !parents.contains_key(child)
                    && !would_create_cycle(&parents, child, parent)
                {
                    parents.insert(child.clone(), parent.clone());
                }
            }
        }
    }

    for (child, parent) in parents {
        let Some(parent_public_id) = rows.get(&parent).map(|r| r.id.clone()) else {
            continue;
        };
        if let Some(row) = rows.get_mut(&child) {
            row.parent_id = Some(parent_public_id);
            if row.relation.is_none() {
                row.relation = Some(Relation::Subagent);
            }
            if !row.evidence.is_empty() {
                row.evidence.push_str("; ");
            }
            row.evidence.push_str("parent reported task completion");
        }
    }
}
