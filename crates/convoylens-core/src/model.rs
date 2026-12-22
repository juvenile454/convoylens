//! Data Contract v2: session metadata schema, normalization, validation, and token helpers.

use serde::{Deserialize, Serialize};
use std::path::Path;

pub const RECENT_SECONDS: f64 = 3600.0;
pub const BUCKET_SECONDS: i64 = 300;
pub const BUCKET_RETENTION: f64 = 28.0 * 86_400.0;
pub const TASK_LABEL_MAX: usize = 80;

/// Canonical display ordering for known sources. Unknown/community sources sort after these.
pub const SOURCE_ORDER: &[&str] = &[
    "Hermes",
    "Codex",
    "Claude Code",
    "Grok",
    "T3 Code",
    "OpenCode",
    "Gemini CLI",
    "Cursor",
    "Cline",
    "Roo Code",
    "Aider",
    "Copilot CLI",
    "Antigravity",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Active,
    Recent,
    Idle,
    Ended,
    Unknown,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Active => "active",
            Status::Recent => "recent",
            Status::Idle => "idle",
            Status::Ended => "ended",
            Status::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    Subagent,
    Continuation,
    Fork,
}

impl Relation {
    pub fn as_str(&self) -> &'static str {
        match self {
            Relation::Subagent => "subagent",
            Relation::Continuation => "continuation",
            Relation::Fork => "fork",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostScope {
    Own,
    Tree,
}

impl CostScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            CostScope::Own => "own",
            CostScope::Tree => "tree",
        }
    }
}

/// 300-second token usage bucket: `[bucket_start_epoch, tokens]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UsageBucket(pub f64, pub u64);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionLink {
    pub kind: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RateLimit {
    pub used_percent: f64,
    #[serde(default)]
    pub window_minutes: Option<u64>,
    #[serde(default)]
    pub resets_at: Option<f64>,
    #[serde(default)]
    pub plan: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ModelUsage {
    pub model: String,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cache_read_tokens: Option<u64>,
    #[serde(default)]
    pub cache_write_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
    #[serde(default)]
    pub api_call_count: Option<u64>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub cost_kind: Option<String>,
}

/// Canonical session row (Adapter Contract v2).
///
/// Missing values are `None` (never invented as `0`). `input_tokens` INCLUDES
/// `cache_read_tokens` + `cache_write_tokens`. Session totals never include child sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub parent_id: Option<String>,
    pub source: String,
    pub profile: String,
    pub model: Option<String>,
    pub title: Option<String>,
    pub updated_at: Option<f64>,
    pub status: Status,

    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub context_tokens: Option<u64>,
    pub context_limit: Option<u64>,

    pub cost_usd: Option<f64>,
    pub cost_kind: Option<String>,
    pub evidence: String,
    pub path: String,

    #[serde(default)]
    pub model_usage: Option<Vec<ModelUsage>>,
    #[serde(default)]
    pub mixed_model: bool,

    // Optional v2 metadata fields
    #[serde(default)]
    pub relation: Option<Relation>,
    #[serde(default)]
    pub root_id: Option<String>,
    #[serde(default)]
    pub started_at: Option<f64>,
    #[serde(default)]
    pub ended_at: Option<f64>,
    #[serde(default)]
    pub live: Option<bool>,
    #[serde(default)]
    pub agent_type: Option<String>,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub task_label: Option<String>,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub message_count: Option<u64>,
    #[serde(default)]
    pub tool_call_count: Option<u64>,
    #[serde(default)]
    pub api_call_count: Option<u64>,
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
    #[serde(default)]
    pub api_seconds: Option<f64>,
    #[serde(default)]
    pub tool_seconds: Option<f64>,
    #[serde(default)]
    pub lines_added: Option<u64>,
    #[serde(default)]
    pub lines_removed: Option<u64>,
    #[serde(default)]
    pub files_touched: Option<u64>,
    #[serde(default)]
    pub error_count: Option<u64>,
    #[serde(default)]
    pub cancel_count: Option<u64>,
    #[serde(default)]
    pub compaction_count: Option<u64>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub client_version: Option<String>,
    #[serde(default)]
    pub cost_scope: Option<CostScope>,
    #[serde(default)]
    pub total_tokens_reported: Option<u64>,
    #[serde(default)]
    pub usage_buckets: Option<Vec<UsageBucket>>,
    #[serde(default)]
    pub links: Option<Vec<SessionLink>>,
    #[serde(default)]
    pub rate_limit: Option<RateLimit>,
}

