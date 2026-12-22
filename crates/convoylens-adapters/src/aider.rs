//! Read-only adapter for Aider local analytics JSONL logs.
//!
//! **Where logs come from.** Aider has no default log (Aider
//! `args.py` @5dc9490: `--analytics-log` has no default). A log exists only when the user sets
//! `--analytics-log` / `AIDER_ANALYTICS_LOG`, which also logs with `--no-analytics`. The
//! variable is therefore the primary, **evidenced** location; it is a single-file location
//! (`Role::AnalyticsFile`). A user-chosen custom log file is read
//! exactly like the variable's file, after the defaults. The three default paths below are
//! kept for compatibility only and are **not evidenced upstream** (a user may have put a log
//! there).
//!
//! Strictly deserializes numeric usage properties (`prompt_tokens`, `completion_tokens`,
//! `cache_read_tokens`, `cache_write_tokens`, `cost`, `model`/`main_model`) only. `user_id`
//! (a permanent installation UUID) is never read. NEVER reads `.aider.chat.history.md`,
//! `.aider.input.history`, `.aider.conf.yml`, `~/.aider/oauth-keys.env`,
//! `~/.aider/analytics.json` or `.env`.

use crate::admit::{PhysicalDedup, admit_explicit_file};
use crate::common::{
    Adapter, AdapterOutput, CollectContext, Presence, RawTimestamp, add_bucket, bucket_list,
    checked_record_cache, conservative_status, contains_bytes, parse_raw_timestamp,
    read_jsonl_admitted, unknown_format_warning,
};
use crate::locations::{LocationCandidate, Origin, Role, ScanEnv};
use convoylens_core::model::{CostScope, ModelUsage, Session, prefixed_id};
use convoylens_core::sources::{StoreReport, StoreStatus};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

const SOURCE: &str = "Aider";
const ADAPTER_ID: &str = "aider";
const DEFAULT_PROFILE: &str = "default";
/// The only environment variable of this adapter (allowlisted in `locations::ENV_ALLOWLIST`).
const ENV_ANALYTICS_LOG: &str = "AIDER_ANALYTICS_LOG";
const LOG_FORMAT: &str = "Aider analytics log (JSONL)";
const NOT_CONFIGURED_NOTE: &str = "analytics log not configured (see README)";
const UNATTRIBUTED_EXPECTED: &str = "analytics events carrying a session_id; upstream events carry none, so sessions cannot be attributed";
const LINE_EXPECTED: &str = "JSON lines with an `event` and `properties`";

/// Compatibility policy for the three legacy default paths (source status: not evidenced).
/// `true` keeps the earlier behaviour: the same session id found in two *default* files is
/// summed (the Golden Home / `extended_set_tests` fixture `aid-1` relies on it). A log chosen by the
/// variable is never summed with anything: the first (highest priority) file wins. Set to
/// `false` once the fixture is updated.
const SUM_SESSIONS_ACROSS_DEFAULT_FILES: bool = true;

/// What happens when a session id is found in a second log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combine {
    /// Add the counters of both logs (legacy default files only).
    Sum,
    /// Keep the entry of the higher-priority log; the later one is dropped.
    KeepFirst,
}

fn combine_policy(first: &Origin, later: &Origin, sum_default_files: bool) -> Combine {
    if sum_default_files && *first == Origin::Default && *later == Origin::Default {
        Combine::Sum
    } else {
        Combine::KeepFirst
    }
}

pub struct AiderAdapter;

impl AiderAdapter {
    /// Analytics log files in priority order: the variable first (the user's explicit choice),
    /// then the legacy default paths, then user-chosen custom log files (`Role::AnalyticsFile`,
    /// admitted and deduplicated exactly like the variable's file). Each is its own
    /// single-file location (admission root = the file).
    fn log_candidates(env: &ScanEnv) -> Vec<LocationCandidate> {
        let home = env.home();
        let defaults = [
            home.join(".aider").join("analytics.jsonl"),
            home.join(".config").join("aider").join("analytics.jsonl"),
            home.join(".aider.analytics.jsonl"),
        ]
        .into_iter()
        .map(|p| LocationCandidate::at_default(p, Role::AnalyticsFile));
        env.env_candidate(ENV_ANALYTICS_LOG, Role::AnalyticsFile)
            .into_iter()
            .chain(defaults)
            .chain(Self::custom_logs(env))
            .collect()
    }

