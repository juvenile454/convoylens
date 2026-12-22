//! Read-only parallel adapter for Claude Code project JSONL logs, subagent metadata,
//! and live process registries.
//!
//! **Locations.** The default `~/.claude` (on Windows `%USERPROFILE%\.claude`,
//! i.e. the same path below the home), when set, `CLAUDE_CONFIG_DIR`, and user-chosen custom
//! locations (`Role::AgentRoot`, read exactly like the variable's folder; all
//! additive: nothing hides the default). Every location may hold `projects/` (transcripts;
//! every subfolder is scanned, because `CLAUDE_CODE_PROJECT_DIR_NAME` can rename project
//! folders) and `sessions/`
//! (process registry; file name and fields are undocumented, so every field is used
//! defensively). A missing folder is not an error. A location reached twice (variable pointing
//! at the default, alias) is read once, and with several locations every file is parsed at most
//! once. Public session IDs do not depend on the location.
//!
//! **Store status.** `projects/` of each location is one store
//! (`claude-code jsonl`); it is `UnknownFormat` only when no file holds a recognizable line.
//! The registry is its own store: unreadable or unknown, it only removes live status
//! ("live status unavailable"); transcript sessions stay visible.
//!
//! **Liveness.** A registry entry is dropped only when the recorded process start provably
//! differs from the running process (`StartTimeMatch::Mismatch`), or — when the start time is
//! not verifiable — when the entry's own timestamps predate the process start (PID reuse).
//! This is a heuristic, not a proof of identity.
//!
//! Strictly omits `last-prompt` records, message text content, `~/.claude/sessions/*.key`,
//! `peerToken`, and `messagingSocketPath`.

use crate::admit::{EntryKind, PhysicalDedup, Rejection, admit_dir, list_dir, walk_files};
use crate::common::{
    Adapter, AdapterOutput, CollectContext, Presence, RawTimestamp, add_bucket, bucket_list,
    checked_record_cache, conservative_status, contains_bytes, file_mtime_epoch,
    parse_raw_timestamp, read_json_typed, read_jsonl_incremental, unknown_format_warning,
};
use crate::liveness::{
    StartTimeMatch, exec_name_matches, inspect_pid, predates_process_start, start_epoch_secs,
    start_time_matches,
};
use crate::locations::{HostOs, LocationCandidate, Origin, Role, ScanEnv};
use convoylens_core::model::{
    CostScope, ModelUsage, Relation, Session, Status, TASK_LABEL_MAX, prefixed_id,
};
use convoylens_core::sources::{StoreReport, StoreStatus};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

const SOURCE: &str = "Claude Code";
const ADAPTER_ID: &str = "claude-code";
const DEFAULT_PROFILE: &str = "default";
const MAX_META_BYTES: u64 = 1024 * 1024;
const MAX_REGISTRY_BYTES: u64 = 256 * 1024;
/// Allowlisted variable naming the Claude Code configuration directory.
const ENV_CONFIG_DIR: &str = "CLAUDE_CONFIG_DIR";
/// Store format of `projects/`.
const TRANSCRIPT_FORMAT: &str = "claude-code jsonl";
const TRANSCRIPT_EXPECTED: &str = "Claude Code JSONL transcripts";
/// Store format of the process registry `sessions/`.
const REGISTRY_FORMAT: &str = "claude-code session registry";
const REGISTRY_EXPECTED: &str = "Claude Code process registry files <pid>.json";
const REGISTRY_NOTE: &str = "live status unavailable";
/// Line types Claude Code is known to write (local observation; the format is internal).
const KNOWN_LINE_TYPES: [&str; 13] = [
    "assistant",
    "user",
    "system",
    "summary",
    "cost-state",
    "custom-title",
    "agent-name",
    "ai-title",
    "last-prompt",
    "progress",
    "file-history-snapshot",
    "queue-operation",
    "attachment",
];

pub struct ClaudeAdapter;

impl ClaudeAdapter {
    /// Location candidates in priority order: the default `~/.claude` first,
    /// then `CLAUDE_CONFIG_DIR`, then user-chosen locations (`Role::AgentRoot`), both
    /// validated by `ScanEnv`. A custom location is a configuration folder exactly like
    /// the variable's: same layout (`projects/`, `sessions/`), admission and deduplication. A
    /// candidate naming an earlier one lexically is dropped here; physical aliases are skipped
    /// in `collect`.
    fn roots(env: &ScanEnv) -> Vec<LocationCandidate> {
        let mut roots = vec![LocationCandidate::at_default(
            env.home().join(".claude"),
            Role::AgentRoot,
        )];
        let extra = env
            .env_candidate(ENV_CONFIG_DIR, Role::AgentRoot)
            .into_iter()
            .chain(
                env.custom_candidates(ADAPTER_ID)
                    .into_iter()
                    .filter(|c| c.role == Role::AgentRoot),
            );
        for candidate in extra {
            if !roots.iter().any(|r| r.path == candidate.path) {
                roots.push(candidate);
            }
        }
        roots
    }
}

