//! Parallel adapter registry and collection orchestrator (zero GIL, full multi-core Rayon).

use crate::admit::{admit_explicit_file, admit_file, admit_watch_target};
use crate::aider::AiderAdapter;
use crate::antigravity::AntigravityAdapter;
use crate::cache::MetadataCache;
use crate::claude::ClaudeAdapter;
use crate::cline::{ClineAdapter, RooCodeAdapter};
use crate::codex::CodexAdapter;
use crate::common::{Adapter, AdapterOutput, CollectContext, Presence};
use crate::copilot::CopilotCliAdapter;
use crate::cursor::CursorAdapter;
use crate::gemini::GeminiCliAdapter;
use crate::grok::GrokAdapter;
use crate::hermes::HermesAdapter;
use crate::liveness::open_files_under;
use crate::locations::{LocationCandidate, ScanEnv, dedup_key, refused_user_candidate};
use crate::opencode::OpenCodeAdapter;
use crate::t3::T3Adapter;
use convoylens_core::model::{
    AdapterDiscovery, CollectionSnapshot, Session, discovery_revision, fingerprint,
};
use convoylens_core::paths::{compare_forms, monitored_agent_roots};
use convoylens_core::sources::{
    ExternalRoot, LocationReport, LocationStatus, PathRef, Redactor, lexically_under,
};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub struct AdapterRegistry {
    adapters: Vec<Box<dyn Adapter>>,
}

impl AdapterRegistry {
    /// Registry without adapters (custom registries, tests).
    pub fn empty() -> Self {
        Self {
            adapters: Vec::new(),
        }
    }

    /// Registry with all 13 built-in adapters.
    pub fn all() -> Self {
        Self {
            adapters: vec![
                Box::new(HermesAdapter),
                Box::new(CodexAdapter),
                Box::new(ClaudeAdapter),
                Box::new(GrokAdapter),
                Box::new(T3Adapter),
                Box::new(OpenCodeAdapter),
                Box::new(GeminiCliAdapter),
                Box::new(CursorAdapter),
                Box::new(ClineAdapter),
                Box::new(RooCodeAdapter),
                Box::new(AiderAdapter),
                Box::new(CopilotCliAdapter),
                Box::new(AntigravityAdapter),
            ],
        }
    }

    pub fn adapters(&self) -> &[Box<dyn Adapter>] {
        &self.adapters
    }

    pub fn register(&mut self, adapter: Box<dyn Adapter>) {
        self.adapters.push(adapter);
    }

    /// Every location candidate of every adapter, in adapter order. Candidates
    /// from variables or custom locations that fail the pure path check
    /// (`locations::refused_user_candidate`) are dropped here, before anything touches the file system.
    pub fn location_candidates(&self, env: &ScanEnv) -> Vec<(&'static str, LocationCandidate)> {
        self.adapters
            .iter()
            .flat_map(|a| {
                admissible_candidates(a.as_ref(), env)
                    .into_iter()
                    .map(move |c| (a.id(), c))
            })
            .collect()
    }