    /// Custom analytics log files; only the single-file role has a meaning here.
    fn custom_logs(env: &ScanEnv) -> impl Iterator<Item = LocationCandidate> {
        env.custom_candidates(ADAPTER_ID)
            .into_iter()
            .filter(|c| c.role == Role::AnalyticsFile)
    }
}

impl Adapter for AiderAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        SOURCE
    }

    fn accent_color(&self) -> &'static str {
        "#8cd47e"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        Self::log_candidates(env)
    }

    fn watch_roots(&self, _env: &ScanEnv) -> Vec<PathBuf> {
        // Never watch `$HOME` recursively! Watch only specific Aider config dirs / file non-recursively.
        vec![]
    }

    fn watch_dirs_non_recursive(&self, env: &ScanEnv) -> Vec<PathBuf> {
        let home = env.home();
        let mut paths = Vec::new();
        // A log named by the variable or a custom location is watched as the file itself
        // (never its parent, which can be any directory); a file that does not exist yet is
        // picked up by the next scan.
        let explicit = env
            .env_candidate(ENV_ANALYTICS_LOG, Role::AnalyticsFile)
            .into_iter()
            .chain(Self::custom_logs(env));
        for c in explicit {
            if c.path.is_file() && !paths.contains(&c.path) {
                paths.push(c.path);
            }
        }
        let dot_aider = home.join(".aider");
        if dot_aider.is_dir() {
            paths.push(dot_aider);
        }
        let cfg_aider = home.join(".config").join("aider");
        if cfg_aider.is_dir() {
            paths.push(cfg_aider);
        }
        let direct_file = home.join(".aider.analytics.jsonl");
        if direct_file.is_file() {
            paths.push(direct_file);
        }
        paths
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        // Stat only. A candidate that exists but would be refused still counts (collect then
        // reports it as `Rejected`).
        for c in Self::log_candidates(env) {
            if std::fs::symlink_metadata(&c.path).is_ok() {
                return Presence::indicators(Some(c.path.to_string_lossy().into_owned()));
            }
        }
        if std::fs::metadata(env.home().join(".aider")).is_ok_and(|m| m.is_dir()) {
            return Presence::indicators(Some(
                "~/.aider (no analytics log configured)".to_string(),
            ));
        }
        Presence::Absent
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        struct Entry {
            path: PathBuf,
            origin: Origin,
            state: AiderSessionState,
        }
        let mut out = AdapterOutput::default();
        let mut merged: HashMap<String, Entry> = HashMap::new();
        let mut physical = PhysicalDedup::default();
        let mut any_log_found = false;

        // Only the same *spelling* of a path is dropped before admission (lexical form); the
        // same file reached under another name (alias, hard link) is removed by
        // `PhysicalDedup` **after** admission, so a refused alias (e.g. the variable naming a
        // link to the default log) never hides the admitted file.
        let mut spelled = std::collections::HashSet::new();
        let candidates: Vec<LocationCandidate> = Self::log_candidates(ctx.env)
            .into_iter()
            .filter(|c| {
                spelled.insert(
                    convoylens_core::paths::lexical_form(&c.path).unwrap_or_else(|| c.path.clone()),
                )
            })
            .collect();
        for candidate in candidates {
            let path = candidate.path.clone();
            if std::fs::symlink_metadata(&path).is_err() {
                continue;
            }
            any_log_found = true;
            // Every analytics log is an explicit single-file location. A rejected
            // file (link, wrong type, too large, denylisted) is never opened, parsed or cached.
            let admitted = match admit_explicit_file(&path, Role::AnalyticsFile) {
                Ok(file) => file,
                Err(rejection) => {
                    out.warnings.push(format!(
                        "Aider analytics log not read ({rejection}): {}",
                        path.display()
                    ));
                    out.stores.push(StoreReport::new(
                        &path,
                        ctx.home,
                        candidate.origin,
                        StoreStatus::Rejected {
                            reason: rejection.reason().to_string(),
                        },
                    ));
                    continue;
                }
            };
            if !physical.first_visit(&path) {
                continue;
            }
            let res = read_jsonl_admitted(
                "aider",
                &admitted,
                ctx.cache,
                AiderFileState::default,
                aider_line_filter,
                consume_aider_line,
            );
            let read_failed = res.io_warning.is_some();
            if let Some(w) = res.io_warning {
                out.warnings.push(format!("Aider {w}"));
            }
            if res.malformed > 0 {
                out.warnings.push(format!(
                    "Aider skipped {} malformed analytics line(s): {}",
                    res.malformed,
                    path.display()
                ));
            }
            if res.state.cache_dropped > 0 {
                out.warnings.push(format!(
                    "Aider: cache counters of {} usage event(s) not covered by their input were \
                     dropped: {}",
                    res.state.cache_dropped,
                    path.display()
                ));
            }
            // Store status from the (possibly cached) parser state, never from `malformed`
            // (it is 0 on a cache hit).
            let state = res.state;
            let status = if read_failed {
                StoreStatus::Unreadable {
                    detail: "analytics log could not be read".to_string(),
                }
            } else if !state.sessions.is_empty() {
                StoreStatus::Recognized {
                    format: LOG_FORMAT.to_string(),
                }
            } else if state.unattributed > 0 {
                StoreStatus::UnknownFormat {
                    expected: UNATTRIBUTED_EXPECTED.to_string(),
                }
            } else if state.events > 0 || admitted.is_empty() {
                StoreStatus::RecognizedEmpty {
                    format: LOG_FORMAT.to_string(),
                }
            } else {
                StoreStatus::UnknownFormat {
                    expected: LINE_EXPECTED.to_string(),
                }
            };

            let mut dropped = 0usize;
            for (sid, sess) in state.sessions {
                match merged.get_mut(&sid) {
                    Some(existing)
                        if combine_policy(
                            &existing.origin,
                            &candidate.origin,
                            SUM_SESSIONS_ACROSS_DEFAULT_FILES,
                        ) == Combine::Sum =>
                    {
                        if sess.updated_at.unwrap_or(0.0)
                            >= existing.state.updated_at.unwrap_or(0.0)
                        {
                            existing.path = path.clone();
                        }
                        existing.state.merge(sess);
                    }
                    Some(_) => dropped += 1,
                    None => {
                        merged.insert(
                            sid,
                            Entry {
                                path: path.clone(),
                                origin: candidate.origin.clone(),
                                state: sess,
                            },
                        );
                    }
                }
            }

            let mut store = StoreReport::new(&path, ctx.home, candidate.origin, status);
            if dropped > 0 {
                store = store.with_note(
                    "session ids already read from a higher-priority log were skipped (not summed)",
                );
            }
            if let StoreStatus::UnknownFormat { expected } = &store.status {
                out.warnings
                    .push(unknown_format_warning(SOURCE, &store, expected));
            }
            out.stores.push(store);
        }

        // `~/.aider/` exists (Aider ran) but there is no log: say so instead of nothing. Stat
        // only; the directory is never listed (it holds `oauth-keys.env` and `analytics.json`).
        if !any_log_found {
            let dot_aider = ctx.home.join(".aider");
            if std::fs::metadata(&dot_aider).is_ok_and(|m| m.is_dir()) {
                out.stores.push(
                    StoreReport::new(
                        &dot_aider,
                        ctx.home,
                        Origin::Default,
                        StoreStatus::RecognizedEmpty {
                            format: LOG_FORMAT.to_string(),
                        },
                    )
                    .with_note(NOT_CONFIGURED_NOTE),
                );
            }
        }

        for (
            sid,
            Entry {
                path, state: st, ..
            },
        ) in merged
        {
            let mut row = Session::new(
                prefixed_id(SOURCE, DEFAULT_PROFILE, &sid),
                SOURCE,
                DEFAULT_PROFILE,
                path.to_string_lossy(),
            );
            row.started_at = st.started_at;
            row.updated_at = st.updated_at;
            row.model = st.model;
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

            let (status, ev) = conservative_status(row.updated_at, ctx.now, false, false);
            row.status = status;
            row.evidence = ev;
            out.sessions.push(row);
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

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ModelAcc {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
}

impl ModelAcc {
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

    fn merge(&mut self, other: Self) {
        self.add(
            other.input,
            other.output,
            other.cache_read,
            other.cache_write,
        );
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct AiderSessionState {
    started_at: Option<f64>,
    updated_at: Option<f64>,
    model: Option<String>,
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
    by_model: BTreeMap<String, ModelAcc>,
    buckets: BTreeMap<i64, u64>,
}

impl AiderSessionState {
    fn merge(&mut self, other: Self) {
        if let Some(s) = other.started_at {
            self.started_at = Some(self.started_at.map_or(s, |a| a.min(s)));
        }
        let other_newer = other.updated_at.unwrap_or(0.0) >= self.updated_at.unwrap_or(0.0);
        if let Some(u) = other.updated_at {
            self.updated_at = Some(self.updated_at.map_or(u, |a| a.max(u)));
        }
        if other_newer {
            if other.model.is_some() {
                self.model = other.model;
            }
            if other.last_context.is_some() {
                self.last_context = other.last_context;
            }
        } else {
            if self.model.is_none() {
                self.model = other.model;
            }
            if self.last_context.is_none() {
                self.last_context = other.last_context;
            }
        }
        if other.has_input {
            self.has_input = true;
            self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        }
        if other.has_output {
            self.has_output = true;
            self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        }
        if other.has_cache_read {
            self.has_cache_read = true;
            self.cache_read_tokens = self
                .cache_read_tokens
                .saturating_add(other.cache_read_tokens);
        }
        if other.has_cache_write {
            self.has_cache_write = true;
            self.cache_write_tokens = self
                .cache_write_tokens
                .saturating_add(other.cache_write_tokens);
        }
        if other.has_cost {
            self.has_cost = true;
            self.cost_usd += other.cost_usd;
        }
        self.api_calls = self.api_calls.saturating_add(other.api_calls);
        for (m, acc) in other.by_model {
            self.by_model.entry(m).or_default().merge(acc);
        }
        for (k, v) in other.buckets {
            let e = self.buckets.entry(k).or_insert(0);
            *e = e.saturating_add(v);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct AiderFileState {
    sessions: HashMap<String, AiderSessionState>,
    /// Lines that parsed as an analytics event (`event` present). Part of the cached state so
    /// the store status survives a cache hit. `serde(default)`: states cached before this field
    /// existed read 0 here (the cache schema version is bumped for it).
    #[serde(default)]
    events: u64,
    /// Events without any session id (upstream events carry none).
    #[serde(default)]
    unattributed: u64,
    /// `message_send` events whose cache counters were not covered by their input and were
    /// dropped before summing (one warning per file).
    #[serde(default)]
    cache_dropped: u64,
}

/// Every analytics event line (they all carry an `event` key); the typed parser below keeps
/// only the allowlisted numeric fields, so the wider filter retains nothing more.
fn aider_line_filter(line: &[u8]) -> bool {
    contains_bytes(line, b"\"event\"")
}

#[derive(Deserialize)]
struct RawAiderEvent {
    #[serde(default)]
    event: Option<String>,
    #[serde(default)]
    time: Option<RawTimestamp>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    properties: Option<RawAiderProps>,
}

#[derive(Deserialize)]
struct RawAiderProps {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    main_model: Option<String>,
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
    #[serde(default)]
    cache_read_tokens: Option<u64>,
    #[serde(default)]
    cache_write_tokens: Option<u64>,
    #[serde(default)]
    cost: Option<f64>,
}

fn consume_aider_line(state: &mut AiderFileState, bytes: &[u8]) -> Result<(), ()> {
    let Ok(ev) = serde_json::from_slice::<RawAiderEvent>(bytes) else {
        return Err(());
    };
    // Not an analytics event line (no `event` key): neither counted nor used.
    let Some(kind) = ev.event.as_deref().filter(|k| !k.is_empty()) else {
        return Ok(());
    };
    state.events = state.events.saturating_add(1);
    let props = ev.properties;
    let sid = ev
        .session_id
        .or_else(|| props.as_ref().and_then(|p| p.session_id.clone()))
        .filter(|s| !s.is_empty());
    let Some(sid) = sid else {
        state.unattributed = state.unattributed.saturating_add(1);
        return Ok(());
    };
    // Only usage and start events feed a session (as before); other events with a session id
    // (`exit`, `command_run`, …) are counted above but never read.
    if !matches!(kind, "message_send" | "session_start") {
        return Ok(());
    }

    let at = parse_raw_timestamp(ev.time.as_ref());
    let entry = state.sessions.entry(sid).or_default();
    if let Some(ts) = at {
        entry.started_at = Some(entry.started_at.map_or(ts, |s| s.min(ts)));
        entry.updated_at = Some(entry.updated_at.map_or(ts, |u| u.max(ts)));
    }

    let Some(p) = props else {
        return Ok(());
    };
    // Upstream stringifies every non-number property (`str(None)` → "None", `analytics.py`).
    let model = p
        .model
        .or(p.main_model)
        .filter(|s| !s.is_empty() && s != "None");
    if let Some(ref m) = model {
        entry.model = Some(m.clone());
    }

    let mut cache_dropped = false;
    if kind == "message_send" {
        entry.api_calls = entry.api_calls.saturating_add(1);
        let cache_sum = p
            .cache_read_tokens
            .unwrap_or(0)
            .saturating_add(p.cache_write_tokens.unwrap_or(0));
        // Honest accounting: only mark each counter present when explicitly reported.
        let norm_in = p.prompt_tokens.map(|inp| inp.max(cache_sum));
        let out_opt = p.completion_tokens;
        // Every event passes the cache check before it is summed:
        // cache counters without a covering input are dropped, never summed.
        let cache = checked_record_cache(norm_in, p.cache_read_tokens, p.cache_write_tokens);
        cache_dropped = cache.dropped;

        if let Some(ni) = norm_in {
            entry.has_input = true;
            entry.input_tokens = entry.input_tokens.saturating_add(ni);
        }
        if let Some(o) = out_opt {
            entry.has_output = true;
            entry.output_tokens = entry.output_tokens.saturating_add(o);
        }
        if let Some(cr) = cache.cache_read {
            entry.has_cache_read = true;
            entry.cache_read_tokens = entry.cache_read_tokens.saturating_add(cr);
        }
        if let Some(cw) = cache.cache_write {
            entry.has_cache_write = true;
            entry.cache_write_tokens = entry.cache_write_tokens.saturating_add(cw);
        }

        let turn_total = norm_in.unwrap_or(0).saturating_add(out_opt.unwrap_or(0));
        if norm_in.is_some() || out_opt.is_some() {
            if turn_total > 0 {
                entry.last_context = Some(turn_total);
                add_bucket(&mut entry.buckets, at, turn_total);
            }
            let mkey = model
                .or_else(|| entry.model.clone())
                .unwrap_or_else(|| "unknown".to_string());
            entry.by_model.entry(mkey).or_default().add(
                norm_in,
                out_opt,
                cache.cache_read,
                cache.cache_write,
            );
        }
        if let Some(c) = p.cost.filter(|f| f.is_finite() && *f >= 0.0) {
            entry.cost_usd += c;
            entry.has_cost = true;
        }
    }
    if cache_dropped {
        state.cache_dropped = state.cache_dropped.saturating_add(1);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A variable-chosen log is never summed with another file; only the legacy default files
    /// are, and only while the compatibility switch is on. All values are SYNTHETIC.
    #[test]
    fn same_session_id_in_two_logs_is_summed_only_between_legacy_default_files() {
        let env = Origin::env(ENV_ANALYTICS_LOG);
        for sum_default_files in [true, false] {
            assert_eq!(
                combine_policy(&env, &Origin::Default, sum_default_files),
                Combine::KeepFirst
            );
            assert_eq!(
                combine_policy(&Origin::Default, &env, sum_default_files),
                Combine::KeepFirst
            );
            assert_eq!(
                combine_policy(&Origin::Custom, &Origin::Default, sum_default_files),
                Combine::KeepFirst
            );
        }
        assert_eq!(
            combine_policy(&Origin::Default, &Origin::Default, true),
            Combine::Sum
        );
        assert_eq!(
            combine_policy(&Origin::Default, &Origin::Default, false),
            Combine::KeepFirst
        );
    }

    #[test]
    fn variable_log_comes_first_and_defaults_stay_in_legacy_order() {
        let env = ScanEnv::isolated(std::path::Path::new("/h"))
            .with_os(crate::locations::HostOs::Linux)
            .with_var(ENV_ANALYTICS_LOG, "/data/logs/aider.jsonl");
        let paths: Vec<(PathBuf, Origin)> = AiderAdapter::log_candidates(&env)
            .into_iter()
            .map(|c| {
                assert_eq!(c.role, Role::AnalyticsFile);
                (c.path, c.origin)
            })
            .collect();
        assert_eq!(
            paths,
            vec![
                (
                    PathBuf::from("/data/logs/aider.jsonl"),
                    Origin::env(ENV_ANALYTICS_LOG)
                ),
                (PathBuf::from("/h/.aider/analytics.jsonl"), Origin::Default),
                (
                    PathBuf::from("/h/.config/aider/analytics.jsonl"),
                    Origin::Default
                ),
                (PathBuf::from("/h/.aider.analytics.jsonl"), Origin::Default),
            ]
        );
    }
}
