//! Read-only parallel adapter for GitHub Copilot CLI session logs
//! (`<copilot home>/session-state/<session_id>/events.jsonl`).
//!
//! **Locations.** `COPILOT_HOME` replaces the whole
//! `~/.copilot` tree (everything below it moves with it), so it is a second agent root next
//! to the default `<home>/.copilot`; user-chosen custom Copilot homes are read
//! exactly like `COPILOT_HOME`. Older `.copilot` folders under `XDG_CONFIG_HOME` /
//! `XDG_STATE_HOME` are migrated by the CLI to `~/.copilot` at startup; that they ever held
//! sessions is not evidenced and the CLI version is unknown, so **no XDG
//! candidates** exist. The legacy `~/.copilot/history-session-state` (before 0.0.342) is not
//! supported either.
//!
//! **Tokens.** Per-model usage is persisted only in the `session.shutdown` event (since CLI
//! 0.0.422). A session without that event (crashed, running, older CLI) has no tokens from it:
//! the counters stay `None`, never 0. `assistant.usage` events are still read where present
//! (existing behaviour; whether the CLI writes them to disk is not evidenced).
//!
//! Strictly deserializes ONLY lifecycle and usage events (`session.start`, `session.resume`,
//! `session.shutdown`, `assistant.usage`). NEVER reads `user.message`, `assistant.message`,
//! `tool.execution`, `workspace.yaml`, `checkpoints/`, `plan.md`, `session-store.db`,
//! `command-history-state/`, `logs/` or `config.json` auth tokens.

use crate::admit::{PhysicalDedup, admit_dir, admit_file, walk_files};
use crate::common::{
    Adapter, AdapterOutput, CollectContext, Presence, RawTimestamp, add_bucket, bucket_list,
    checked_record_cache, conservative_status, contains_bytes, file_mtime_epoch,
    parse_raw_timestamp, read_jsonl_incremental, unknown_format_warning,
};
use crate::locations::{LocationCandidate, Origin, Role, ScanEnv, dedup_candidates};
use convoylens_core::model::{CostScope, ModelUsage, Session, Status, prefixed_id};
use convoylens_core::sources::{StoreReport, StoreStatus};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

const SOURCE: &str = "Copilot CLI";
const ADAPTER_ID: &str = "copilot-cli";
const DEFAULT_PROFILE: &str = "default";
/// The only environment variable of this adapter (allowlisted in `locations::ENV_ALLOWLIST`).
const ENV_COPILOT_HOME: &str = "COPILOT_HOME";
const SESSIONS_FORMAT: &str = "Copilot CLI session-state (events.jsonl)";
const SESSIONS_EXPECTED: &str = "session-state/<session>/events.jsonl";
const EVENTS_EXPECTED: &str = "session.start / session.shutdown events in events.jsonl";

pub struct CopilotCliAdapter;