impl Session {
    /// Create a minimal session with all optional fields as `None`.
    pub fn new(
        id: impl Into<String>,
        source: impl Into<String>,
        profile: impl Into<String>,
        path: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            parent_id: None,
            source: source.into(),
            profile: profile.into(),
            model: None,
            title: None,
            updated_at: None,
            status: Status::Unknown,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            context_tokens: None,
            context_limit: None,
            cost_usd: None,
            cost_kind: None,
            evidence: "no usable session metadata".to_string(),
            path: path.into(),
            model_usage: None,
            mixed_model: false,
            relation: None,
            root_id: None,
            started_at: None,
            ended_at: None,
            live: None,
            agent_type: None,
            agent_name: None,
            task_label: None,
            channel: None,
            cwd: None,
            git_branch: None,
            project: None,
            message_count: None,
            tool_call_count: None,
            api_call_count: None,
            reasoning_tokens: None,
            api_seconds: None,
            tool_seconds: None,
            lines_added: None,
            lines_removed: None,
            files_touched: None,
            error_count: None,
            cancel_count: None,
            compaction_count: None,
            reasoning_effort: None,
            permission_mode: None,
            client_version: None,
            cost_scope: None,
            total_tokens_reported: None,
            usage_buckets: None,
            links: None,
            rate_limit: None,
        }
    }

    /// Normalize timestamps, recent/idle status heuristic, task labels, project fallback, and bucket retention.
    pub fn normalize(&mut self, now: f64) {
        self.normalize_with_home(now, None);
    }

    /// Like [`Session::normalize`], using `home_override` (e.g. `CONVOYLENS_HOME`) when filtering non-project dirs.
    pub fn normalize_with_home(&mut self, now: f64, home_override: Option<&Path>) {
        if let Some(updated) = self.updated_at
            && (!updated.is_finite() || updated <= 0.0)
        {
            self.updated_at = None;
        }
        if let Some(started) = self.started_at
            && (!started.is_finite() || started <= 0.0)
        {
            self.started_at = None;
        }
        if let Some(ended) = self.ended_at
            && (!ended.is_finite() || ended <= 0.0)
        {
            self.ended_at = None;
        }
        if let Some(s) = self.api_seconds
            && (!s.is_finite() || s < 0.0)
        {
            self.api_seconds = None;
        }
        if let Some(s) = self.tool_seconds
            && (!s.is_finite() || s < 0.0)
        {
            self.tool_seconds = None;
        }
        if let Some(ref mut rl) = self.rate_limit {
            if !rl.used_percent.is_finite() || rl.used_percent < 0.0 {
                self.rate_limit = None;
            } else if let Some(r) = rl.resets_at
                && (!r.is_finite() || r <= 0.0)
            {
                rl.resets_at = None;
            }
        }

        if matches!(self.status, Status::Recent | Status::Idle)
            && let Some(updated) = self.updated_at
        {
            let next = if now - updated < RECENT_SECONDS {
                Status::Recent
            } else {
                Status::Idle
            };
            if next != self.status {
                self.status = next;
                if next == Status::Idle
                    && self
                        .evidence
                        .contains("recent heuristic from recorded update time")
                {
                    self.evidence =
                        "recorded session activity; no live-session evidence".to_string();
                } else if next == Status::Recent
                    && self.evidence == "no unexpired turn lease or running delegation"
                {
                    self.evidence =
                        "recent activity within 1h (no live lease/delegation)".to_string();
                }
            }
        }

        if let Some(ref raw_label) = self.task_label {
            let collapsed: String = raw_label.split_whitespace().collect::<Vec<_>>().join(" ");
            if collapsed.is_empty() {
                self.task_label = None;
            } else {
                let char_count = collapsed.chars().count();
                if char_count > TASK_LABEL_MAX {
                    let clipped: String = collapsed.chars().take(TASK_LABEL_MAX - 1).collect();
                    self.task_label = Some(format!("{clipped}…"));
                } else {
                    self.task_label = Some(collapsed);
                }
            }
        }

        if let Some(existing) = self.project.take() {
            let trimmed = existing.trim();
            if trimmed.is_empty() {
                self.project = None;
            } else if let Some(ref cwd) = self.cwd
                && is_non_project_dir(cwd, home_override)
            {
                self.project = None;
            } else {
                self.project = Some(trimmed.to_string());
            }
        }
        if self.project.is_none()
            && let Some(ref cwd) = self.cwd
            && !cwd.is_empty()
        {
            self.project = derive_project_from_cwd(cwd, home_override);
        }

        if let Some(ref mut buckets) = self.usage_buckets {
            let cutoff = now - BUCKET_RETENTION;
            buckets.retain(|b| b.0.is_finite() && b.0 >= cutoff);
        }
    }

    /// Validate contract invariants and return any human-readable violations.
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.id.is_empty() {
            problems.push("id is empty".to_string());
        }
        if self.source.is_empty() {
            problems.push("source is empty".to_string());
        }
        if let Some(ref parent) = self.parent_id {
            let parent_prefix = parent.split(':').next().unwrap_or("");
            let own_prefix = self.id.split(':').next().unwrap_or("");
            if parent.is_empty() || parent_prefix != own_prefix {
                problems.push(format!("parent_id belongs to different source: {parent:?}"));
            } else if parent == &self.id {
                problems.push(format!("parent_id references self: {parent:?}"));
            }
        }
        if let Some(cost) = self.cost_usd
            && (!cost.is_finite() || cost < 0.0)
        {
            problems.push(format!("cost_usd invalid: {cost}"));
        }
        if let Some(inp) = self.input_tokens {
            let cached = self
                .cache_read_tokens
                .unwrap_or(0)
                .saturating_add(self.cache_write_tokens.unwrap_or(0));
            if cached > inp {
                problems.push(format!(
                    "cache tokens ({cached}) exceed input_tokens ({inp})"
                ));
            }
        }
        if let Some(ref usage) = self.model_usage {
            for mu in usage {
                if let Some(cost) = mu.cost_usd
                    && (!cost.is_finite() || cost < 0.0)
                {
                    problems.push(format!(
                        "model_usage cost_usd invalid ({}): {cost}",
                        mu.model
                    ));
                }
                if let Some(inp) = mu.input_tokens {
                    let cached = mu
                        .cache_read_tokens
                        .unwrap_or(0)
                        .saturating_add(mu.cache_write_tokens.unwrap_or(0));
                    if cached > inp {
                        problems.push(format!(
                            "model_usage cache tokens ({cached}) exceed input_tokens ({inp}) for {}",
                            mu.model
                        ));
                    }
                }
            }
        }
        problems
    }

    /// Own total tokens (`input_tokens + output_tokens`), or `None` if either is missing.
    pub fn own_total(&self) -> Option<u64> {
        Some(self.input_tokens?.saturating_add(self.output_tokens?))
    }

    /// Non-cached fresh input tokens (`input - cache_read - cache_write`), or `None` if any piece is missing or inconsistent.
    pub fn fresh_input(&self) -> Option<u64> {
        let input = self.input_tokens?;
        let cache_read = self.cache_read_tokens?;
        let cache_write = self.cache_write_tokens?;
        let cached = cache_read.checked_add(cache_write)?;
        input.checked_sub(cached)
    }

    /// True if session has positive evidence of an active turn or an open live process/registry entry.
    pub fn is_running(&self) -> bool {
        self.status == Status::Active || self.live == Some(true)
    }
}