impl Adapter for ClaudeAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        SOURCE
    }

    fn accent_color(&self) -> &'static str {
        "#e8875a"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        Self::roots(env)
    }

    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        for root in Self::roots(env).into_iter().map(|c| c.path) {
            for sub in ["projects", "sessions"] {
                let dir = root.join(sub);
                if dir.is_dir() {
                    roots.push(dir);
                }
            }
        }
        roots
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        // Any entry named `projects`/`sessions` (also a link or a file) is an indicator, so a
        // refused folder is reported as a store status instead of silently counting as absent.
        let present = |p: PathBuf| std::fs::symlink_metadata(p).is_ok();
        for candidate in Self::roots(env) {
            let root = &candidate.path;
            if present(root.join("projects")) || present(root.join("sessions")) {
                // The registry redacts the home and external locations in details.
                let detail = match candidate.origin {
                    Origin::Default => "~/.claude".to_string(),
                    _ => root.to_string_lossy().into_owned(),
                };
                return Presence::indicators(Some(detail));
            }
        }
        Presence::Absent
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let mut warnings = Vec::new();

        // A location reached twice (variable naming the default through an alias,
        // root symlink) is read once, and every transcript file is parsed at most once per run
        // (also a hard link under another name in the same location).
        let mut root_dedup = PhysicalDedup::default();
        let roots: Vec<LocationCandidate> = Self::roots(ctx.env)
            .into_iter()
            .filter(|c| c.path.is_dir() && root_dedup.first_visit(&c.path))
            .collect();
        let mut file_dedup = Some(PhysicalDedup::default());
        let mut scans: Vec<RootScan> = roots
            .into_iter()
            .map(|c| scan_root(c, ctx.home, file_dedup.as_mut(), &mut warnings))
            .collect();

        let mut metas: HashMap<String, RawSubagentMeta> = HashMap::new();
        for scan in &mut scans {
            for mp in &scan.meta_files {
                if let Some(name) = mp.file_name().and_then(|s| s.to_str())
                    && let Some(sid) = name.strip_suffix(".meta.json")
                {
                    match read_json_typed::<RawSubagentMeta>(&scan.root, mp, MAX_META_BYTES) {
                        Ok(meta) => {
                            scan.tally.metas_ok += 1;
                            metas.entry(sid.to_string()).or_insert(meta);
                        }
                        Err(e) => {
                            scan.tally.metas_bad += 1;
                            warnings.push(format!(
                                "Claude Code subagent metadata unreadable ({}): {e}",
                                mp.display()
                            ));
                        }
                    }
                }
            }
        }

        let mut registry: HashMap<String, RegistryEntry> = HashMap::new();
        for scan in &mut scans {
            let (live, store) = live_registry(&scan.root, &scan.origin, ctx.home, &mut warnings);
            scan.registry_store = store;
            for (sid, entry) in live {
                registry.entry(sid).or_insert(entry);
            }
        }

        let mut known_agents: HashSet<String> = metas.keys().cloned().collect();
        for f in scans.iter().flat_map(|s| &s.jsonl_files) {
            if parent_from_path(f).is_some()
                && let Some(stem) = f.file_stem().and_then(|s| s.to_str())
            {
                known_agents.insert(stem.to_string());
            }
        }

        // Parallel streaming JSONL parsing across all CPU cores!
        let jobs: Vec<(usize, &Path, &PathBuf)> = scans
            .iter()
            .enumerate()
            .flat_map(|(i, s)| s.jsonl_files.iter().map(move |p| (i, s.root.as_path(), p)))
            .collect();
        let parsed: Vec<(usize, PathBuf, ClaudeFileState, usize, Option<String>)> = jobs
            .par_iter()
            .map(|&(i, root, path)| {
                let res = read_jsonl_incremental(
                    "claude-code",
                    root,
                    path,
                    ctx.cache,
                    ClaudeFileState::default,
                    claude_line_filter,
                    consume_claude_line,
                );
                (i, path.clone(), res.state, res.malformed, res.io_warning)
            })
            .collect();

        // The status of each `projects/` store comes from line counters kept in
        // the (cached) file state, never from the cold-run `malformed` count alone.
        for (i, _, state, _, io_warn) in &parsed {
            let tally = &mut scans[*i].tally;
            tally.recognized_lines += state.lines.recognized;
            tally.unknown_lines += state.lines.unrecognized + state.lines.malformed;
            if io_warn.is_some() {
                tally.io_errors += 1;
            }
        }
        let mut stores = Vec::new();
        for scan in &mut scans {
            scan.finish_projects_store(ctx.home, &mut warnings);
            stores.extend(scan.projects_store.take());
            stores.extend(scan.registry_store.take());
        }

        let mut rows: HashMap<String, Session> = HashMap::new();

        for (i, path, state, malformed, io_warn) in parsed {
            let read_failed = io_warn.is_some();
            if let Some(w) = io_warn {
                warnings.push(format!("Claude Code {w}"));
            }
            // An unknown store reports exactly one warning and none of its rows.
            if scans[i].unknown_format {
                continue;
            }
            if malformed > 0 {
                warnings.push(format!(
                    "Claude Code skipped {malformed} malformed/partial record(s): {}",
                    path.display()
                ));
            }
            // Only confirmed records become sessions: a file without any
            // recognized line of its own (unknown lines only, or only `last-prompt` records)
            // yields no row; an empty one only if it was actually read.
            if !state.lines.confirms_a_session(read_failed) {
                continue;
            }
            let parent_id = parent_from_path(&path);
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let session_id = if parent_id.is_some() {
                stem
            } else {
                state.session_id.clone().unwrap_or(stem)
            };
            if session_id.is_empty() {
                warnings.push(format!("Claude Code session has no ID: {}", path.display()));
                continue;
            }

            let mut row = Session::new(
                prefixed_id(SOURCE, DEFAULT_PROFILE, &session_id),
                SOURCE,
                DEFAULT_PROFILE,
                path.to_string_lossy(),
            );
            row.parent_id = parent_id
                .as_deref()
                .filter(|p| *p != session_id)
                .map(|p| prefixed_id(SOURCE, DEFAULT_PROFILE, p));
            row.title = state
                .custom_title
                .clone()
                .or_else(|| state.title.clone())
                .or_else(|| state.agent_name.clone());
            row.agent_name = state.agent_name.clone();
            row.model = state.model.clone();

            let modified = file_mtime_epoch(&path);
            row.updated_at = match (state.updated_at, modified) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };

            let model_usage = build_model_usage(&state);
            let dropped = dropped_cache_records(&state);
            if dropped > 0 {
                warnings.push(format!(
                    "Claude Code: cache counters of {dropped} usage record(s) not covered by \
                     their input were dropped: {}",
                    path.display()
                ));
            }
            if !model_usage.is_empty() {
                // Optional counters stay `None` unless some request reported them.
                let sum = |get: fn(&ModelUsage) -> Option<u64>| {
                    model_usage.iter().map(get).fold(None, add_known)
                };
                row.input_tokens = sum(|m| m.input_tokens);
                row.output_tokens = sum(|m| m.output_tokens);
                row.cache_read_tokens = sum(|m| m.cache_read_tokens);
                row.cache_write_tokens = sum(|m| m.cache_write_tokens);
                if model_usage.len() > 1 {
                    row.mixed_model = true;
                }
                row.model_usage = Some(model_usage);
            }

            let mut buckets = BTreeMap::new();
            for req in state.requests.values() {
                add_bucket(&mut buckets, req.first_at, req.usage.total_tokens);
            }
            row.usage_buckets = bucket_list(&buckets);

            row.cwd = state.cwd.clone();
            row.git_branch = state.git_branch.clone();
            row.channel = state.channel.clone();
            row.permission_mode = state.permission_mode.clone();
            row.client_version = state.client_version.clone();
            row.reasoning_effort = state.reasoning_effort.clone();
            row.started_at = state.started_at;
            row.compaction_count = Some(state.compactions);

            if let Some(ref cs) = state.cost_state {
                if let Some(total) = cs.total_cost_usd.filter(|&c| c.is_finite() && c >= 0.0) {
                    row.cost_usd = Some(total);
                    row.cost_kind = Some("client_estimate".to_string());
                    row.cost_scope = Some(CostScope::Tree);
                }
                if let Some(ms) = cs
                    .total_api_duration_ms
                    .filter(|&m| m.is_finite() && m >= 0.0)
                {
                    row.api_seconds = Some(ms / 1000.0);
                }
                if let Some(ms) = cs
                    .total_tool_duration_ms
                    .filter(|&m| m.is_finite() && m >= 0.0)
                {
                    row.tool_seconds = Some(ms / 1000.0);
                }
                row.lines_added = cs.total_lines_added;
                row.lines_removed = cs.total_lines_removed;
            }

            if let Some(ref last) = state.last_request {
                row.context_tokens = Some(last.total_tokens);
            }

            let (st, ev) = conservative_status(row.updated_at, ctx.now, false, state.completed);
            row.status = st;
            row.evidence = ev;

            if parent_id.is_some() {
                apply_subagent_meta(&mut row, metas.get(&session_id), &known_agents);
            } else {
                apply_live(&mut row, registry.get(&session_id));
            }

            let replace = rows
                .get(&session_id)
                .is_none_or(|e| row.updated_at.unwrap_or(0.0) >= e.updated_at.unwrap_or(0.0));
            if replace {
                rows.insert(session_id, row);
            }
        }

        // Subagent meta.json entries whose transcript was compacted/deleted. Only metadata that
        // was read is a confirmed record; an unknown store shows none of its rows.
        for mp in scans
            .iter()
            .filter(|s| !s.unknown_format)
            .flat_map(|s| &s.meta_files)
        {
            let Some(name) = mp.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(sid) = name.strip_suffix(".meta.json") else {
                continue;
            };
            if sid.is_empty() || rows.contains_key(sid) || !metas.contains_key(sid) {
                continue;
            }
            let modified = file_mtime_epoch(mp);
            let mut row = Session::new(
                prefixed_id(SOURCE, DEFAULT_PROFILE, sid),
                SOURCE,
                DEFAULT_PROFILE,
                mp.to_string_lossy(),
            );
            row.parent_id = parent_from_path(mp)
                .as_deref()
                .filter(|p| *p != sid)
                .map(|p| prefixed_id(SOURCE, DEFAULT_PROFILE, p));
            row.updated_at = modified;
            let (st, ev) = conservative_status(modified, ctx.now, false, false);
            row.status = st;
            row.evidence =
                format!("{ev}; explicit Claude Code subagent metadata only; token totals unknown");
            apply_subagent_meta(&mut row, metas.get(sid), &known_agents);
            rows.insert(sid.to_string(), row);
        }

        // Live process registry sessions without transcripts yet
        for (sid, entry) in registry {
            if rows.contains_key(&sid) {
                continue;
            }
            let mut row = Session::new(
                prefixed_id(SOURCE, DEFAULT_PROFILE, &sid),
                SOURCE,
                DEFAULT_PROFILE,
                entry.file.to_string_lossy(),
            );
            row.updated_at = entry.updated_s;
            row.status = Status::Unknown;
            row.channel = entry.entrypoint.clone();
            row.cwd = entry.cwd.clone();
            apply_live(&mut row, Some(&entry));
            row.evidence
                .push_str("; process registry only, no transcript yet");
            rows.insert(sid, row);
        }

        let mut sessions: Vec<Session> = rows.into_values().collect();
        sessions.sort_by(|a, b| {
            b.updated_at
                .unwrap_or(0.0)
                .total_cmp(&a.updated_at.unwrap_or(0.0))
        });

        AdapterOutput {
            sessions,
            warnings,
            stores,
        }
    }
}