    /// Collect all existing root directories monitored recursively by registered adapters.
    /// Never returns the scanned home, one of its ancestors or a file system root, and only
    /// targets inside the adapter's own locations without links in between.
    pub fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        self.admitted_watch_targets(env, true)
    }

    /// Collect all existing directories monitored non-recursively by registered adapters
    /// (typically parent directories holding SQLite `.db` + `-wal` files). Same rules as
    /// [`AdapterRegistry::watch_roots`]; additionally the parent directory of a single-file
    /// location may be watched (never the home, an ancestor of it or a file system root).
    pub fn watch_dirs_non_recursive(&self, env: &ScanEnv) -> Vec<PathBuf> {
        self.admitted_watch_targets(env, false)
    }

    /// Watch targets of every adapter, each kept only if it lies lexically in (or equals) a
    /// location candidate of the **same** adapter with no link or reparse point between the
    /// candidate and the target (`admit::admit_watch_target`), and it is not the home, an
    /// ancestor of it or a file system root (any drive). Adapters probe with link-following
    /// `is_dir()`, so this filter is what keeps the watcher out of linked subtrees.
    fn admitted_watch_targets(&self, env: &ScanEnv, recursive: bool) -> Vec<PathBuf> {
        // Root rule: refused variable/custom roots are never watched.
        let env = &env.without_denied_roots();
        let mut targets: Vec<PathBuf> = Vec::new();
        for adapter in &self.adapters {
            let candidates = admissible_candidates(adapter.as_ref(), env);
            let proposed = if recursive {
                adapter.watch_roots(env)
            } else {
                adapter.watch_dirs_non_recursive(env)
            };
            targets.extend(proposed.into_iter().filter(|target| {
                candidates
                    .iter()
                    .any(|c| watch_target_in_candidate(c, target, recursive))
                    && is_safe_watch_target(target, env.home())
            }));
        }
        targets.sort();
        targets.dedup();
        targets
    }

    /// Search locations of one adapter with origin and status, deduplicated.
    ///
    /// Candidates from variables or custom locations that are not
    /// absolute, local and normalized are reported as `Rejected` **before** any file system
    /// access — their path is classified lexically ([`PathRef::lexical`]) and they never reach
    /// deduplication, `compare_forms` or an existence probe.
    ///
    /// Root rule: a variable or custom root that is, or resolves into, a denylisted
    /// directory ([`ScanEnv::denied_root`]) is reported as `Rejected` with a fixed reason; the
    /// scan itself never receives it ([`ScanEnv::without_denied_roots`]).
    pub fn location_reports(adapter: &dyn Adapter, env: &ScanEnv) -> Vec<LocationReport> {
        let mut seen = HashSet::new();
        // Refused roots get their own deduplication: they must not hide a default location
        // with the same path, which is still scanned (root policy).
        let mut seen_denied = HashSet::new();
        adapter
            .location_candidates(env)
            .into_iter()
            .filter_map(|c| match refused_user_candidate(&c, env.os()) {
                Some(issue) => Some(LocationReport {
                    path: PathRef::lexical(&c.path, env.home()),
                    origin: c.origin,
                    role: c.role,
                    status: LocationStatus::Rejected {
                        reason: issue.reason().to_string(),
                    },
                }),
                None => match env.denied_root(&c) {
                    Some(rejection) => {
                        seen_denied
                            .insert(dedup_key(&c.path))
                            .then(|| LocationReport {
                                path: PathRef::lexical(&c.path, env.home()),
                                origin: c.origin,
                                role: c.role,
                                status: LocationStatus::Rejected {
                                    reason: rejection.reason().to_string(),
                                },
                            })
                    }
                    None => seen
                        .insert(dedup_key(&c.path))
                        .then(|| location_report(&c, env)),
                },
            })
            .collect()
    }

    /// Every location root that adapters print outside the scanned home, with the label that
    /// replaces it in shareable output.
    ///
    /// "Outside" is decided **lexically** ([`lexically_under`]): adapters print the lexical
    /// path, so an external candidate whose link target lies under the home is still
    /// external. Aliases are added with the same label: the resolved form of every external
    /// candidate, and the resolved form of home candidates whose target lies outside the home.
    pub fn external_roots(&self, env: &ScanEnv) -> Vec<ExternalRoot> {
        let home = env.home();
        let home_forms = compare_forms(home);
        let inside_home = |resolved: &Path| {
            home_forms.as_ref().is_some_and(|h| {
                resolved.starts_with(&h.resolved) || resolved.starts_with(&h.lexical)
            })
        };
        let mut roots: Vec<ExternalRoot> = Vec::new();
        for (_, candidate) in self.location_candidates(env) {
            let label = candidate.origin.outside_home_label();
            let resolved = compare_forms(&candidate.path).map(|f| f.resolved);
            if !lexically_under(&candidate.path, home) {
                if let Some(resolved) = resolved.filter(|r| *r != candidate.path) {
                    roots.push(ExternalRoot {
                        path: resolved,
                        label: label.clone(),
                    });
                }
                roots.push(ExternalRoot {
                    path: candidate.path,
                    label,
                });
            } else if let Some(resolved) = resolved.filter(|r| !inside_home(r)) {
                roots.push(ExternalRoot {
                    path: resolved,
                    label,
                });
            }
        }
        roots.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.label.cmp(&b.label)));
        roots.dedup_by(|a, b| a.path == b.path);
        roots
    }

    /// Redactor for shareable output: home → `~`, external roots → origin labels.
    pub fn shareable_redactor(&self, env: &ScanEnv) -> Redactor {
        Redactor::new(Some(env.home()), &self.external_roots(env))
    }

    /// The snapshot as shareable JSON (`convoylens --json`): every string redacted.
    pub fn shareable_snapshot_json(
        &self,
        snapshot: &CollectionSnapshot,
        env: &ScanEnv,
    ) -> serde_json::Result<serde_json::Value> {
        Ok(self
            .shareable_redactor(env)
            .json(serde_json::to_value(snapshot)?))
    }

    /// Every location ConvoyLens must never write into, use as its data directory, or export
    /// into: the static list of agent roots under the scanned home and every
    /// location candidate of every adapter (existing or not, all aliases). For single-file
    /// locations only the file itself is protected, not its parent directory. Watch targets are
    /// not added separately: they lie inside a candidate (see `watch_roots`), except the
    /// non-recursive parent directory of a single-file location, which stays unprotected.
    pub fn protected_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        let mut roots = monitored_agent_roots(env.home());
        roots.extend(
            self.location_candidates(env)
                .into_iter()
                .map(|(_, c)| c.path),
        );
        roots.sort();
        roots.dedup();
        roots
    }

    /// Collect a snapshot of an isolated home: no environment variables, platform directories
    /// derived from `home` (tests, `--home`, `CONVOYLENS_HOME`). See
    /// [`AdapterRegistry::collect_snapshot_with_env`].
    pub fn collect_snapshot(
        &self,
        home: &Path,
        now: Option<f64>,
        cache: Option<&MetadataCache>,
    ) -> CollectionSnapshot {
        self.collect_snapshot_with_env(&ScanEnv::isolated(home), now, cache)
    }

    /// Run all registered adapters in parallel via Rayon, normalize & validate every row,
    /// deduplicate by public session ID, and return a complete `CollectionSnapshot`.
    pub fn collect_snapshot_with_env(
        &self,
        env: &ScanEnv,
        now: Option<f64>,
        cache: Option<&MetadataCache>,
    ) -> CollectionSnapshot {
        let home = env.home();
        let total_start = Instant::now();
        let now = now.unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0)
        });

        // Root rule: adapters only ever see admitted variable and custom roots; the
        // refused ones are reported from `env` (`location_reports`).
        let scan_env = env.without_denied_roots();

        // The open-file index covers recursive and non-recursive watch targets.
        let mut fd_roots = self.watch_roots(&scan_env);
        fd_roots.extend(self.watch_dirs_non_recursive(&scan_env));
        fd_roots.sort();
        fd_roots.dedup();
        let open_files = open_files_under(&fd_roots);

        let ctx = CollectContext {
            home,
            env: &scan_env,
            now,
            cache,
            open_files: &open_files,
        };

        struct RunResult {
            id: &'static str,
            display_name: &'static str,
            accent_color: &'static str,
            detected: bool,
            detail: Option<String>,
            output: AdapterOutput,
            locations: Vec<LocationReport>,
            duration_ms: f64,
        }

        let results: Vec<RunResult> = self
            .adapters
            .par_iter()
            .map(|adapter| {
                let t0 = Instant::now();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // Collect whenever the cheap probe finds indicators.
                    match adapter.detect(&scan_env) {
                        Presence::Absent => (false, None, AdapterOutput::default()),
                        Presence::Indicators { detail } => (true, detail, adapter.collect(&ctx)),
                    }
                }));
                let (detected, detail, output) = match outcome {
                    Ok(v) => v,
                    Err(_payload) => {
                        // Never surface the raw panic payload: it may embed paths or text
                        // from monitored files. Emit a fixed, sanitized message instead.
                        let mut out = AdapterOutput::default();
                        out.warnings.push(format!(
                            "{}: adapter panicked during collection (internal error)",
                            adapter.display_name()
                        ));
                        (false, None, out)
                    }
                };
                let locations = Self::location_reports(adapter.as_ref(), env);
                RunResult {
                    id: adapter.id(),
                    display_name: adapter.display_name(),
                    accent_color: adapter.accent_color(),
                    detected,
                    detail,
                    output,
                    locations,
                    duration_ms: t0.elapsed().as_secs_f64() * 1000.0,
                }
            })
            .collect();

        if let Some(c) = cache {
            c.flush();
        }

        let mut rows_by_id: HashMap<String, Session> = HashMap::new();
        let mut warnings: Vec<String> = env
            .ignored_vars()
            .into_iter()
            .map(|(name, issue)| format!("Environment variable {name} ignored: {}", issue.reason()))
            .collect();
        // The same hint for custom locations (adapter id only, never the path).
        warnings.extend(env.ignored_custom().into_iter().map(|(adapter_id, issue)| {
            format!(
                "Custom location for {adapter_id} ignored: {}",
                issue.reason()
            )
        }));
        let mut timings_ms = BTreeMap::new();
        let mut discoveries = Vec::with_capacity(results.len());

        for res in results {
            timings_ms.insert(res.display_name.to_string(), res.duration_ms);
            warnings.extend(res.output.warnings);

            let mut valid_count = 0usize;
            let mut violations: Vec<String> = Vec::new();
            let mut violation_rows = 0usize;

            for mut session in res.output.sessions {
                session.normalize_with_home(now, Some(home));
                let probs = session.validate();
                if !probs.is_empty() {
                    violation_rows += 1;
                    if violations.len() < 3 {
                        violations.extend(probs);
                    }
                }
                // Safety net: never show cache counters that the
                // input does not cover, neither for the session nor per model.
                drop_incomparable_cache(&mut session);
                if !session.id.is_empty() {
                    valid_count += 1;
                    match rows_by_id.get(&session.id) {
                        Some(existing) if !should_prefer_session(existing, &session) => {}
                        _ => {
                            rows_by_id.insert(session.id.clone(), session);
                        }
                    }
                }
            }

            if violation_rows > 0 {
                let sample: Vec<&str> = violations.iter().take(3).map(String::as_str).collect();
                warnings.push(format!(
                    "{}: {violation_rows} row(s) violated contract ({})",
                    res.display_name,
                    sample.join("; ")
                ));
            }

            // An adapter that reports stores is "detected" when at least one store
            // was recognized; adapters without store reports keep their fast detection result.
            // Adapters that report only negative states (e.g. Aider without a format probe)
            // stay detected when they actually produced sessions.
            let detected = if res.output.stores.is_empty() {
                res.detected
            } else {
                res.output.stores.iter().any(|s| s.status.is_recognized())
                    || (res.detected && valid_count > 0)
            };
            discoveries.push(AdapterDiscovery {
                id: res.id.to_string(),
                display_name: res.display_name.to_string(),
                accent_color: res.accent_color.to_string(),
                detected,
                session_count: valid_count,
                duration_ms: res.duration_ms,
                detail: res.detail,
                locations: res.locations,
                stores: res.output.stores,
            });
        }

        // One redactor (home, external roots and their aliases, longest template
        // first), applied once after every warning and detail exists — including the
        // validation warnings above. Downstream home sanitizers stay and are idempotent.
        let redactor = self.shareable_redactor(env);
        for warning in &mut warnings {
            *warning = redactor.text(warning);
        }
        for discovery in &mut discoveries {
            if let Some(detail) = discovery.detail.as_mut() {
                *detail = redactor.text(detail);
            }
        }

        let mut sessions: Vec<Session> = rows_by_id.into_values().collect();
        sessions.sort_by(|a, b| {
            let ra = !a.is_running();
            let rb = !b.is_running();
            ra.cmp(&rb)
                .then_with(|| {
                    b.updated_at
                        .unwrap_or(0.0)
                        .total_cmp(&a.updated_at.unwrap_or(0.0))
                })
                .then_with(|| a.id.cmp(&b.id))
        });

        let fp = fingerprint(&sessions);
        let revision = discovery_revision(&discoveries, &warnings);
        CollectionSnapshot {
            collected_at: now,
            sessions,
            warnings,
            timings_ms,
            adapters: discoveries,
            total_duration_ms: total_start.elapsed().as_secs_f64() * 1000.0,
            fingerprint: fp,
            discovery_revision: revision,
        }
    }
}