/// Produce a stable public session ID namespaced by source slug and profile.
pub fn prefixed_id(source: &str, profile: &str, raw_id: &str) -> String {
    let slug = source.to_ascii_lowercase().replace(' ', "-");
    format!("{slug}:{profile}:{raw_id}")
}

/// Markers for ephemeral worktrees or harness-internal subdirectories that live *inside* a project.
const WORKTREE_MARKERS: &[&str] = &[
    "/.claude/worktrees",
    "/.worktrees",
    "/.git/worktrees",
    "/.superpowers",
];

fn is_windows_drive_root(normalized: &str) -> bool {
    let bytes = normalized.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Windows path conventions for home comparisons: ASCII case-insensitive, `\` ≡ `/`.
/// Other platforms compare exactly as before.
const WINDOWS_PATHS: bool = cfg!(windows);

/// `true` for a single ASCII drive letter (`c`), as in the WSL mount `/mnt/c`.
fn is_drive_letter(part: &str) -> bool {
    part.len() == 1 && part.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Forms of `home` a `/`-normalized path is compared with: the home itself (`\` → `/`,
/// trailing separators dropped) and, under Windows conventions, without a verbatim `//?/`
/// prefix plus the WSL view of a drive home (`C:/Users/u` → `/mnt/c/Users/u`).
fn home_forms(home: &Path, windows: bool) -> Vec<String> {
    let normalized = home.to_string_lossy().replace('\\', "/");
    let normalized = if windows {
        normalized.strip_prefix("//?/").unwrap_or(&normalized)
    } else {
        normalized.as_str()
    };
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut forms = vec![trimmed.to_string()];
    if windows
        && let Some(drive) = trimmed.chars().next().filter(char::is_ascii_alphabetic)
        && let Some(rest) = trimmed
            .get(1..)
            .and_then(|r| r.strip_prefix(':'))
            .filter(|r| r.is_empty() || r.starts_with('/'))
    {
        forms.push(format!("/mnt/{}{rest}", drive.to_ascii_lowercase()));
    }
    forms
}

fn strip_home_prefix_with<'a>(normalized: &'a str, home: &Path, windows: bool) -> Option<&'a str> {
    home_forms(home, windows).into_iter().find_map(|form| {
        let head = normalized.get(..form.len())?;
        let same = if windows {
            head.eq_ignore_ascii_case(&form)
        } else {
            head == form
        };
        let rest = normalized.get(form.len()..)?;
        (same && (rest.is_empty() || rest.starts_with('/'))).then_some(rest)
    })
}