impl CopilotCliAdapter {
    /// Copilot homes in priority order: `COPILOT_HOME`, then the default `<home>/.copilot`, then
    /// user-chosen custom Copilot homes (`Role::AgentRoot`: read exactly like
    /// `COPILOT_HOME`). Nothing hides the default.
    fn root_candidates(env: &ScanEnv) -> Vec<LocationCandidate> {
        env.env_candidate(ENV_COPILOT_HOME, Role::AgentRoot)
            .into_iter()
            .chain([LocationCandidate::at_default(
                env.home().join(".copilot"),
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

impl Adapter for CopilotCliAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        SOURCE
    }

    fn accent_color(&self) -> &'static str {
        "#7cc6e8"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        Self::root_candidates(env)
    }

    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        Self::root_candidates(env)
            .into_iter()
            .map(|c| c.path.join("session-state"))
            .filter(|root| root.is_dir())
            .collect()
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        // Stat only. An entry that exists but would be refused (link) still counts: collect
        // then reports it as `Rejected`.
        for c in Self::root_candidates(env) {
            let root = c.path.join("session-state");
            if std::fs::symlink_metadata(&root).is_ok() {
                return Presence::indicators(Some(match c.origin {
                    Origin::Default => "~/.copilot/session-state".to_string(),
                    _ => root.to_string_lossy().into_owned(),
                }));
            }
        }
        Presence::Absent
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        /// One `events.jsonl` to parse, with the Copilot home it was found under.
        struct Job {
            agent_root: PathBuf,
            store: usize,
            events: PathBuf,
        }
        /// Per-store evidence for the store status.
        #[derive(Default)]
        struct StoreEvidence {
            recognized: bool,
            unreadable: bool,
            non_empty_unrecognized: bool,
            event_files: usize,
            other_files: usize,
        }
        let mut stores: Vec<StoreReport> = Vec::new();
        let mut evidence: Vec<StoreEvidence> = Vec::new();
        let mut jobs: Vec<Job> = Vec::new();
        let mut physical = PhysicalDedup::default();

        // Every Copilot home once (variable = default, aliases), then its `session-state`.
        for candidate in dedup_candidates(Self::root_candidates(ctx.env)) {
            let agent_root = candidate.path;
            let root = agent_root.join("session-state");
            match admit_dir(&agent_root, &root) {
                Ok(()) => {}
                Err(crate::admit::Rejection::Missing) => continue,
                Err(rejection) => {
                    stores.push(StoreReport::new(
                        &root,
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
                &root,
                ctx.home,
                candidate.origin,
                StoreStatus::RecognizedEmpty {
                    format: SESSIONS_FORMAT.to_string(),
                },
            ));
            let mut ev = StoreEvidence::default();
            for p in walk_files(&agent_root, &root, Some(3)) {
                if p.file_name().is_some_and(|n| n == "events.jsonl") {
                    ev.event_files += 1;
                    // The same file under another name (hard link) is read once.
                    if physical.first_visit(&p) {
                        jobs.push(Job {
                            agent_root: agent_root.clone(),
                            store,
                            events: p,
                        });
                    }
                } else {
                    ev.other_files += 1;
                }
            }
            evidence.push(ev);
        }
        if stores.is_empty() {
            return AdapterOutput::default();
        }

        /// Result of reading one `events.jsonl`.
        struct Parsed {
            store: usize,
            path: PathBuf,
            /// Size of the file at admission (`None` if it was not admitted).
            len: Option<u64>,
            state: CopilotFileState,
            malformed: usize,
            io_warning: Option<String>,
        }
        let parsed: Vec<Parsed> = jobs
            .par_iter()
            .map(|job| {
                let len = admit_file(&job.agent_root, &job.events)
                    .ok()
                    .map(|f| f.len());
                let res = read_jsonl_incremental(
                    "copilot-cli",
                    &job.agent_root,
                    &job.events,
                    ctx.cache,
                    CopilotFileState::default,
                    copilot_line_filter,
                    consume_copilot_line,
                );
                Parsed {
                    store: job.store,
                    path: job.events.clone(),
                    len,
                    state: res.state,
                    malformed: res.malformed,
                    io_warning: res.io_warning,
                }
            })
            .collect();

        let mut out = AdapterOutput::default();
        let mut by_id: HashMap<String, Session> = HashMap::new();
        // Store evidence comes from the (possibly cached) parser state, never from `malformed`
        // (it is 0 on a cache hit). It is settled before any session is built, so
        // a store reported as `UnknownFormat` materializes none of its rows.
        for p in &parsed {
            let ev = &mut evidence[p.store];
            if p.state.is_recognized() {
                ev.recognized = true;
            } else if p.io_warning.is_some() {
                ev.unreadable = true;
            } else if p.len != Some(0) {
                ev.non_empty_unrecognized = true;
            }
        }
        // One status per `session-state` store. Positive evidence wins over a
        // read problem, which wins over an unrecognized layout; a store without any file of
        // the known layout is empty, a store holding only other files has an unknown format.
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
                    detail: "session events could not be read".to_string(),
                }
            } else if ev.event_files == 0 && ev.other_files > 0 {
                StoreStatus::UnknownFormat {
                    expected: SESSIONS_EXPECTED.to_string(),
                }
            } else if ev.non_empty_unrecognized {
                StoreStatus::UnknownFormat {
                    expected: EVENTS_EXPECTED.to_string(),
                }
            } else {
                StoreStatus::RecognizedEmpty {
                    format: SESSIONS_FORMAT.to_string(),
                }
            };
        }
        for Parsed {
            store,
            path,
            len,
            state: st,
            malformed,
            io_warning: io_warn,
        } in parsed
        {
            let recognized = st.is_recognized();
            // Fold the tokens of `session.shutdown` events into the counters (see state docs).
            let st = st.finalized();
            let skip_unrecognized = !recognized && io_warn.is_none() && len != Some(0);
            let unknown_store = matches!(stores[store].status, StoreStatus::UnknownFormat { .. });
            if let Some(w) = io_warn {
                out.warnings.push(format!("Copilot CLI {w}"));
            }
            if malformed > 0 {
                out.warnings.push(format!(
                    "Copilot CLI skipped {malformed} malformed record(s): {}",
                    path.display()
                ));
            }
            if st.cache_fallbacks > 0 {
                out.warnings.push(format!(
                    "Copilot CLI kept the live usage of {} model run(s) whose shutdown totals \
                     report more cache than input tokens: {}",
                    st.cache_fallbacks,
                    path.display()
                ));
            }
            if st.cache_dropped > 0 {
                out.warnings.push(format!(
                    "Copilot CLI: cache counters of {} usage event(s) not covered by their input \
                     were dropped: {}",
                    st.cache_dropped,
                    path.display()
                ));
            }
            // A non-empty file in which no known event was understood is not shown as a
            // session (the store reports the unknown format); an empty one is a session that
            // has just started, unless its store as a whole is of an unknown format (its
            // warning says that no session from it is shown).
            if skip_unrecognized || unknown_store {
                continue;
            }
            let dir_id = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let sid = st.session_id.clone().unwrap_or(dir_id);
            if sid.is_empty() {
                continue;
            }

            let mut row = Session::new(
                prefixed_id(SOURCE, DEFAULT_PROFILE, &sid),
                SOURCE,
                DEFAULT_PROFILE,
                path.to_string_lossy(),
            );
            row.started_at = st.started_at;
            row.updated_at = st.updated_at.or_else(|| file_mtime_epoch(&path));
            row.ended_at = st.ended_at;
            row.model = st.model;
            row.cwd = st.cwd;
            row.git_branch = st.branch;
            row.project = st.repository;
            row.client_version = st.copilot_version;
            row.channel = Some("cli".to_string());
            if st.api_calls > 0 {
                row.api_call_count = Some(st.api_calls);
            }
            if st.has_input {
                row.input_tokens = Some(st.input_tokens);
            }
            if st.has_output {
                row.output_tokens = Some(st.output_tokens);
            }
            if st.has_cache_read {
                row.cache_read_tokens = Some(st.cache_read_tokens);
            }
            if st.has_cache_write {
                row.cache_write_tokens = Some(st.cache_write_tokens);
            }
            if st.has_input || st.has_output {
                row.context_tokens = st.last_context;
                row.usage_buckets = bucket_list(&st.buckets);
                if !st.by_model.is_empty() {
                    if st.by_model.len() > 1 {
                        row.mixed_model = true;
                    }
                    row.model_usage = Some(
                        st.by_model
                            .into_iter()
                            .map(|(m, a)| ModelUsage {
                                model: m,
                                input_tokens: a.input,
                                output_tokens: a.output,
                                cache_read_tokens: a.cache_read,
                                cache_write_tokens: a.cache_write,
                                ..ModelUsage::default()
                            })
                            .collect(),
                    );
                }
            }
            if st.has_cost {
                row.cost_usd = Some(st.cost_usd);
                row.cost_kind = Some("recorded".to_string());
                row.cost_scope = Some(CostScope::Own);
            }

            if row.ended_at.is_some() {
                row.status = Status::Ended;
                row.evidence = "recorded session.shutdown event".to_string();
            } else {
                let (status, ev) = conservative_status(row.updated_at, ctx.now, false, false);
                row.status = status;
                row.evidence = ev;
            }

            // The same session id in two files: the newer one wins; on a tie the file found
            // first (higher-priority location, then path order) stays. Never summed.
            let replace = by_id
                .get(&row.id)
                .is_none_or(|old| row.updated_at.unwrap_or(0.0) > old.updated_at.unwrap_or(0.0));
            if replace {
                by_id.insert(row.id.clone(), row);
            }
        }

        out.sessions = by_id.into_values().collect();
        out.sessions.sort_by(|a, b| {
            b.updated_at
                .unwrap_or(0.0)
                .total_cmp(&a.updated_at.unwrap_or(0.0))
                .then_with(|| a.id.cmp(&b.id))
        });

        // The unknown-format warnings (exactly one per store and run).
        for store in &stores {
            if let StoreStatus::UnknownFormat { expected } = &store.status {
                out.warnings
                    .push(unknown_format_warning(SOURCE, store, expected));
            }
        }
        out.stores = stores;
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct CopilotModelAcc {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
}

impl CopilotModelAcc {
    /// At least one counter is known.
    fn any(&self) -> bool {
        self.input.is_some()
            || self.output.is_some()
            || self.cache_read.is_some()
            || self.cache_write.is_some()
    }

    /// Contract: cache read + cache write never exceed a known input (input includes cache).
    fn cache_consistent(&self) -> bool {
        self.input.is_none_or(|i| {
            self.cache_read
                .unwrap_or(0)
                .saturating_add(self.cache_write.unwrap_or(0))
                <= i
        })
    }

    fn add(&mut self, inp: Option<u64>, out: Option<u64>, cr: Option<u64>, cw: Option<u64>) {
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
    }
}

/// Parser state of one `events.jsonl`.
///
/// **Token sources.** The flat counters, `by_model` and `run_buckets` are the *live* usage of
/// the current run (`assistant.usage` events). Every `session.shutdown` event **closes** the
/// run: counters, per-model values and buckets move to `committed*`/`buckets`
/// together. A counter the shutdown reports in `modelMetrics` (the CLI's own per-model total of
/// the run that just ended) **replaces** the live value of that counter **of that model** (so
/// nothing is counted twice): per model and per counter `reported.or(live)`;
/// a counter or model it does not report keeps the live value, and a shutdown without metrics
/// keeps all of them. If a merged model breaks the cache invariant (cache read + cache write
/// above input), that model keeps its live values and `cache_fallbacks` counts it for a
/// content-free warning. The run's flat counters and buckets come **only** from the merged
/// per-model values. Usage events after it (a resumed run) are live again.
/// [`CopilotFileState::finalized`] adds both. Whether `modelMetrics` of a resumed session
/// covers only the last run or the whole session is **not evidenced**;
/// summing per shutdown assumes it covers the run. A session without a shutdown (crashed,
/// running, CLI before 0.0.422) keeps `None` tokens unless usage events exist; never 0.
///
/// `run_buckets` and `cache_fallbacks` have no `serde(default)`: states cached before the run
/// model (or before the per-model merge) existed fail to deserialize and are re-parsed (their
/// buckets and counters had the old meaning).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct CopilotFileState {
    session_id: Option<String>,
    started_at: Option<f64>,
    updated_at: Option<f64>,
    ended_at: Option<f64>,
    model: Option<String>,
    cwd: Option<String>,
    repository: Option<String>,
    branch: Option<String>,
    copilot_version: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    has_input: bool,
    has_output: bool,
    has_cache_read: bool,
    has_cache_write: bool,
    last_context: Option<u64>,
    cost_usd: f64,
    has_cost: bool,
    api_calls: u64,
    by_model: BTreeMap<String, CopilotModelAcc>,
    /// Hourly buckets of closed runs (after [`CopilotFileState::finalized`]: of all runs).
    buckets: BTreeMap<i64, u64>,
    /// Hourly buckets of the live run.
    run_buckets: BTreeMap<i64, u64>,
    /// Lines of a known event type (`session.start` …); proves the layout without relying on
    /// `malformed` (which is 0 on a cache hit).
    #[serde(default)]
    known_events: u64,
    /// Tokens of closed runs (`None` = never reported).
    #[serde(default)]
    committed: CopilotModelAcc,
    #[serde(default)]
    committed_by_model: BTreeMap<String, CopilotModelAcc>,
    /// Models whose shutdown totals broke the cache invariant and were replaced by their live
    /// values (warning count; no `serde(default)`, see above).
    cache_fallbacks: u64,
    /// `assistant.usage` events whose cache counters were not covered by their input and were
    /// dropped before summing (warning count, no `serde(default)`).
    cache_dropped: u64,
}

impl CopilotFileState {
    /// At least one line of a known event type was understood (only such lines change the
    /// state, see `consume_copilot_line`).
    fn is_recognized(&self) -> bool {
        self.known_events > 0
            || self.session_id.is_some()
            || self.ended_at.is_some()
            || self.api_calls > 0
    }