/// Location candidates of `adapter` without the user-supplied ones refused by the pure path
/// check (no file system access).
fn admissible_candidates(adapter: &dyn Adapter, env: &ScanEnv) -> Vec<LocationCandidate> {
    adapter
        .location_candidates(env)
        .into_iter()
        .filter(|c| refused_user_candidate(c, env.os()).is_none())
        .collect()
}

/// `true` if a row reports cache counters that its known input does not cover (cache read
/// plus cache write greater than input; an overflowing sum is never covered). A row without
/// an input is not judged here: the cache then is the only known part of the input, which is
/// no contradiction (golden `hermes:default:h3`); records with cache but no input are dropped
/// per record by the adapters (`common::checked_record_cache`).
fn cache_exceeds_input(input: Option<u64>, read: Option<u64>, write: Option<u64>) -> bool {
    let Some(input) = input else {
        return false;
    };
    if read.is_none() && write.is_none() {
        return false;
    }
    read.unwrap_or(0)
        .checked_add(write.unwrap_or(0))
        .is_none_or(|cache| cache > input)
}

/// Registry safety net for the cache invariant: if the session or
/// any of its per-model rows reports more cache (read plus write) than input,
/// `cache_read_tokens` and `cache_write_tokens` become `None` on the session **and** on every
/// model row, so session and model rows stay consistent. No counter is invented or changed
/// otherwise. The content-free contract warning ("row(s) violated contract") still reports
/// the row. Returns `true` if counters were dropped.
fn drop_incomparable_cache(session: &mut Session) -> bool {
    let violated = cache_exceeds_input(
        session.input_tokens,
        session.cache_read_tokens,
        session.cache_write_tokens,
    ) || session.model_usage.iter().flatten().any(|mu| {
        cache_exceeds_input(mu.input_tokens, mu.cache_read_tokens, mu.cache_write_tokens)
    });
    if violated {
        session.cache_read_tokens = None;
        session.cache_write_tokens = None;
        for mu in session.model_usage.iter_mut().flatten() {
            mu.cache_read_tokens = None;
            mu.cache_write_tokens = None;
        }
    }
    violated
}