/// The part of `normalized` (a `/`-separated path) below `home`: `Some("")` for the home
/// itself, `Some("/rest")` below it, `None` otherwise (`/home/al` never matches
/// `/home/alice`). Under Windows the comparison ignores ASCII case and also accepts the WSL
/// view `/mnt/<drive>/…` of a drive home; elsewhere it is exact.
pub fn strip_home_prefix<'a>(normalized: &'a str, home: &Path) -> Option<&'a str> {
    strip_home_prefix_with(normalized, home, WINDOWS_PATHS)
}

/// `true` for the Windows system temp folders (`<drive>:/Windows/Temp`,
/// `<drive>:/Windows/SystemTemp`, also seen from WSL as `/mnt/<drive>/…`). `lower` is
/// `/`-normalized and lower-cased. `…/AppData/Local/Temp` is matched separately.
fn is_windows_system_temp(lower: &str) -> bool {
    let rest = match lower.strip_prefix("/mnt/") {
        Some(after) => after
            .split_once('/')
            .filter(|(d, _)| is_drive_letter(d))
            .map(|(_, r)| r),
        None => lower
            .strip_prefix(|c: char| c.is_ascii_alphabetic())
            .and_then(|r| r.strip_prefix(":/")),
    };
    rest.is_some_and(|r| {
        ["windows/temp", "windows/systemtemp"]
            .iter()
            .any(|t| r == *t || r.strip_prefix(t).is_some_and(|x| x.starts_with('/')))
    })
}