/// Line and file counters of one `projects/` store.
#[derive(Default)]
struct StoreTally {
    recognized_lines: u64,
    unknown_lines: u64,
    io_errors: usize,
    metas_ok: usize,
    metas_bad: usize,
}

/// One admitted location (`~/.claude` or `CLAUDE_CONFIG_DIR`) and what was found in it.
struct RootScan {
    root: PathBuf,
    origin: Origin,
    /// The admitted `projects/` folder, if present.
    projects: Option<PathBuf>,
    jsonl_files: Vec<PathBuf>,
    meta_files: Vec<PathBuf>,
    tally: StoreTally,
    /// `true` once `projects/` was found to hold no recognizable line at all.
    unknown_format: bool,
    projects_store: Option<StoreReport>,
    registry_store: Option<StoreReport>,
}

impl RootScan {
    /// Decide the status of `projects/` from the tally. `UnknownFormat` only when
    /// no file has a recognizable line (transcript format is internal to Claude Code); it then
    /// emits exactly one warning.
    fn finish_projects_store(&mut self, home: &Path, warnings: &mut Vec<String>) {
        let Some(projects) = self.projects.as_deref() else {
            return;
        };
        let t = &self.tally;
        let status = if t.recognized_lines > 0 || t.metas_ok > 0 {
            StoreStatus::Recognized {
                format: TRANSCRIPT_FORMAT.to_string(),
            }
        } else if t.unknown_lines > 0 || t.metas_bad > 0 {
            StoreStatus::UnknownFormat {
                expected: TRANSCRIPT_EXPECTED.to_string(),
            }
        } else if t.io_errors > 0 {
            StoreStatus::Unreadable {
                detail: "transcripts could not be read".to_string(),
            }
        } else {
            StoreStatus::RecognizedEmpty {
                format: TRANSCRIPT_FORMAT.to_string(),
            }
        };
        let store = StoreReport::new(projects, home, self.origin.clone(), status);
        if matches!(store.status, StoreStatus::UnknownFormat { .. }) {
            self.unknown_format = true;
            warnings.push(unknown_format_warning(SOURCE, &store, TRANSCRIPT_EXPECTED));
        }
        self.projects_store = Some(store);
    }
}