/// Status of one admissible search location (user-supplied network or non-normalized paths
/// were already refused by [`AdapterRegistry::location_reports`]; home-derived default
/// locations on a network share are scanned like local paths): explicit file
/// locations must pass admission; otherwise the location exists or is missing.
fn location_report(candidate: &LocationCandidate, env: &ScanEnv) -> LocationReport {
    let status = if candidate.role.is_file() {
        match std::fs::symlink_metadata(&candidate.path) {
            Err(_) => LocationStatus::Missing,
            Ok(_) => match admit_explicit_file(&candidate.path, candidate.role) {
                Ok(_) => LocationStatus::Exists,
                Err(r) => LocationStatus::Rejected {
                    reason: r.reason().to_string(),
                },
            },
        }
    } else if candidate.path.is_dir() {
        LocationStatus::Exists
    } else {
        LocationStatus::Missing
    };
    LocationReport {
        path: PathRef::new(&candidate.path, env.home()),
        origin: candidate.origin.clone(),
        role: candidate.role,
        status,
    }
}

/// `false` for the scanned home itself, its ancestors and file system roots (lexical or
/// resolved, any drive): those are never watched (a recursive watch there would cover
/// unrelated user data). Unresolvable targets are refused.
fn is_safe_watch_target(path: &Path, home: &Path) -> bool {
    if path.parent().is_none() {
        return false;
    }
    match (compare_forms(path), compare_forms(home)) {
        (Some(p), Some(h)) => {
            p.resolved.parent().is_some()
                && p.lexical.parent().is_some()
                && !(h.resolved.starts_with(&p.resolved) || h.lexical.starts_with(&p.lexical))
        }
        _ => false,
    }
}