/// Returns true if `raw_path` is the user's home root, filesystem root, or an ephemeral cache/scratch/tmp dir.
pub fn is_non_project_dir(raw_path: &str, home_override: Option<&Path>) -> bool {
    is_non_project_dir_with(raw_path, home_override, WINDOWS_PATHS)
}

fn is_non_project_dir_with(raw_path: &str, home_override: Option<&Path>, windows: bool) -> bool {
    let trimmed = raw_path.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed == "/" {
        return true;
    }
    let normalized = trimmed.replace('\\', "/");
    let normalized = if windows {
        normalized
            .strip_prefix("//?/")
            .map(str::to_string)
            .unwrap_or(normalized)
    } else {
        normalized
    };
    if is_windows_drive_root(&normalized) {
        return true;
    }
    let lower = normalized.to_ascii_lowercase();

    // Ephemeral scratch / cache / temp locations are not real projects
    if lower == "/tmp"
        || lower.starts_with("/tmp/")
        || lower == "/private/tmp"
        || lower.starts_with("/private/tmp/")
        || lower == "/var/tmp"
        || lower.starts_with("/var/tmp/")
        || lower == "/var/folders"
        || lower.starts_with("/var/folders/")
        || lower == "/private/var/folders"
        || lower.starts_with("/private/var/folders/")
        || lower.contains("/appdata/local/temp/")
        || lower.ends_with("/appdata/local/temp")
        || is_windows_system_temp(&lower)
        || lower.contains("/.hermes/cache/")
        || lower.ends_with("/.hermes/cache")
        || lower.contains("/.cache/")
        || lower.ends_with("/.cache")
        || lower.contains("/cache/scratch/")
        || lower.ends_with("/cache/scratch")
    {
        return true;
    }

    // Exact user home directory (e.g. `/home/<user>`, `/Users/<user>`, `C:/Users/<user>`) is not a project
    let home_owned;
    let home_path = match home_override {
        Some(h) => Some(h),
        None => {
            home_owned = dirs::home_dir();
            home_owned.as_deref()
        }
    };
    if let Some(home) = home_path
        && strip_home_prefix_with(&normalized, home, windows) == Some("")
    {
        return true;
    }

    // Fallback pattern for `/home/<single_user>`, `/Users/<single_user>`, or `C:/Users/<single_user>`
    let parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    let is_name = |part: &str, name: &str| {
        if windows {
            part.eq_ignore_ascii_case(name)
        } else {
            part == name
        }
    };
    if parts.len() == 2 && (is_name(parts[0], "home") || is_name(parts[0], "Users")) {
        return true;
    }
    if parts.len() == 3 && is_windows_drive_root(parts[0]) && parts[1].eq_ignore_ascii_case("users")
    {
        return true;
    }
    // WSL view of a Windows home: `/mnt/<drive>/Users/<single_user>` (DrvFs: any case).
    if parts.len() == 4
        && normalized.starts_with("/mnt/")
        && parts[0] == "mnt"
        && is_drive_letter(parts[1])
        && parts[2].eq_ignore_ascii_case("users")
    {
        return true;
    }

    false
}

/// Derive a clean human project name from a working directory or repository root.
///
/// - Collapses nested worktree / harness directories (`/.claude/worktrees/<slug>`, `/.worktrees/<branch>`,
///   `/.git/worktrees/<name>`, `/.superpowers/...`) back to their owning parent project.
/// - Returns `None` for the user's home root, filesystem root, and temporary scratch/cache directories.
pub fn derive_project_from_cwd(cwd: &str, home_override: Option<&Path>) -> Option<String> {
    let normalized = cwd.trim().replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }

    // Strip ephemeral worktree/harness subpaths (both nested and bare container dirs)
    let mut effective = trimmed;
    for marker in WORKTREE_MARKERS {
        let with_slash = format!("{marker}/");
        if let Some(pos) = effective.find(&with_slash) {
            effective = effective[..pos].trim_end_matches('/');
        } else if effective.ends_with(marker) {
            effective = effective[..effective.len() - marker.len()].trim_end_matches('/');
        }
    }

    if is_non_project_dir(effective, home_override) {
        return None;
    }

    let name = Path::new(effective).file_name()?.to_str()?.trim();
    if name.is_empty() || name == "." || name == ".." || is_windows_drive_root(name) {
        return None;
    }
    Some(name.to_string())
}