    /// Close the current run at `at` (a `session.shutdown`). `reported`: the per-model totals
    /// of the shutdown, if it carried any; merged per model and per counter with the live
    /// values (see the type docs). The run total is the sum of the merged per-model values;
    /// counters, per-model values and buckets are committed together, so the session total,
    /// its per-model breakdown and its buckets stay equal.
    fn close_run(&mut self, at: Option<f64>, reported: Option<Vec<(String, CopilotModelAcc)>>) {
        let live_by_model = std::mem::take(&mut self.by_model);
        let run_buckets = std::mem::take(&mut self.run_buckets);
        let by_model = match reported {
            None => live_by_model,
            Some(reported) => {
                let mut rep_by_model: BTreeMap<String, CopilotModelAcc> = BTreeMap::new();
                for (model, acc) in reported {
                    rep_by_model.entry(model).or_default().add(
                        acc.input,
                        acc.output,
                        acc.cache_read,
                        acc.cache_write,
                    );
                }
                let mut by_model: BTreeMap<String, CopilotModelAcc> = BTreeMap::new();
                let models: std::collections::BTreeSet<&String> =
                    live_by_model.keys().chain(rep_by_model.keys()).collect();
                for model in models {
                    let l = live_by_model.get(model).cloned().unwrap_or_default();
                    let r = rep_by_model.get(model).cloned().unwrap_or_default();
                    // Per model and per counter: the reported value replaces the live one.
                    let mut acc = CopilotModelAcc {
                        input: r.input.or(l.input),
                        output: r.output.or(l.output),
                        cache_read: r.cache_read.or(l.cache_read),
                        cache_write: r.cache_write.or(l.cache_write),
                    };
                    // A mix that breaks the cache invariant keeps the live values of this
                    // model. Without live values the reported ones are the only measurement
                    // and stay (the row contract check reports them).
                    if !acc.cache_consistent() && l.any() {
                        self.cache_fallbacks = self.cache_fallbacks.saturating_add(1);
                        acc = l;
                    }
                    if acc.any() {
                        by_model.insert(model.clone(), acc);
                    }
                }
                by_model
            }
        };
        // The run total is the sum of the per-model values, nothing else.
        let mut total = CopilotModelAcc::default();
        for acc in by_model.values() {
            total.add(acc.input, acc.output, acc.cache_read, acc.cache_write);
        }

        // Buckets follow the committed total: the live buckets when they add up to it,
        // otherwise the whole run total at the time the run ended.
        let run_total = total
            .input
            .unwrap_or(0)
            .saturating_add(total.output.unwrap_or(0));
        let live_total: u64 = run_buckets.values().copied().fold(0, u64::saturating_add);
        if live_total == run_total {
            for (key, tokens) in run_buckets {
                let entry = self.buckets.entry(key).or_insert(0);
                *entry = entry.saturating_add(tokens);
            }
        } else {
            add_bucket(&mut self.buckets, at.or(self.updated_at), run_total);
        }

        self.committed.add(
            total.input,
            total.output,
            total.cache_read,
            total.cache_write,
        );
        for (model, acc) in by_model {
            self.committed_by_model.entry(model).or_default().add(
                acc.input,
                acc.output,
                acc.cache_read,
                acc.cache_write,
            );
        }
        self.reset_live_tokens();
    }