/// `true` if `target` may be watched on behalf of `candidate`: inside (or
/// equal to) a directory location with no link below it; equal to a single-file location that
/// is a regular file; or — non-recursive only — the parent directory of a single-file location.
fn watch_target_in_candidate(
    candidate: &LocationCandidate,
    target: &Path,
    recursive: bool,
) -> bool {
    if candidate.role.is_file() {
        if target == candidate.path {
            return admit_file(&candidate.path, &candidate.path).is_ok();
        }
        return !recursive
            && candidate.path.parent() == Some(target)
            && admit_watch_target(target, target).is_ok();
    }
    admit_watch_target(&candidate.path, target).is_ok()
}

fn session_richness(s: &Session) -> (u8, u8, u64, u8) {
    let live = u8::from(s.live == Some(true));
    let total = s.own_total();
    let has_tokens = u8::from(total.is_some());
    let tokens = total.unwrap_or(0);
    let meta_fields = u8::from(s.model.is_some())
        + u8::from(s.cwd.is_some() || s.project.is_some())
        + u8::from(s.cost_usd.is_some())
        + u8::from(s.parent_id.is_some());
    (live, has_tokens, tokens, meta_fields)
}

fn should_prefer_session(existing: &Session, candidate: &Session) -> bool {
    let er = session_richness(existing);
    let cr = session_richness(candidate);
    if cr != er {
        return cr > er;
    }
    candidate
        .updated_at
        .unwrap_or(0.0)
        .total_cmp(&existing.updated_at.unwrap_or(0.0))
        .is_gt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use convoylens_core::model::ModelUsage;

    fn row(model: &str, input: Option<u64>, read: Option<u64>, write: Option<u64>) -> ModelUsage {
        ModelUsage {
            model: model.to_string(),
            input_tokens: input,
            output_tokens: Some(7),
            cache_read_tokens: read,
            cache_write_tokens: write,
            ..ModelUsage::default()
        }
    }

    fn session(
        input: Option<u64>,
        read: Option<u64>,
        write: Option<u64>,
        rows: Vec<ModelUsage>,
    ) -> Session {
        let mut s = Session::new("x:default:s", "X", "default", "/synthetic");
        s.input_tokens = input;
        s.output_tokens = Some(7);
        s.cache_read_tokens = read;
        s.cache_write_tokens = write;
        s.model_usage = (!rows.is_empty()).then_some(rows);
        s
    }

    /// SYNTHETIC counters: a violation on the session or on any
    /// model row clears the cache counters everywhere; nothing else changes.
    #[test]
    fn incomparable_cache_is_dropped_consistently() {
        // Cache 100 > input 10 on the session and the model row.
        let mut s = session(
            Some(10),
            Some(100),
            None,
            vec![row("demo", Some(10), Some(100), None)],
        );
        assert!(drop_incomparable_cache(&mut s));
        assert_eq!((s.input_tokens, s.output_tokens), (Some(10), Some(7)));
        assert_eq!((s.cache_read_tokens, s.cache_write_tokens), (None, None));
        let mu = &s.model_usage.as_ref().unwrap()[0];
        assert_eq!((mu.input_tokens, mu.output_tokens), (Some(10), Some(7)));
        assert_eq!((mu.cache_read_tokens, mu.cache_write_tokens), (None, None));

        // Only one model row violates: every row and the session lose their cache counters,
        // so session and rows stay consistent.
        let mut s = session(
            Some(150),
            Some(60),
            Some(10),
            vec![
                row("a", Some(145), Some(50), Some(10)),
                row("b", Some(5), Some(10), None),
            ],
        );
        assert!(drop_incomparable_cache(&mut s));
        assert_eq!((s.cache_read_tokens, s.cache_write_tokens), (None, None));
        assert!(
            s.model_usage
                .iter()
                .flatten()
                .all(|m| m.cache_read_tokens.is_none() && m.cache_write_tokens.is_none())
        );
        assert_eq!(s.input_tokens, Some(150));

        // Overflowing read + write is never covered.
        let mut s = session(Some(u64::MAX), Some(u64::MAX), Some(1), vec![]);
        assert!(drop_incomparable_cache(&mut s));

        // Unknown input: the cache is the only known part of it, no contradiction (golden
        // `hermes:default:h3`); left to the adapters' per-record check.
        let mut s = session(None, Some(50), None, vec![row("a", None, Some(50), None)]);
        assert!(!drop_incomparable_cache(&mut s));
        assert_eq!(s.cache_read_tokens, Some(50));

        // Consistent counters stay untouched (cache == input is allowed).
        let mut s = session(
            Some(100),
            Some(60),
            Some(40),
            vec![row("a", Some(100), Some(60), Some(40))],
        );
        let before = s.clone();
        assert!(!drop_incomparable_cache(&mut s));
        assert_eq!(s, before);
    }
}