struct Fnv1a64(u64);

impl Fnv1a64 {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
        // Domain separator
        self.0 ^= 0xff;
        self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
    }

    fn write_u64(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }

    fn write_opt_u64(&mut self, v: Option<u64>) {
        match v {
            Some(n) => {
                self.write_bytes(&[1]);
                self.write_u64(n);
            }
            None => self.write_bytes(&[0]),
        }
    }

    fn write_opt_f64(&mut self, v: Option<f64>) {
        self.write_opt_u64(v.map(f64::to_bits));
    }

    fn write_opt_str(&mut self, v: Option<&str>) {
        match v {
            Some(s) => {
                self.write_bytes(&[1]);
                self.write_bytes(s.as_bytes());
            }
            None => self.write_bytes(&[0]),
        }
    }

    fn finish(self) -> u64 {
        self.0
    }
}

/// Format a 64-bit fingerprint as a lossless 16-char lowercase hex string (safe across JS JSON).
pub fn fingerprint_hex(fp: u64) -> String {
    format!("{fp:016x}")
}

/// Deterministic, toolchain-stable FNV-1a fingerprint of a session list for fast UI change detection.
pub fn fingerprint(sessions: &[Session]) -> u64 {
    let mut h = Fnv1a64::new();
    h.write_u64(sessions.len() as u64);
    for s in sessions {
        h.write_bytes(s.id.as_bytes());
        h.write_opt_f64(s.updated_at);
        h.write_bytes(s.status.as_str().as_bytes());
        h.write_opt_u64(s.live.map(u64::from));
        h.write_opt_u64(s.own_total());
        h.write_opt_u64(s.cache_read_tokens);
        h.write_opt_u64(s.cache_write_tokens);
        h.write_opt_u64(s.reasoning_tokens);
        h.write_opt_u64(s.total_tokens_reported);
        h.write_opt_u64(s.context_tokens);
        h.write_opt_u64(s.context_limit);
        h.write_opt_f64(s.cost_usd);
        h.write_opt_str(s.model.as_deref());
        h.write_opt_str(s.reasoning_effort.as_deref());
        h.write_opt_str(s.project.as_deref());
        h.write_opt_str(s.channel.as_deref());
        h.write_opt_str(s.title.as_deref());
        h.write_opt_str(s.parent_id.as_deref());
        h.write_opt_str(s.relation.map(|r| r.as_str()));
        h.write_opt_u64(s.message_count);
        h.write_opt_u64(s.tool_call_count);
        h.write_opt_u64(s.api_call_count);
        h.write_opt_u64(s.error_count);
        h.write_opt_u64(s.lines_added);
        h.write_opt_u64(s.lines_removed);
        h.write_opt_f64(s.rate_limit.as_ref().map(|r| r.used_percent));
        h.write_opt_u64(s.usage_buckets.as_ref().map(|b| b.len() as u64));
    }
    h.finish()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdapterDiscovery {
    pub id: String,
    pub display_name: String,
    pub accent_color: String,
    /// At least one store was recognized. Adapters that do not report stores yet
    /// fall back to their fast detection result.
    pub detected: bool,
    pub session_count: usize,
    pub duration_ms: f64,
    pub detail: Option<String>,
    /// Every search location with origin and status.
    #[serde(default)]
    pub locations: Vec<crate::sources::LocationReport>,
    /// Every store found, with its status.
    #[serde(default)]
    pub stores: Vec<crate::sources::StoreReport>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionSnapshot {
    pub collected_at: f64,
    pub sessions: Vec<Session>,
    pub warnings: Vec<String>,
    pub timings_ms: std::collections::BTreeMap<String, f64>,
    pub adapters: Vec<AdapterDiscovery>,
    pub total_duration_ms: f64,
    pub fingerprint: u64,
    /// Hash over adapter discovery, locations, stores and warnings (no timings). Changes when
    /// the Sources view must refresh although no session changed.
    #[serde(default)]
    pub discovery_revision: u64,
}

/// Stable hash (FNV-1a 64 over canonical JSON) of everything the Sources view shows apart from
/// sessions: per-adapter detection, detail, counts, locations, stores, and the warnings.
/// Durations are excluded, and the hash is order-independent where the order is incidental:
/// warnings are sorted, and so are each adapter's locations and stores (by their canonical
/// JSON). An unchanged discovery therefore always yields the same revision.
pub fn discovery_revision(adapters: &[AdapterDiscovery], warnings: &[String]) -> u64 {
    fn sorted_json<T: Serialize>(items: &[T]) -> Vec<String> {
        let mut out: Vec<String> = items
            .iter()
            .map(|item| serde_json::to_string(item).unwrap_or_default())
            .collect();
        out.sort();
        out
    }
    #[derive(Serialize)]
    struct View<'a> {
        id: &'a str,
        detected: bool,
        session_count: usize,
        detail: &'a Option<String>,
        locations: Vec<String>,
        stores: Vec<String>,
    }
    let mut view: Vec<View<'_>> = adapters
        .iter()
        .map(|a| View {
            id: &a.id,
            detected: a.detected,
            session_count: a.session_count,
            detail: &a.detail,
            locations: sorted_json(&a.locations),
            stores: sorted_json(&a.stores),
        })
        .collect();
    view.sort_by(|a, b| a.id.cmp(b.id));
    let mut sorted_warnings: Vec<&String> = warnings.iter().collect();
    sorted_warnings.sort();
    let bytes = serde_json::to_vec(&(view, sorted_warnings)).unwrap_or_default();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod windows_home_tests {
    //! Home detection with explicit path conventions (SYNTHETIC paths, pure, no file
    //! system access). `windows = true` simulates Windows on every host.
    use super::*;

    const WIN: bool = true;
    const UNIX: bool = false;

    #[test]
    fn windows_home_prefix_ignores_ascii_case_and_separators() {
        let home = Path::new(r"C:\Users\Alice");
        for (path, rest) in [
            ("C:/Users/Alice", Some("")),
            ("c:/users/alice", Some("")),
            ("C:/USERS/ALICE/Repo", Some("/Repo")),
            ("/mnt/c/Users/Alice/repo", Some("/repo")),
            ("/mnt/C/users/alice", Some("")),
            ("C:/Users/Alice2/repo", None),
            ("D:/Users/Alice/repo", None),
            ("/mnt/d/Users/Alice", None),
        ] {
            assert_eq!(strip_home_prefix_with(path, home, WIN), rest, "{path}");
        }
        // Verbatim home and forward-slash home behave the same.
        let verbatim = Path::new(r"\\?\C:\Users\Alice");
        assert_eq!(
            strip_home_prefix_with("c:/users/alice/x", verbatim, WIN),
            Some("/x")
        );
        assert_eq!(
            strip_home_prefix_with("C:/users/alice/x", Path::new("C:/Users/Alice/"), WIN),
            Some("/x")
        );
        // Non-ASCII letters are compared exactly (ASCII folding only).
        let unicode = Path::new(r"C:\Users\Ädam");
        assert_eq!(
            strip_home_prefix_with("c:/users/Ädam/x", unicode, WIN),
            Some("/x")
        );
        assert_eq!(
            strip_home_prefix_with("c:/users/ädam/x", unicode, WIN),
            None
        );
    }

    #[test]
    fn unix_home_prefix_stays_exact() {
        let home = Path::new("/home/alice");
        assert_eq!(strip_home_prefix_with("/home/alice", home, UNIX), Some(""));
        assert_eq!(
            strip_home_prefix_with("/home/alice/p", home, UNIX),
            Some("/p")
        );
        assert_eq!(strip_home_prefix_with("/home/Alice/p", home, UNIX), None);
        assert_eq!(strip_home_prefix_with("/HOME/alice", home, UNIX), None);
        assert_eq!(strip_home_prefix_with("/home/alice2", home, UNIX), None);
        assert_eq!(strip_home_prefix_with("/x", Path::new("/"), UNIX), None);
        // A drive home gets no WSL alias without Windows conventions.
        let drive = Path::new(r"C:\Users\Alice");
        assert_eq!(
            strip_home_prefix_with("/mnt/c/Users/Alice", drive, UNIX),
            None
        );
        assert_eq!(strip_home_prefix_with("c:/users/alice", drive, UNIX), None);
        assert_eq!(
            strip_home_prefix_with("C:/Users/Alice/x", drive, UNIX),
            Some("/x")
        );
    }

    #[test]
    fn non_project_detection_windows_conventions() {
        let home = Path::new(r"C:\Users\Alice");
        for path in [
            r"c:\users\alice",
            r"C:\USERS\ALICE\",
            "c:/Users/alice",
            r"\\?\C:\Users\Alice",
            "/mnt/c/users/alice",
            // Fallback patterns, any case under Windows.
            "/USERS/bob",
            "/Home/bob",
            r"D:\users\bob",
            // Missing temp variants (`AppData/Local/Temp` was already recognized).
            r"C:\Windows\Temp",
            r"c:\windows\temp\build-1",
            r"C:\Windows\SystemTemp\x",
            "/mnt/c/Windows/Temp/x",
            r"C:\Users\Alice\AppData\Local\Temp\x",
        ] {
            assert!(is_non_project_dir_with(path, Some(home), WIN), "{path}");
        }
        for path in [
            r"C:\Users\Alice\repo",
            r"C:\Users\Alice2\repo",
            r"C:\Windows\Temporary",
            r"C:\Windows",
            r"C:\WindowsTemp",
            "/mnt/c/Users/Alice/repo",
        ] {
            assert!(!is_non_project_dir_with(path, Some(home), WIN), "{path}");
        }
    }

    #[test]
    fn non_project_detection_unix_unchanged_plus_wsl_home() {
        let home = Path::new("/home/alice");
        for path in [
            "/home/alice",
            "/home/alice/",
            "/home/bob",
            "/Users/bob",
            "/tmp/x",
        ] {
            assert!(is_non_project_dir_with(path, Some(home), UNIX), "{path}");
        }
        // Exact as before: case matters on Unix.
        for path in [
            "/HOME/bob",
            "/users/bob",
            "/home/Alice/repo",
            "/home/alice/repo",
        ] {
            assert!(!is_non_project_dir_with(path, Some(home), UNIX), "{path}");
        }
        // WSL view of a Windows home is a home on every OS (DrvFs ignores case).
        for path in [
            "/mnt/c/Users/alice",
            "/mnt/d/users/Bob/",
            "/mnt/c/Windows/Temp",
            "/mnt/c/Windows/SystemTemp/x",
        ] {
            assert!(is_non_project_dir_with(path, Some(home), UNIX), "{path}");
            assert!(is_non_project_dir_with(path, Some(home), WIN), "{path}");
        }
        for path in [
            "/mnt/c/Users/alice/repo",
            "/mnt/cd/Users/alice",
            "/mnt/c/Users",
            "/media/c/Users/alice",
            "/mnt/ä/Users/alice",
        ] {
            assert!(!is_non_project_dir_with(path, Some(home), UNIX), "{path}");
        }
    }

    #[test]
    fn non_ascii_paths_never_panic() {
        let homes = [Path::new(r"Ä:\Users\ü"), Path::new("ä"), Path::new("/ä/ö")];
        for raw in [
            "ä",
            "äö:/x",
            "/mnt/ä",
            "aä/windows/temp",
            "€:/Windows/Temp",
            "/mnt/€/x",
        ] {
            for home in homes {
                for windows in [WIN, UNIX] {
                    let _ = is_non_project_dir_with(raw, Some(home), windows);
                    let _ = strip_home_prefix_with(raw, home, windows);
                }
            }
        }
    }
}
