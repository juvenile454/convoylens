//! Tauri v2 backend for ConvoyLens desktop application.
//!
//! Manages the Rust adapter registry, persistent incremental metadata cache,
//! debounced filesystem watcher (`notify`), live IPC events, OpenRouter pricing
//! catalog, settings persistence, and metadata-only CSV/JSON export.

#[cfg(test)]
use convoylens_adapters::locations::HostOs;
#[cfg(all(test, unix))]
use convoylens_adapters::locations::custom::REASON_HOME;
use convoylens_adapters::locations::custom::{
    LocationMap, REASON_DATA_DIR, REASON_DUPLICATE, REASON_LIMIT, REASON_ROLE,
    REASON_UNKNOWN_ADAPTER, adapter_display_name, bootstrap_custom_locations,
    check_custom_location, custom_location_conflict_notice, custom_locations_conflict,
    env_with_custom, is_duplicate, protected_roots_with_custom,
};
#[cfg(test)]
use convoylens_adapters::locations::custom::{
    REASON_ROOT, ValidatedLocations, check_location_path, is_fs_root,
};
use convoylens_adapters::locations::custom_location_roles;
use convoylens_adapters::{AdapterRegistry, MetadataCache, Role, ScanEnv};
use convoylens_core::export::{ExportFormat, export_rows_guarded};
use convoylens_core::filters::{
    FacetCounts, facet_counts, filter_rows, outside_period_hits, with_ancestors,
};
use convoylens_core::health::{
    SourceHealth, doctor_report_with_home, environment_notes, sanitize_diagnostic_text,
    source_health_with_home,
};
use convoylens_core::links::{ResolvedLink, link_index};
use convoylens_core::model::{CollectionSnapshot, Relation, Session, Status, fingerprint_hex};
#[cfg(test)]
use convoylens_core::paths::conflicts_with_monitored_roots;
use convoylens_core::paths::{
    DataDirResolution, ENV_DATA_DIR, ENV_HOME, absolutize_custom_home, cache_path_in,
    price_catalog_path_in, resolve_data_dir_with, settings_path_in,
};
use convoylens_core::prices::PriceCatalog;
use convoylens_core::settings::{
    AgentLocationEntry, AgentLocations, AppSettings, MAX_AGENT_LOCATIONS_PER_ADAPTER,
    clamp_ui_scale, load_settings, save_settings,
};
use convoylens_core::sources::PathRef;
use convoylens_core::tree::{TreeNode, TreeOptions, build_tree};
use convoylens_core::usage::{
    CostSummary, DEFAULT_HOURS, DailySeriesResult, HeatmapResult, TokenBreakdown, breakdown,
    bucket_coverage, burn_rate, cost_total, covered_wrapper_ids, covering_targets, daily_series,
    heatmap, hourly_tokens,
};
use convoylens_core::view::{Period, ViewState};
use notify::{EventKind, RecursiveMode, Watcher, event::ModifyKind};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

const BURN_RATE_WINDOW_SECS: f64 = 600.0;