    /// Drop the live token counters (after they were committed by [`Self::close_run`]).
    fn reset_live_tokens(&mut self) {
        self.input_tokens = 0;
        self.output_tokens = 0;
        self.cache_read_tokens = 0;
        self.cache_write_tokens = 0;
        self.has_input = false;
        self.has_output = false;
        self.has_cache_read = false;
        self.has_cache_write = false;
        self.by_model.clear();
        self.run_buckets.clear();
    }

    /// Live usage plus the closed runs, as the flat counters and buckets the session row reads.
    fn finalized(mut self) -> Self {
        let c = std::mem::take(&mut self.committed);
        if let Some(v) = c.input {
            self.has_input = true;
            self.input_tokens = self.input_tokens.saturating_add(v);
        }
        if let Some(v) = c.output {
            self.has_output = true;
            self.output_tokens = self.output_tokens.saturating_add(v);
        }
        if let Some(v) = c.cache_read {
            self.has_cache_read = true;
            self.cache_read_tokens = self.cache_read_tokens.saturating_add(v);
        }
        if let Some(v) = c.cache_write {
            self.has_cache_write = true;
            self.cache_write_tokens = self.cache_write_tokens.saturating_add(v);
        }
        for (model, acc) in std::mem::take(&mut self.committed_by_model) {
            self.by_model.entry(model).or_default().add(
                acc.input,
                acc.output,
                acc.cache_read,
                acc.cache_write,
            );
        }
        for (key, tokens) in std::mem::take(&mut self.run_buckets) {
            let entry = self.buckets.entry(key).or_insert(0);
            *entry = entry.saturating_add(tokens);
        }
        self
    }
}

fn copilot_line_filter(line: &[u8]) -> bool {
    contains_bytes(line, b"\"session.start\"")
        || contains_bytes(line, b"\"session.resume\"")
        || contains_bytes(line, b"\"session.shutdown\"")
        || contains_bytes(line, b"\"assistant.usage\"")
}

#[derive(Deserialize)]
struct RawCopilotEvent {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    timestamp: Option<RawTimestamp>,
    #[serde(default)]
    data: Option<RawCopilotData>,
}

#[derive(Deserialize)]
struct RawCopilotData {
    #[serde(rename = "sessionId", default)]
    session_id: Option<String>,
    #[serde(rename = "copilotVersion", default)]
    copilot_version: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    context: Option<RawCopilotContext>,
    #[serde(rename = "inputTokens", default)]
    input_tokens: Option<u64>,
    #[serde(rename = "outputTokens", default)]
    output_tokens: Option<u64>,
    #[serde(rename = "cacheReadTokens", default)]
    cache_read_tokens: Option<u64>,
    #[serde(rename = "cacheWriteTokens", default)]
    cache_write_tokens: Option<u64>,
    #[serde(default)]
    cost: Option<f64>,
    /// `session.start` / `session.resume`: the model selected for the run.
    #[serde(rename = "selectedModel", default)]
    selected_model: Option<String>,
    /// `session.shutdown`: the model in use when the run ended.
    #[serde(rename = "currentModel", default)]
    current_model: Option<String>,
    /// `session.shutdown`: per-model usage of the run. Unexpected shapes are ignored.
    #[serde(rename = "modelMetrics", default)]
    model_metrics: Option<RawMetricsField>,
}

/// `modelMetrics`: a map from model id to metrics; any other shape (other CLI versions) is
/// ignored instead of failing the line.
#[derive(Deserialize)]
#[serde(untagged)]
enum RawMetricsField {
    Map(BTreeMap<String, RawMetricSlot>),
    Other(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawMetricSlot {
    Metric(RawShutdownMetric),
    Other(serde::de::IgnoredAny),
}

/// Only `usage` is read (token counters). `requests.cost` is not USD-evidenced and unused.
#[derive(Deserialize)]
struct RawShutdownMetric {
    #[serde(default)]
    usage: Option<RawShutdownUsage>,
}

#[derive(Deserialize)]
struct RawShutdownUsage {
    #[serde(rename = "inputTokens", default)]
    input_tokens: Option<RawCount>,
    #[serde(rename = "outputTokens", default)]
    output_tokens: Option<RawCount>,
    #[serde(rename = "cacheReadTokens", default)]
    cache_read_tokens: Option<RawCount>,
    #[serde(rename = "cacheWriteTokens", default)]
    cache_write_tokens: Option<RawCount>,
}

/// A counter that must be a non-negative integer; anything else counts as "not reported".
#[derive(Deserialize)]
#[serde(untagged)]
enum RawCount {
    Num(u64),
    Other(serde::de::IgnoredAny),
}

impl RawCount {
    fn get(&self) -> Option<u64> {
        match self {
            Self::Num(n) => Some(*n),
            Self::Other(_) => None,
        }
    }
}

#[derive(Deserialize)]
struct RawCopilotContext {
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    branch: Option<String>,
}

fn consume_copilot_line(state: &mut CopilotFileState, bytes: &[u8]) -> Result<(), ()> {
    let Ok(ev) = serde_json::from_slice::<RawCopilotEvent>(bytes) else {
        return Err(());
    };
    let kind = ev.kind.as_deref().unwrap_or("");
    // Only events of a known type count: the byte pre-filter also passes lines
    // that merely mention a type name in another field, and such a line must neither prove
    // the format nor move the timestamps.
    if !matches!(
        kind,
        "session.start" | "session.resume" | "session.shutdown" | "assistant.usage"
    ) {
        return Ok(());
    }
    state.known_events = state.known_events.saturating_add(1);
    let at = parse_raw_timestamp(ev.timestamp.as_ref());
    if let Some(ts) = at {
        state.updated_at = Some(state.updated_at.map_or(ts, |u| u.max(ts)));
        state.started_at = Some(state.started_at.map_or(ts, |s| s.min(ts)));
    }

    let Some(data) = ev.data else {
        if kind == "session.resume" {
            state.ended_at = None;
        } else if kind == "session.shutdown" {
            state.ended_at = at.or(state.updated_at);
            // A shutdown always closes the run; without metrics its live usage is kept.
            state.close_run(at, None);
        }
        return Ok(());
    };

    match kind {
        "session.start" | "session.resume" => {
            if kind == "session.resume" {
                state.ended_at = None;
            }
            if let Some(sid) = data.session_id.filter(|s| !s.is_empty()) {
                state.session_id = Some(sid);
            }
            if let Some(ver) = data.copilot_version.filter(|s| !s.is_empty()) {
                state.copilot_version = Some(ver);
            }
            if let Some(m) = data.selected_model.filter(|s| !s.is_empty()) {
                state.model = Some(m);
            }
            if let Some(ctx) = data.context {
                if let Some(c) = ctx.cwd.filter(|s| !s.is_empty()) {
                    state.cwd = Some(c);
                }
                if let Some(r) = ctx.repository.filter(|s| !s.is_empty()) {
                    state.repository = Some(r);
                }
                if let Some(b) = ctx.branch.filter(|s| !s.is_empty()) {
                    state.branch = Some(b);
                }
            }
        }
        "session.shutdown" => {
            state.ended_at = at.or(state.updated_at);
            if let Some(m) = data.current_model.filter(|s| !s.is_empty()) {
                state.model = Some(m);
            }
            consume_shutdown(state, at, data.model_metrics);
        }
        "assistant.usage" => {
            state.ended_at = None;
            state.api_calls = state.api_calls.saturating_add(1);
            if let Some(ref m) = data.model
                && !m.is_empty()
            {
                state.model = Some(m.clone());
            }
            let cache_sum = data
                .cache_read_tokens
                .unwrap_or(0)
                .saturating_add(data.cache_write_tokens.unwrap_or(0));
            let norm_in = data.input_tokens.map(|inp| inp.max(cache_sum));
            let out_opt = data.output_tokens;
            // Every event passes the cache check before it is summed:
            // cache counters without a covering input are dropped, never summed.
            let cache =
                checked_record_cache(norm_in, data.cache_read_tokens, data.cache_write_tokens);
            if cache.dropped {
                state.cache_dropped = state.cache_dropped.saturating_add(1);
            }

            if let Some(ni) = norm_in {
                state.has_input = true;
                state.input_tokens = state.input_tokens.saturating_add(ni);
            }
            if let Some(o) = out_opt {
                state.has_output = true;
                state.output_tokens = state.output_tokens.saturating_add(o);
            }
            if let Some(cr) = cache.cache_read {
                state.has_cache_read = true;
                state.cache_read_tokens = state.cache_read_tokens.saturating_add(cr);
            }
            if let Some(cw) = cache.cache_write {
                state.has_cache_write = true;
                state.cache_write_tokens = state.cache_write_tokens.saturating_add(cw);
            }

            let turn_total = norm_in.unwrap_or(0).saturating_add(out_opt.unwrap_or(0));
            // `turn_total > 0` implies a reported input or output.
            if turn_total > 0 {
                state.last_context = Some(turn_total);
                add_bucket(&mut state.run_buckets, at, turn_total);
            }
            // Every counter is kept per model too: a closed run's totals are the sum of its
            // per-model values (`close_run`), so the flat live counters equal that sum.
            if norm_in.is_some()
                || out_opt.is_some()
                || cache.cache_read.is_some()
                || cache.cache_write.is_some()
            {
                let mkey = data
                    .model
                    .filter(|s| !s.is_empty())
                    .or_else(|| state.model.clone())
                    .unwrap_or_else(|| "unknown".to_string());
                state.by_model.entry(mkey).or_default().add(
                    norm_in,
                    out_opt,
                    cache.cache_read,
                    cache.cache_write,
                );
            }
            if let Some(c) = data.cost.filter(|f| f.is_finite() && *f >= 0.0) {
                state.cost_usd += c;
                state.has_cost = true;
            }
        }
        _ => {}
    }

    Ok(())
}

/// `session.shutdown.data.modelMetrics.*.usage`: the CLI's own totals of the run that ended.
/// `input` is normalized like `assistant.usage` (at least the cache tokens); the input-includes-
/// cache semantics of this event are **not stated** for the shutdown type upstream (the related
/// `UsageMetricsModelMetricUsage` says so; assumption). Reasoning tokens are part of the output
/// count and are not added again. `None` when the event reports no counter at all.
fn shutdown_metrics(metrics: Option<RawMetricsField>) -> Option<Vec<(String, CopilotModelAcc)>> {
    let Some(RawMetricsField::Map(map)) = metrics else {
        return None;
    };
    let mut reported: Vec<(String, CopilotModelAcc)> = Vec::new();
    for (model, slot) in map {
        let RawMetricSlot::Metric(metric) = slot else {
            continue;
        };
        let Some(u) = metric.usage else { continue };
        let cr = u.cache_read_tokens.as_ref().and_then(RawCount::get);
        let cw = u.cache_write_tokens.as_ref().and_then(RawCount::get);
        let input = u.input_tokens.as_ref().and_then(RawCount::get);
        let output = u.output_tokens.as_ref().and_then(RawCount::get);
        if input.is_none() && output.is_none() && cr.is_none() && cw.is_none() {
            continue;
        }
        let cache_sum = cr.unwrap_or(0).saturating_add(cw.unwrap_or(0));
        let mut acc = CopilotModelAcc::default();
        acc.add(input.map(|i| i.max(cache_sum)), output, cr, cw);
        reported.push((model, acc));
    }
    (!reported.is_empty()).then_some(reported)
}

/// `session.shutdown`: close the run with the totals it reports (if any).
fn consume_shutdown(
    state: &mut CopilotFileState,
    at: Option<f64>,
    metrics: Option<RawMetricsField>,
) {
    state.close_run(at, shutdown_metrics(metrics));
}