/// Admit `projects/` of one location and list its transcript and subagent metadata files.
/// A missing folder is not an error; a refused one is reported as a `Rejected` store.
fn scan_root(
    candidate: LocationCandidate,
    home: &Path,
    mut file_dedup: Option<&mut PhysicalDedup>,
    warnings: &mut Vec<String>,
) -> RootScan {
    let root = candidate.path;
    let mut scan = RootScan {
        root: root.clone(),
        origin: candidate.origin,
        projects: None,
        jsonl_files: Vec::new(),
        meta_files: Vec::new(),
        tally: StoreTally::default(),
        unknown_format: false,
        projects_store: None,
        registry_store: None,
    };
    let projects = root.join("projects");
    match admit_dir(&root, &projects) {
        Ok(()) => {}
        Err(Rejection::Missing) => return scan,
        Err(rejection) => {
            warnings.push(format!(
                "Claude Code transcript folder not read ({rejection}): {}",
                projects.display()
            ));
            scan.projects_store = Some(StoreReport::new(
                &projects,
                home,
                scan.origin.clone(),
                StoreStatus::Rejected {
                    reason: rejection.reason().to_string(),
                },
            ));
            return scan;
        }
    }
    for p in walk_files(&root, &projects, None) {
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let is_jsonl = name.ends_with(".jsonl");
        let is_meta = name.ends_with(".meta.json")
            && p.parent()
                .and_then(|d| d.file_name())
                .and_then(|s| s.to_str())
                == Some("subagents");
        if !(is_jsonl || is_meta) {
            continue;
        }
        if let Some(dedup) = file_dedup.as_deref_mut()
            && !dedup.first_visit(&p)
        {
            continue;
        }
        if is_jsonl {
            scan.jsonl_files.push(p);
        } else {
            scan.meta_files.push(p);
        }
    }
    scan.projects = Some(projects);
    scan
}

// Strict allowlist struct for subagent `.meta.json` — omits `peerToken`, `messagingSocketPath`, etc.
#[derive(Deserialize)]
struct RawSubagentMeta {
    #[serde(rename = "agentType", default)]
    agent_type: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    finished: Option<bool>,
    #[serde(rename = "parentAgentId", default)]
    parent_agent_id: Option<String>,
}

// Strict allowlist struct for `~/.claude/sessions/<pid>.json` — omits `peerToken`, `messagingSocketPath`, keys.
// File name and every field are undocumented (local observation only): all are optional.
#[derive(Deserialize)]
struct RawSessionRegistry {
    #[serde(default)]
    pid: Option<u64>,
    #[serde(rename = "sessionId", default)]
    session_id: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(rename = "procStart", default)]
    proc_start: Option<RawProcStart>,
    #[serde(rename = "startedAt", default)]
    started_at: Option<RawTimestamp>,
    #[serde(rename = "updatedAt", default)]
    updated_at: Option<RawTimestamp>,
    #[serde(default)]
    entrypoint: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawProcStart {
    Str(String),
    Num(u64),
    Float(f64),
    Other(serde::de::IgnoredAny),
}