#[derive(Debug, Clone, Serialize)]
pub struct PricingStatus {
    pub model_count: usize,
    pub age_days: Option<f64>,
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectSummary {
    pub name: String,
    pub display_path: Option<String>,
    pub sessions: usize,
    pub subagents: usize,
    pub running: usize,
    pub open: usize,
    pub sources: Vec<String>,
    pub models: Vec<String>,
    pub breakdown: TokenBreakdown,
    pub cost_usd: Option<f64>,
    pub estimated_cost_usd: Option<f64>,
    pub lines_added: Option<u64>,
    pub lines_removed: Option<u64>,
    pub latest: Option<f64>,
    /// Wrapper rows that count in this project's sums because (some of) their wrapped sessions
    /// lie in another project. A total over several projects drops each one whose target
    /// projects are **all** part of the total (wrapper-covered-once rule,
    /// `usage::covered_wrapper_ids`; partial coverage never undercounts).
    pub cross_project_wraps: Vec<CrossProjectWrap>,
}

/// A wrapper row (e.g. a T3 Code thread) counted in its own project although the native
/// session it wraps is counted in `target_projects`. Metadata only: no IDs, no text.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CrossProjectWrap {
    /// Projects (`""` = unassigned) other than its own holding one of its wrapped sessions;
    /// sorted, deduplicated. The wrapper is covered only when all of them are in scope.
    pub target_projects: Vec<String>,
    /// The wrapper's own token total (`None` = not measured).
    pub tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewPayload {
    pub collected_at: f64,
    pub total_duration_ms: f64,
    /// 16-character lowercase hex string encoding the 64-bit snapshot fingerprint
    /// (serialized as string to preserve full 64-bit precision across JS IPC).
    pub fingerprint: String,
    pub total_sessions: usize,
    pub running_count: usize,
    pub open_count: usize,
    pub filtered_count: usize,
    pub filtered_subagents: usize,
    pub outside_period_hits: usize,
    pub tree: Vec<TreeNode>,
    pub projects: Vec<ProjectSummary>,
    pub facets: FacetCounts,
    pub breakdown: TokenBreakdown,
    pub cost_summary: CostSummary,
    pub estimated_cost_usd: Option<f64>,
    pub estimated_cost_rows: usize,
    pub hourly_tokens: Vec<u64>,
    pub bucket_coverage: (usize, usize),
    pub daily_series: DailySeriesResult,
    pub heatmap: HeatmapResult,
    pub links: BTreeMap<String, Vec<ResolvedLink>>,
    pub estimates: BTreeMap<String, f64>,
    pub burn_rates: BTreeMap<String, f64>,
    pub source_health: Vec<SourceHealth>,
    pub source_colors: BTreeMap<String, String>,
    pub warnings: Vec<String>,
    pub environment_notes: Vec<String>,
    pub pricing_status: PricingStatus,
    pub doctor_text: String,
    /// Custom agent locations and what can be added.
    pub custom_locations: CustomLocationsInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatcherSignal {
    FileChanged,
    WakeNow,
    /// Custom locations changed: reconcile the watches now, also while live updates are paused.
    Reconcile,
}

pub struct BackendState {
    home: PathBuf,
    /// Scan environment without custom locations: real user home (allowlisted variables) or an
    /// isolated home.
    base_env: ScanEnv,
    /// `base_env` plus the validated custom locations; replaced on add/remove.
    env: RwLock<ScanEnv>,
    /// The custom locations **and the single lock of every settings write and
    /// of every export write**: `save_settings_cmd`, add, remove and `export_view` (from
    /// building its refusal list until the file is written) hold it; a frontend
    /// save always keeps the stored list.
    agent_locations: Mutex<LocationState>,
    /// Load-time warnings about ignored custom locations (adapter names and reasons only).
    location_warnings: Vec<String>,
    /// Set when the data directory was refused because it overlaps a custom location.
    location_conflict: bool,
    /// Watches must be reconciled with the custom locations (consumed by the watcher thread).
    reconcile_requested: AtomicBool,
    /// Validated application data directory, resolved ONCE at startup (`None` = in-memory only).
    data_dir: Option<PathBuf>,
    /// The data directory the resolution named, also when it is not used (memory mode after a
    /// conflict). Exports never write into it.
    known_data_dir: Option<PathBuf>,
    /// `None` = no persistence (invalid/unavailable data dir); settings live in `memory_settings`.
    settings_path: Option<PathBuf>,
    memory_settings: Mutex<AppSettings>,
    /// Sanitized startup notice when persistence is disabled.
    data_dir_notice: Option<String>,
    /// Set when the isolated home was refused (UNC/device/verbatim prefix): nothing is scanned,
    /// persisted or exported.
    scan_blocked: Option<String>,
    registry: AdapterRegistry,
    cache: MetadataCache,
    /// Single-flight lock ensuring only one collection scan runs at a time.
    refresh_lock: Mutex<()>,
    snapshot: RwLock<Option<Arc<CollectionSnapshot>>>,
    prices: RwLock<PriceCatalog>,
    live_paused: AtomicBool,
    wake_tx: Mutex<Option<mpsc::Sender<WatcherSignal>>>,
}

impl BackendState {
    fn new() -> Self {
        let raw_home = std::env::var_os(ENV_HOME)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let env_data_dir = std::env::var_os(ENV_DATA_DIR);
        Self::from_env_values(raw_home, env_data_dir.as_deref())
    }

    /// Build the backend from the raw `CONVOYLENS_HOME` / `CONVOYLENS_DATA_DIR` values (pure
    /// apart from the resolution itself; testable without touching the process environment).
    fn from_env_values(raw_home: Option<PathBuf>, env_data_dir: Option<&std::ffi::OsStr>) -> Self {
        // CONVOYLENS_HOME is made absolute once (like the CLI `--home`) and
        // both the raw and the absolute form must be local: a UNC, device or verbatim non-disk
        // prefix (also via a relative value under a UNC working directory) is refused before
        // any file system access. Then no adapter runs, nothing is persisted and exports are
        // refused, because its monitored roots could only be compared lexically.
        let custom_home = match raw_home {
            Some(raw) => match absolutize_custom_home(&raw) {
                Ok(abs) => Some(abs),
                Err(reason) => {
                    // No path from the rejected value is kept: even the raw form could be
                    // resolved against a (UNC) working directory by a later comparison. The
                    // backend uses the OS home for display only; no adapter runs.
                    let mut backend = Self::from_resolution(
                        None,
                        DataDirResolution::InvalidOverride(reason.clone()),
                    );
                    backend.registry = AdapterRegistry::empty();
                    backend.scan_blocked = Some(reason);
                    return backend;
                }
            },
            None => None,
        };
        let resolution = resolve_data_dir_with(
            env_data_dir,
            custom_home.as_deref(),
            dirs::data_local_dir().as_deref(),
            dirs::home_dir().as_deref(),
        );
        Self::from_resolution(custom_home, resolution)
    }

    /// Isolated backend for an explicit custom home (ignores `CONVOYLENS_DATA_DIR`; tests).
    #[cfg(test)]
    fn new_with_home(custom_home: Option<PathBuf>) -> Self {
        let resolution = resolve_data_dir_with(
            None,
            custom_home.as_deref(),
            dirs::data_local_dir().as_deref(),
            dirs::home_dir().as_deref(),
        );
        Self::from_resolution(custom_home, resolution)
    }

    /// Two-stage start (fail closed):
    /// 1. check the data directory against the static and the variable locations;
    /// 2. only then load `settings.json` **read-only** and validate its custom locations
    ///    (allowed roles, at most 8 per adapter);
    /// 3. build the complete protected roots (static + variables + custom locations) and check
    ///    the data directory again;
    /// 4. only then open the cache and the price catalog and allow settings writes.
    ///
    /// A conflict in step 3 keeps the loaded settings in memory and persists nothing.
    fn from_resolution(custom_home: Option<PathBuf>, resolution: DataDirResolution) -> Self {
        // Agent environment variables are honoured only for the real user home, never for an
        // isolated home (`CONVOYLENS_HOME`, tests).
        let (home, base_env) = match custom_home {
            Some(home) => {
                let env = ScanEnv::isolated(&home);
                (home, env)
            }
            None => {
                let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
                let env = ScanEnv::real(&home);
                (home, env)
            }
        };
        let registry = AdapterRegistry::all();
        let known_data_dir = match &resolution {
            DataDirResolution::Resolved(dir) => Some(dir.clone()),
            _ => None,
        };
        // Steps 1–3 run in the function the CLI uses as well: data folder against
        // static and variable locations, `settings.json` read-only with the full validation of
        // every custom location, then the complete roots (derived ones included) against the
        // data folder.
        let bootstrap = bootstrap_custom_locations(&registry, &base_env, known_data_dir.as_deref());
        // Step 1: static and variable locations.
        let (mut data_dir, mut data_dir_notice) = match resolution {
            DataDirResolution::Resolved(_) if bootstrap.data_dir_conflict => (
                None,
                Some(
                    "Data directory: overlaps a monitored agent directory. Running with in-memory settings, cache, and prices; nothing is persisted."
                        .to_string(),
                ),
            ),
            DataDirResolution::Resolved(dir) => (Some(dir), None),
            DataDirResolution::InvalidOverride(reason) => (
                None,
                Some(format!(
                    "Data directory: {reason}. Running with in-memory settings, cache, and prices; nothing is persisted."
                )),
            ),
            DataDirResolution::Unavailable => (
                None,
                Some(
                    "Data directory: unavailable (no home directory). Running with in-memory settings, cache, and prices; nothing is persisted."
                        .to_string(),
                ),
            ),
        };

        // Step 2: settings read-only (the raw `agent_locations` stay as in the file), the
        // validated custom locations.
        let settings = bootstrap.settings;
        let validated = bootstrap.validated;
        let env = env_with_custom(&base_env, &validated.map);

        // Step 3: the complete protected roots.
        let mut location_conflict = false;
        if data_dir.is_some() && bootstrap.custom_conflict {
            // Name the adapters whose custom locations cause the overlap (never a path).
            data_dir = None;
            data_dir_notice = Some(custom_location_conflict_notice(&bootstrap.culprits));
            location_conflict = true;
        }
        if let Some(ref notice) = data_dir_notice {
            eprintln!("ConvoyLens: {notice}");
        }

        // Step 4: persistence only now.
        let (cache, settings_path, prices) = match data_dir.as_deref() {
            Some(dir) => (
                MetadataCache::open(Some(&cache_path_in(dir))),
                Some(settings_path_in(dir)),
                PriceCatalog::load(
                    Some(price_catalog_path_in(dir)),
                    settings.model_aliases.clone(),
                ),
            ),
            None => (
                MetadataCache::in_memory(),
                None,
                PriceCatalog::in_memory(settings.model_aliases.clone()),
            ),
        };

        Self {
            home,
            base_env,
            env: RwLock::new(env),
            agent_locations: Mutex::new(LocationState {
                map: validated.map,
                raw: settings.agent_locations.clone(),
            }),
            location_warnings: validated.warnings,
            location_conflict,
            reconcile_requested: AtomicBool::new(false),
            data_dir,
            known_data_dir,
            settings_path,
            memory_settings: Mutex::new(settings),
            data_dir_notice,
            scan_blocked: None,
            registry,
            cache,
            refresh_lock: Mutex::new(()),
            snapshot: RwLock::new(None),
            prices: RwLock::new(prices),
            live_paused: AtomicBool::new(false),
            wake_tx: Mutex::new(None),
        }
    }

    /// The current scan environment (with the custom locations).
    fn env(&self) -> ScanEnv {
        self.env.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn lock_locations(&self) -> std::sync::MutexGuard<'_, LocationState> {
        self.agent_locations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Stored settings without the custom-location override (file or memory).
    fn stored_settings(&self) -> AppSettings {
        match self.settings_path.as_deref() {
            Some(path) => load_settings(Some(path)),
            None => self
                .memory_settings
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        }
    }

    /// Settings for the frontend: `agent_locations` is always the effective (validated) list.
    fn load_settings(&self) -> AppSettings {
        let locations = self.lock_locations().map.clone();
        let mut settings = self.stored_settings();
        settings.agent_locations = AgentLocations::from_entries(locations);
        settings
    }

    /// Write settings; the caller holds the settings lock ([`BackendState::agent_locations`]).
    fn write_settings_locked(&self, settings: &AppSettings) -> Result<(), String> {
        match self.settings_path.as_deref() {
            Some(path) => save_settings(settings, Some(path)).map_err(|e| e.to_string()),
            None => {
                let mut sanitized = settings.clone();
                sanitized.ui_scale = clamp_ui_scale(sanitized.ui_scale);
                *self
                    .memory_settings
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = sanitized;
                Ok(())
            }
        }
    }

    /// Save settings coming from the frontend (`save_settings_cmd`), under the settings lock.
    /// Backend authority: incoming `agent_locations` are replaced by the stored raw list
    /// — written back verbatim, ignored and surplus entries included — and unknown
    /// keys (`extra`) by the stored ones, so neither field nor any unknown key can inject or
    /// drop a custom location. A delayed save that was prepared before an add/remove therefore
    /// never undoes it.
    fn store_settings(&self, settings: &AppSettings) -> Result<(), String> {
        let state = self.lock_locations();
        let mut merged = settings.clone();
        merged.agent_locations = state.raw.clone();
        merged.extra = self.stored_settings().extra;
        self.write_settings_locked(&merged)
    }

    /// Persist `next` (its raw list) as `agent_locations` (caller holds the settings lock),
    /// then make it current and rebuild the scan environment from its effective list. Nothing
    /// changes if writing fails.
    fn commit_locations_locked(
        &self,
        guard: &mut LocationState,
        next: LocationState,
    ) -> Result<(), String> {
        let mut settings = self.stored_settings();
        settings.agent_locations = next.raw.clone();
        self.write_settings_locked(&settings)?;
        *self.env.write().unwrap_or_else(|e| e.into_inner()) =
            env_with_custom(&self.base_env, &next.map);
        *guard = next;
        Ok(())
    }

    /// Validate a path chosen for a new custom location. Reasons never contain the path.
    ///
    /// The same checks as loading `settings.json` ([`check_custom_location`] and
    /// [`is_duplicate`]: location candidates, pure validation, the root rule, file admission with
    /// the file type, duplicates only of own entries and admitted candidates), plus path
    /// comparison with the start's own function ([`custom_locations_conflict`]): every future
    /// root, derived and resolved ones included (e.g. T3 `<base>/userdata` linking into the data
    /// folder), against the data folder.
    fn check_new_location(
        &self,
        adapter_id: &str,
        role: Role,
        picked: &Path,
        current: &LocationMap,
    ) -> Result<String, &'static str> {
        let raw = picked.to_str().ok_or(REASON_NOT_UTF8)?;
        let path = check_custom_location(&self.base_env, adapter_id, role, raw)?;
        if let Some(dir) = self.data_dir.as_deref() {
            let mut future = current.clone();
            future
                .entry(adapter_id.to_string())
                .or_default()
                .push(AgentLocationEntry {
                    path: raw.to_string(),
                    role,
                });
            if custom_locations_conflict(&self.registry, &self.base_env, &future, dir) {
                return Err(REASON_DATA_DIR);
            }
        }
        let own = current.get(adapter_id).map(Vec::as_slice).unwrap_or(&[]);
        if is_duplicate(&self.registry, &self.base_env, adapter_id, role, &path, own) {
            return Err(REASON_DUPLICATE);
        }
        if own.len() >= MAX_AGENT_LOCATIONS_PER_ADAPTER {
            return Err(REASON_LIMIT);
        }
        Ok(raw.to_string())
    }

    /// `pick_agent_location`: role check, native dialog (outside the settings lock), then the
    /// checks of [`BackendState::check_new_location`] and the write, under the settings lock.
    /// The new entry is appended to the stored raw list; every other entry stays verbatim.
    fn add_custom_location(
        &self,
        adapter_id: &str,
        role: Role,
        pick: impl FnOnce(&PickRequest) -> PickedPath,
    ) -> Result<LocationChange, String> {
        let Some(name) = adapter_display_name(&self.registry, adapter_id) else {
            return Ok(LocationChange::rejected(REASON_UNKNOWN_ADAPTER));
        };
        if !custom_location_roles(adapter_id).contains(&role) {
            return Ok(LocationChange::rejected(REASON_ROLE));
        }
        if self
            .lock_locations()
            .map
            .get(adapter_id)
            .is_some_and(|list| list.len() >= MAX_AGENT_LOCATIONS_PER_ADAPTER)
        {
            return Ok(LocationChange::rejected(REASON_LIMIT));
        }
        let picked = match pick(&pick_request(name, role)) {
            PickedPath::Cancelled => return Ok(LocationChange::Cancelled),
            PickedPath::NotLocal => return Ok(LocationChange::rejected(REASON_NOT_LOCAL)),
            PickedPath::Selected(path) => path,
        };
        let mut guard = self.lock_locations();
        let path = match self.check_new_location(adapter_id, role, &picked, &guard.map) {
            Ok(path) => path,
            Err(reason) => return Ok(LocationChange::rejected(reason)),
        };
        let entry = AgentLocationEntry { path, role };
        let mut next = guard.clone();
        if let Err(reason) = next.raw.push(adapter_id, entry.clone()) {
            return Ok(LocationChange::rejected(reason));
        }
        next.map
            .entry(adapter_id.to_string())
            .or_default()
            .push(entry);
        self.commit_locations_locked(&mut guard, next)?;
        Ok(LocationChange::Added)
    }

    /// `remove_agent_location`: drop the stored entries with exactly this path — the only way
    /// an entry leaves `settings.json`; ignored entries can be removed as well.
    fn remove_custom_location(
        &self,
        adapter_id: &str,
        path: &str,
    ) -> Result<LocationChange, String> {
        let mut guard = self.lock_locations();
        let mut next = guard.clone();
        if next.raw.remove_path(adapter_id, path) == 0 {
            return Ok(LocationChange::rejected(
                "not a custom location of this adapter",
            ));
        }
        if let Some(list) = next.map.get_mut(adapter_id) {
            list.retain(|entry| entry.path != path);
            if list.is_empty() {
                next.map.remove(adapter_id);
            }
        }
        self.commit_locations_locked(&mut guard, next)?;
        Ok(LocationChange::Removed)
    }

    /// After an add/remove: ask the watcher thread to reconcile the watches (also while live
    /// updates are paused) and rescan now, so the result reaches the frontend in any case.
    fn after_location_change(&self) -> Arc<CollectionSnapshot> {
        self.reconcile_requested.store(true, Ordering::SeqCst);
        {
            let guard = self.wake_tx.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref tx) = *guard {
                let _ = tx.send(WatcherSignal::Reconcile);
            }
        }
        self.refresh_snapshot()
    }

    /// Desired watch targets (recursive, non-recursive) for the current scan environment.
    fn watch_targets(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let env = self.env();
        (
            self.registry.watch_roots(&env),
            self.registry.watch_dirs_non_recursive(&env),
        )
    }

    fn custom_locations_info(&self) -> CustomLocationsInfo {
        let locations = self.lock_locations().map.clone();
        let adapters = self
            .registry
            .adapters()
            .iter()
            .map(|adapter| {
                let id = adapter.id();
                CustomLocationAdapter {
                    adapter_id: id.to_string(),
                    roles: custom_location_roles(id).to_vec(),
                    locations: locations
                        .get(id)
                        .map(|list| {
                            list.iter()
                                .map(|entry| CustomLocationView {
                                    path: entry.path.clone(),
                                    display: PathRef::lexical(Path::new(&entry.path), &self.home),
                                    role: entry.role,
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                }
            })
            .collect();
        CustomLocationsInfo {
            persistent: self.settings_path.is_some(),
            max_per_adapter: MAX_AGENT_LOCATIONS_PER_ADAPTER,
            adapters,
            notice: if self.location_conflict {
                self.data_dir_notice.clone()
            } else {
                None
            },
        }
    }

    /// Roots an export must never be written into: every monitored agent root
    /// (`AdapterRegistry::protected_roots`, custom locations included) and the ConvoyLens data
    /// directory the resolution named — also in memory mode, when it is not used.
    #[cfg(all(test, unix))]
    fn export_forbidden_roots(&self) -> Vec<PathBuf> {
        let state = self.lock_locations();
        self.export_forbidden_roots_locked(&state)
    }

    /// [`BackendState::export_forbidden_roots`] for a caller that holds the settings lock.
    fn export_forbidden_roots_locked(&self, state: &LocationState) -> Vec<PathBuf> {
        let env = self.env();
        let mut roots = protected_roots_with_custom(&self.registry, &env, &state.map);
        roots.extend(export_forbidden_roots(
            &self.registry,
            &env,
            self.known_data_dir.as_deref(),
        ));
        roots.sort();
        roots.dedup();
        roots
    }

    /// Export the filtered view to `path` (after the native dialog; no lock is held while it
    /// is open). Snapshot and filter work come first; then the settings lock is held from
    /// building the refusal list until the file is written, so an add or remove
    /// can never turn the target into a monitored location in between.
    fn export_to(
        &self,
        path: &Path,
        view: &ViewState,
        format: ExportFormat,
        include_task_labels: bool,
    ) -> Result<usize, String> {
        self.export_to_with(path, view, format, include_task_labels, || {})
    }

    /// [`BackendState::export_to`] with a hook that runs while the lock is held, after the
    /// refusal list is built and before the write (test seam for the interleaving).
    fn export_to_with(
        &self,
        path: &Path,
        view: &ViewState,
        format: ExportFormat,
        include_task_labels: bool,
        before_write: impl FnOnce(),
    ) -> Result<usize, String> {
        let snap = self.current_or_collect(false);
        let filtered = filter_rows(&snap.sessions, view, snap.collected_at);
        let state = self.lock_locations();
        let forbidden = self.export_forbidden_roots_locked(&state);
        before_write();
        let result = export_rows_guarded(&filtered, path, format, include_task_labels, &forbidden);
        drop(state);
        result.map_err(|e| e.to_string())
    }

    fn set_live_paused(&self, paused: bool) {
        self.live_paused.store(paused, Ordering::Relaxed);
        if !paused {
            let guard = self.wake_tx.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref tx) = *guard {
                let _ = tx.send(WatcherSignal::WakeNow);
            }
        }
    }

    fn refresh_snapshot(&self) -> Arc<CollectionSnapshot> {
        let _guard = self.refresh_lock.lock().unwrap_or_else(|e| e.into_inner());
        let snap = Arc::new(self.registry.collect_snapshot_with_env(
            &self.env(),
            None,
            Some(&self.cache),
        ));
        let mut slot = self.snapshot.write().unwrap_or_else(|e| e.into_inner());
        *slot = Some(Arc::clone(&snap));
        snap
    }

    fn current_or_collect(&self, force: bool) -> Arc<CollectionSnapshot> {
        if !force {
            let guard = self.snapshot.read().unwrap_or_else(|e| e.into_inner());
            if let Some(ref existing) = *guard {
                return Arc::clone(existing);
            }
        }

        let _refresh_guard = self.refresh_lock.lock().unwrap_or_else(|e| e.into_inner());
        // Double-check after acquiring single-flight lock so concurrent callers reuse a warmup scan.
        if !force {
            let guard = self.snapshot.read().unwrap_or_else(|e| e.into_inner());
            if let Some(ref existing) = *guard {
                return Arc::clone(existing);
            }
        }

        let snap = Arc::new(self.registry.collect_snapshot_with_env(
            &self.env(),
            None,
            Some(&self.cache),
        ));
        let mut slot = self.snapshot.write().unwrap_or_else(|e| e.into_inner());
        *slot = Some(Arc::clone(&snap));
        snap
    }

    fn build_payload(&self, view: &ViewState, force: bool) -> ViewPayload {
        let snap = self.current_or_collect(force);
        let now = snap.collected_at;

        let running_count = snap
            .sessions
            .iter()
            .filter(|s| s.status == Status::Active)
            .count();
        let open_count = snap
            .sessions
            .iter()
            .filter(|s| s.live == Some(true) && s.status != Status::Active)
            .count();

        let filtered = filter_rows(&snap.sessions, view, now);
        let filtered_subagents = filtered
            .iter()
            .filter(|s| s.relation == Some(Relation::Subagent))
            .count();
        let outside_hits = outside_period_hits(&snap.sessions, view, now);
        let (shown, context_ids) = with_ancestors(&filtered, &snap.sessions);

        let mut tree = build_tree(
            &shown,
            &context_ids,
            TreeOptions {
                group_by: view.group_by,
                bundle_cron: true,
                pin_running: true,
            },
        );

        let facets = facet_counts(&snap.sessions, view, now);
        let tok_breakdown = breakdown(&filtered);
        let cost_summary = cost_total(&filtered);
        let hourly = hourly_tokens(&filtered, now, DEFAULT_HOURS);
        let cov = bucket_coverage(&filtered);
        // Daily 14d chart & 28d heatmap respect all attribute/search filters across their own full windows
        // (never starved down to 1 day when the Sessions sidebar is on `Last 24h`).
        let mut history_view = view.clone();
        history_view.period = Period::All;
        let history_rows = filter_rows(&snap.sessions, &history_view, now);
        let daily = daily_series(&history_rows, 14, now);
        let hm = heatmap(&history_rows, 28, now);
        let resolved_links = link_index(&snap.sessions);
        let health = source_health_with_home(&snap, Some(&self.home));

        let mut source_colors = BTreeMap::new();
        for adapter in &snap.adapters {
            source_colors.insert(adapter.display_name.clone(), adapter.accent_color.clone());
        }

        let mut burn_rates = BTreeMap::new();
        for row in &filtered {
            if (row.is_running() || row.status == Status::Recent)
                && let Some(rate) = burn_rate(row, now, BURN_RATE_WINDOW_SECS)
                && rate > 0.0
            {
                burn_rates.insert(row.id.clone(), rate);
            }
        }

        // Compute per-project summaries across all projects matching active period/search/source/channel/model
        let mut proj_view = view.clone();
        proj_view.project = None;
        let proj_rows = filter_rows(&snap.sessions, &proj_view, now);

        let (
            pricing_status,
            estimates,
            estimated_cost_usd,
            estimated_cost_rows,
            env_notes,
            projects,
        ) = {
            let catalog = self.prices.read().unwrap_or_else(|e| e.into_inner());
            enrich_tree_context_limits(&mut tree, &catalog);

            let age_days = catalog.catalog_age_days(now);
            let status = PricingStatus {
                model_count: catalog.model_count(),
                age_days,
                stale: catalog.is_stale(now),
            };
            let mut est_map = BTreeMap::new();
            let mut est_sum = 0.0f64;
            let mut est_rows = 0usize;
            // Per-row estimates for every visible row; the global sum skips wrapper rows whose
            // wrapped session is in the same set (`usage::covered_wrapper_ids`).
            let covered = covered_wrapper_ids(&filtered);
            for row in &filtered {
                if let Some(est) = catalog.estimate_session(row) {
                    est_map.insert(row.id.clone(), est);
                    if !covered.contains(row.id.as_str()) {
                        est_sum += est;
                        est_rows += 1;
                    }
                }
            }
            let mut notes = environment_notes(age_days);
            if let Some(ref notice) = self.data_dir_notice {
                notes.push(notice.clone());
            }
            // Sanitized, path-free note when an existing cache.db was left untouched (newer,
            // damaged with an unconfirmed version, or foreign).
            if let Some(notice) = self.cache.notice() {
                notes.push(notice.to_string());
            }
            let projects = build_project_summaries(proj_rows, &self.home, &catalog);
            (
                status,
                est_map,
                (est_rows > 0).then_some(est_sum),
                est_rows,
                notes,
                projects,
            )
        };

        let doctor_notes: Vec<String> = self
            .location_warnings
            .iter()
            .chain(env_notes.iter())
            .cloned()
            .collect();
        let doctor_text = doctor_report_with_home(&snap, &doctor_notes, Some(&self.home));
        // Load-time custom-location warnings (adapter names and reasons only) come first.
        let warnings: Vec<String> = self
            .location_warnings
            .iter()
            .chain(snap.warnings.iter())
            .map(|w| sanitize_diagnostic_text(w, Some(&self.home)))
            .collect();

        ViewPayload {
            collected_at: snap.collected_at,
            total_duration_ms: snap.total_duration_ms,
            fingerprint: fingerprint_hex(snap.fingerprint),
            total_sessions: snap.sessions.len(),
            running_count,
            open_count,
            filtered_count: filtered.len(),
            filtered_subagents,
            outside_period_hits: outside_hits,
            tree,
            projects,
            facets,
            breakdown: tok_breakdown,
            cost_summary,
            estimated_cost_usd,
            estimated_cost_rows,
            hourly_tokens: hourly,
            bucket_coverage: cov,
            daily_series: daily,
            heatmap: hm,
            links: resolved_links,
            estimates,
            burn_rates,
            source_health: health,
            source_colors,
            warnings,
            environment_notes: env_notes,
            pricing_status,
            doctor_text,
            custom_locations: self.custom_locations_info(),
        }
    }
}

/// Fill missing `session.context_limit` values from the OpenRouter pricing catalog for display.
fn enrich_tree_context_limits(nodes: &mut [TreeNode], catalog: &PriceCatalog) {
    let mut stack: Vec<&mut TreeNode> = nodes.iter_mut().collect();
    while let Some(node) = stack.pop() {
        if let Some(ref mut row) = node.row
            && row.context_limit.is_none()
        {
            row.context_limit = catalog.context_length_for(row.model.as_deref());
        }
        for child in &mut node.children {
            stack.push(child);
        }
    }
}

fn shorten_project_path(raw: &str, home: &Path) -> String {
    let mut normalized = raw.trim().replace('\\', "/");
    for marker in [
        "/.claude/worktrees/",
        "/.worktrees/",
        "/.git/worktrees/",
        "/.superpowers/",
    ] {
        if let Some(pos) = normalized.find(marker) {
            normalized.truncate(pos);
        }
    }
    // Central home comparison: exact on Unix; under Windows ASCII case-insensitive and
    // including the WSL view `/mnt/<drive>/…` of the home.
    match convoylens_core::model::strip_home_prefix(&normalized, home) {
        Some(rest) => format!("~{rest}"),
        None => normalized,
    }
}

fn build_project_summaries(
    rows: Vec<Session>,
    home: &Path,
    catalog: &PriceCatalog,
) -> Vec<ProjectSummary> {
    use convoylens_core::model::SOURCE_ORDER;

    // Wrapper rows covered over the whole project row set, with their target projects. A
    // wrapper whose targets all sit in its own project is already dropped by the per-project
    // sums; the others become `cross_project_wraps` so cross-project totals that contain every
    // target project count them once.
    let project_of: HashMap<&str, &str> = rows
        .iter()
        .map(|r| (r.id.as_str(), r.project.as_deref().unwrap_or_default()))
        .collect();
    let wrap_targets: HashMap<String, BTreeSet<String>> = covering_targets(&rows)
        .into_iter()
        .map(|(id, targets)| {
            let projects = targets
                .into_iter()
                .filter_map(|t| project_of.get(t).map(|p| (*p).to_string()))
                .collect();
            (id.to_string(), projects)
        })
        .collect();

    // Move sessions directly into groups without cloning each `Session`.
    let mut grouped: HashMap<String, Vec<Session>> = HashMap::new();
    for r in rows {
        let key = r.project.clone().unwrap_or_default();
        grouped.entry(key).or_default().push(r);
    }

    let mut summaries: Vec<ProjectSummary> = grouped
        .into_iter()
        .map(|(name, members)| {
            let mut running = 0usize;
            let mut open = 0usize;
            let mut subagents = 0usize;
            let mut source_set: BTreeSet<String> = BTreeSet::new();
            let mut model_counts: HashMap<String, usize> = HashMap::new();
            let mut path_counts: BTreeMap<String, usize> = BTreeMap::new();
            let mut lines_added: Option<u64> = None;
            let mut lines_removed: Option<u64> = None;
            let mut latest: Option<f64> = None;
            let mut est_sum = 0.0f64;
            let mut est_count = 0usize;
            // Wrapper rows covered by their wrapped session in this project add no estimate
            // (same rule as `breakdown`/`cost_total` below).
            let covered = covered_wrapper_ids(&members);
            let mut cross_project_wraps: Vec<CrossProjectWrap> = Vec::new();

            for s in &members {
                if !covered.contains(s.id.as_str())
                    && let Some(targets) = wrap_targets.get(&s.id)
                {
                    let target_projects: Vec<String> =
                        targets.iter().filter(|p| **p != name).cloned().collect();
                    if !target_projects.is_empty() {
                        cross_project_wraps.push(CrossProjectWrap {
                            target_projects,
                            tokens: s.own_total(),
                        });
                    }
                }
                if s.status == Status::Active {
                    running += 1;
                } else if s.live == Some(true) {
                    open += 1;
                }
                if s.relation == Some(Relation::Subagent) {
                    subagents += 1;
                }
                if !s.source.is_empty() {
                    source_set.insert(s.source.clone());
                }
                if let Some(ref m) = s.model
                    && !m.is_empty()
                {
                    *model_counts.entry(m.clone()).or_insert(0) += 1;
                }
                if !name.is_empty()
                    && let Some(ref cwd) = s.cwd
                    && !cwd.is_empty()
                {
                    let short = shorten_project_path(cwd, home);
                    *path_counts.entry(short).or_insert(0) += 1;
                }
                if let Some(la) = s.lines_added {
                    lines_added = Some(lines_added.unwrap_or(0).saturating_add(la));
                }
                if let Some(lr) = s.lines_removed {
                    lines_removed = Some(lines_removed.unwrap_or(0).saturating_add(lr));
                }
                if let Some(u) = s.updated_at {
                    latest = Some(latest.map_or(u, |cur| cur.max(u)));
                }
                if !covered.contains(s.id.as_str())
                    && let Some(est) = catalog.estimate_session(s)
                {
                    est_sum += est;
                    est_count += 1;
                }
            }

            let mut sources: Vec<String> = source_set.into_iter().collect();
            sources.sort_by_key(|s| {
                SOURCE_ORDER
                    .iter()
                    .position(|&o| o == s)
                    .unwrap_or(SOURCE_ORDER.len())
            });

            let mut models_ranked: Vec<(String, usize)> = model_counts.into_iter().collect();
            models_ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let models: Vec<String> = models_ranked.into_iter().take(4).map(|(m, _)| m).collect();

            // Deterministic tie-breaker: highest count -> shortest path -> lexicographically first.
            let display_path = path_counts
                .into_iter()
                .max_by(|a, b| {
                    a.1.cmp(&b.1)
                        .then_with(|| b.0.len().cmp(&a.0.len()))
                        .then_with(|| b.0.cmp(&a.0))
                })
                .map(|(p, _)| p);

            let bd = breakdown(&members);
            let cost = cost_total(&members);

            ProjectSummary {
                name,
                display_path,
                sessions: members.len(),
                subagents,
                running,
                open,
                sources,
                models,
                breakdown: bd,
                cost_usd: cost.total_usd,
                estimated_cost_usd: (est_count > 0).then_some(est_sum),
                lines_added,
                lines_removed,
                latest,
                cross_project_wraps,
            }
        })
        .collect();

    // Sort: real projects before "No project" (""), then running first, then latest desc
    summaries.sort_by(|a, b| {
        a.name
            .is_empty()
            .cmp(&b.name.is_empty())
            .then_with(|| (b.running + b.open > 0).cmp(&(a.running + a.open > 0)))
            .then_with(|| b.latest.unwrap_or(0.0).total_cmp(&a.latest.unwrap_or(0.0)))
            .then_with(|| a.name.cmp(&b.name))
    });
    summaries
}

#[tauri::command]
fn app_version() -> &'static str {
    convoylens_core::version()
}

#[tauri::command]
async fn get_settings(state: State<'_, Arc<BackendState>>) -> Result<AppSettings, String> {
    let backend = Arc::clone(&*state);
    tauri::async_runtime::spawn_blocking(move || backend.load_settings())
        .await
        .map_err(|e| format!("settings task failed: {e}"))
}

#[tauri::command]
async fn save_settings_cmd(
    state: State<'_, Arc<BackendState>>,
    settings: AppSettings,
) -> Result<(), String> {
    let backend = Arc::clone(&*state);
    tauri::async_runtime::spawn_blocking(move || {
        backend.store_settings(&settings)?;
        let mut catalog = backend.prices.write().unwrap_or_else(|e| e.into_inner());
        catalog.set_aliases(settings.model_aliases);
        Ok(())
    })
    .await
    .map_err(|e| format!("save settings task failed: {e}"))?
}

#[tauri::command]
async fn query_view(
    state: State<'_, Arc<BackendState>>,
    view: ViewState,
    force_refresh: bool,
) -> Result<ViewPayload, String> {
    let backend = Arc::clone(&*state);
    tauri::async_runtime::spawn_blocking(move || backend.build_payload(&view, force_refresh))
        .await
        .map_err(|e| format!("query task failed: {e}"))
}

#[tauri::command]
async fn refresh_prices(state: State<'_, Arc<BackendState>>) -> Result<PricingStatus, String> {
    let backend = Arc::clone(&*state);
    tauri::async_runtime::spawn_blocking(move || {
        // Perform remote OpenRouter HTTPS fetch completely outside the `prices` lock!
        let fetched = PriceCatalog::fetch_remote().map_err(|e| e.to_string())?;
        let mut catalog = backend.prices.write().unwrap_or_else(|e| e.into_inner());
        if catalog.path.is_some() {
            catalog.apply_catalog(fetched).map_err(|e| e.to_string())?;
        } else {
            // No valid data directory: keep the refreshed catalog in memory only.
            catalog.data = fetched;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        Ok(PricingStatus {
            model_count: catalog.model_count(),
            age_days: catalog.catalog_age_days(now),
            stale: catalog.is_stale(now),
        })
    })
    .await
    .map_err(|e| format!("price refresh task failed: {e}"))?
}

/// Every protected agent location: the central
/// [`convoylens_core::paths::monitored_agent_roots`] list,
/// every adapter location candidate (including environment-variable locations of the real home)
/// and all watch targets (deduplicated, sorted).
fn monitored_roots_for(registry: &AdapterRegistry, env: &ScanEnv) -> Vec<PathBuf> {
    registry.protected_roots(env)
}

/// `true` if a resolved data directory is equal to, inside, or an ancestor of any monitored
/// agent location (including adapter locations outside the central list, e.g. `$XDG_DATA_HOME`
/// or `CODEX_HOME`). The start uses the same check inside
/// [`bootstrap_custom_locations`] (step 1 of the start).
#[cfg(test)]
fn data_dir_conflicts(registry: &AdapterRegistry, env: &ScanEnv, dir: &Path) -> bool {
    conflicts_with_monitored_roots(dir, &monitored_roots_for(registry, env))
}

/// Collect every root an export must never be written into (deduplicated, sorted).
fn export_forbidden_roots(
    registry: &AdapterRegistry,
    env: &ScanEnv,
    data_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut roots = monitored_roots_for(registry, env);
    if let Some(dir) = data_dir {
        roots.push(dir.to_path_buf());
    }
    roots.sort();
    roots.dedup();
    roots
}

// --- Custom agent locations -------------------------------------------------------------------
//
// Validation, duplicates, the data-folder check and the read-only bootstrap live in
// `convoylens_adapters::locations::custom`, shared with the CLI.

/// The custom locations held by the backend under the settings lock.
#[derive(Debug, Clone, Default)]
struct LocationState {
    /// The effective (validated) custom locations: scanned, listed, protected.
    map: LocationMap,
    /// `agent_locations` exactly as stored in `settings.json` (or memory), ignored and surplus
    /// entries included; written back verbatim by every settings save.
    raw: AgentLocations,
}

const REASON_NOT_UTF8: &str = "the path is not valid Unicode text";
const REASON_NOT_LOCAL: &str = "the selected location is not a local path";

/// The shared load validation with an explicit `HostOs` and an isolated scan environment (pure
/// tests with foreign path conventions).
#[cfg(test)]
fn validate_agent_locations(
    raw: &AgentLocations,
    registry: &AdapterRegistry,
    os: HostOs,
    home: &Path,
) -> ValidatedLocations {
    convoylens_adapters::locations::custom::validate_agent_locations(
        raw,
        registry,
        &ScanEnv::isolated(home).with_os(os),
    )
}

/// Outcome of `pick_agent_location` / `remove_agent_location`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum LocationChange {
    Added,
    Removed,
    /// The dialog was cancelled; nothing changed.
    Cancelled,
    /// Refused; `reason` never contains a path.
    Rejected {
        reason: String,
    },
}

impl LocationChange {
    fn rejected(reason: &str) -> Self {
        Self::Rejected {
            reason: reason.to_string(),
        }
    }

    fn changed(&self) -> bool {
        matches!(self, Self::Added | Self::Removed)
    }
}

/// What the native dialog is asked for (testable seam: production opens the Tauri dialog in the
/// backend, tests answer with a closure).
#[derive(Debug, Clone, PartialEq, Eq)]
struct PickRequest {
    title: String,
    /// `true`: choose a folder; `false`: choose a file with `filter`.
    folder: bool,
    filter: Option<(&'static str, &'static [&'static str])>,
}

/// Answer of the location dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PickedPath {
    Cancelled,
    Selected(PathBuf),
    /// The dialog returned something that is not a local file path (e.g. a URL).
    NotLocal,
}

fn pick_request(display_name: &str, role: Role) -> PickRequest {
    let filter = match role {
        Role::SqliteFile => Some(("SQLite database", &["db", "sqlite", "sqlite3"][..])),
        Role::AnalyticsFile => Some(("Analytics log", &["jsonl", "json", "log"][..])),
        _ => None,
    };
    PickRequest {
        title: format!(
            "Add a {} location for {display_name}",
            if role.is_file() { "file" } else { "folder" }
        ),
        folder: !role.is_file(),
        filter,
    }
}

/// Open the native dialog of the Tauri dialog plugin (the one `export_view` uses) in the
/// backend; the webview has no dialog permission.
fn native_pick(app: &tauri::AppHandle, request: &PickRequest) -> PickedPath {
    let mut dialog = app.dialog().file().set_title(&request.title);
    if let Some((label, extensions)) = request.filter {
        dialog = dialog.add_filter(label, extensions);
    }
    let picked = if request.folder {
        dialog.blocking_pick_folder()
    } else {
        dialog.blocking_pick_file()
    };
    match picked {
        None => PickedPath::Cancelled,
        Some(file_path) => match file_path.into_path() {
            Ok(path) => PickedPath::Selected(path),
            Err(_) => PickedPath::NotLocal,
        },
    }
}

/// Payload view of the custom locations (Sources UI). Paths are local IPC only (the Sources view shows external paths in full); they are never exported.
#[derive(Debug, Clone, Serialize)]
pub struct CustomLocationsInfo {
    /// `false` in memory mode: changes apply to this session only.
    pub persistent: bool,
    pub max_per_adapter: usize,
    /// Every registered adapter with its allowed roles (empty = no custom locations).
    pub adapters: Vec<CustomLocationAdapter>,
    /// Set when a custom location from `settings.json` overlaps the data folder: how to
    /// resolve it. No path.
    pub notice: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CustomLocationAdapter {
    pub adapter_id: String,
    pub roles: Vec<Role>,
    pub locations: Vec<CustomLocationView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CustomLocationView {
    /// The stored path (argument of `remove_agent_location`).
    pub path: String,
    /// Display form (`~/…` inside the home).
    pub display: PathRef,
    pub role: Role,
}

/// Export the filtered view as metadata-only CSV/JSON.
///
/// The native save dialog is opened by the backend (no frontend `dialog:allow-save`
/// permission), so the webview can never choose an arbitrary write path. Returns
/// `Ok(None)` when the user cancels the dialog, `Ok(Some(rows))` after a successful export.
#[tauri::command]
async fn export_view(
    app: tauri::AppHandle,
    state: State<'_, Arc<BackendState>>,
    view: ViewState,
    format: String,
    include_task_labels: bool,
) -> Result<Option<usize>, String> {
    let fmt = ExportFormat::parse(&format).map_err(|e| e.to_string())?;
    if let Some(reason) = state.scan_blocked.as_deref() {
        return Err(format!("export unavailable: {reason}"));
    }
    let backend = Arc::clone(&*state);
    tauri::async_runtime::spawn_blocking(move || {
        let (ext, label) = match fmt {
            ExportFormat::Csv => ("csv", "CSV"),
            ExportFormat::Json => ("json", "JSON"),
        };
        let Some(file_path) = app
            .dialog()
            .file()
            .set_title("Export ConvoyLens metadata")
            .set_file_name(format!("convoylens-export.{ext}"))
            .add_filter(label, &[ext])
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = file_path
            .into_path()
            .map_err(|_| "selected export location is not a local file path".to_string())?;
        backend
            .export_to(&path, &view, fmt, include_task_labels)
            .map(Some)
    })
    .await
    .map_err(|e| format!("export task failed: {e}"))?
}

#[tauri::command]
fn set_live_paused(state: State<'_, Arc<BackendState>>, paused: bool) {
    state.set_live_paused(paused);
}

/// After a successful add/remove: reconcile the watches, rescan and notify the frontend, also
/// while live updates are paused (the frontend refetches the view after the command returns).
fn publish_location_change(app: &tauri::AppHandle, backend: &BackendState) {
    let snap = backend.after_location_change();
    let _ = app.emit("sessions:updated", fingerprint_hex(snap.fingerprint));
}

/// Add a custom agent location: the native folder or file dialog is opened by the
/// backend (the webview has no dialog permission and never sends a path). Cancelling changes
/// nothing. The chosen path is checked before it is stored in `settings.json`.
#[tauri::command]
async fn pick_agent_location(
    app: tauri::AppHandle,
    state: State<'_, Arc<BackendState>>,
    adapter_id: String,
    role: Role,
) -> Result<LocationChange, String> {
    if let Some(reason) = state.scan_blocked.as_deref() {
        return Err(format!("custom locations unavailable: {reason}"));
    }
    let backend = Arc::clone(&*state);
    tauri::async_runtime::spawn_blocking(move || {
        let change =
            backend.add_custom_location(&adapter_id, role, |request| native_pick(&app, request))?;
        if change.changed() {
            publish_location_change(&app, &backend);
        }
        Ok(change)
    })
    .await
    .map_err(|e| format!("location task failed: {e}"))?
}

/// Remove a custom agent location by its stored path.
#[tauri::command]
async fn remove_agent_location(
    app: tauri::AppHandle,
    state: State<'_, Arc<BackendState>>,
    adapter_id: String,
    path: String,
) -> Result<LocationChange, String> {
    if let Some(reason) = state.scan_blocked.as_deref() {
        return Err(format!("custom locations unavailable: {reason}"));
    }
    let backend = Arc::clone(&*state);
    tauri::async_runtime::spawn_blocking(move || {
        let change = backend.remove_custom_location(&adapter_id, &path)?;
        if change.changed() {
            publish_location_change(&app, &backend);
        }
        Ok(change)
    })
    .await
    .map_err(|e| format!("location task failed: {e}"))?
}

/// Accept ONLY actual filesystem mutations (Create/Remove/Data/Rename) and ignore
/// `Access` (`IN_OPEN` / `IN_CLOSE_NOWRITE` / `IN_ACCESS`) + `Metadata` + SQLite `-shm`
/// reader locks so ConvoyLens's own read-only scans NEVER self-trigger a watcher loop.
fn is_relevant_write_event(ev: &notify::Event) -> bool {
    let is_write_kind = matches!(
        ev.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(
                ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any | ModifyKind::Other
            )
    );
    if !is_write_kind {
        return false;
    }
    if ev.paths.is_empty() {
        return true;
    }
    ev.paths.iter().any(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_none_or(|name| !name.ends_with("-shm"))
    })
}

/// Identity of a watched directory, used to notice a directory that was deleted and recreated:
/// its OS watch is gone even though the path is unchanged. Device + inode on Unix. Documented
/// limit: Windows has no stable file ID API in `std` without a new dependency, so the creation
/// time stands in there (a replacement within the same timestamp tick goes unnoticed until the
/// path disappears from the target set).
fn dir_identity(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let created = meta
            .created()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        Some((0, created))
    }
}

/// Watched paths with the identity they had when the watch was registered.
type WatchSet = HashMap<PathBuf, Option<(u64, u64)>>;

/// Identity function used by the reconciliation (injectable for deterministic tests).
type IdentityFn = dyn Fn(&Path) -> Option<(u64, u64)>;

/// Whether the watcher is still usable after a reconciliation pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReconcileOutcome {
    Healthy,
    /// `unwatch` failed for another reason than "path gone / not watched": the watcher state is
    /// unknown, so it must be rebuilt and every target registered again.
    RebuildWatcher,
}

/// `unwatch` errors that only mean "nothing to remove": the path is gone or was not watched
/// (e.g. inotify already dropped the watch of a deleted directory).
fn unwatch_error_is_benign(err: &notify::Error) -> bool {
    match &err.kind {
        notify::ErrorKind::WatchNotFound | notify::ErrorKind::PathNotFound => true,
        notify::ErrorKind::Io(io) => io.kind() == std::io::ErrorKind::NotFound,
        _ => false,
    }
}

/// Reconcile one watch set with the desired targets: unwatch targets that disappeared from the
/// desired set (location removed) or were replaced on disk (identity changed), then watch every
/// missing target.
fn reconcile_watch_set_with<W: Watcher>(
    watcher: &mut W,
    watched: &mut WatchSet,
    desired: Vec<PathBuf>,
    mode: RecursiveMode,
    identity: &IdentityFn,
) -> ReconcileOutcome {
    let desired_set: HashSet<PathBuf> = desired.iter().cloned().collect();
    let mut stale: Vec<PathBuf> = watched
        .iter()
        .filter(|(path, known)| !desired_set.contains(*path) || identity(path) != **known)
        .map(|(path, _)| path.clone())
        .collect();
    stale.sort();
    for path in stale {
        watched.remove(&path);
        if let Err(err) = watcher.unwatch(&path)
            && !unwatch_error_is_benign(&err)
        {
            return ReconcileOutcome::RebuildWatcher;
        }
    }
    for path in desired {
        if !watched.contains_key(&path) && watcher.watch(&path, mode).is_ok() {
            let id = identity(&path);
            watched.insert(path, id);
        }
    }
    ReconcileOutcome::Healthy
}

/// [`reconcile_watch_set_with`] with the real directory identity.
#[cfg(test)]
fn reconcile_watch_set<W: Watcher>(
    watcher: &mut W,
    watched: &mut WatchSet,
    desired: Vec<PathBuf>,
    mode: RecursiveMode,
) -> ReconcileOutcome {
    reconcile_watch_set_with(watcher, watched, desired, mode, &dir_identity)
}

/// The OS watcher with its registered watch sets (watcher reconciliation). Owns a factory so a watcher in an unknown state can be rebuilt from scratch,
/// and a missing watcher (factory failed at start or during a rebuild) is created again on a
/// later reconciliation, with exponential backoff.
struct WatchManager<W: Watcher> {
    watcher: Option<W>,
    factory: Box<dyn Fn() -> Option<W> + Send>,
    identity: Box<IdentityFn>,
    recursive: WatchSet,
    non_recursive: WatchSet,
    /// While `watcher` is `None`: earliest moment of the next rebuild attempt.
    next_rebuild: Option<Instant>,
    /// Wait after the next failed rebuild (doubles up to [`REBUILD_BACKOFF_MAX`]).
    backoff: Duration,
}

/// First wait after a failed watcher creation; doubles per failure up to the maximum.
const REBUILD_BACKOFF_BASE: Duration = Duration::from_secs(15);
const REBUILD_BACKOFF_MAX: Duration = Duration::from_secs(300);

impl<W: Watcher> WatchManager<W> {
    fn new(factory: Box<dyn Fn() -> Option<W> + Send>, identity: Box<IdentityFn>) -> Self {
        let mut manager = Self {
            watcher: None,
            factory,
            identity,
            recursive: HashMap::new(),
            non_recursive: HashMap::new(),
            next_rebuild: None,
            backoff: REBUILD_BACKOFF_BASE,
        };
        manager.rebuild(Instant::now());
        manager
    }

    /// Drop the current watcher and its watch sets and create a new one. On failure the next
    /// attempt is scheduled after the current backoff, which then doubles.
    fn rebuild(&mut self, now: Instant) {
        self.watcher = None;
        self.recursive.clear();
        self.non_recursive.clear();
        self.watcher = (self.factory)();
        if self.watcher.is_some() {
            self.next_rebuild = None;
            self.backoff = REBUILD_BACKOFF_BASE;
        } else {
            self.next_rebuild = Some(now + self.backoff);
            self.backoff = (self.backoff * 2).min(REBUILD_BACKOFF_MAX);
        }
    }

    fn reconcile_once(
        &mut self,
        recursive: &[PathBuf],
        non_recursive: &[PathBuf],
    ) -> ReconcileOutcome {
        let Some(watcher) = self.watcher.as_mut() else {
            return ReconcileOutcome::Healthy;
        };
        let first = reconcile_watch_set_with(
            watcher,
            &mut self.recursive,
            recursive.to_vec(),
            RecursiveMode::Recursive,
            &*self.identity,
        );
        if first == ReconcileOutcome::RebuildWatcher {
            return first;
        }
        reconcile_watch_set_with(
            watcher,
            &mut self.non_recursive,
            non_recursive.to_vec(),
            RecursiveMode::NonRecursive,
            &*self.identity,
        )
    }

    /// Bring the OS watches in line with the targets. If `unwatch` left the watcher in an
    /// unknown state, drop it, build a new one and register every target again. If there is no
    /// watcher (creation failed before), try to create it again once the backoff has expired
    /// and register both target sets.
    fn reconcile(&mut self, recursive: &[PathBuf], non_recursive: &[PathBuf]) {
        self.reconcile_at(Instant::now(), recursive, non_recursive);
    }

    /// [`WatchManager::reconcile`] at an explicit moment (deterministic backoff tests).
    fn reconcile_at(&mut self, now: Instant, recursive: &[PathBuf], non_recursive: &[PathBuf]) {
        if self.watcher.is_none() {
            if self.next_rebuild.is_some_and(|at| now < at) {
                return;
            }
            self.rebuild(now);
            if self.watcher.is_none() {
                return;
            }
        }
        if self.reconcile_once(recursive, non_recursive) == ReconcileOutcome::RebuildWatcher {
            self.rebuild(now);
            if self.watcher.is_some() {
                let _ = self.reconcile_once(recursive, non_recursive);
            }
        }
    }
}

/// The production OS watcher: never follows symbolic links inside watched trees (notify's
/// default `follow_symlinks: true` would let a link inside an agent directory extend the
/// recursive watch outside of it).
fn new_os_watcher<F: notify::EventHandler>(
    handler: F,
) -> notify::Result<notify::RecommendedWatcher> {
    notify::RecommendedWatcher::new(
        handler,
        notify::Config::default().with_follow_symlinks(false),
    )
}

/// Interval of the watch reconciliation, independent of the event stream.
const RECONCILE_INTERVAL: Duration = Duration::from_secs(15);

/// What decides whether the frontend must refetch: session fingerprint and discovery revision.
fn update_key(snapshot: &CollectionSnapshot) -> (u64, u64) {
    (snapshot.fingerprint, snapshot.discovery_revision)
}

/// Spawn a write-only OS filesystem watcher + adaptive low-overhead liveness heartbeat thread.
/// Emits `sessions:updated` (16-char hex fingerprint) whenever the normalized collection
/// fingerprint or the discovery revision changes.
fn start_live_watcher(app_handle: tauri::AppHandle, state: Arc<BackendState>) {
    std::thread::Builder::new()
        .name("convoylens-watcher".to_string())
        .spawn(move || {
            let (tx, rx) = mpsc::channel::<WatcherSignal>();
            {
                let mut guard = state.wake_tx.lock().unwrap_or_else(|e| e.into_inner());
                *guard = Some(tx.clone());
            }

            let cb_tx = tx.clone();
            let cb_state = state.clone();
            let factory = move || {
                let tx = cb_tx.clone();
                let st = cb_state.clone();
                new_os_watcher(move |res: notify::Result<notify::Event>| {
                    if let Ok(ev) = res
                        && !st.live_paused.load(Ordering::Relaxed)
                        && is_relevant_write_event(&ev)
                    {
                        let _ = tx.send(WatcherSignal::FileChanged);
                    }
                })
                .ok()
            };
            let mut watches = WatchManager::new(Box::new(factory), Box::new(dir_identity));
            let reconcile = |watches: &mut WatchManager<notify::RecommendedWatcher>| {
                let (recursive, non_recursive) = state.watch_targets();
                watches.reconcile(&recursive, &non_recursive);
            };
            reconcile(&mut watches);
            let mut last_reconcile = Instant::now();

            // Push an update when the sessions *or* the discovery (locations,
            // store status, warnings) changed.
            let (mut last_key, mut any_live) = {
                let guard = state.snapshot.read().unwrap_or_else(|e| e.into_inner());
                guard
                    .as_ref()
                    .map(|s| {
                        (
                            Some(update_key(s)),
                            s.sessions.iter().any(|row| row.is_running()),
                        )
                    })
                    .unwrap_or((None, false))
            };

            const DEBOUNCE_QUIET: Duration = Duration::from_millis(400);
            const DEBOUNCE_MAX: Duration = Duration::from_millis(1_200);
            const COOLDOWN_AFTER_WRITE: Duration = Duration::from_millis(250);
            const HEARTBEAT_ACTIVE: Duration = Duration::from_secs(5);
            const HEARTBEAT_IDLE: Duration = Duration::from_secs(15);

            let mut pending_fs_change = false;
            let mut pending_wake = false;

            loop {
                // Reconcile the watches on a fixed interval, independent of the event stream
                // (a steady stream of events must not starve it): watch newly created agent
                // directories, drop removed or replaced ones. A custom-location change asks for
                // an immediate pass, also while live updates are paused.
                if state.reconcile_requested.swap(false, Ordering::SeqCst)
                    || last_reconcile.elapsed() >= RECONCILE_INTERVAL
                {
                    reconcile(&mut watches);
                    last_reconcile = Instant::now();
                }

                if state.live_paused.load(Ordering::Relaxed) {
                    pending_fs_change = false;
                    pending_wake = false;
                    match rx.recv_timeout(Duration::from_secs(2)) {
                        Ok(WatcherSignal::WakeNow) => {
                            if state.live_paused.load(Ordering::Relaxed) {
                                continue;
                            }
                        }
                        Ok(WatcherSignal::FileChanged | WatcherSignal::Reconcile)
                        | Err(RecvTimeoutError::Timeout) => {
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }

                let heartbeat = if any_live {
                    HEARTBEAT_ACTIVE
                } else {
                    HEARTBEAT_IDLE
                };

                let triggered_by_fs = if pending_fs_change {
                    pending_fs_change = false;
                    pending_wake = false;
                    // Brief coalesce pass for trailing writes that arrived during scan/cooldown
                    let started = Instant::now();
                    loop {
                        let elapsed = started.elapsed();
                        if elapsed >= DEBOUNCE_MAX {
                            break;
                        }
                        let wait = DEBOUNCE_QUIET.min(DEBOUNCE_MAX - elapsed);
                        match rx.recv_timeout(wait) {
                            Ok(WatcherSignal::FileChanged) => continue,
                            Ok(WatcherSignal::WakeNow | WatcherSignal::Reconcile)
                            | Err(RecvTimeoutError::Timeout) => break,
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    }
                    true
                } else if pending_wake {
                    pending_wake = false;
                    false
                } else {
                    match rx.recv_timeout(heartbeat) {
                        Ok(WatcherSignal::FileChanged) => {
                            // Coalesce rapid bursts while guaranteeing updates at least every 1.2s
                            let started = Instant::now();
                            loop {
                                let elapsed = started.elapsed();
                                if elapsed >= DEBOUNCE_MAX {
                                    break;
                                }
                                let wait = DEBOUNCE_QUIET.min(DEBOUNCE_MAX - elapsed);
                                match rx.recv_timeout(wait) {
                                    Ok(WatcherSignal::FileChanged) => continue,
                                    Ok(WatcherSignal::WakeNow | WatcherSignal::Reconcile)
                                    | Err(RecvTimeoutError::Timeout) => {
                                        break;
                                    }
                                    Err(RecvTimeoutError::Disconnected) => return,
                                }
                            }
                            true
                        }
                        Ok(WatcherSignal::WakeNow) => false,
                        // The command already rescanned; only the watches need the pass at the
                        // top of the loop.
                        Ok(WatcherSignal::Reconcile) => continue,
                        Err(RecvTimeoutError::Timeout) => false,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                };

                if state.live_paused.load(Ordering::Relaxed) {
                    continue;
                }

                let snap = state.refresh_snapshot();
                any_live = snap.sessions.iter().any(|row| row.is_running());
                if last_key != Some(update_key(&snap)) {
                    last_key = Some(update_key(&snap));
                    let _ = app_handle.emit("sessions:updated", fingerprint_hex(snap.fingerprint));
                }

                // Preserve any signals that arrived during the scan instead of dropping them!
                // (`Reconcile` is kept by `reconcile_requested`.)
                while let Ok(sig) = rx.try_recv() {
                    match sig {
                        WatcherSignal::FileChanged => pending_fs_change = true,
                        WatcherSignal::WakeNow => pending_wake = true,
                        WatcherSignal::Reconcile => {}
                    }
                }
                if triggered_by_fs {
                    std::thread::sleep(COOLDOWN_AFTER_WRITE);
                    while let Ok(sig) = rx.try_recv() {
                        match sig {
                            WatcherSignal::FileChanged => pending_fs_change = true,
                            WatcherSignal::WakeNow => pending_wake = true,
                            WatcherSignal::Reconcile => {}
                        }
                    }
                }
            }
        })
        .ok();
}

/// Replace the default panic hook: print only the sanitized source location
/// (`file:line:column`, home directory redacted) to stderr — NEVER the panic payload, which
/// could contain slices of parsed agent data (paths, identifiers, parser input).
fn install_sanitized_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let home = dirs::home_dir();
        match info.location() {
            Some(loc) => {
                let file = sanitize_diagnostic_text(loc.file(), home.as_deref());
                eprintln!(
                    "ConvoyLens: internal error (panic) at {file}:{}:{}",
                    loc.line(),
                    loc.column()
                );
            }
            None => eprintln!("ConvoyLens: internal error (panic) at an unknown location"),
        }
    }));
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    install_sanitized_panic_hook();
    let backend = Arc::new(BackendState::new());

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(backend.clone())
        .setup(move |app| {
            let handle = app.handle().clone();
            let state = backend.clone();
            // Warm initial snapshot off the main UI thread so the window opens instantly
            let warmup = state.clone();
            let handle_init = handle.clone();
            std::thread::spawn(move || {
                let snap = warmup.refresh_snapshot();
                let _ = handle_init.emit("sessions:updated", fingerprint_hex(snap.fingerprint));
                start_live_watcher(handle_init, warmup);
            });
            let _ = app.get_webview_window("main");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_version,
            get_settings,
            save_settings_cmd,
            query_view,
            refresh_prices,
            export_view,
            set_live_paused,
            pick_agent_location,
            remove_agent_location
        ])
        .run(tauri::generate_context!())
        .expect("error while running ConvoyLens");
}

#[cfg(test)]
mod tests {
    use super::*;
    use convoylens_core::model::UsageBucket;
    use notify::event::{AccessKind, CreateKind, DataChange, MetadataKind};
    use std::sync::atomic::AtomicUsize;
    use tempfile::tempdir;

    #[test]
    fn relevant_write_event_filters_access_metadata_and_shm() {
        let mut create_ev = notify::Event::new(EventKind::Create(CreateKind::File));
        create_ev.paths.push(PathBuf::from("/tmp/session.jsonl"));
        assert!(is_relevant_write_event(&create_ev));

        let mut shm_ev = notify::Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)));
        shm_ev.paths.push(PathBuf::from("/tmp/state.db-shm"));
        assert!(!is_relevant_write_event(&shm_ev));

        let mut wal_ev = notify::Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)));
        wal_ev.paths.push(PathBuf::from("/tmp/state.db-wal"));
        assert!(is_relevant_write_event(&wal_ev));

        let access_ev = notify::Event::new(EventKind::Access(AccessKind::Any));
        assert!(!is_relevant_write_event(&access_ev));

        let meta_ev =
            notify::Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)));
        assert!(!is_relevant_write_event(&meta_ev));
    }

    #[test]
    fn shorten_project_path_collapses_home_and_worktrees() {
        let home = Path::new("/home/alice");
        assert_eq!(shorten_project_path("/home/alice", home), "~");
        assert_eq!(
            shorten_project_path("/home/alice/Projects/app", home),
            "~/Projects/app"
        );
        assert_eq!(
            shorten_project_path("/home/alice/Projects/app/.claude/worktrees/wt-1", home),
            "~/Projects/app"
        );
        assert_eq!(
            shorten_project_path("/home/alice2/Projects/app", home),
            "/home/alice2/Projects/app"
        );
        assert_eq!(
            shorten_project_path(
                "C:\\Users\\bob\\repo\\.worktrees\\feat",
                Path::new("C:\\Users\\bob")
            ),
            "~/repo"
        );
    }

    #[test]
    fn project_summaries_preserve_honest_none_and_deterministic_path_tiebreak() {
        let dir = tempdir().unwrap();
        let home = Path::new("/home/alice");
        let catalog =
            PriceCatalog::load(Some(dir.path().join("nonexistent.json")), BTreeMap::new());

        let mut s1 = Session::new("codex:default:1", "Codex", "default", "/tmp/1.jsonl");
        s1.project = Some("repo".into());
        s1.cwd = Some("/home/alice/b/repo".into());
        s1.updated_at = Some(1000.0);

        let mut s2 = Session::new("codex:default:2", "Codex", "default", "/tmp/2.jsonl");
        s2.project = Some("repo".into());
        s2.cwd = Some("/home/alice/a/repo".into());
        s2.updated_at = Some(1010.0);

        let summaries = build_project_summaries(vec![s1, s2], home, &catalog);
        assert_eq!(summaries.len(), 1);
        let p = &summaries[0];
        assert_eq!(p.lines_added, None);
        assert_eq!(p.lines_removed, None);
        // Same count (1) & same length -> lexicographically smaller ("~/a/repo") wins deterministically
        assert_eq!(p.display_path.as_deref(), Some("~/a/repo"));
    }

    #[test]
    fn isolated_backend_enriches_context_limits_and_hex_fingerprint() {
        let dir = tempdir().unwrap();
        let data_dir = dir.path().join("Data").join("convoylens");
        std::fs::create_dir_all(&data_dir).unwrap();
        // Write synthetic catalog under isolated CONVOYLENS_HOME (unified file name)
        std::fs::write(
            data_dir.join("openrouter-prices.json"),
            r#"{"fetched_at": 1700000000.0, "models": {"anthropic/claude-sonnet-4": {"prompt": "0.000003", "completion": "0.000015", "context_length": 200000}}}"#,
        )
        .unwrap();

        let backend = BackendState::new_with_home(Some(dir.path().to_path_buf()));
        assert_eq!(backend.data_dir.as_deref(), Some(data_dir.as_path()));
        assert!(backend.data_dir_notice.is_none());
        assert_eq!(
            backend.settings_path.as_deref(),
            Some(data_dir.join("settings.json").as_path())
        );

        let now = 1_750_000_000.0;
        let mut s = Session::new(
            "claude-code:default:s1",
            "Claude Code",
            "default",
            "/tmp/s1.jsonl",
        );
        s.model = Some("claude-sonnet-4-20250514".into());
        s.status = Status::Active;
        s.live = Some(true);
        s.updated_at = Some(now - 30.0);
        s.input_tokens = Some(10_000);
        s.output_tokens = Some(1_000);
        s.usage_buckets = Some(vec![UsageBucket(now - 60.0, 11_000)]);

        {
            let mut slot = backend.snapshot.write().unwrap();
            *slot = Some(Arc::new(CollectionSnapshot {
                collected_at: now,
                sessions: vec![s],
                warnings: vec![],
                timings_ms: BTreeMap::new(),
                adapters: vec![],
                total_duration_ms: 1.0,
                fingerprint: 0x0123_4567_89ab_cdef,
                discovery_revision: 0,
            }));
        }

        let payload = backend.build_payload(&ViewState::default(), false);
        assert_eq!(payload.fingerprint, "0123456789abcdef");
        assert!(payload.burn_rates.contains_key("claude-code:default:s1"));
        // Verify context_limit was enriched from isolated OpenRouter catalog
        fn find_session<'a>(nodes: &'a [TreeNode], id: &str) -> Option<&'a Session> {
            for n in nodes {
                if let Some(ref r) = n.row
                    && r.id == id
                {
                    return Some(r);
                }
                if let Some(found) = find_session(&n.children, id) {
                    return Some(found);
                }
            }
            None
        }
        let enriched = find_session(&payload.tree, "claude-code:default:s1").unwrap();
        assert_eq!(enriched.context_limit, Some(200_000));
    }

    /// A T3 wrapper with a resolved `wraps` link to the native Codex
    /// session in the same snapshot stays visible, but every global sum counts the
    /// measurement once (Codex 100/20 + T3 100/20 -> 120). SYNTHETIC rows and catalog.
    #[test]
    fn payload_sums_count_wrapped_measurement_once() {
        let dir = tempdir().unwrap();
        let data_dir = dir.path().join("Data").join("convoylens");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(
            data_dir.join("openrouter-prices.json"),
            r#"{"fetched_at": 1700000000.0, "models": {"anthropic/claude-sonnet-4": {"pricing": {"prompt": "0.000003", "completion": "0.000015"}, "context_length": 200000}}}"#,
        )
        .unwrap();
        let backend = BackendState::new_with_home(Some(dir.path().to_path_buf()));

        let now = 1_750_000_000.0;
        let row = |id: &str, source: &str| {
            let mut s = Session::new(id, source, "default", "/synthetic/session");
            s.model = Some("claude-sonnet-4-20250514".into());
            s.project = Some("syn-project".into());
            s.status = Status::Recent;
            s.started_at = Some(now - 120.0);
            s.updated_at = Some(now - 30.0);
            s.input_tokens = Some(100);
            s.output_tokens = Some(20);
            s.cache_read_tokens = Some(0);
            s.cache_write_tokens = Some(0);
            s.usage_buckets = Some(vec![UsageBucket(now - 60.0, 120)]);
            s
        };
        let native = row("codex:default:native-1", "Codex");
        let mut wrapper = row("t3:default:wrap-1", "T3 Code");
        wrapper.links = Some(vec![convoylens_core::model::SessionLink {
            kind: "wraps".into(),
            id: "codex:default:native-1".into(),
        }]);
        {
            let mut slot = backend.snapshot.write().unwrap();
            *slot = Some(Arc::new(CollectionSnapshot {
                collected_at: now,
                sessions: vec![native, wrapper],
                warnings: vec![],
                timings_ms: BTreeMap::new(),
                adapters: vec![],
                total_duration_ms: 1.0,
                fingerprint: 1,
                discovery_revision: 0,
            }));
        }

        let payload = backend.build_payload(&ViewState::default(), false);
        // Both rows stay visible, each with its own estimate and the resolved link.
        assert_eq!(payload.total_sessions, 2);
        assert_eq!(payload.filtered_count, 2);
        let single = payload.estimates["codex:default:native-1"];
        assert!(single > 0.0);
        assert_eq!(payload.estimates.get("t3:default:wrap-1"), Some(&single));
        assert!(payload.links.contains_key("t3:default:wrap-1"));
        // Global sums: one measurement.
        assert_eq!(payload.breakdown.total, 120);
        assert_eq!(payload.hourly_tokens.iter().sum::<u64>(), 120);
        let daily: u64 = payload
            .daily_series
            .days
            .iter()
            .flat_map(|d| d.by_source.values())
            .sum();
        assert_eq!(daily, 120);
        assert_eq!(payload.heatmap.total_tokens, 120);
        assert_eq!(payload.estimated_cost_usd, Some(single));
        assert_eq!(payload.estimated_cost_rows, 1);
        // Project summary: both sessions listed, sums counted once.
        let project = payload
            .projects
            .iter()
            .find(|p| p.name == "syn-project")
            .expect("project summary");
        assert_eq!(project.sessions, 2);
        assert_eq!(project.breakdown.total, 120);
        assert_eq!(project.estimated_cost_usd, Some(single));
        assert!(project.cross_project_wraps.is_empty());
    }

    /// The payload tree grouped by project counts a wrapper and its wrapped session
    /// in the same project once, and a wrapper whose target sits in another project is listed
    /// in `cross_project_wraps` so a multi-project total can drop it. SYNTHETIC rows.
    #[test]
    fn payload_tree_and_cross_project_wraps_count_wrapper_once() {
        let dir = tempdir().unwrap();
        let backend = BackendState::new_with_home(Some(dir.path().to_path_buf()));
        let now = 1_750_000_000.0;
        let row = |id: &str, source: &str, project: &str| {
            let mut s = Session::new(id, source, "default", "/synthetic/session");
            s.project = Some(project.into());
            s.status = Status::Recent;
            s.started_at = Some(now - 120.0);
            s.updated_at = Some(now - 30.0);
            s.input_tokens = Some(100);
            s.output_tokens = Some(20);
            s
        };
        let wraps = |target: &str| {
            Some(vec![convoylens_core::model::SessionLink {
                kind: "wraps".into(),
                id: target.into(),
            }])
        };
        let native_a = row("codex:default:native-a", "Codex", "syn-a");
        let mut wrap_a = row("t3:default:wrap-a", "T3 Code", "syn-a");
        wrap_a.links = wraps("codex:default:native-a");
        let native_b = row("codex:default:native-b", "Codex", "syn-b");
        let mut wrap_c = row("t3:default:wrap-c", "T3 Code", "syn-c");
        wrap_c.links = wraps("codex:default:native-b");
        {
            let mut slot = backend.snapshot.write().unwrap();
            *slot = Some(Arc::new(CollectionSnapshot {
                collected_at: now,
                sessions: vec![native_a, wrap_a, native_b, wrap_c],
                warnings: vec![],
                timings_ms: BTreeMap::new(),
                adapters: vec![],
                total_duration_ms: 1.0,
                fingerprint: 1,
                discovery_revision: 0,
            }));
        }
        let view = ViewState {
            group_by: convoylens_core::view::GroupBy::Project,
            ..ViewState::default()
        };
        let payload = backend.build_payload(&view, false);
        assert_eq!(payload.breakdown.total, 240, "native-a + native-b");
        let folder = |name: &str| {
            payload
                .tree
                .iter()
                .find(|n| n.iid == convoylens_core::tree::project_iid(name))
                .unwrap_or_else(|| panic!("project folder {name}"))
                .stats
                .clone()
        };
        assert_eq!(folder("syn-a").subtree_tokens, Some(120), "not 240");
        assert_eq!(folder("syn-b").subtree_tokens, Some(120));
        // Target in another folder: the wrapper counts in its own folder.
        assert_eq!(folder("syn-c").subtree_tokens, Some(120));

        let project = |name: &str| {
            payload
                .projects
                .iter()
                .find(|p| p.name == name)
                .unwrap_or_else(|| panic!("project {name}"))
        };
        assert_eq!(project("syn-a").breakdown.total, 120);
        assert!(project("syn-a").cross_project_wraps.is_empty());
        assert!(project("syn-b").cross_project_wraps.is_empty());
        let c = project("syn-c");
        assert_eq!(c.breakdown.total, 120);
        assert_eq!(
            c.cross_project_wraps,
            vec![CrossProjectWrap {
                target_projects: vec!["syn-b".to_string()],
                tokens: Some(120),
            }]
        );
    }

    /// A wrapper with two `wraps` links is only covered when both
    /// wrapped sessions are in the set. One target missing: the wrapper counts in full (470,
    /// documented double count of the covered share, never 120). SYNTHETIC rows.
    #[test]
    fn payload_partial_wrapper_coverage_never_undercounts() {
        let dir = tempdir().unwrap();
        let backend = BackendState::new_with_home(Some(dir.path().to_path_buf()));
        let now = 1_750_000_000.0;
        let row = |id: &str, source: &str, project: &str, input: u64, output: u64| {
            let mut s = Session::new(id, source, "default", "/synthetic/session");
            s.project = Some(project.into());
            s.status = Status::Recent;
            s.started_at = Some(now - 120.0);
            s.updated_at = Some(now - 30.0);
            s.input_tokens = Some(input);
            s.output_tokens = Some(output);
            s
        };
        let mut wrap = row("t3-code:default:wrap", "T3 Code", "syn2-a", 300, 50);
        wrap.links = Some(
            ["codex:default:second", "codex:default:native"]
                .iter()
                .map(|t| convoylens_core::model::SessionLink {
                    kind: "wraps".into(),
                    id: (*t).into(),
                })
                .collect(),
        );
        let native = row("codex:default:native", "Codex", "syn2-a", 100, 20);
        let second = row("codex:default:second", "Codex", "syn2-b", 200, 30);
        let payload_of = |sessions: Vec<Session>| {
            {
                let mut slot = backend.snapshot.write().unwrap();
                *slot = Some(Arc::new(CollectionSnapshot {
                    collected_at: now,
                    sessions,
                    warnings: vec![],
                    timings_ms: BTreeMap::new(),
                    adapters: vec![],
                    total_duration_ms: 1.0,
                    fingerprint: 1,
                    discovery_revision: 0,
                }));
            }
            let view = ViewState {
                group_by: convoylens_core::view::GroupBy::Project,
                ..ViewState::default()
            };
            backend.build_payload(&view, false)
        };
        let project = |payload: &ViewPayload, name: &str| {
            payload
                .projects
                .iter()
                .find(|p| p.name == name)
                .unwrap_or_else(|| panic!("project {name}"))
                .clone()
        };

        // Both wrapped sessions collected: the global view counts the wrapper once.
        let payload = payload_of(vec![wrap.clone(), native.clone(), second.clone()]);
        assert_eq!(payload.breakdown.total, 350);
        // Project a holds only one of the two targets: it counts the wrapper in full and
        // names project b, so a total over a and b drops it (470 + 230 - 350 = 350).
        let a = project(&payload, "syn2-a");
        assert_eq!(a.breakdown.total, 470);
        assert_eq!(
            a.cross_project_wraps,
            vec![CrossProjectWrap {
                target_projects: vec!["syn2-b".to_string()],
                tokens: Some(350),
            }]
        );
        assert_eq!(project(&payload, "syn2-b").breakdown.total, 230);

        // Second rollout not collected: nothing is dropped, nothing lost.
        let payload = payload_of(vec![wrap.clone(), native.clone()]);
        assert_eq!(payload.breakdown.total, 470, "not 120");
        let a = project(&payload, "syn2-a");
        assert_eq!(a.breakdown.total, 470);
        assert!(a.cross_project_wraps.is_empty());
        let folder = payload
            .tree
            .iter()
            .find(|n| n.iid == convoylens_core::tree::project_iid("syn2-a"))
            .expect("project folder");
        assert_eq!(folder.stats.subtree_tokens, Some(470));

        // No native rollout: the wrapper is the only measurement.
        let payload = payload_of(vec![wrap]);
        assert_eq!(payload.breakdown.total, 350);
    }

    #[test]
    fn invalid_data_dir_override_stays_in_memory_and_touches_nothing() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let resolution = resolve_data_dir_with(
            Some(std::ffi::OsStr::new("relative/convoylens-data")),
            Some(&home),
            Some(&dir.path().join("os-data")),
            Some(&home),
        );
        assert!(matches!(resolution, DataDirResolution::InvalidOverride(_)));

        let backend = BackendState::from_resolution(Some(home.clone()), resolution);
        assert!(backend.data_dir.is_none());
        assert!(backend.settings_path.is_none());
        assert!(!backend.cache.is_persistent());
        assert!(
            backend
                .data_dir_notice
                .as_deref()
                .is_some_and(|n| n.contains("in-memory"))
        );

        // Settings round-trip purely in memory
        let settings = AppSettings {
            compact: true,
            ui_scale: f64::NAN,
            ..AppSettings::default()
        };
        backend.store_settings(&settings).unwrap();
        let loaded = backend.load_settings();
        assert!(loaded.compact);
        assert_eq!(loaded.ui_scale, 1.0);

        // No data directory or file was created anywhere under the synthetic tree
        assert!(!dir.path().join("os-data").exists());
        assert!(!home.join("Data").exists());
        assert!(!Path::new("relative/convoylens-data").exists());

        let payload = backend.build_payload(&ViewState::default(), false);
        assert!(
            payload
                .environment_notes
                .iter()
                .any(|n| n.contains("Data directory"))
        );
    }

    #[test]
    fn resolved_data_dir_inside_adapter_watch_root_falls_back_to_memory() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        // Synthetic Claude projects root (an adapter watch root) with a data dir inside it
        let watched = home.join(".claude").join("projects");
        std::fs::create_dir_all(&watched).unwrap();
        let data_dir = watched.join("convoylens");
        let backend = BackendState::from_resolution(
            Some(home.clone()),
            DataDirResolution::Resolved(data_dir.clone()),
        );
        assert!(backend.data_dir.is_none());
        assert!(backend.settings_path.is_none());
        assert!(!backend.cache.is_persistent());
        assert!(
            backend
                .data_dir_notice
                .as_deref()
                .is_some_and(|n| n.contains("monitored agent directory"))
        );
        backend.store_settings(&AppSettings::default()).unwrap();
        assert!(!data_dir.exists());
        assert_eq!(std::fs::read_dir(&watched).unwrap().count(), 0);
    }

    #[test]
    fn export_forbidden_roots_cover_agent_dotdirs_and_data_dir() {
        let dir = tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let data_dir = home.join("Data").join("convoylens");
        let registry = AdapterRegistry::all();
        let roots = export_forbidden_roots(&registry, &ScanEnv::isolated(&home), Some(&data_dir));
        for dot in [".claude", ".codex", ".hermes", ".grok", ".t3", ".gemini"] {
            assert!(roots.contains(&home.join(dot)), "missing {dot}");
        }
        for extra in [
            home.join(".claude.json"),
            home.join(".local").join("share").join("opencode"),
            home.join(".config").join("Cursor"),
            home.join(".config").join("Code"),
        ] {
            assert!(roots.contains(&extra), "missing {}", extra.display());
        }
        assert!(roots.contains(&data_dir));

        // Claude's ~/.claude.json itself is never an acceptable export target
        let claude_json = home.join(".claude.json");
        assert!(export_rows_guarded(&[], &claude_json, ExportFormat::Json, false, &roots).is_err());
        assert!(!claude_json.exists());
        // Nor anything inside VS Code / Cline / Roo user data
        let vscode_target = home
            .join(".config")
            .join("Code")
            .join("User")
            .join("export.json");
        assert!(
            export_rows_guarded(&[], &vscode_target, ExportFormat::Json, false, &roots).is_err()
        );
        assert!(!home.join(".config").exists());

        // A synthetic export target inside a monitored root is rejected without writing
        let target = home.join(".claude").join("projects").join("export.csv");
        let err = export_rows_guarded(&[], &target, ExportFormat::Csv, false, &roots).unwrap_err();
        assert!(err.to_string().contains("monitored"));
        assert!(!home.join(".claude").exists());

        // A neutral location outside monitored roots succeeds
        let ok_target = home.join("exports").join("view.json");
        let n = export_rows_guarded(&[], &ok_target, ExportFormat::Json, false, &roots).unwrap();
        assert_eq!(n, 0);
        assert!(ok_target.is_file());
    }

    #[test]
    fn env_locations_outside_home_are_protected_for_data_dir_and_export() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let xdg = dir.path().join("xdg-data");
        let env = ScanEnv::isolated(&home).with_var("XDG_DATA_HOME", xdg.as_os_str());
        let registry = AdapterRegistry::all();

        // OpenCode's `$XDG_DATA_HOME/opencode` lies outside the home but is protected.
        let opencode = xdg.join("opencode");
        assert!(data_dir_conflicts(
            &registry,
            &env,
            &opencode.join("convoylens")
        ));
        assert!(data_dir_conflicts(&registry, &env, &xdg));
        assert!(!data_dir_conflicts(
            &registry,
            &env,
            &xdg.join("convoylens")
        ));
        let roots = export_forbidden_roots(&registry, &env, None);
        let target = opencode.join("export.json");
        assert!(export_rows_guarded(&[], &target, ExportFormat::Json, false, &roots).is_err());
        assert!(!opencode.exists());

        // Without the variable the same place is not an agent location.
        let plain = ScanEnv::isolated(&home);
        assert!(!data_dir_conflicts(
            &registry,
            &plain,
            &opencode.join("convoylens")
        ));
    }

    #[test]
    fn watch_reconciliation_drops_removed_and_rewatches_replaced_directories() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let mut watcher = notify::recommended_watcher(|_res: notify::Result<notify::Event>| {})
            .expect("watcher available");
        let mut watched: WatchSet = HashMap::new();

        reconcile_watch_set(
            &mut watcher,
            &mut watched,
            vec![a.clone(), b.clone()],
            RecursiveMode::Recursive,
        );
        assert_eq!(watched.len(), 2);

        // `b` is no longer a watch target: unwatched and forgotten.
        reconcile_watch_set(
            &mut watcher,
            &mut watched,
            vec![a.clone()],
            RecursiveMode::Recursive,
        );
        assert!(watched.contains_key(&a) && !watched.contains_key(&b));

        // `a` is deleted and recreated: the stale watch is replaced.
        let before = watched[&a];
        std::fs::remove_dir(&a).unwrap();
        std::fs::create_dir_all(dir.path().join("spacer")).unwrap();
        std::fs::create_dir_all(&a).unwrap();
        let after_identity = dir_identity(&a);
        if after_identity != before {
            reconcile_watch_set(
                &mut watcher,
                &mut watched,
                vec![a.clone()],
                RecursiveMode::Recursive,
            );
            assert_eq!(watched[&a], after_identity);
        }

        // A vanished target disappears from the set.
        std::fs::remove_dir(&a).unwrap();
        reconcile_watch_set(&mut watcher, &mut watched, vec![], RecursiveMode::Recursive);
        assert!(watched.is_empty());
    }

    /// Shared, configurable `unwatch` failure of [`MockWatcher`].
    type UnwatchErrorSlot = Arc<Mutex<Option<fn() -> notify::Error>>>;

    /// Calls recorded by [`MockWatcher`].
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        Watch(PathBuf, bool),
        Unwatch(PathBuf),
    }

    /// A `notify::Watcher` that records calls; `unwatch` fails with a configurable error.
    struct MockWatcher {
        id: usize,
        calls: Arc<Mutex<Vec<(usize, Call)>>>,
        unwatch_error: UnwatchErrorSlot,
    }

    impl Watcher for MockWatcher {
        fn new<F: notify::EventHandler>(
            _handler: F,
            _config: notify::Config,
        ) -> notify::Result<Self> {
            Ok(Self {
                id: 0,
                calls: Arc::default(),
                unwatch_error: Arc::default(),
            })
        }
        fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
            let recursive = mode == RecursiveMode::Recursive;
            self.calls
                .lock()
                .unwrap()
                .push((self.id, Call::Watch(path.to_path_buf(), recursive)));
            Ok(())
        }
        fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
            self.calls
                .lock()
                .unwrap()
                .push((self.id, Call::Unwatch(path.to_path_buf())));
            match *self.unwatch_error.lock().unwrap() {
                Some(make) => Err(make()),
                None => Ok(()),
            }
        }
        fn kind() -> notify::WatcherKind {
            notify::WatcherKind::NullWatcher
        }
    }

    struct MockRig {
        manager: WatchManager<MockWatcher>,
        calls: Arc<Mutex<Vec<(usize, Call)>>>,
        unwatch_error: UnwatchErrorSlot,
        identities: Arc<Mutex<HashMap<PathBuf, (u64, u64)>>>,
        /// Scripted factory results (`false` = creation fails); empty = success.
        script: Arc<Mutex<std::collections::VecDeque<bool>>>,
        factory_calls: Arc<AtomicUsize>,
    }

    impl MockRig {
        fn new() -> Self {
            let calls: Arc<Mutex<Vec<(usize, Call)>>> = Arc::default();
            let unwatch_error: UnwatchErrorSlot = Arc::default();
            let identities: Arc<Mutex<HashMap<PathBuf, (u64, u64)>>> = Arc::default();
            let script: Arc<Mutex<std::collections::VecDeque<bool>>> = Arc::default();
            let factory_calls = Arc::new(AtomicUsize::new(0));
            let built = Arc::new(AtomicUsize::new(0));
            let (c, u, b) = (calls.clone(), unwatch_error.clone(), built.clone());
            let (s, f) = (script.clone(), factory_calls.clone());
            let factory = move || {
                f.fetch_add(1, Ordering::SeqCst);
                if !s.lock().unwrap().pop_front().unwrap_or(true) {
                    return None;
                }
                Some(MockWatcher {
                    id: b.fetch_add(1, Ordering::SeqCst),
                    calls: c.clone(),
                    unwatch_error: u.clone(),
                })
            };
            let ids = identities.clone();
            let identity = move |p: &Path| ids.lock().unwrap().get(p).copied();
            Self {
                manager: WatchManager::new(Box::new(factory), Box::new(identity)),
                calls,
                unwatch_error,
                identities,
                script,
                factory_calls,
            }
        }

        fn take_calls(&self) -> Vec<(usize, Call)> {
            std::mem::take(&mut *self.calls.lock().unwrap())
        }
    }

    /// A replaced directory (identity changed) is unwatched and watched again; driven by an
    /// injected identity function, so the test is deterministic.
    #[test]
    fn reconcile_rewatches_replaced_directory_with_injected_identity() {
        let a = PathBuf::from("/synthetic/a");
        let b = PathBuf::from("/synthetic/b");
        let mut rig = MockRig::new();
        rig.identities.lock().unwrap().insert(a.clone(), (1, 1));
        rig.identities.lock().unwrap().insert(b.clone(), (1, 7));

        rig.manager
            .reconcile(std::slice::from_ref(&a), std::slice::from_ref(&b));
        assert_eq!(
            rig.take_calls(),
            vec![
                (0, Call::Watch(a.clone(), true)),
                (0, Call::Watch(b.clone(), false))
            ]
        );

        // Unchanged: nothing to do.
        rig.manager
            .reconcile(std::slice::from_ref(&a), std::slice::from_ref(&b));
        assert!(rig.take_calls().is_empty());

        // `a` replaced on disk: unwatch + watch on the same watcher.
        rig.identities.lock().unwrap().insert(a.clone(), (1, 2));
        rig.manager
            .reconcile(std::slice::from_ref(&a), std::slice::from_ref(&b));
        assert_eq!(
            rig.take_calls(),
            vec![
                (0, Call::Unwatch(a.clone())),
                (0, Call::Watch(a.clone(), true))
            ]
        );

        // Benign unwatch errors (path gone / not watched) keep the watcher.
        for make in [
            (|| notify::Error::watch_not_found()) as fn() -> notify::Error,
            || notify::Error::path_not_found(),
            || notify::Error::io(std::io::Error::from(std::io::ErrorKind::NotFound)),
        ] {
            *rig.unwatch_error.lock().unwrap() = Some(make);
            rig.manager.reconcile(&[], std::slice::from_ref(&b));
            assert_eq!(rig.take_calls(), vec![(0, Call::Unwatch(a.clone()))]);
            rig.manager
                .reconcile(std::slice::from_ref(&a), std::slice::from_ref(&b));
            assert_eq!(rig.take_calls(), vec![(0, Call::Watch(a.clone(), true))]);
        }
    }

    /// Any other `unwatch` failure rebuilds the watcher and registers every target again.
    #[test]
    fn reconcile_rebuilds_watcher_after_unexpected_unwatch_error() {
        let a = PathBuf::from("/synthetic/a");
        let b = PathBuf::from("/synthetic/b");
        let mut rig = MockRig::new();
        rig.identities.lock().unwrap().insert(a.clone(), (1, 1));
        rig.identities.lock().unwrap().insert(b.clone(), (1, 7));
        rig.manager
            .reconcile(std::slice::from_ref(&a), std::slice::from_ref(&b));
        rig.take_calls();

        *rig.unwatch_error.lock().unwrap() = Some(|| notify::Error::generic("synthetic failure"));
        rig.identities.lock().unwrap().insert(a.clone(), (1, 2));
        rig.manager
            .reconcile(std::slice::from_ref(&a), std::slice::from_ref(&b));
        assert_eq!(
            rig.take_calls(),
            vec![
                (0, Call::Unwatch(a.clone())),
                (1, Call::Watch(a.clone(), true)),
                (1, Call::Watch(b.clone(), false)),
            ],
            "new watcher (id 1) registers every target"
        );
    }

    /// A watcher that could not be created is created again on a later reconciliation,
    /// after a backoff, and then registers both target sets. Factory script: success (start),
    /// failure (rebuild after an unexpected `unwatch` error), success (after the backoff).
    #[test]
    fn missing_watcher_is_rebuilt_with_backoff_and_rewatches_both_sets() {
        let a = PathBuf::from("/synthetic/a");
        let b = PathBuf::from("/synthetic/b");
        let mut rig = MockRig::new();
        assert_eq!(
            rig.factory_calls.load(Ordering::SeqCst),
            1,
            "start: success"
        );
        rig.identities.lock().unwrap().insert(a.clone(), (1, 1));
        rig.identities.lock().unwrap().insert(b.clone(), (1, 7));
        let t0 = Instant::now();
        rig.manager
            .reconcile_at(t0, std::slice::from_ref(&a), std::slice::from_ref(&b));
        assert_eq!(
            rig.take_calls().len(),
            2,
            "positive control: both sets watched"
        );

        // Unexpected unwatch error -> rebuild, but the factory fails: no watcher.
        rig.script.lock().unwrap().push_back(false);
        *rig.unwatch_error.lock().unwrap() = Some(|| notify::Error::generic("synthetic failure"));
        rig.identities.lock().unwrap().insert(a.clone(), (1, 2));
        rig.manager
            .reconcile_at(t0, std::slice::from_ref(&a), std::slice::from_ref(&b));
        assert_eq!(rig.take_calls(), vec![(0, Call::Unwatch(a.clone()))]);
        assert_eq!(rig.factory_calls.load(Ordering::SeqCst), 2);
        assert!(rig.manager.watcher.is_none());

        // Within the backoff: no new attempt, nothing registered.
        rig.manager.reconcile_at(
            t0 + Duration::from_secs(1),
            std::slice::from_ref(&a),
            std::slice::from_ref(&b),
        );
        assert_eq!(
            rig.factory_calls.load(Ordering::SeqCst),
            2,
            "backoff respected"
        );
        assert!(rig.take_calls().is_empty());

        // After the backoff the factory succeeds: the new watcher (id 1) registers both sets.
        *rig.unwatch_error.lock().unwrap() = None;
        rig.manager.reconcile_at(
            t0 + REBUILD_BACKOFF_BASE,
            std::slice::from_ref(&a),
            std::slice::from_ref(&b),
        );
        assert_eq!(rig.factory_calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            rig.take_calls(),
            vec![
                (1, Call::Watch(a.clone(), true)),
                (1, Call::Watch(b.clone(), false)),
            ]
        );
        // Healthy again: the next pass does nothing.
        rig.manager.reconcile_at(
            t0 + REBUILD_BACKOFF_BASE * 2,
            std::slice::from_ref(&a),
            std::slice::from_ref(&b),
        );
        assert!(rig.take_calls().is_empty());
        assert_eq!(rig.factory_calls.load(Ordering::SeqCst), 3);
    }

    /// Repeated creation failures double the backoff up to the maximum.
    #[test]
    fn watcher_rebuild_backoff_doubles_and_is_capped() {
        let mut rig = MockRig::new();
        rig.script
            .lock()
            .unwrap()
            .extend(std::iter::repeat_n(false, 8));
        let mut now = Instant::now();
        rig.manager.rebuild(now);
        let mut expected = REBUILD_BACKOFF_BASE;
        for _ in 0..6 {
            let due = rig.manager.next_rebuild.expect("retry scheduled");
            assert_eq!(due - now, expected);
            rig.manager
                .reconcile_at(due - Duration::from_millis(1), &[], &[]);
            assert_eq!(rig.manager.next_rebuild, Some(due), "no attempt before due");
            now = due;
            rig.manager.reconcile_at(now, &[], &[]);
            expected = (expected * 2).min(REBUILD_BACKOFF_MAX);
        }
        assert_eq!(expected, REBUILD_BACKOFF_MAX);
    }

    /// Wait for the first event whose paths satisfy `pred`.
    #[cfg(target_os = "linux")]
    fn event_within(
        rx: &mpsc::Receiver<notify::Event>,
        wait: Duration,
        pred: impl Fn(&notify::Event) -> bool,
    ) -> bool {
        let deadline = Instant::now() + wait;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(ev) if pred(&ev) => return true,
                Ok(_) => continue,
                Err(_) => return false,
            }
        }
        false
    }

    /// Linux with the real watcher: after a watched directory is replaced and the watches
    /// are reconciled, writes in the new directory produce events again.
    #[cfg(target_os = "linux")]
    #[test]
    fn real_watcher_receives_events_after_replacement_and_reconcile() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("a");
        std::fs::create_dir_all(&a).unwrap();
        let (tx, rx) = mpsc::channel::<notify::Event>();
        let tx = Mutex::new(tx);
        let factory = move || {
            let tx = tx.lock().unwrap().clone();
            new_os_watcher(move |res: notify::Result<notify::Event>| {
                if let Ok(ev) = res {
                    let _ = tx.send(ev);
                }
            })
            .ok()
        };
        let mut manager = WatchManager::new(Box::new(factory), Box::new(dir_identity));
        manager.reconcile(std::slice::from_ref(&a), &[]);

        // Replace `a`: keep the old directory alive under another name so its inode cannot be
        // reused by the new one (deterministic identity change).
        std::fs::rename(&a, dir.path().join("a-old")).unwrap();
        std::fs::create_dir_all(&a).unwrap();
        manager.reconcile(std::slice::from_ref(&a), &[]);
        while rx.try_recv().is_ok() {}

        let target = a.join("after-replace.jsonl");
        std::fs::write(&target, b"{}\n").unwrap();
        assert!(
            event_within(&rx, Duration::from_secs(5), |ev| ev.paths.contains(&target)),
            "no event from the re-watched directory"
        );
    }

    /// Linux with the real watcher: a link inside a recursively watched tree that points
    /// outside never extends the watch; writes in the link target produce no event.
    #[cfg(target_os = "linux")]
    #[test]
    fn real_watcher_does_not_follow_links_out_of_the_tree() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("agent");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(root.join("sessions")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
        let (tx, rx) = mpsc::channel::<notify::Event>();
        let mut watcher = new_os_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                let _ = tx.send(ev);
            }
        })
        .unwrap();
        watcher.watch(&root, RecursiveMode::Recursive).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        while rx.try_recv().is_ok() {}

        std::fs::write(outside.join("leak.jsonl"), b"{}\n").unwrap();
        assert!(
            !event_within(&rx, Duration::from_millis(1500), |_| true),
            "a write in the link target produced an event"
        );
        // Positive control: writes inside the tree are seen.
        let inside = root.join("sessions").join("s.jsonl");
        std::fs::write(&inside, b"{}\n").unwrap();
        assert!(event_within(&rx, Duration::from_secs(5), |ev| ev
            .paths
            .contains(&inside)));
    }

    /// Prints a path below the home and one below a custom location that is an ancestor of the
    /// home. Unix only: the test below compares exact `/`-separated path strings.
    #[cfg(unix)]
    struct AncestorRootAdapter;

    #[cfg(unix)]
    impl convoylens_adapters::Adapter for AncestorRootAdapter {
        fn id(&self) -> &'static str {
            "ancestor-synthetic"
        }
        fn display_name(&self) -> &'static str {
            "Ancestor Synthetic"
        }
        fn accent_color(&self) -> &'static str {
            "#000000"
        }
        fn location_candidates(
            &self,
            env: &ScanEnv,
        ) -> Vec<convoylens_adapters::LocationCandidate> {
            env.custom_candidates(self.id())
        }
        fn watch_roots(&self, _env: &ScanEnv) -> Vec<PathBuf> {
            Vec::new()
        }
        fn detect(&self, env: &ScanEnv) -> convoylens_adapters::Presence {
            convoylens_adapters::Presence::indicators(Some(
                env.home().join(".agent").to_string_lossy().into_owned(),
            ))
        }
        fn collect(
            &self,
            ctx: &convoylens_adapters::CollectContext<'_>,
        ) -> convoylens_adapters::AdapterOutput {
            let mut out = convoylens_adapters::AdapterOutput::default();
            out.warnings.push(format!(
                "Ancestor Synthetic: skipped {} and {}",
                ctx.home.join(".agent").join("a.jsonl").display(),
                ctx.home
                    .parent()
                    .unwrap()
                    .join("bob")
                    .join("b.jsonl")
                    .display()
            ));
            out
        }
    }

    /// Through the desktop payload (warnings, Sources detail, doctor text) the home stays
    /// `~` even when an external root is an ancestor of the home. Unix only (exact path
    /// strings; the separator-agnostic redaction is unit-tested in `convoylens_core::sources`).
    #[cfg(unix)]
    #[test]
    fn desktop_payload_keeps_home_boundary_with_ancestor_external_root() {
        let dir = tempdir().unwrap();
        let shared = dir.path().join("x");
        let home = shared.join("alice");
        std::fs::create_dir_all(&home).unwrap();
        let env =
            ScanEnv::isolated(&home).with_custom(convoylens_adapters::locations::CustomLocation {
                adapter_id: "ancestor-synthetic".into(),
                path: shared.clone(),
                role: convoylens_adapters::Role::DataRoot,
            });
        let mut registry = AdapterRegistry::empty();
        registry.register(Box::new(AncestorRootAdapter));
        let snap = registry.collect_snapshot_with_env(&env, Some(1_750_000_000.0), None);

        let backend = BackendState::new_with_home(Some(home.clone()));
        *backend.snapshot.write().unwrap() = Some(Arc::new(snap));
        let payload = backend.build_payload(&ViewState::default(), false);

        let expected =
            "Ancestor Synthetic: skipped ~/.agent/a.jsonl and <outside home: custom>/bob/b.jsonl";
        assert_eq!(payload.warnings, vec![expected.to_string()]);
        let health = payload
            .source_health
            .iter()
            .find(|h| h.adapter_id.as_deref() == Some("ancestor-synthetic"))
            .unwrap();
        assert_eq!(health.detail.as_deref(), Some("~/.agent"));
        assert!(
            payload.doctor_text.contains(expected),
            "{}",
            payload.doctor_text
        );
        let raw = shared.to_string_lossy();
        assert!(!payload.doctor_text.contains(&*raw));
        assert!(!payload.warnings.iter().any(|w| w.contains(&*raw)));
    }

    #[test]
    fn local_isolated_home_is_accepted_from_env_values() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        // No explicit data dir: the temp dir may itself lie below a monitored root of the
        // real user home (e.g. a scratch dir under ~/.hermes), which an explicit override
        // would rightly refuse. The isolated home's own data dir is used instead.
        let backend = BackendState::from_env_values(Some(home.clone()), None);
        assert!(backend.scan_blocked.is_none());
        assert!(
            backend
                .data_dir
                .as_deref()
                .is_some_and(|d| d.starts_with(&home)),
            "{:?}",
            backend.data_dir
        );
        assert!(!backend.registry.adapters().is_empty());
    }

    /// A device-alias isolated home is refused before any file system
    /// access; no adapter runs, nothing is persisted, the store is never created.
    #[cfg(windows)]
    #[test]
    fn device_alias_home_blocks_scan_persistence_and_export() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        let device_home = PathBuf::from(format!(r"\\.\{}", home.display()));
        let store_dir = home.join(".codex").join("lens");
        let backend = BackendState::from_env_values(Some(device_home), Some(store_dir.as_os_str()));
        assert!(backend.scan_blocked.is_some());
        assert!(backend.data_dir.is_none());
        assert!(backend.registry.adapters().is_empty());
        assert!(!store_dir.exists());
    }

    // --- Custom agent locations -------------------------------------------------------------
    //
    // Every path below is a SYNTHETIC temporary directory. End-to-end tests that write raw path
    // strings into `settings.json` or compare them are `cfg(unix)` (exact path strings and
    // symlinks); the path rules for Windows are covered by pure unit tests with an explicit
    // `HostOs`, and no test touches a network path.

    /// Isolated backend: home `<dir>/home`, data directory `<home>/Data/convoylens`.
    fn custom_backend(dir: &Path) -> (PathBuf, BackendState) {
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let backend = BackendState::new_with_home(Some(home.clone()));
        assert!(backend.data_dir.is_some(), "{:?}", backend.data_dir_notice);
        (home, backend)
    }

    #[cfg(unix)]
    fn custom_settings_path(home: &Path) -> PathBuf {
        home.join("Data").join("convoylens").join("settings.json")
    }

    /// Write a hand-edited `settings.json` (SYNTHETIC JSON text) before the backend starts.
    #[cfg(unix)]
    fn custom_write_settings(home: &Path, json: &str) -> PathBuf {
        let path = custom_settings_path(home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, json).unwrap();
        path
    }

    /// A path as a JSON string literal (the desktop crate has no `serde_json`; temp paths
    /// contain no quote, but both specials are escaped anyway).
    #[cfg(unix)]
    fn custom_json_path(path: &Path) -> String {
        let text = path.to_string_lossy();
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }

    /// Settings as the IPC layer deserializes them (`serde_json::from_str::<AppSettings>`,
    /// here through `load_settings`, which tries exactly that first).
    fn custom_parse_settings(dir: &Path, json: &str) -> AppSettings {
        let file = dir.join("ipc-argument-synthetic.json");
        std::fs::write(&file, json).unwrap();
        load_settings(Some(&file))
    }

    /// JSON of a command result exactly as Tauri sends it to the webview.
    fn custom_ipc_json(change: LocationChange) -> String {
        use tauri::ipc::IpcResponse;
        match change.body().unwrap() {
            tauri::ipc::InvokeResponseBody::Json(json) => json,
            tauri::ipc::InvokeResponseBody::Raw(_) => panic!("raw IPC body"),
        }
    }

    #[cfg(unix)]
    fn custom_pick(path: &Path) -> impl FnOnce(&PickRequest) -> PickedPath + use<> {
        let path = path.to_path_buf();
        move |_req: &PickRequest| PickedPath::Selected(path)
    }

    fn custom_listed(backend: &BackendState, adapter_id: &str) -> Vec<String> {
        backend
            .custom_locations_info()
            .adapters
            .into_iter()
            .find(|a| a.adapter_id == adapter_id)
            .map(|a| a.locations.into_iter().map(|l| l.path).collect())
            .unwrap_or_default()
    }

    /// The outcome is serialized as `{status, reason?}` for the frontend.
    #[test]
    fn location_change_serializes_with_status_tag() {
        assert_eq!(
            custom_ipc_json(LocationChange::rejected(REASON_ROOT)),
            format!(r#"{{"status":"rejected","reason":"{REASON_ROOT}"}}"#)
        );
        assert_eq!(
            custom_ipc_json(LocationChange::Cancelled),
            r#"{"status":"cancelled"}"#
        );
        assert_eq!(
            custom_ipc_json(LocationChange::Added),
            r#"{"status":"added"}"#
        );
        assert!(LocationChange::Added.changed() && LocationChange::Removed.changed());
        assert!(!LocationChange::Cancelled.changed());
    }

    /// Pure path rules with explicit conventions: roots, network syntax, relative and
    /// non-normalized values are refused before any file system access (a foreign `HostOs`
    /// skips the native checks, so no path is touched). SYNTHETIC values.
    #[test]
    fn location_path_rules_are_pure_per_host_os() {
        let home = Path::new("/synthetic-home");
        let win = HostOs::Windows;
        let linux = HostOs::Linux;
        // Every refusal below happens before the native checks, so no path is touched on any
        // host (network syntax, roots, relative and non-normalized values are lexical).
        for (raw, os, reason) in [
            (
                r"\\srv-synthetic.invalid\share\x",
                win,
                "network paths are not scanned",
            ),
            (
                r"\\?\UNC\srv-synthetic.invalid\s",
                win,
                "network paths are not scanned",
            ),
            (r"C:\", win, REASON_ROOT),
            (r"\\?\D:\", win, REASON_ROOT),
            ("C:/", win, REASON_ROOT),
            (
                r"C:\x\..\y",
                win,
                "not a normalized path (contains . or ..)",
            ),
            (r"x\y", win, "not an absolute path"),
            ("/", linux, REASON_ROOT),
            ("//", linux, REASON_ROOT),
            ("relative/dir", linux, "not an absolute path"),
            ("/a/./b", linux, "not a normalized path (contains . or ..)"),
        ] {
            assert_eq!(check_location_path(raw, os, home), Err(reason), "{raw}");
        }
        assert!(is_fs_root("/", linux) && !is_fs_root("/srv", linux));
        assert!(is_fs_root(r"C:\", win) && !is_fs_root(r"C:\data", win));
        // A valid value under foreign conventions passes the pure checks (native ones skipped).
        if HostOs::current() != win {
            assert_eq!(
                check_location_path(r"D:\agents\gemini-tmp", win, home),
                Ok(PathBuf::from(r"D:\agents\gemini-tmp"))
            );
        }
    }

    /// Manually edited `agent_locations`: unknown adapters, roles that are not allowed (Codex,
    /// Aider), network, relative and non-normalized paths, more than 8 per adapter, duplicates
    /// and malformed entries are dropped; every warning names only the adapter, never the path
    /// or an unknown key. Explicit `HostOs::Windows` for the network case (pure).
    #[test]
    fn validation_drops_invalid_entries_with_name_only_warnings() {
        let registry = AdapterRegistry::all();
        let home = Path::new("/synthetic-home");
        let entry = |path: &str, role: Role| AgentLocationEntry {
            path: path.to_string(),
            role,
        };
        let mut raw = AgentLocations::default();
        // Roles these adapters do not offer (Codex offers `AgentRoot`/`SqliteDir`,
        // Aider `AnalyticsFile`).
        raw.entries.insert(
            "codex".into(),
            vec![entry("/srv/CANARY_A/codex", Role::DataRoot)],
        );
        raw.entries.insert(
            "aider".into(),
            vec![entry("/srv/CANARY_B/a.jsonl", Role::SqliteFile)],
        );
        raw.entries.insert(
            "/srv/CANARY_KEY".into(),
            vec![entry("/srv/CANARY_C", Role::DataRoot)],
        );
        raw.entries.insert(
            "cursor".into(),
            vec![
                entry(
                    r"\\srv-synthetic.invalid\CANARY_D\User",
                    Role::EditorUserRoot,
                ),
                entry(r"CANARY_E\User", Role::EditorUserRoot),
                entry(r"C:\CANARY_F\..\User", Role::EditorUserRoot),
                entry(r"D:\synthetic\Cursor\User", Role::EditorUserRoot),
            ],
        );
        raw.malformed.insert("opencode".into(), 2);
        raw.malformed.insert("CANARY_G".into(), 1);
        let validated = validate_agent_locations(&raw, &registry, HostOs::Windows, home);
        assert_eq!(
            validated.map.keys().collect::<Vec<_>>(),
            vec!["cursor"],
            "{validated:?}"
        );
        assert_eq!(validated.map["cursor"].len(), 1);
        let text = validated.warnings.join("\n");
        for canary in [
            "CANARY_A",
            "CANARY_B",
            "CANARY_C",
            "CANARY_D",
            "CANARY_E",
            "CANARY_F",
            "CANARY_G",
            "CANARY_KEY",
            "srv",
        ] {
            assert!(!text.contains(canary), "{canary} leaked: {text}");
        }
        for expected in [
            "custom location for Codex ignored: this location type is not supported",
            "custom location for Aider ignored: this location type is not supported",
            "custom location for Cursor ignored: network paths are not scanned",
            "custom location for Cursor ignored: not an absolute path",
            "custom location for Cursor ignored: not a normalized path",
            "2 custom location(s) for OpenCode ignored: not a valid entry",
            "2 custom location(s) for an unknown adapter ignored",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in {text}");
        }

        // More than 8 per adapter and exact duplicates (Linux conventions).
        let mut raw = AgentLocations::default();
        let mut list: Vec<AgentLocationEntry> = (0..10)
            .map(|i| entry(&format!("/srv/synthetic/oc-{i}"), Role::DataRoot))
            .collect();
        list.insert(1, entry("/srv/synthetic/oc-0", Role::DataRoot));
        raw.entries.insert("opencode".into(), list);
        let validated = validate_agent_locations(&raw, &registry, HostOs::Linux, home);
        assert_eq!(
            validated.map["opencode"].len(),
            MAX_AGENT_LOCATIONS_PER_ADAPTER
        );
        let text = validated.warnings.join("\n");
        assert_eq!(text.matches(REASON_LIMIT).count(), 2, "{text}");
        assert_eq!(text.matches(REASON_DUPLICATE).count(), 1, "{text}");
    }

    /// IPC injection: `agent_locations` in the settings sent to `save_settings_cmd`, directly or
    /// through unknown keys (`extra`), has no effect on the stored list or the scan.
    #[test]
    fn save_settings_cmd_ignores_injected_agent_locations() {
        let dir = tempdir().unwrap();
        let (home, backend) = custom_backend(dir.path());
        let injected = r#"{
            "compact": true,
            "agent_locations": {"gemini-cli": [{"path": "/srv/synthetic/injected", "role": "data_root"}]},
            "agentLocations": {"gemini-cli": [{"path": "/srv/synthetic/injected2", "role": "data_root"}]},
            "custom_locations": ["/srv/synthetic/injected3"]
        }"#;
        // Deserialized like the IPC argument.
        let incoming = custom_parse_settings(dir.path(), injected);
        assert!(
            !incoming.agent_locations.is_empty(),
            "precondition: field present"
        );
        assert!(
            incoming.extra.contains_key("agentLocations"),
            "precondition: extra present"
        );
        backend.store_settings(&incoming).unwrap();

        let stored =
            std::fs::read_to_string(backend.settings_path.as_deref().expect("persistent")).unwrap();
        assert!(!stored.contains("injected"), "{stored}");
        assert!(
            stored.contains("\"compact\": true"),
            "ordinary fields are saved"
        );
        assert!(custom_listed(&backend, "gemini-cli").is_empty());
        assert!(backend.env().custom_candidates("gemini-cli").is_empty());
        // Restart: nothing was injected.
        let restarted = BackendState::new_with_home(Some(home));
        assert!(custom_listed(&restarted, "gemini-cli").is_empty());
        assert!(restarted.load_settings().compact);
    }

    /// Cancel: nothing changes (no settings file is created, no scan location). A non-local
    /// answer is refused. Unsupported roles and unknown adapters never open the dialog.
    #[test]
    fn cancelled_or_refused_dialog_changes_nothing() {
        let dir = tempdir().unwrap();
        let (_home, backend) = custom_backend(dir.path());
        let settings = backend.settings_path.clone().unwrap();
        let change = backend
            .add_custom_location("gemini-cli", Role::DataRoot, |req| {
                assert!(req.folder && req.filter.is_none());
                PickedPath::Cancelled
            })
            .unwrap();
        assert_eq!(change, LocationChange::Cancelled);
        assert!(!settings.exists());
        assert!(backend.env().custom_candidates("gemini-cli").is_empty());
        assert!(!backend.reconcile_requested.load(Ordering::SeqCst));

        let change = backend
            .add_custom_location("gemini-cli", Role::DataRoot, |_| PickedPath::NotLocal)
            .unwrap();
        assert_eq!(change, LocationChange::rejected(REASON_NOT_LOCAL));

        let opened = std::cell::Cell::new(false);
        for (adapter, role, reason) in [
            ("codex", Role::DataRoot, REASON_ROLE),
            ("gemini-cli", Role::SqliteFile, REASON_ROLE),
            ("unknown-synthetic", Role::DataRoot, REASON_UNKNOWN_ADAPTER),
        ] {
            let change = backend
                .add_custom_location(adapter, role, |_| {
                    opened.set(true);
                    PickedPath::Cancelled
                })
                .unwrap();
            assert_eq!(change, LocationChange::rejected(reason), "{adapter}");
        }
        assert!(
            !opened.get(),
            "the dialog must not open for an unsupported role"
        );
        assert!(!settings.exists());
        // File roles ask for a file with the role's extensions.
        let mut asked = None;
        backend
            .add_custom_location("opencode", Role::SqliteFile, |req| {
                asked = Some(req.clone());
                PickedPath::Cancelled
            })
            .unwrap();
        let asked = asked.unwrap();
        assert!(!asked.folder);
        assert_eq!(asked.filter.unwrap().1, &["db", "sqlite", "sqlite3"]);
    }

    /// Add, restart, remove: the location is stored, survives a restart, is scanned and listed;
    /// removing it drops it again. A missing folder stays stored with status `missing`.
    #[cfg(unix)]
    #[test]
    fn add_persists_across_restart_and_remove_drops_it() {
        let dir = tempdir().unwrap();
        let (home, backend) = custom_backend(dir.path());
        let existing = dir.path().join("gemini-tmp-synthetic");
        std::fs::create_dir_all(&existing).unwrap();
        let missing = dir.path().join("gemini-tmp-missing-synthetic");

        for path in [&existing, &missing] {
            let change = backend
                .add_custom_location("gemini-cli", Role::DataRoot, custom_pick(path))
                .unwrap();
            assert_eq!(change, LocationChange::Added);
        }
        let expected = vec![
            existing.to_string_lossy().into_owned(),
            missing.to_string_lossy().into_owned(),
        ];
        assert_eq!(custom_listed(&backend, "gemini-cli"), expected);
        let stored = std::fs::read_to_string(custom_settings_path(&home)).unwrap();
        assert!(stored.contains("agent_locations") && stored.contains("data_root"));

        // Restart: the list is loaded again (step 2 of the start) and part of the scan environment.
        let restarted = BackendState::new_with_home(Some(home.clone()));
        assert!(restarted.data_dir.is_some());
        assert_eq!(custom_listed(&restarted, "gemini-cli"), expected);
        assert_eq!(restarted.env().custom_candidates("gemini-cli").len(), 2);
        assert!(restarted.location_warnings.is_empty());

        // Status in the Sources payload: exists / missing (the missing one stays stored).
        let payload = restarted.build_payload(&ViewState::default(), true);
        let gemini = payload
            .source_health
            .iter()
            .find(|h| h.adapter_id.as_deref() == Some("gemini-cli"))
            .unwrap();
        let custom: Vec<_> = gemini
            .locations
            .iter()
            .filter(|l| l.origin == convoylens_adapters::Origin::Custom)
            .map(|l| l.status.clone())
            .collect();
        use convoylens_core::sources::LocationStatus;
        assert_eq!(
            custom,
            vec![LocationStatus::Exists, LocationStatus::Missing]
        );
        // The doctor report never shows a custom path in clear text.
        for raw in &expected {
            assert!(
                !payload.doctor_text.contains(raw.as_str()),
                "{}",
                payload.doctor_text
            );
        }

        // Remove: gone from the list, the file, the environment and after a restart.
        let change = restarted
            .remove_custom_location("gemini-cli", &expected[0])
            .unwrap();
        assert_eq!(change, LocationChange::Removed);
        assert_eq!(
            restarted
                .remove_custom_location("gemini-cli", &expected[0])
                .unwrap(),
            LocationChange::rejected("not a custom location of this adapter")
        );
        assert_eq!(
            custom_listed(&restarted, "gemini-cli"),
            vec![expected[1].clone()]
        );
        let again = BackendState::new_with_home(Some(home));
        assert_eq!(
            custom_listed(&again, "gemini-cli"),
            vec![expected[1].clone()]
        );
    }

    /// Race: a frontend save prepared before an add/remove and delivered afterwards never
    /// overwrites the authoritative list (also when the stale copy carries the old list).
    #[cfg(unix)]
    #[test]
    fn delayed_frontend_save_never_undoes_add_or_remove() {
        let dir = tempdir().unwrap();
        let (home, backend) = custom_backend(dir.path());
        let target = dir.path().join("cursor-user-synthetic");
        std::fs::create_dir_all(&target).unwrap();

        let stale_before_add = backend.load_settings();
        backend
            .add_custom_location("cursor", Role::EditorUserRoot, custom_pick(&target))
            .unwrap();
        let stale_before_remove = backend.load_settings();
        assert_eq!(
            stale_before_remove.agent_locations.entries["cursor"].len(),
            1
        );

        let mut delayed = stale_before_add.clone();
        delayed.compact = true;
        backend.store_settings(&delayed).unwrap();
        let reloaded = BackendState::new_with_home(Some(home.clone()));
        assert_eq!(custom_listed(&reloaded, "cursor").len(), 1, "add survived");
        assert!(reloaded.load_settings().compact, "the save itself applied");

        backend
            .remove_custom_location("cursor", &target.to_string_lossy())
            .unwrap();
        backend.store_settings(&stale_before_remove).unwrap();
        let reloaded = BackendState::new_with_home(Some(home));
        assert!(
            custom_listed(&reloaded, "cursor").is_empty(),
            "remove survived"
        );

        // Concurrent saves and adds serialize on the one settings lock.
        let backend = Arc::new(backend);
        let others: Vec<PathBuf> = (0..4)
            .map(|i| {
                let p = dir.path().join(format!("cursor-user-{i}"));
                std::fs::create_dir_all(&p).unwrap();
                p
            })
            .collect();
        let stale = backend.load_settings();
        let handles: Vec<_> = others
            .iter()
            .cloned()
            .map(|p| {
                let b = Arc::clone(&backend);
                let s = stale.clone();
                std::thread::spawn(move || {
                    b.store_settings(&s).unwrap();
                    b.add_custom_location("cursor", Role::EditorUserRoot, custom_pick(&p))
                        .unwrap();
                    b.store_settings(&s).unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(custom_listed(&backend, "cursor").len(), 4);
        let reloaded = BackendState::new_with_home(Some(dir.path().join("home")));
        assert_eq!(custom_listed(&reloaded, "cursor").len(), 4);
    }

    /// `pick_agent_location` refusals: home and its ancestors, the file system
    /// root, a relative or non-normalized answer, the data folder (inside and ancestor), a
    /// duplicate of a custom or built-in location, the wrong kind for the role and more than 8.
    /// Reasons never contain the path.
    #[cfg(unix)]
    #[test]
    fn pick_refuses_unsafe_or_duplicate_locations() {
        let dir = tempdir().unwrap();
        let (home, backend) = custom_backend(dir.path());
        let data_dir = backend.data_dir.clone().unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let ok = dir.path().join("CANARY_OK_synthetic");
        std::fs::create_dir_all(&ok).unwrap();
        let file = dir.path().join("CANARY_FILE_synthetic.txt");
        std::fs::write(&file, b"synthetic").unwrap();
        std::fs::create_dir_all(home.join(".gemini").join("tmp")).unwrap();
        backend
            .add_custom_location("gemini-cli", Role::DataRoot, custom_pick(&ok))
            .unwrap();

        let cases: Vec<(&str, Role, PathBuf, &str)> = vec![
            ("gemini-cli", Role::DataRoot, home.clone(), REASON_HOME),
            (
                "gemini-cli",
                Role::DataRoot,
                dir.path().to_path_buf(),
                REASON_HOME,
            ),
            (
                "gemini-cli",
                Role::DataRoot,
                PathBuf::from("/"),
                REASON_ROOT,
            ),
            (
                "gemini-cli",
                Role::DataRoot,
                PathBuf::from("CANARY_REL/dir"),
                "not an absolute path",
            ),
            (
                "gemini-cli",
                Role::DataRoot,
                ok.join("..").join("CANARY_DOTDOT"),
                "not a normalized path (contains . or ..)",
            ),
            (
                "gemini-cli",
                Role::DataRoot,
                data_dir.clone(),
                REASON_DATA_DIR,
            ),
            (
                "gemini-cli",
                Role::DataRoot,
                data_dir.join("CANARY_INSIDE"),
                REASON_DATA_DIR,
            ),
            (
                "gemini-cli",
                Role::DataRoot,
                home.join("Data"),
                REASON_DATA_DIR,
            ),
            ("gemini-cli", Role::DataRoot, ok.clone(), REASON_DUPLICATE),
            (
                "gemini-cli",
                Role::DataRoot,
                home.join(".gemini").join("tmp"),
                REASON_DUPLICATE,
            ),
            (
                "gemini-cli",
                Role::DataRoot,
                file.clone(),
                "not a directory",
            ),
            (
                "opencode",
                Role::SqliteFile,
                ok.clone(),
                "unexpected file type",
            ),
            (
                "opencode",
                Role::SqliteFile,
                file.clone(),
                "unexpected file type",
            ),
        ];
        let before = std::fs::read(custom_settings_path(&home)).unwrap();
        for (adapter, role, path, reason) in cases {
            let change = backend
                .add_custom_location(adapter, role, custom_pick(&path))
                .unwrap();
            assert_eq!(
                change,
                LocationChange::rejected(reason),
                "{adapter} {}",
                path.display()
            );
            let LocationChange::Rejected { reason } = change else {
                unreachable!()
            };
            assert!(
                !reason.contains("CANARY") && !reason.contains('/'),
                "{reason}"
            );
        }
        assert_eq!(std::fs::read(custom_settings_path(&home)).unwrap(), before);

        // Limit: 8 per adapter; the 9th is refused before the dialog opens.
        for i in 1..MAX_AGENT_LOCATIONS_PER_ADAPTER {
            let p = dir.path().join(format!("gemini-extra-{i}"));
            assert_eq!(
                backend
                    .add_custom_location("gemini-cli", Role::DataRoot, custom_pick(&p))
                    .unwrap(),
                LocationChange::Added
            );
        }
        let change = backend
            .add_custom_location("gemini-cli", Role::DataRoot, |_| {
                panic!("dialog opened beyond the limit")
            })
            .unwrap();
        assert_eq!(change, LocationChange::rejected(REASON_LIMIT));
    }

    /// Root rule at `pick_agent_location`: a folder or file that is, or resolves into, a
    /// denylisted folder (`secrets`, `.ssh`, `credentials`) is refused with the fixed reason and
    /// nothing is stored; an ordinary link is still accepted (root policy). SYNTHETIC folders.
    #[cfg(unix)]
    #[test]
    fn pick_refuses_roots_in_denylisted_folders() {
        let dir = tempdir().unwrap();
        let (home, backend) = custom_backend(dir.path());
        let secret = dir.path().join("secrets").join("CANARY_SECRET_x");
        std::fs::create_dir_all(&secret).unwrap();
        let link = dir.path().join("CANARY_LINK_synthetic");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        let cred = dir.path().join("credentials").join("CANARY_CRED_x");
        std::fs::create_dir_all(&cred).unwrap();
        let ssh_file_dir = dir.path().join("CANARY_SSH_LINK");
        std::fs::create_dir_all(dir.path().join(".ssh")).unwrap();
        std::os::unix::fs::symlink(dir.path().join(".ssh"), &ssh_file_dir).unwrap();
        let reason = convoylens_adapters::admit::Rejection::DenylistedRoot.reason();
        let before = std::fs::read(custom_settings_path(&home)).ok();
        for (adapter, role, path) in [
            ("gemini-cli", Role::DataRoot, link.clone()),
            ("gemini-cli", Role::DataRoot, link.join("CANARY_MISSING")),
            ("gemini-cli", Role::DataRoot, cred.clone()),
            ("claude-code", Role::AgentRoot, cred.clone()),
            (
                "aider",
                Role::AnalyticsFile,
                ssh_file_dir.join("analytics.jsonl"),
            ),
        ] {
            let change = backend
                .add_custom_location(adapter, role, custom_pick(&path))
                .unwrap();
            assert_eq!(
                change,
                LocationChange::rejected(reason),
                "{adapter} {}",
                path.display()
            );
            assert!(!reason.contains("CANARY") && !reason.contains('/'));
        }
        assert!(custom_listed(&backend, "gemini-cli").is_empty());
        assert_eq!(std::fs::read(custom_settings_path(&home)).ok(), before);

        // Control: an ordinary link is a valid custom location (root policy).
        let plain = dir.path().join("plain-synthetic");
        std::fs::create_dir_all(&plain).unwrap();
        let plain_link = dir.path().join("plain-link-synthetic");
        std::os::unix::fs::symlink(&plain, &plain_link).unwrap();
        assert_eq!(
            backend
                .add_custom_location("gemini-cli", Role::DataRoot, custom_pick(&plain_link))
                .unwrap(),
            LocationChange::Added
        );
    }

    /// The memory-mode notice names the adapter, never a path, and has no
    /// double colon; ignored settings entries end with how to get rid of them.
    #[test]
    fn location_texts_name_adapters_and_the_fix() {
        assert_eq!(
            custom_location_conflict_notice(&["Hermes"]),
            "The data folder overlaps a custom location of Hermes. Remove it from settings.json or set CONVOYLENS_DATA_DIR."
        );
        assert_eq!(
            custom_location_conflict_notice(&["Hermes", "Cline", "Cursor"]),
            "The data folder overlaps custom locations of Hermes, Cline and Cursor. Remove them from settings.json or set CONVOYLENS_DATA_DIR."
        );
        assert!(!custom_location_conflict_notice(&[]).contains(':'));

        let registry = AdapterRegistry::all();
        let mut raw = AgentLocations::default();
        raw.entries.insert(
            "codex".into(),
            vec![AgentLocationEntry {
                path: "/srv/synthetic/codex".into(),
                role: Role::DataRoot,
            }],
        );
        raw.malformed.insert("opencode".into(), 2);
        raw.malformed.insert("unknown-synthetic".into(), 1);
        let validated =
            validate_agent_locations(&raw, &registry, HostOs::Linux, Path::new("/synthetic/home"));
        assert_eq!(validated.warnings.len(), 3, "{:?}", validated.warnings);
        for w in &validated.warnings {
            assert!(
                w.ends_with("; remove it from settings.json")
                    || w.ends_with("; remove them from settings.json"),
                "{w}"
            );
        }
        assert!(validated.warnings.contains(&format!(
            "Settings: custom location for Codex ignored: {REASON_ROLE}; remove it from settings.json"
        )));
    }

    /// Symlink alias: a custom folder may itself be a link, like an environment-variable
    /// location (root policy); its sessions are scanned and the link target is protected
    /// (data folder and export). A link below the location stays refused by the adapter.
    #[cfg(unix)]
    #[test]
    fn symlink_alias_is_admitted_like_env_locations() {
        let dir = tempdir().unwrap();
        let (_home, backend) = custom_backend(dir.path());
        let target = dir.path().join("real-gemini-tmp");
        let chats = target.join("proj-synthetic").join("chats");
        std::fs::create_dir_all(&chats).unwrap();
        std::fs::write(
            chats.join("session-2026-12-10T10-00-aaaaaaaa.json"),
            r#"{
                "sessionId": "custom-alias-1",
                "projectHash": "0000000000000000000000000000000000000000000000000000000000000000",
                "startTime": "2026-12-10T10:00:00Z",
                "lastUpdated": "2026-12-10T10:15:00Z",
                "messages": [
                    {"id": "m1", "timestamp": "2026-12-10T10:00:00Z", "type": "user",
                     "content": "SYNTHETIC"},
                    {"id": "m2", "timestamp": "2026-12-10T10:05:00Z", "type": "gemini",
                     "model": "gemini-synthetic", "content": "SYNTHETIC",
                     "tokens": {"input": 10, "output": 2, "cached": 0, "thoughts": 0, "total": 12}}
                ]
            }"#,
        )
        .unwrap();
        let alias = dir.path().join("alias-gemini-tmp");
        std::os::unix::fs::symlink(&target, &alias).unwrap();

        let change = backend
            .add_custom_location("gemini-cli", Role::DataRoot, custom_pick(&alias))
            .unwrap();
        assert_eq!(change, LocationChange::Added);
        let snap = backend.after_location_change();
        assert!(
            snap.sessions
                .iter()
                .any(|s| s.id.contains("custom-alias-1")),
            "{:?}",
            snap.sessions.iter().map(|s| &s.id).collect::<Vec<_>>()
        );
        let roots = backend.export_forbidden_roots();
        assert!(conflicts_with_monitored_roots(
            &target.join("export.json"),
            &roots
        ));
        assert!(conflicts_with_monitored_roots(
            &alias.join("export.json"),
            &roots
        ));
        // The target is the same place: adding it as well is a duplicate.
        assert_eq!(
            backend
                .add_custom_location("gemini-cli", Role::DataRoot, custom_pick(&target))
                .unwrap(),
            LocationChange::rejected(REASON_DUPLICATE)
        );
    }

    /// SYNTHETIC: a `cache.db` written by a newer ConvoyLens version is never
    /// touched; the run uses an in-memory cache and the view notes say so, without a path.
    #[test]
    fn newer_cache_is_left_unchanged_and_reported() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let data_dir = home.join("Data").join("convoylens");
        std::fs::create_dir_all(&data_dir).unwrap();
        let cache_path = data_dir.join("cache.db");
        drop(MetadataCache::open(Some(&cache_path)));
        // Stamp a newer schema version into the header (`user_version`, offset 60).
        let mut bytes = std::fs::read(&cache_path).unwrap();
        bytes[60..64].copy_from_slice(&999i32.to_be_bytes());
        std::fs::write(&cache_path, &bytes).unwrap();

        let backend = BackendState::new_with_home(Some(home.clone()));
        assert!(backend.data_dir.is_some());
        assert!(!backend.cache.is_persistent());
        let payload = backend.build_payload(&ViewState::default(), true);
        let notice = convoylens_adapters::cache::NOTICE_NEWER_CACHE;
        assert!(
            payload.environment_notes.iter().any(|n| n == notice),
            "{:?}",
            payload.environment_notes
        );
        assert!(!notice.contains(&*home.to_string_lossy()));
        drop(backend);
        assert_eq!(std::fs::read(&cache_path).unwrap(), bytes);
    }

    /// Fail-closed start: a custom location in `settings.json` that contains the data folder
    /// (or lies inside it) switches to memory mode. Nothing is written (settings, cache,
    /// prices), the notice says how to resolve it, and the custom location stays visible.
    #[cfg(unix)]
    #[test]
    fn startup_conflict_with_custom_location_runs_in_memory() {
        for inside in [false, true] {
            let dir = tempdir().unwrap();
            let home = dir.path().join("home");
            let data_dir = home.join("Data").join("convoylens");
            let custom = if inside {
                data_dir.join("sub")
            } else {
                home.join("Data")
            };
            let settings = custom_write_settings(
                &home,
                &format!(
                    r#"{{"compact": true, "agent_locations": {{"gemini-cli": [{{"path": {}, "role": "data_root"}}]}}}}"#,
                    custom_json_path(&custom)
                ),
            );
            let before = std::fs::read(&settings).unwrap();
            let backend = BackendState::new_with_home(Some(home.clone()));
            assert!(backend.data_dir.is_none(), "inside={inside}");
            assert!(backend.settings_path.is_none());
            assert!(!backend.cache.is_persistent());
            assert!(backend.location_conflict);
            let info = backend.custom_locations_info();
            assert!(!info.persistent);
            let notice = info.notice.expect("notice");
            assert_eq!(
                notice,
                "The data folder overlaps a custom location of Gemini CLI. Remove it from settings.json or set CONVOYLENS_DATA_DIR."
            );
            assert!(notice.contains("CONVOYLENS_DATA_DIR"));
            assert!(!notice.contains(&*home.to_string_lossy()));
            assert_eq!(
                custom_listed(&backend, "gemini-cli"),
                vec![custom.to_string_lossy().into_owned()]
            );
            assert!(
                backend.load_settings().compact,
                "loaded settings kept in memory"
            );

            // Saves stay in memory; the file and the data folder are untouched.
            backend.store_settings(&AppSettings::default()).unwrap();
            let payload = backend.build_payload(&ViewState::default(), true);
            assert!(payload.environment_notes.iter().any(|n| n == &notice));
            assert_eq!(payload.custom_locations.notice.as_deref(), Some(&*notice));
            assert_eq!(std::fs::read(&settings).unwrap(), before);
            let mut names: Vec<String> = std::fs::read_dir(&data_dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            assert_eq!(names, vec!["settings.json".to_string()], "inside={inside}");
        }
    }

    /// A hand-edited file through the real start: invalid entries are ignored with name-only
    /// warnings in the payload and doctor, the valid one is used, and the next save writes the
    /// stored list back verbatim (no fallback to defaults, nothing lost).
    #[cfg(unix)]
    #[test]
    fn edited_settings_file_is_validated_at_start() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let valid = dir.path().join("oc-data-synthetic");
        let many: Vec<String> = (0..9)
            .map(|i| {
                format!(
                    r#"{{"path": {}, "role": "data_root"}}"#,
                    custom_json_path(&dir.path().join(format!("CANARY_MANY_{i}")))
                )
            })
            .collect();
        let settings = custom_write_settings(
            &home,
            &format!(
                r#"{{
                "compact": true,
                "agent_locations": {{
                    "opencode": [{{"path": {valid}, "role": "data_root"}},
                                 {{"path": "CANARY_REL/x", "role": "data_root"}},
                                 {{"path": "/srv/CANARY_DOT/../x", "role": "data_root"}},
                                 {{"path": "/srv/CANARY_ROLE", "role": "analytics_file"}},
                                 {{"path": "/srv/CANARY_BAD", "role": "no_such_role"}}],
                    "aider": [{{"path": "/srv/CANARY_AIDER.jsonl", "role": "data_root"}}],
                    "cline": [{many}],
                    "CANARY_UNKNOWN": [{{"path": "/srv/x", "role": "data_root"}}]
                }}
            }}"#,
                valid = custom_json_path(&valid),
                many = many.join(",")
            ),
        );
        let backend = BackendState::new_with_home(Some(home));
        assert!(backend.data_dir.is_some());
        assert_eq!(
            custom_listed(&backend, "opencode"),
            vec![valid.to_string_lossy().into_owned()]
        );
        assert_eq!(
            custom_listed(&backend, "cline").len(),
            MAX_AGENT_LOCATIONS_PER_ADAPTER
        );
        let payload = backend.build_payload(&ViewState::default(), false);
        let warnings = payload.warnings.join("\n");
        assert!(warnings.contains("custom location for OpenCode ignored: not an absolute path"));
        assert!(warnings.contains("custom location for Aider ignored"));
        assert!(warnings.contains("custom location for Cline ignored: at most 8"));
        assert!(warnings.contains("unknown adapter ignored"));
        assert!(
            payload
                .doctor_text
                .contains("custom location for OpenCode ignored")
        );
        for text in [&warnings, &payload.doctor_text] {
            assert!(!text.contains("CANARY"), "{text}");
        }
        // The next save keeps every other field and writes the stored list back verbatim —
        // invalid, unknown and surplus entries stay in the file (ignored with a warning); only
        // `remove_agent_location` removes entries.
        let current = backend.load_settings();
        assert!(current.compact);
        backend.store_settings(&current).unwrap();
        let stored = std::fs::read_to_string(&settings).unwrap();
        assert!(stored.contains("CANARY_REL") && stored.contains("CANARY_UNKNOWN"));
        assert!(stored.contains(&*valid.to_string_lossy()));
        assert_eq!(stored.matches("CANARY_MANY_").count(), 9);
    }

    /// After add/remove the watches are reconciled at once, also while live updates are
    /// paused: the reconcile request and the `Reconcile` signal are set, the new location is a
    /// watch target and the scan already contains it; after removal it is unwatched.
    #[cfg(unix)]
    #[test]
    fn location_change_reconciles_watches_and_rescans_while_paused() {
        let dir = tempdir().unwrap();
        let (_home, backend) = custom_backend(dir.path());
        let (tx, rx) = mpsc::channel::<WatcherSignal>();
        *backend.wake_tx.lock().unwrap() = Some(tx);
        backend.set_live_paused(true);
        let custom = dir.path().join("gemini-watch-synthetic");
        std::fs::create_dir_all(&custom).unwrap();

        let mut rig = MockRig::new();
        let (recursive, non_recursive) = backend.watch_targets();
        rig.manager.reconcile(&recursive, &non_recursive);
        rig.take_calls();

        backend
            .add_custom_location("gemini-cli", Role::DataRoot, custom_pick(&custom))
            .unwrap();
        let snap = backend.after_location_change();
        assert!(backend.reconcile_requested.load(Ordering::SeqCst));
        assert_eq!(rx.try_recv(), Ok(WatcherSignal::Reconcile));
        assert!(
            snap.adapters.iter().any(|a| a.id == "gemini-cli"
                && a.locations
                    .iter()
                    .any(|l| l.origin == convoylens_adapters::Origin::Custom)),
            "the rescan contains the new location"
        );
        let (recursive, non_recursive) = backend.watch_targets();
        assert!(recursive.contains(&custom), "{recursive:?}");
        rig.manager.reconcile(&recursive, &non_recursive);
        assert!(
            rig.take_calls()
                .contains(&(0, Call::Watch(custom.clone(), true)))
        );

        backend
            .remove_custom_location("gemini-cli", &custom.to_string_lossy())
            .unwrap();
        backend.after_location_change();
        let (recursive, non_recursive) = backend.watch_targets();
        assert!(!recursive.contains(&custom));
        rig.manager.reconcile(&recursive, &non_recursive);
        assert_eq!(rig.take_calls(), vec![(0, Call::Unwatch(custom.clone()))]);
    }

    /// Regression tests for custom locations (links, data folder, export). Every home, folder and
    /// file is SYNTHETIC; links are Unix symlinks (exact paths, `cfg(unix)`).
    #[cfg(unix)]
    mod custom_location_regression_tests {
        use super::*;
        use convoylens_adapters::admit::Rejection;
        use convoylens_core::export::validate_export_target;
        use convoylens_core::sources::{PathRef, StoreStatus};
        use std::os::unix::fs::symlink;

        /// One SYNTHETIC Aider analytics event (metadata and counters only).
        const AIDER_EVENT: &str = "{\"event\":\"message_send\",\"session_id\":\"SYNTHETIC_REAL_FILE\",\"properties\":{\"prompt_tokens\":42}}\n";

        fn t3_stores(snap: &CollectionSnapshot) -> Vec<(String, StoreStatus)> {
            snap.adapters
                .iter()
                .find(|a| a.id == "t3-code")
                .map(|a| {
                    a.stores
                        .iter()
                        .map(|s| (s.path.display_local(), s.status.clone()))
                        .collect()
                })
                .unwrap_or_default()
        }

        fn write_settings_json(home: &Path, adapter: &str, entries: &[(PathBuf, &str)]) -> PathBuf {
            let list: Vec<String> = entries
                .iter()
                .map(|(p, role)| {
                    format!(r#"{{"path": {}, "role": "{role}"}}"#, custom_json_path(p))
                })
                .collect();
            custom_write_settings(
                home,
                &format!(
                    r#"{{"compact": true, "agent_locations": {{"{adapter}": [{}]}}}}"#,
                    list.join(", ")
                ),
            )
        }

        /// A picked T3 base whose `userdata` links elsewhere is admitted as a
        /// location, but `userdata` is refused below it: nothing is read, probed or watched
        /// through the link, and the refusal is reported as a store of the location.
        #[test]
        fn linked_userdata_below_a_picked_base_is_refused() {
            let dir = tempdir().unwrap();
            let (home, backend) = custom_backend(dir.path());
            let picked = dir.path().join("picked");
            let outside = dir.path().join("outside");
            std::fs::create_dir_all(&picked).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            // Any database-looking file: a probe through the link would report a store for it.
            std::fs::write(outside.join("state.sqlite"), b"SQLite format 3\0SYNTHETIC").unwrap();
            symlink(&outside, picked.join("userdata")).unwrap();

            assert_eq!(
                backend
                    .add_custom_location("t3-code", Role::DataRoot, custom_pick(&picked))
                    .unwrap(),
                LocationChange::Added
            );
            let snap = backend.after_location_change();
            let shown = PathRef::new(&picked.join("userdata"), &home).display_local();
            let stores = t3_stores(&snap);
            assert!(
                stores.iter().any(|(p, s)| p == &shown
                    && *s
                        == StoreStatus::Rejected {
                            reason: Rejection::SymlinkBelowRoot.reason().to_string()
                        }),
                "{stores:?}"
            );
            assert!(
                !stores
                    .iter()
                    .any(|(p, _)| p.starts_with(&format!("{shown}/"))),
                "{stores:?}"
            );
            let (recursive, non_recursive) = backend.watch_targets();
            for target in recursive.iter().chain(&non_recursive) {
                assert!(
                    !target.starts_with(picked.join("userdata")) && !target.starts_with(&outside),
                    "{target:?}"
                );
            }
            assert_eq!(
                custom_listed(&backend, "t3-code"),
                vec![picked.to_string_lossy().into_owned()]
            );
        }

        /// `pick_agent_location` checks every future root — the derived T3
        /// `userdata` included, resolved — against the data folder with the start's own
        /// function: refused before anything is written. The same file at start → memory mode.
        #[test]
        fn derived_root_into_the_data_dir_is_refused_at_add_and_start() {
            let dir = tempdir().unwrap();
            let (home, backend) = custom_backend(dir.path());
            let data = backend.data_dir.clone().unwrap();
            backend.store_settings(&AppSettings::default()).unwrap();
            let settings = custom_settings_path(&home);
            let before = std::fs::read(&settings).unwrap();
            let another = dir.path().join("another");
            std::fs::create_dir_all(&another).unwrap();
            symlink(&data, another.join("userdata")).unwrap();

            assert_eq!(
                backend
                    .add_custom_location("t3-code", Role::DataRoot, custom_pick(&another))
                    .unwrap(),
                LocationChange::rejected(REASON_DATA_DIR)
            );
            assert_eq!(std::fs::read(&settings).unwrap(), before, "file unchanged");
            assert!(custom_listed(&backend, "t3-code").is_empty());
            let restarted = BackendState::new_with_home(Some(home.clone()));
            assert!(restarted.data_dir.is_some(), "still persistent");

            // The start runs the same check (step 3 of the start): the entry written by hand → memory mode.
            write_settings_json(&home, "t3-code", &[(another.clone(), "data_root")]);
            let started = BackendState::new_with_home(Some(home));
            assert!(started.location_conflict && started.data_dir.is_none());
        }

        /// In memory mode (custom location inside the data folder) the known data folder
        /// stays export-protected: neither `settings.json` nor a new file in it.
        #[test]
        fn memory_mode_keeps_the_data_dir_export_protected() {
            let dir = tempdir().unwrap();
            let home = dir.path().join("home");
            let data = home.join("Data").join("convoylens");
            let child = data.join("child");
            std::fs::create_dir_all(&child).unwrap();
            let settings = write_settings_json(&home, "grok", &[(child.clone(), "agent_root")]);
            let backend = BackendState::new_with_home(Some(home));
            assert!(backend.location_conflict && backend.data_dir.is_none());
            assert_eq!(backend.known_data_dir.as_deref(), Some(data.as_path()));

            let roots = backend.export_forbidden_roots();
            assert!(validate_export_target(&settings, &roots).is_err());
            let dest = data.join("synthetic-export.json");
            assert!(
                backend
                    .export_to(&dest, &ViewState::default(), ExportFormat::Json, false)
                    .is_err()
            );
            assert!(!dest.exists());
            assert!(validate_export_target(&child.join("x.json"), &roots).is_err());
            // Control: an unrelated folder is fine.
            let ok = dir.path().join("exports").join("synthetic.json");
            std::fs::create_dir_all(ok.parent().unwrap()).unwrap();
            assert_eq!(
                backend.export_to(&ok, &ViewState::default(), ExportFormat::Json, false),
                Ok(0)
            );
        }

        /// After the dialog the export holds the settings lock from building its refusal
        /// list until the file is written; an add that would make the target a monitored
        /// location waits for it, and every later export into it is refused.
        #[test]
        fn export_holds_the_settings_lock_until_written() {
            let dir = tempdir().unwrap();
            let (_home, backend) = custom_backend(dir.path());
            let selection = dir.path().join("export-later-agent");
            std::fs::create_dir_all(&selection).unwrap();
            let dest = selection.join("SYNTHETIC-output.json");
            backend.refresh_snapshot();
            let backend = Arc::new(backend);

            let (ready_tx, ready_rx) = mpsc::channel::<()>();
            let (go_tx, go_rx) = mpsc::channel::<()>();
            let exporter = {
                let backend = Arc::clone(&backend);
                let dest = dest.clone();
                std::thread::spawn(move || {
                    backend.export_to_with(
                        &dest,
                        &ViewState::default(),
                        ExportFormat::Json,
                        false,
                        move || {
                            ready_tx.send(()).unwrap();
                            go_rx.recv().unwrap();
                        },
                    )
                })
            };
            ready_rx.recv().unwrap();
            let (done_tx, done_rx) = mpsc::channel::<()>();
            let adder = {
                let backend = Arc::clone(&backend);
                let selection = selection.clone();
                std::thread::spawn(move || {
                    let change = backend
                        .add_custom_location("grok", Role::AgentRoot, custom_pick(&selection))
                        .unwrap();
                    done_tx.send(()).unwrap();
                    change
                })
            };
            assert!(
                done_rx.recv_timeout(Duration::from_millis(400)).is_err(),
                "the add overtook an export that holds its refusal list"
            );
            go_tx.send(()).unwrap();
            assert_eq!(exporter.join().unwrap(), Ok(0));
            assert_eq!(adder.join().unwrap(), LocationChange::Added);
            // From now on the folder is a monitored location.
            let again = selection.join("again.json");
            assert!(
                backend
                    .export_to(&again, &ViewState::default(), ExportFormat::Json, false)
                    .is_err()
            );
            assert!(!again.exists());
        }

        /// A refused default candidate (the default Aider log is a link) never blocks
        /// picking the real file; an admitted default still does.
        #[test]
        fn refused_default_alias_never_blocks_a_pick() {
            let dir = tempdir().unwrap();
            let (home, backend) = custom_backend(dir.path());
            let valid = dir.path().join("CANARY_PATH").join("file.jsonl");
            std::fs::create_dir_all(valid.parent().unwrap()).unwrap();
            std::fs::write(&valid, AIDER_EVENT).unwrap();
            symlink(&valid, home.join(".aider.analytics.jsonl")).unwrap();
            assert!(backend.refresh_snapshot().sessions.is_empty());
            assert_eq!(
                backend
                    .add_custom_location("aider", Role::AnalyticsFile, custom_pick(&valid))
                    .unwrap(),
                LocationChange::Added
            );
            let snap = backend.after_location_change();
            assert!(
                snap.sessions
                    .iter()
                    .any(|s| s.id.contains("SYNTHETIC_REAL_FILE")),
                "{:?}",
                snap.sessions.iter().map(|s| &s.id).collect::<Vec<_>>()
            );

            // Control: an admitted default (a regular file) is a duplicate.
            let dir2 = tempdir().unwrap();
            let (home2, backend2) = custom_backend(dir2.path());
            let default_log = home2.join(".aider.analytics.jsonl");
            std::fs::write(&default_log, AIDER_EVENT).unwrap();
            let alias = dir2.path().join("alias.jsonl");
            symlink(&default_log, &alias).unwrap();
            // The alias itself is refused (a single file must not be a link) …
            assert!(matches!(
                backend2
                    .add_custom_location("aider", Role::AnalyticsFile, custom_pick(&alias))
                    .unwrap(),
                LocationChange::Rejected { .. }
            ));
            // … and the default file itself is a duplicate of the admitted default.
            assert_eq!(
                backend2
                    .add_custom_location("aider", Role::AnalyticsFile, custom_pick(&default_log))
                    .unwrap(),
                LocationChange::rejected(REASON_DUPLICATE)
            );
        }

        /// Loading runs the pick's full check (including the file type); the limit counts
        /// only valid entries; ignored entries are reported by adapter name and reason only and
        /// stay in `settings.json` through every ordinary save; only remove takes them out.
        #[test]
        fn full_check_at_load_and_no_silent_removal() {
            let dir = tempdir().unwrap();
            let home = dir.path().join("home");
            let valid = dir.path().join("CANARY_PATH").join("file.jsonl");
            std::fs::create_dir_all(valid.parent().unwrap()).unwrap();
            std::fs::write(&valid, AIDER_EVENT).unwrap();
            let missing = dir.path().join("CANARY_MISSING").join("later.jsonl");
            let mut entries: Vec<(PathBuf, &str)> = (0..8)
                .map(|i| {
                    let p = dir.path().join(format!("CANARY_BAD{i}.txt"));
                    std::fs::write(&p, "SYNTHETIC").unwrap();
                    (p, "analytics_file")
                })
                .collect();
            entries.push((valid.clone(), "analytics_file"));
            entries.push((missing.clone(), "analytics_file"));
            let settings = write_settings_json(&home, "aider", &entries);

            let backend = BackendState::new_with_home(Some(home.clone()));
            assert!(backend.data_dir.is_some());
            assert_eq!(
                custom_listed(&backend, "aider"),
                vec![
                    valid.to_string_lossy().into_owned(),
                    missing.to_string_lossy().into_owned()
                ]
            );
            let text = backend.location_warnings.join("\n");
            assert_eq!(
                text.matches("custom location for Aider ignored: unexpected file type")
                    .count(),
                8,
                "{text}"
            );
            assert!(!text.contains("CANARY"), "{text}");
            let snap = backend.refresh_snapshot();
            assert!(
                snap.sessions
                    .iter()
                    .any(|s| s.id.contains("SYNTHETIC_REAL_FILE")),
                "the valid file is read"
            );
            let payload = backend.build_payload(&ViewState::default(), false);
            for text in [payload.warnings.join("\n"), payload.doctor_text.clone()] {
                assert!(!text.contains("CANARY"), "{text}");
            }

            // An ordinary save writes the stored list back verbatim.
            backend.store_settings(&backend.load_settings()).unwrap();
            let stored = std::fs::read_to_string(&settings).unwrap();
            for (path, _) in &entries {
                assert!(stored.contains(&*path.to_string_lossy()), "{stored}");
            }
            // Remove is the only way out, also for an ignored entry.
            let bad0 = entries[0].0.to_string_lossy().into_owned();
            assert_eq!(
                backend.remove_custom_location("aider", &bad0).unwrap(),
                LocationChange::Removed
            );
            let stored = std::fs::read_to_string(&settings).unwrap();
            assert!(!stored.contains(&bad0));
            assert_eq!(stored.matches("CANARY_BAD").count(), 7);
            assert!(stored.contains(&*valid.to_string_lossy()));

            // A hand-edited value that is not a list is never overwritten by an add.
            let home2 = dir.path().join("home2");
            let settings2 = custom_write_settings(
                &home2,
                &format!(
                    r#"{{"agent_locations": {{"aider": {{"path": {}, "role": "analytics_file"}}}}}}"#,
                    custom_json_path(&valid)
                ),
            );
            let before = std::fs::read(&settings2).unwrap();
            let backend2 = BackendState::new_with_home(Some(home2));
            assert_eq!(
                backend2
                    .add_custom_location("aider", Role::AnalyticsFile, custom_pick(&valid))
                    .unwrap(),
                LocationChange::rejected(convoylens_core::settings::REASON_LOCATIONS_NOT_EDITABLE)
            );
            backend2.store_settings(&backend2.load_settings()).unwrap();
            let after = std::fs::read_to_string(&settings2).unwrap();
            assert!(after.contains(&*valid.to_string_lossy()), "{after}");
            assert!(
                !after.contains("\"aider\": ["),
                "still the hand-edited object: {after}"
            );
            assert!(!before.is_empty());
        }

        /// The same T3 base twice — directly or through a link — is one location
        /// (bases compared by their comparison key, not base against `base/userdata`).
        #[test]
        fn same_t3_base_twice_is_a_duplicate() {
            let dir = tempdir().unwrap();
            let (home, backend) = custom_backend(dir.path());
            let base = dir.path().join("plain-t3");
            std::fs::create_dir_all(base.join("userdata")).unwrap();
            let alias = dir.path().join("plain-t3-alias");
            symlink(&base, &alias).unwrap();
            assert_eq!(
                backend
                    .add_custom_location("t3-code", Role::DataRoot, custom_pick(&base))
                    .unwrap(),
                LocationChange::Added
            );
            for again in [&base, &alias] {
                assert_eq!(
                    backend
                        .add_custom_location("t3-code", Role::DataRoot, custom_pick(again))
                        .unwrap(),
                    LocationChange::rejected(REASON_DUPLICATE),
                    "{}",
                    again.display()
                );
            }
            assert_eq!(custom_listed(&backend, "t3-code").len(), 1);
            let restarted = BackendState::new_with_home(Some(home));
            assert_eq!(custom_listed(&restarted, "t3-code").len(), 1);
        }
    }
}