impl RawProcStart {
    /// The recorded start as text for [`start_time_matches`] (Linux: clock ticks; macOS:
    /// `ps -o lstart=` text per local observation of Claude Code 2.1.319; numbers as seconds or
    /// milliseconds). `None` when absent or of an unexpected JSON type.
    fn as_key(&self) -> Option<String> {
        match self {
            Self::Str(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            Self::Num(n) => Some(n.to_string()),
            Self::Float(f) if f.is_finite() && *f >= 0.0 => Some(f.to_string()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClaudeUsage {
    input_tokens: u64,
    output_tokens: u64,
    /// `None` when the record does not report the counter (never invented as 0).
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    total_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClaudeRequest {
    model: Option<String>,
    usage: ClaudeUsage,
    first_at: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ClaudeCostState {
    total_cost_usd: Option<f64>,
    total_api_duration_ms: Option<f64>,
    total_tool_duration_ms: Option<f64>,
    total_lines_added: Option<u64>,
    total_lines_removed: Option<u64>,
}

/// Numeric line counters of one transcript file (store status). Kept in the cached
/// state so a warm run (cache hit, `malformed == 0`) reports the same status as a cold run.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
struct ClaudeLineStats {
    /// JSON lines with a known `type` or a session ID.
    recognized: u64,
    /// JSON lines without either (skipped silently; the format is internal and changes).
    unrecognized: u64,
    /// Lines that are not JSON objects.
    malformed: u64,
    /// Recognized `last-prompt` lines (their content is never read). Counted so that a file
    /// holding nothing else yields no session row. No `serde(default)`: cache
    /// entries without it (and with the former 0-for-missing cache counters)
    /// fail to deserialize and are re-parsed.
    last_prompt: u64,
}

impl ClaudeLineStats {
    /// The file holds at least one confirmed record of its own (a recognized line other than
    /// `last-prompt`), or was read and holds no line at all (a transcript just created).
    fn confirms_a_session(&self, read_failed: bool) -> bool {
        self.recognized > self.last_prompt
            || (!read_failed && self.recognized + self.unrecognized + self.malformed == 0)
    }
}

// `lines` deliberately has no `#[serde(default)]`: cache entries written before it existed fail
// to deserialize and are re-parsed instead of reporting a wrong store status.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ClaudeFileState {
    lines: ClaudeLineStats,
    session_id: Option<String>,
    title: Option<String>,
    custom_title: Option<String>,
    agent_name: Option<String>,
    updated_at: Option<f64>,
    started_at: Option<f64>,
    model: Option<String>,
    requests: HashMap<String, ClaudeRequest>,
    #[serde(default)]
    anon_req_seq: u64,
    last_request: Option<ClaudeUsage>,
    cost_state: Option<ClaudeCostState>,
    cwd: Option<String>,
    git_branch: Option<String>,
    channel: Option<String>,
    permission_mode: Option<String>,
    client_version: Option<String>,
    #[serde(default)]
    reasoning_effort: Option<String>,
    compactions: u64,
    completed: bool,
}

/// Fast byte pre-filter: skips pure progress/snapshot/queue noise while NEVER dropping any line
/// containing `"usage"`, `"cost-state"`, or `"effort"`. Forbidden `"last-prompt"` records are
/// discarded after typed allowlist deserialization (which physically omits `lastPrompt`).
fn claude_line_filter(line: &[u8]) -> bool {
    if contains_bytes(line, b"\"usage\"")
        || contains_bytes(line, b"\"cost-state\"")
        || contains_bytes(line, b"\"effort\"")
    {
        return true;
    }
    if contains_bytes(line, b"\"type\":\"progress\"")
        || contains_bytes(line, b"\"type\":\"file-history-snapshot\"")
        || contains_bytes(line, b"\"type\":\"queue-operation\"")
    {
        return false;
    }
    true
}

/// Extract a top-level `"timestamp":"..."` value in O(small) bytes without JSON-parsing
/// multi-megabyte `tool_result` bodies inside `"type":"user"` lines.
fn fast_extract_timestamp(line: &[u8]) -> Option<f64> {
    const KEY: &[u8] = b"\"timestamp\":\"";
    // Timestamp is typically near the start or end; check a 1KB prefix and 1KB suffix first.
    let windows: [&[u8]; 2] = if line.len() > 2048 {
        [&line[..1024], &line[line.len() - 1024..]]
    } else {
        [line, &[]]
    };
    for slice in windows {
        if let Some(pos) = find_subslice(slice, KEY) {
            let rest = &slice[pos + KEY.len()..];
            if let Some(end) = memchr::memchr(b'"', rest)
                && let Ok(ts_str) = std::str::from_utf8(&rest[..end])
                && let Some(ep) = crate::common::parse_epoch_str(ts_str)
            {
                return Some(ep);
            }
        }
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let first = needle[0];
    let mut start = 0;
    while let Some(pos) = memchr::memchr(first, &haystack[start..]) {
        let idx = start + pos;
        if idx + needle.len() > haystack.len() {
            return None;
        }
        if &haystack[idx..idx + needle.len()] == needle {
            return Some(idx);
        }
        start = idx + 1;
    }
    None
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawEffort {
    Str(String),
    Other(serde::de::IgnoredAny),
}

impl RawEffort {
    fn as_non_empty(&self) -> Option<String> {
        match self {
            Self::Str(s) => {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_string())
            }
            Self::Other(_) => None,
        }
    }
}

// Strictly typed allowlist — NEVER deserializes `message.content` or `lastPrompt`!
#[derive(Deserialize)]
struct RawClaudeLine {
    #[serde(default)]
    timestamp: Option<RawTimestamp>,
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(rename = "sessionId", default)]
    session_id_camel: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(rename = "gitBranch", default)]
    git_branch: Option<String>,
    #[serde(default)]
    entrypoint: Option<String>,
    #[serde(rename = "permissionMode", default)]
    permission_mode: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    effort: Option<RawEffort>,
    #[serde(rename = "customTitle", default)]
    custom_title: Option<String>,
    #[serde(rename = "agentName", default)]
    agent_name: Option<String>,
    #[serde(rename = "aiTitle", default)]
    ai_title: Option<String>,
    #[serde(rename = "requestId", default)]
    request_id: Option<String>,
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default)]
    message: Option<RawClaudeMessage>,
    // cost-state numeric fields only
    #[serde(rename = "totalCostUSD", default)]
    total_cost_usd: Option<f64>,
    #[serde(rename = "totalAPIDuration", default)]
    total_api_duration: Option<f64>,
    #[serde(rename = "totalToolDuration", default)]
    total_tool_duration: Option<f64>,
    #[serde(rename = "totalLinesAdded", default)]
    total_lines_added: Option<u64>,
    #[serde(rename = "totalLinesRemoved", default)]
    total_lines_removed: Option<u64>,
}

#[derive(Deserialize)]
struct RawClaudeMessage {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    stop_reason: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    usage: Option<RawClaudeUsage>,
}

#[derive(Deserialize)]
struct RawClaudeUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
}

fn update_timestamps(state: &mut ClaudeFileState, ts: f64) {
    state.updated_at = Some(state.updated_at.map_or(ts, |u| u.max(ts)));
    state.started_at = Some(state.started_at.map_or(ts, |s| s.min(ts)));
}

fn consume_claude_line(state: &mut ClaudeFileState, bytes: &[u8]) -> Result<(), ()> {
    // Fast-path for large `"type":"user"` lines (often multi-MB tool_result payloads) once
    // session metadata is already captured: never run full JSON deserialization over tool outputs.
    if bytes.len() > 2048
        && state.session_id.is_some()
        && state.cwd.is_some()
        && !contains_bytes(bytes, b"\"usage\"")
        && !contains_bytes(bytes, b"\"effort\"")
        && !contains_bytes(bytes, b"\"cost-state\"")
        && !contains_bytes(bytes, b"\"custom-title\"")
        && !contains_bytes(bytes, b"\"agent-name\"")
        && !contains_bytes(bytes, b"\"ai-title\"")
        && !contains_bytes(bytes, b"\"compact_boundary\"")
        && !contains_bytes(bytes, b"\"turn_duration\"")
        && !contains_bytes(bytes, b"\"turn_completed\"")
    {
        state.lines.recognized = state.lines.recognized.saturating_add(1);
        if let Some(ts) = fast_extract_timestamp(bytes) {
            update_timestamps(state, ts);
        }
        if contains_bytes(bytes, b"\"type\":\"user\"")
            || contains_bytes(bytes, b"\"type\": \"user\"")
        {
            state.completed = false;
        }
        return Ok(());
    }

    let Ok(item) = serde_json::from_slice::<RawClaudeLine>(bytes) else {
        state.lines.malformed = state.lines.malformed.saturating_add(1);
        return Err(());
    };
    let kind = item.kind.as_deref().unwrap_or("");
    let has_session_id = [&item.session_id_camel, &item.session_id]
        .into_iter()
        .any(|s| s.as_deref().is_some_and(|v| !v.is_empty()));
    if has_session_id || KNOWN_LINE_TYPES.contains(&kind) {
        state.lines.recognized = state.lines.recognized.saturating_add(1);
    } else {
        state.lines.unrecognized = state.lines.unrecognized.saturating_add(1);
    }
    if kind == "last-prompt" {
        // Recognized (proves the store format) but never a record of its own: a file holding
        // only these lines is not materialized as a session.
        state.lines.last_prompt = state.lines.last_prompt.saturating_add(1);
        return Ok(());
    }

    let at = parse_raw_timestamp(item.timestamp.as_ref());
    if let Some(ts) = at {
        update_timestamps(state, ts);
    }
    if let Some(v) = item.cwd.filter(|s| !s.is_empty()) {
        state.cwd = Some(v);
    }
    if let Some(v) = item.git_branch.filter(|s| !s.is_empty()) {
        state.git_branch = Some(v);
    }
    if let Some(v) = item.entrypoint.filter(|s| !s.is_empty()) {
        state.channel = Some(v);
    }
    if let Some(v) = item.permission_mode.filter(|s| !s.is_empty()) {
        state.permission_mode = Some(v);
    }
    if let Some(v) = item.version.filter(|s| !s.is_empty()) {
        state.client_version = Some(v);
    }
    if let Some(sid) = item
        .session_id_camel
        .or(item.session_id)
        .filter(|s| !s.is_empty())
    {
        state.session_id = Some(sid);
    }

    match kind {
        "cost-state" => {
            state.cost_state = Some(ClaudeCostState {
                total_cost_usd: item.total_cost_usd.filter(|f| f.is_finite() && *f >= 0.0),
                total_api_duration_ms: item
                    .total_api_duration
                    .filter(|f| f.is_finite() && *f >= 0.0),
                total_tool_duration_ms: item
                    .total_tool_duration
                    .filter(|f| f.is_finite() && *f >= 0.0),
                total_lines_added: item.total_lines_added,
                total_lines_removed: item.total_lines_removed,
            });
            return Ok(());
        }
        "custom-title" => {
            if let Some(t) = item.custom_title.filter(|s| !s.is_empty()) {
                state.custom_title = Some(t);
            }
            return Ok(());
        }
        "agent-name" => {
            if let Some(n) = item.agent_name.filter(|s| !s.is_empty()) {
                state.agent_name = Some(n);
            }
            return Ok(());
        }
        "ai-title" => {
            if let Some(t) = item.ai_title.filter(|s| !s.is_empty()) {
                state.title = Some(t);
            }
            return Ok(());
        }
        "user" => {
            state.completed = false;
            return Ok(());
        }
        "system" => {
            match item.subtype.as_deref() {
                Some("compact_boundary") => {
                    state.compactions = state.compactions.saturating_add(1);
                }
                Some("turn_duration" | "turn_completed") => state.completed = true,
                _ => {}
            }
            return Ok(());
        }
        "assistant" => {}
        _ => return Ok(()),
    }

    if let Some(effort) = item.effort.as_ref().and_then(RawEffort::as_non_empty) {
        state.reasoning_effort = Some(effort);
    }

    let Some(msg) = item.message else {
        return Ok(());
    };
    if let Some(ref m) = msg.model
        && !m.is_empty()
    {
        state.model = Some(m.clone());
    }
    let Some(raw_u) = msg.usage else {
        return Ok(());
    };
    let (Some(direct_in), Some(out)) = (raw_u.input_tokens, raw_u.output_tokens) else {
        return Ok(());
    };
    let cache_read = raw_u.cache_read_input_tokens;
    let cache_write = raw_u.cache_creation_input_tokens;
    let total_in = direct_in
        .saturating_add(cache_read.unwrap_or(0))
        .saturating_add(cache_write.unwrap_or(0));
    let total = total_in.saturating_add(out);
    if total == 0 {
        return Ok(());
    }

    let usage = ClaudeUsage {
        input_tokens: total_in,
        output_tokens: out,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        total_tokens: total,
    };
    state.last_request = Some(usage.clone());
    state.completed = msg.stop_reason.is_some();

    let req_id = item
        .request_id
        .filter(|s| !s.is_empty())
        .or_else(|| msg.id.filter(|s| !s.is_empty()))
        .or_else(|| item.uuid.filter(|s| !s.is_empty()))
        .unwrap_or_else(|| {
            state.anon_req_seq = state.anon_req_seq.saturating_add(1);
            format!("__anon_{}", state.anon_req_seq)
        });

    let should_replace = state
        .requests
        .get(&req_id)
        .is_none_or(|existing| usage.total_tokens >= existing.usage.total_tokens);
    if should_replace {
        let first_at = state.requests.get(&req_id).and_then(|r| r.first_at).or(at);
        state.requests.insert(
            req_id,
            ClaudeRequest {
                model: msg
                    .model
                    .filter(|s| !s.is_empty())
                    .or_else(|| state.model.clone()),
                usage,
                first_at,
            },
        );
    }

    Ok(())
}

/// Usage records whose cache counters fail [`checked_record_cache`] (warning count).
fn dropped_cache_records(state: &ClaudeFileState) -> usize {
    state
        .requests
        .values()
        .filter(|r| {
            checked_record_cache(
                Some(r.usage.input_tokens),
                r.usage.cache_read_tokens,
                r.usage.cache_write_tokens,
            )
            .dropped
        })
        .count()
}

fn build_model_usage(state: &ClaudeFileState) -> Vec<ModelUsage> {
    let mut grouped: BTreeMap<String, [Option<u64>; 4]> = BTreeMap::new();
    for req in state.requests.values() {
        let name = req
            .model
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown")
            .to_string();
        let acc = grouped.entry(name).or_insert([None; 4]);
        let u = &req.usage;
        // Every record passes the cache check before it is summed.
        // `input_tokens` already includes both cache counters, so only an overflowing record
        // can fail it.
        let cache = checked_record_cache(
            Some(u.input_tokens),
            u.cache_read_tokens,
            u.cache_write_tokens,
        );
        for (slot, value) in acc.iter_mut().zip([
            Some(u.input_tokens),
            Some(u.output_tokens),
            cache.cache_read,
            cache.cache_write,
        ]) {
            *slot = add_known(*slot, value);
        }
    }
    grouped
        .into_iter()
        .map(|(model, acc)| ModelUsage {
            model,
            input_tokens: acc[0],
            output_tokens: acc[1],
            cache_read_tokens: acc[2],
            cache_write_tokens: acc[3],
            ..ModelUsage::default()
        })
        .collect()
}

/// Sum of the reported values; `None` only while no value was reported (missing ≠ 0).
fn add_known(acc: Option<u64>, value: Option<u64>) -> Option<u64> {
    match (acc, value) {
        (Some(a), Some(v)) => Some(a.saturating_add(v)),
        (a, v) => a.or(v),
    }
}

/// Extract parent session ID strictly from `<parent_session_id>/subagents/<file>`.
fn parent_from_path(path: &Path) -> Option<String> {
    let parent_dir = path.parent()?;
    if parent_dir.file_name().and_then(|s| s.to_str()) != Some("subagents") {
        return None;
    }
    let owner = parent_dir.parent()?.file_name()?.to_str()?.trim();
    (!owner.is_empty()).then(|| owner.to_string())
}

fn clip_label(raw: &str) -> Option<String> {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() <= TASK_LABEL_MAX {
        Some(collapsed)
    } else {
        let cut: String = collapsed.chars().take(TASK_LABEL_MAX - 1).collect();
        Some(format!("{cut}…"))
    }
}

fn apply_subagent_meta(
    row: &mut Session,
    meta: Option<&RawSubagentMeta>,
    known_agents: &HashSet<String>,
) {
    row.relation = Some(Relation::Subagent);
    let Some(m) = meta else { return };
    if let Some(t) = m.agent_type.as_deref().filter(|s| !s.is_empty()) {
        row.agent_type = Some(t.to_string());
    }
    if let Some(desc) = m.description.as_deref().and_then(clip_label) {
        row.task_label = Some(desc);
    }
    if row.model.is_none()
        && let Some(model) = m.model.as_deref().filter(|s| !s.is_empty())
    {
        row.model = Some(model.to_string());
    }
    if let Some(pa) = m.parent_agent_id.as_deref().filter(|s| !s.is_empty()) {
        let candidate = if pa.starts_with("agent-") {
            pa.to_string()
        } else {
            format!("agent-{pa}")
        };
        let own_raw = row.id.rsplit(':').next().unwrap_or("");
        if known_agents.contains(&candidate) && candidate != own_raw {
            row.parent_id = Some(prefixed_id(SOURCE, DEFAULT_PROFILE, &candidate));
        } else if known_agents.contains(pa) && pa != own_raw {
            row.parent_id = Some(prefixed_id(SOURCE, DEFAULT_PROFILE, pa));
        }
    }
    if m.finished == Some(true) {
        row.status = Status::Ended;
        row.evidence = "subagent finished (meta.json)".to_string();
    }
}

struct RegistryEntry {
    /// The registry file the entry came from (session path of registry-only rows).
    file: PathBuf,
    pid: u32,
    status: String,
    updated_s: Option<f64>,
    entrypoint: Option<String>,
    cwd: Option<String>,
    /// `true` when the recorded process start matched the running process.
    start_verified: bool,
}

/// Read the process registry `sessions/` of one location. Returns the live entries and the
/// registry's store report (`None` when the folder does not exist). An unreadable or unknown
/// registry is reported with the note "live status unavailable"; transcripts are unaffected.
fn live_registry(
    root: &Path,
    origin: &Origin,
    home: &Path,
    warnings: &mut Vec<String>,
) -> (HashMap<String, RegistryEntry>, Option<StoreReport>) {
    let mut live = HashMap::new();
    let dir = root.join("sessions");
    let report = |status: StoreStatus| StoreReport::new(&dir, home, origin.clone(), status);
    match admit_dir(root, &dir) {
        Ok(()) => {}
        Err(Rejection::Missing) => return (live, None),
        Err(rejection) => {
            warnings.push(format!(
                "Claude Code process registry not read ({rejection}): {}",
                dir.display()
            ));
            let status = StoreStatus::Rejected {
                reason: rejection.reason().to_string(),
            };
            return (live, Some(report(status).with_note(REGISTRY_NOTE)));
        }
    }
    let entries = match list_dir(root, &dir) {
        Ok(e) => e,
        Err(exc) => {
            warnings.push(format!("Claude Code process registry unavailable: {exc}"));
            let status = StoreStatus::Unreadable {
                detail: "process registry could not be listed".to_string(),
            };
            return (live, Some(report(status).with_note(REGISTRY_NOTE)));
        }
    };
    let os = HostOs::current();
    let mut registry_files = 0usize;
    let mut recognized = 0usize;
    for (path, kind) in entries {
        if kind != EntryKind::File || path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(file_pid) = stem.parse::<u32>() else {
            continue;
        };
        registry_files += 1;
        let Ok(data) = read_json_typed::<RawSessionRegistry>(root, &path, MAX_REGISTRY_BYTES)
        else {
            continue;
        };
        let (Some(pid_u64), Some(sid)) = (data.pid, data.session_id.filter(|s| !s.is_empty()))
        else {
            continue;
        };
        recognized += 1;
        let Ok(pid) = u32::try_from(pid_u64) else {
            continue;
        };
        if pid != file_pid {
            continue;
        }
        let Some(info) = inspect_pid(pid) else {
            continue;
        };
        if !info.alive {
            continue;
        }
        let is_claude_proc = info
            .comm
            .as_deref()
            .is_some_and(|c| c.to_ascii_lowercase().starts_with("claude"))
            || exec_name_matches(pid, "claude");
        if !is_claude_proc {
            continue;
        }
        let recorded = data.proc_start.as_ref().and_then(RawProcStart::as_key);
        let started_s = parse_raw_timestamp(data.started_at.as_ref());
        let updated_s = parse_raw_timestamp(data.updated_at.as_ref());
        // Drop an entry only on a proven mismatch, or — unverifiable start — when its own
        // timestamps predate the running process (PID reuse heuristic, not a proof).
        let start_verified =
            match start_time_matches(recorded.as_deref(), info.start_time.as_deref(), os) {
                StartTimeMatch::Match => true,
                StartTimeMatch::Mismatch => continue,
                StartTimeMatch::Unverifiable => {
                    if predates_process_start(&[started_s, updated_s], start_epoch_secs(&info)) {
                        continue;
                    }
                    false
                }
            };
        live.insert(
            sid,
            RegistryEntry {
                file: path,
                pid,
                status: data
                    .status
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "unknown".to_string()),
                updated_s,
                entrypoint: data.entrypoint.filter(|s| !s.is_empty()),
                cwd: data.cwd.filter(|s| !s.is_empty()),
                start_verified,
            },
        );
    }
    let status = if recognized > 0 {
        StoreStatus::Recognized {
            format: REGISTRY_FORMAT.to_string(),
        }
    } else if registry_files == 0 {
        StoreStatus::RecognizedEmpty {
            format: REGISTRY_FORMAT.to_string(),
        }
    } else {
        StoreStatus::UnknownFormat {
            expected: REGISTRY_EXPECTED.to_string(),
        }
    };
    let mut store = report(status);
    if matches!(store.status, StoreStatus::UnknownFormat { .. }) {
        warnings.push(unknown_format_warning(SOURCE, &store, REGISTRY_EXPECTED));
        store = store.with_note(REGISTRY_NOTE);
    }
    (live, Some(store))
}

fn apply_live(row: &mut Session, entry: Option<&RegistryEntry>) {
    let Some(e) = entry else { return };
    row.live = Some(true);
    row.evidence = if e.start_verified {
        format!("Claude process PID {} ({})", e.pid, e.status)
    } else {
        format!(
            "Claude process PID {} ({}); process start time not verifiable",
            e.pid, e.status
        )
    };
    if e.status == "busy" {
        row.status = Status::Active;
    } else if row.status == Status::Active {
        row.status = Status::Recent;
    }
}
