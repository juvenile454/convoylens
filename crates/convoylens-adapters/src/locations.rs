//! Search locations: the scan environment, location candidates and their roles.
//!
//! ConvoyLens looks for agent stores at
//! * their default locations under the scanned home (`Origin::Default`),
//! * platform default locations such as `%LOCALAPPDATA%` (`Origin::PlatformDefault`),
//! * locations named by an allowlisted environment variable (`Origin::Env`) — only when the
//!   real user home is scanned (`ScanEnv::real`), never for an isolated home,
//! * user-chosen locations from the ConvoyLens settings (`Origin::Custom`).
//!
//! All sources are additive: a variable or custom location never hides the default location.
//! `Adapter::location_candidates` implementations are pure (no file system access); existence
//! and admission (`crate::admit`) are checked by the caller.
//!
//! **Variables and custom locations.** Values from
//! allowlisted environment variables (`Origin::Env`) and custom locations (`Origin::Custom`)
//! must be absolute, local and normalized: no UNC/network or device path and no
//! `.` or `..` component. Anything else is discarded by the pure function [`check_user_path`]
//! **before any file system access** (no `compare_forms`, `PathRef::new`, deduplication or
//! existence probe touches it) and reported by a warning that names only the variable or the
//! adapter, never the value ([`ScanEnv::ignored_vars`], [`ScanEnv::ignored_custom`]). Paths
//! derived from the home directory (`Default`, `PlatformDefault`) keep today's behaviour:
//! a home on a network share is scanned like a local one. The scanned home itself is made
//! absolute (`std::path::absolute`) when it has no root, so a relative `--home` or
//! `CONVOYLENS_HOME` never depends on later working-directory changes.
//!
//! **Tests.** Windows path conventions are covered by pure unit tests with explicit
//! [`HostOs`] values and backslash inputs; no test touches a network path on any OS.

use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Operating system whose path conventions apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HostOs {
    Linux,
    Macos,
    Windows,
}

impl HostOs {
    /// The OS ConvoyLens was compiled for (other Unix systems use Linux conventions).
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux
        }
    }
}

/// Environment variables ConvoyLens may read. Values are only ever used as paths; no other
/// variable (and no agent configuration file) is consulted to find agent stores.
///
/// `OPENCODE_DB` has no per-variable base: like every other value it must be an absolute local
/// path; a relative value is discarded before any access and reported by name only
/// ([`ScanEnv::ignored_vars`]). The Cline v4 variables (`CLINE_DIR`, `CLINE_DATA_DIR`,
/// `CLINE_SESSION_DATA_DIR`, `CLINE_DB_DATA_DIR`) are allowlisted for the Cline adapter;
/// `CLINE_TEAM_DATA_DIR` and `CLINE_SANDBOX_DATA_DIR` are deliberately not.
pub const ENV_ALLOWLIST: [&str; 17] = [
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "CODEX_SQLITE_HOME",
    "GROK_HOME",
    "HERMES_HOME",
    "T3CODE_HOME",
    "COPILOT_HOME",
    "GEMINI_CLI_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "OPENCODE_DB",
    "AIDER_ANALYTICS_LOG",
    "CLINE_DIR",
    "CLINE_DATA_DIR",
    "CLINE_SESSION_DATA_DIR",
    "CLINE_DB_DATA_DIR",
];

pub use convoylens_core::sources::{Origin, Role};

/// One place an adapter may find a store.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct LocationCandidate {
    pub path: PathBuf,
    pub origin: Origin,
    pub role: Role,
}

impl LocationCandidate {
    pub fn new(path: PathBuf, origin: Origin, role: Role) -> Self {
        Self { path, origin, role }
    }

    /// A default location under the scanned home.
    pub fn at_default(path: PathBuf, role: Role) -> Self {
        Self::new(path, Origin::Default, role)
    }

    /// A platform default location (e.g. `%LOCALAPPDATA%`).
    pub fn at_platform(path: PathBuf, role: Role) -> Self {
        Self::new(path, Origin::PlatformDefault, role)
    }
}

/// A user-chosen location from the ConvoyLens settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomLocation {
    pub adapter_id: String,
    pub path: PathBuf,
    pub role: Role,
}

/// Why an environment value or custom location was ignored. Never carries the value itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvValueIssue {
    /// Not an absolute local path.
    NotAbsolute,
    /// A UNC/network or device path (not scanned).
    NetworkPath,
    /// Contains a `.` or `..` component.
    NotNormalized,
}

impl EnvValueIssue {
    pub fn reason(self) -> &'static str {
        match self {
            Self::NotAbsolute => "not an absolute path",
            Self::NetworkPath => "network paths are not scanned",
            Self::NotNormalized => "not a normalized path (contains . or ..)",
        }
    }
}

/// `true` for UNC/network and device paths under the conventions of `os`.
///
/// Windows: `\\server\share`, `//server/share`, `\\?\UNC\…` and device paths `\\.\…` are
/// network/device paths; the verbatim local form `\\?\C:\…` is not. Unix has no UNC syntax.
pub fn is_network_path(raw: &OsStr, os: HostOs) -> bool {
    if os != HostOs::Windows {
        return false;
    }
    let text = raw.to_string_lossy();
    let normalized = text.replace('/', "\\");
    if let Some(rest) = normalized.strip_prefix(r"\\?\") {
        // Byte-wise prefix check: `rest[..4]` would panic inside a multi-byte character.
        return rest
            .as_bytes()
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case(br"UNC\"));
    }
    normalized.starts_with(r"\\")
}

/// `true` if `raw` is an absolute local path under the conventions of `os`.
pub fn is_absolute_local(raw: &OsStr, os: HostOs) -> bool {
    if raw.is_empty() || is_network_path(raw, os) {
        return false;
    }
    let text = raw.to_string_lossy();
    match os {
        HostOs::Windows => {
            let t = text.strip_prefix(r"\\?\").unwrap_or(&text);
            let b = t.as_bytes();
            b.len() >= 3
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && matches!(b[2], b'\\' | b'/')
        }
        HostOs::Linux | HostOs::Macos => text.starts_with('/'),
    }
}

/// `true` if `raw` has a `.` or `..` component under the conventions of `os` (Windows also
/// splits at `\`). Lexical only; `Path::components` cannot be used because it silently drops
/// inner `.` components.
pub fn has_dot_component(raw: &OsStr, os: HostOs) -> bool {
    let text = raw.to_string_lossy();
    let text = match os {
        HostOs::Windows => text
            .strip_prefix(r"\\?\")
            .or_else(|| text.strip_prefix(r"\\.\"))
            .unwrap_or(&text),
        HostOs::Linux | HostOs::Macos => &text,
    };
    let is_sep = |c: char| c == '/' || (os == HostOs::Windows && c == '\\');
    text.split(is_sep).any(|part| part == "." || part == "..")
}

/// Documented non-file values of allowlisted variables: they select no store, so they are
/// neither a candidate nor an ignored value (OpenCode: `OPENCODE_DB=:memory:`).
fn is_non_file_value(name: &str, value: &OsStr) -> bool {
    name == "OPENCODE_DB" && value == OsStr::new(":memory:")
}

/// The pure check for every user-supplied path (environment variable values and custom
/// locations). No file system access. Order: network/device path, then absolute, then
/// normalized.
pub fn check_user_path(raw: &OsStr, os: HostOs) -> Result<PathBuf, EnvValueIssue> {
    if is_network_path(raw, os) {
        Err(EnvValueIssue::NetworkPath)
    } else if !is_absolute_local(raw, os) {
        Err(EnvValueIssue::NotAbsolute)
    } else if has_dot_component(raw, os) {
        Err(EnvValueIssue::NotNormalized)
    } else {
        Ok(PathBuf::from(raw))
    }
}

/// The same check for a candidate: `Some(issue)` if the candidate comes from a variable or a custom
/// location and fails [`check_user_path`]. Home-derived candidates (`Default`,
/// `PlatformDefault`) are never refused here. Pure function.
pub fn refused_user_candidate(candidate: &LocationCandidate, os: HostOs) -> Option<EnvValueIssue> {
    match candidate.origin {
        Origin::Env(_) | Origin::Custom => check_user_path(candidate.path.as_os_str(), os).err(),
        Origin::Default | Origin::PlatformDefault => None,
    }
}

/// The scanned home as an absolute path: a home without a root (`rel/home`) is made absolute
/// against the current directory once, so later working-directory changes cannot redirect
/// the scan. Rooted paths are kept as given (no file system access).
fn absolute_home(home: &Path) -> PathBuf {
    if home.has_root() {
        home.to_path_buf()
    } else {
        std::path::absolute(home).unwrap_or_else(|_| home.to_path_buf())
    }
}

/// Platform data/config directories derived from a home directory.
fn platform_dirs_for(home: &Path, os: HostOs) -> (PathBuf, PathBuf) {
    match os {
        HostOs::Linux => (home.join(".local").join("share"), home.join(".config")),
        HostOs::Macos => {
            let support = home.join("Library").join("Application Support");
            (support.clone(), support)
        }
        HostOs::Windows => (
            home.join("AppData").join("Local"),
            home.join("AppData").join("Roaming"),
        ),
    }
}

/// Everything an adapter may use to find stores: the scanned home, path conventions, allowlisted
/// environment values and custom locations.
#[derive(Debug, Clone)]
pub struct ScanEnv {
    home: PathBuf,
    os: HostOs,
    isolated: bool,
    vars: BTreeMap<&'static str, OsString>,
    data_local_dir: PathBuf,
    config_dir: PathBuf,
    custom: Vec<CustomLocation>,
}

impl ScanEnv {
    /// Scan environment for the real user home: reads the allowlisted variables once.
    ///
    /// On Windows and macOS the platform directories come from the OS (they can be redirected);
    /// on Linux they are derived from the home (`XDG_*` values are separate, additive sources).
    pub fn real(home: &Path) -> Self {
        let home = absolute_home(home);
        let home = home.as_path();
        let os = HostOs::current();
        let vars = ENV_ALLOWLIST
            .iter()
            .filter_map(|&name| {
                std::env::var_os(name)
                    .filter(|v| !v.is_empty())
                    .map(|v| (name, v))
            })
            .collect();
        let (mut data_local_dir, mut config_dir) = platform_dirs_for(home, os);
        if os != HostOs::Linux {
            if let Some(d) = dirs::data_local_dir() {
                data_local_dir = d;
            }
            if let Some(d) = dirs::config_dir() {
                config_dir = d;
            }
        }
        Self {
            home: home.to_path_buf(),
            os,
            isolated: false,
            vars,
            data_local_dir,
            config_dir,
            custom: Vec::new(),
        }
    }

    /// Scan environment for an isolated home (`--home`, `CONVOYLENS_HOME`, tests): no
    /// environment variable is read and platform directories are derived from `home`.
    pub fn isolated(home: &Path) -> Self {
        let home = absolute_home(home);
        let home = home.as_path();
        let os = HostOs::current();
        let (data_local_dir, config_dir) = platform_dirs_for(home, os);
        Self {
            home: home.to_path_buf(),
            os,
            isolated: true,
            vars: BTreeMap::new(),
            data_local_dir,
            config_dir,
            custom: Vec::new(),
        }
    }

    /// Simulate another OS's path conventions (tests). Platform directories are re-derived
    /// from the home. This only affects candidate strings, not native path semantics.
    pub fn with_os(mut self, os: HostOs) -> Self {
        self.os = os;
        let (data_local_dir, config_dir) = platform_dirs_for(&self.home, os);
        self.data_local_dir = data_local_dir;
        self.config_dir = config_dir;
        self
    }

    /// Set an allowlisted variable (tests and explicit configuration).
    ///
    /// # Panics
    /// If `name` is not on [`ENV_ALLOWLIST`].
    pub fn with_var(mut self, name: &str, value: impl Into<OsString>) -> Self {
        let key = ENV_ALLOWLIST
            .iter()
            .copied()
            .find(|n| *n == name)
            .unwrap_or_else(|| panic!("{name} is not on the ConvoyLens environment allowlist"));
        let value = value.into();
        if value.is_empty() {
            self.vars.remove(key);
        } else {
            self.vars.insert(key, value);
        }
        self
    }

    /// Add a custom location from the ConvoyLens settings.
    pub fn with_custom(mut self, location: CustomLocation) -> Self {
        self.custom.push(location);
        self
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn os(&self) -> HostOs {
        self.os
    }

    /// `true` when scanning an isolated home (no environment variables are used).
    pub fn is_isolated(&self) -> bool {
        self.isolated
    }

    /// `%LOCALAPPDATA%` (Windows), `~/Library/Application Support` (macOS), `~/.local/share`.
    pub fn data_local_dir(&self) -> &Path {
        &self.data_local_dir
    }

    /// `%APPDATA%` (Windows), `~/Library/Application Support` (macOS), `~/.config`.
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    /// Raw value of an allowlisted variable (`None` when unset, empty or isolated).
    pub fn var_os(&self, name: &str) -> Option<&OsStr> {
        self.vars.get(name).map(OsString::as_os_str)
    }

    /// The value of an allowlisted variable as an absolute, local, normalized path, or
    /// `None` when unset or invalid (see [`ScanEnv::ignored_vars`]). Pure: no file system
    /// access.
    pub fn var_path(&self, name: &str) -> Option<PathBuf> {
        let value = self.var_os(name)?;
        if is_non_file_value(name, value) {
            return None;
        }
        check_user_path(value, self.os).ok()
    }

    /// A candidate from an allowlisted variable holding a path, if set and valid.
    pub fn env_candidate(&self, name: &'static str, role: Role) -> Option<LocationCandidate> {
        self.var_path(name)
            .map(|path| LocationCandidate::new(path, Origin::env(name), role))
    }

    /// Variables that are set but were ignored, with the reason (names only, never values).
    /// Every allowlisted variable is checked, `OPENCODE_DB` included; a documented
    /// non-file value (`OPENCODE_DB=:memory:`) is neither a candidate nor a warning.
    pub fn ignored_vars(&self) -> Vec<(&'static str, EnvValueIssue)> {
        self.vars
            .iter()
            .filter(|(name, value)| !is_non_file_value(name, value))
            .filter_map(|(name, value)| check_user_path(value, self.os).err().map(|e| (*name, e)))
            .collect()
    }

    /// Custom locations that were ignored, as (adapter id, reason) — never the path.
    pub fn ignored_custom(&self) -> Vec<(&str, EnvValueIssue)> {
        self.custom
            .iter()
            .filter_map(|c| {
                check_user_path(c.path.as_os_str(), self.os)
                    .err()
                    .map(|e| (c.adapter_id.as_str(), e))
            })
            .collect()
    }

    /// Custom locations configured for `adapter_id`.
    pub fn custom_locations<'a>(
        &'a self,
        adapter_id: &'a str,
    ) -> impl Iterator<Item = &'a CustomLocation> + 'a {
        self.custom
            .iter()
            .filter(move |c| c.adapter_id == adapter_id)
    }

    /// Custom locations for `adapter_id` as candidates; locations failing the pure path check are
    /// dropped here (pure, before any file system access) and reported by [`ScanEnv::ignored_custom`].
    pub fn custom_candidates(&self, adapter_id: &str) -> Vec<LocationCandidate> {
        self.custom_locations(adapter_id)
            .filter(|c| check_user_path(c.path.as_os_str(), self.os).is_ok())
            .map(|c| LocationCandidate::new(c.path.clone(), Origin::Custom, c.role))
            .collect()
    }

    /// `true` if the user-supplied path `raw` (a variable value or a custom location) passes
    /// the pure path check and is refused by the root rule ([`crate::admit::admit_user_root`]).
    fn denied_user_value(&self, raw: &OsStr) -> Option<crate::admit::Rejection> {
        let path = check_user_path(raw, self.os).ok()?;
        crate::admit::admit_user_root(&path, self.os).err()
    }

    /// **Root rule:** this environment without the variables and custom locations whose
    /// root is, or resolves into, a denylisted directory. The registry scans and watches with
    /// this environment, so no adapter ever receives such a root; the refused roots stay in
    /// `self` and are reported as `Rejected` ([`ScanEnv::denied_root`]). Values failing the pure
    /// path check are kept (they are already dropped before any access and warned about by name).
    ///
    /// Unlike the pure path check this touches the file system (the resolved form; network
    /// syntax is never resolved, and local links, junctions or mapped drives that point to a
    /// network share cannot be detected: documented limit); it runs once per scan, so a link
    /// created after start-up is caught at the next scan (only states that exist when the
    /// location is scanned count; accepted residual risk, see the threat model in `admit.rs`).
    pub fn without_denied_roots(&self) -> ScanEnv {
        let mut env = self.clone();
        env.vars.retain(|name, value| {
            is_non_file_value(name, value) || self.denied_user_value(value).is_none()
        });
        env.custom
            .retain(|c| self.denied_user_value(c.path.as_os_str()).is_none());
        env
    }

    /// Why the user-supplied root behind `candidate` is refused by the root rule:
    /// `Env(name)` is judged by the variable's value (also for locations an adapter derives
    /// from it), `Custom` by the custom location the candidate equals or lies in. `None` for
    /// default origins and admitted roots. Same verdict as [`ScanEnv::without_denied_roots`].
    pub fn denied_root(&self, candidate: &LocationCandidate) -> Option<crate::admit::Rejection> {
        match &candidate.origin {
            Origin::Env(name) => {
                let value = self.var_os(name)?;
                if is_non_file_value(name, value) {
                    return None;
                }
                self.denied_user_value(value)
            }
            Origin::Custom => self
                .custom
                .iter()
                .filter(|c| candidate.path.starts_with(&c.path))
                .find_map(|c| self.denied_user_value(c.path.as_os_str())),
            Origin::Default | Origin::PlatformDefault => None,
        }
    }
}

/// Roles a user may choose for a custom location of each adapter in
/// the order offered in the UI. Pure data. An adapter is listed only with the roles its
/// `location_candidates`/`collect` actually evaluate through [`ScanEnv::custom_candidates`]
/// (filters per adapter: Hermes and Antigravity keep directory roles, OpenCode `DataRoot` and
/// `SqliteFile`, Cursor `EditorUserRoot`, Cline v4 maps `DataRoot`/`AgentRoot`/`SqliteDir` and
/// editor roots, Roo Code `EditorUserRoot` and its custom storage `DataRoot`, Gemini CLI uses
/// the location as its `tmp` folder). Where an adapter passes more roles through than it gives
/// meaning to (Hermes, Antigravity, Gemini CLI), only the documented role is offered.
///
/// These adapters read a custom location exactly like the candidate of their environment
/// variable: Claude Code like `CLAUDE_CONFIG_DIR`, Codex like `CODEX_HOME`
/// (`AgentRoot`) and `CODEX_SQLITE_HOME` (`SqliteDir`), Grok like `GROK_HOME`, Copilot CLI
/// like `COPILOT_HOME`, Aider like `AIDER_ANALYTICS_LOG` (`AnalyticsFile`) and T3 Code like
/// `T3CODE_HOME` (`DataRoot`, the base folder holding `userdata`).
pub const CUSTOM_LOCATION_ROLES: &[(&str, &[Role])] = &[
    ("claude-code", &[Role::AgentRoot]),
    ("codex", &[Role::AgentRoot, Role::SqliteDir]),
    ("grok", &[Role::AgentRoot]),
    ("copilot-cli", &[Role::AgentRoot]),
    ("aider", &[Role::AnalyticsFile]),
    ("hermes", &[Role::AgentRoot]),
    ("t3-code", &[Role::DataRoot]),
    ("opencode", &[Role::DataRoot, Role::SqliteFile]),
    ("gemini-cli", &[Role::DataRoot]),
    ("antigravity", &[Role::DataRoot]),
    ("cursor", &[Role::EditorUserRoot]),
    (
        "cline",
        &[
            Role::AgentRoot,
            Role::DataRoot,
            Role::SqliteDir,
            Role::EditorUserRoot,
        ],
    ),
    ("roo-code", &[Role::DataRoot, Role::EditorUserRoot]),
];

/// The roles allowed for custom locations of `adapter_id` (empty for unknown adapters and for
/// adapters without custom-location support); see [`CUSTOM_LOCATION_ROLES`].
pub fn custom_location_roles(adapter_id: &str) -> &'static [Role] {
    CUSTOM_LOCATION_ROLES
        .iter()
        .find(|(id, _)| *id == adapter_id)
        .map_or(&[], |(_, roles)| roles)
}

/// Store sub-folders an adapter appends to the location it was configured with:
/// `(adapter id, sub-folder)`. T3 Code lists `<base>/userdata` as its candidate, but the
/// location itself is the base folder (`~/.t3`, `T3CODE_HOME` or the custom base the user
/// picked). Every other adapter lists the configured location itself and derives its store
/// folders (`sessions`, `projects`, `storage`, …) below it at scan time.
pub const DERIVED_STORE_SUBFOLDERS: &[(&str, &str)] = &[("t3-code", "userdata")];

/// **Admission root of a candidate.** The root under which everything of the
/// candidate `path` is admitted ([`crate::admit::admit_dir`]`(root, sub)`): the location as it
/// was configured (default, variable or custom). For adapters in [`DERIVED_STORE_SUBFOLDERS`]
/// that is the base folder above the derived store sub-folder, so the sub-folder is admitted
/// *below* the configured root and refused when it is a link or reparse point; for every other
/// adapter it is the candidate itself. Pure (no file system access).
pub fn admission_root<'a>(adapter_id: &str, path: &'a Path) -> &'a Path {
    DERIVED_STORE_SUBFOLDERS
        .iter()
        .find(|(id, _)| *id == adapter_id)
        .and_then(|(_, sub)| {
            (path.file_name() == Some(OsStr::new(sub)))
                .then(|| path.parent())
                .flatten()
        })
        .unwrap_or(path)
}

/// Deduplication key of a location path (comparison key from
/// `convoylens_core::paths::compare_forms`; network paths are compared lexically there, so no
/// network share is ever contacted).
pub fn dedup_key(path: &Path) -> PathBuf {
    convoylens_core::paths::compare_forms(path)
        .map(|f| f.resolved)
        .unwrap_or_else(|| path.to_path_buf())
}

/// Drop later candidates that point to the same place as an earlier one ([`dedup_key`]). The
/// order of `candidates` is the priority order. Callers drop user-supplied candidates refused
/// by the pure path check ([`refused_user_candidate`]) **before** calling this.
pub fn dedup_candidates(candidates: Vec<LocationCandidate>) -> Vec<LocationCandidate> {
    let mut seen = std::collections::HashSet::new();
    candidates
        .into_iter()
        .filter(|c| seen.insert(dedup_key(&c.path)))
        .collect()
}

/// **Custom locations from `settings.json`:** the one implementation the desktop backend
/// (start, add) and the CLI (read-only load) call. Validation never echoes a path: warnings name the adapter (display
/// name) and a fixed reason; unknown adapter keys are only counted.
///
/// * [`custom::check_custom_location`] — path rules, the root rule and, for an
///   existing path, file admission including the file type (pick and load alike).
/// * [`custom::is_duplicate`] — only an own entry (compared by [`dedup_key`]) or an **admitted**
///   candidate of the adapter blocks; a refused default (e.g. a link) never does.
/// * [`custom::validate_agent_locations`] — the load: every entry gets the full check, the
///   limit counts only valid entries, missing paths stay (`missing`), ignored entries are
///   reported but stay in `settings.json`.
/// * [`custom::custom_locations_conflict`] — every future root (derived candidates such as T3
///   `userdata` included, compared resolved) against the data folder.
/// * [`custom::bootstrap_custom_locations`] — start-up steps 1–3, read-only (desktop start, CLI).
pub mod custom {
    use super::{
        CustomLocation, HostOs, LocationCandidate, Origin, Role, ScanEnv, admission_root,
        check_user_path, custom_location_roles, refused_user_candidate,
    };
    use crate::admit::{admit_dir, admit_explicit_file, admit_user_root};
    use crate::registry::AdapterRegistry;
    use convoylens_core::paths::{
        compare_forms, conflicts_with_monitored_roots, ensure_local_path, is_within_any,
        settings_path_in,
    };
    use convoylens_core::settings::{
        AgentLocationEntry, AgentLocations, AppSettings, MAX_AGENT_LOCATIONS_PER_ADAPTER,
        load_settings,
    };
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    /// Validated custom locations per adapter ID.
    pub type LocationMap = BTreeMap<String, Vec<AgentLocationEntry>>;

    /// Why a custom location is refused or ignored (the texts never contain a path).
    pub const REASON_ROOT: &str = "a drive or file-system root cannot be a location";
    pub const REASON_HOME: &str = "the home folder or a folder containing it cannot be a location";
    pub const REASON_DATA_DIR: &str = "overlaps the ConvoyLens data folder";
    pub const REASON_DUPLICATE: &str = "already a search location of this adapter";
    pub const REASON_LIMIT: &str = "at most 8 custom locations per adapter";
    pub const REASON_ROLE: &str = "this location type is not supported for this adapter";
    pub const REASON_UNKNOWN_ADAPTER: &str = "unknown adapter";
    pub const REASON_UNRESOLVED: &str = "the location cannot be resolved";
    pub const REASON_NOT_LOCAL_DRIVE: &str = "not a local drive path";

    /// `true` for a file system root under the conventions of `os` (`/`, `C:\`, `\\?\C:\`).
    /// Lexical; `raw` already passed [`check_user_path`].
    pub fn is_fs_root(raw: &str, os: HostOs) -> bool {
        match os {
            HostOs::Windows => {
                let t = raw.strip_prefix(r"\\?\").unwrap_or(raw);
                let b = t.as_bytes();
                b.len() >= 2
                    && b[0].is_ascii_alphabetic()
                    && b[1] == b':'
                    && b[2..].iter().all(|c| *c == b'\\' || *c == b'/')
            }
            HostOs::Linux | HostOs::Macos => raw.bytes().all(|c| c == b'/'),
        }
    }

    /// The pure path checks of a custom location (path rules):
    /// absolute, local, normalized (before any file system access), then no file system root
    /// and neither the home nor one of its ancestors. A foreign `os` (pure tests) skips the
    /// native checks. Fail closed when the home comparison cannot be resolved.
    pub fn check_location_path(
        raw: &str,
        os: HostOs,
        home: &Path,
    ) -> Result<PathBuf, &'static str> {
        let path =
            check_user_path(std::ffi::OsStr::new(raw), os).map_err(|issue| issue.reason())?;
        if is_fs_root(raw, os) {
            return Err(REASON_ROOT);
        }
        if os == HostOs::current() {
            // Native check (Windows: drive letter, no device/verbatim non-disk prefix).
            ensure_local_path(&path, "custom location").map_err(|_| REASON_NOT_LOCAL_DRIVE)?;
            match is_within_any(home, std::slice::from_ref(&path)) {
                Some(false) => {}
                Some(true) => return Err(REASON_HOME),
                None => return Err(REASON_UNRESOLVED),
            }
        }
        Ok(path)
    }

    /// The full check of one custom location, identical for `pick_agent_location` and for
    /// loading `settings.json`: allowed role, [`check_location_path`], the root
    /// rule and — for a path that exists — file admission for its role (a folder root may be a link;
    /// a single file must pass the explicit-file admission, file type included). A missing
    /// path is accepted (shown as `missing`). Foreign path conventions (`base_env.os()` is not
    /// the host OS, pure tests) never touch the file system.
    pub fn check_custom_location(
        base_env: &ScanEnv,
        adapter_id: &str,
        role: Role,
        raw: &str,
    ) -> Result<PathBuf, &'static str> {
        if !custom_location_roles(adapter_id).contains(&role) {
            return Err(REASON_ROLE);
        }
        let os = base_env.os();
        let path = check_location_path(raw, os, base_env.home())?;
        admit_user_root(&path, os).map_err(|r| r.reason())?;
        if os == HostOs::current() && std::fs::symlink_metadata(&path).is_ok() {
            if role.is_file() {
                admit_explicit_file(&path, role).map_err(|r| r.reason())?;
            } else {
                admit_dir(&path, &path).map_err(|r| r.reason())?;
            }
        }
        Ok(path)
    }

    /// `true` if `a` and `b` name the same place (resolved or lexical comparison form).
    fn same_place(a: &Path, b: &Path) -> bool {
        match (compare_forms(a), compare_forms(b)) {
            (Some(a), Some(b)) => a.resolved == b.resolved || a.lexical == b.lexical,
            _ => a == b,
        }
    }

    /// `true` if `candidate` (a default, platform or variable location) is admitted the way the
    /// scan admits it: not refused by the pure path check or the root rule, a single file passing the
    /// explicit-file admission, a folder admitted below its admission root. A refused
    /// candidate — e.g. a default analytics log that is a link — never blocks a pick.
    fn candidate_admitted(adapter_id: &str, candidate: &LocationCandidate, env: &ScanEnv) -> bool {
        if refused_user_candidate(candidate, env.os()).is_some()
            || env.denied_root(candidate).is_some()
        {
            return false;
        }
        if env.os() != HostOs::current() {
            // Foreign conventions (pure tests): nothing is probed.
            return false;
        }
        if candidate.role.is_file() {
            std::fs::symlink_metadata(&candidate.path).is_ok()
                && admit_explicit_file(&candidate.path, candidate.role).is_ok()
        } else {
            admit_dir(admission_root(adapter_id, &candidate.path), &candidate.path).is_ok()
        }
    }

    /// **Duplicate.** `path` duplicates an own entry `own` of the adapter
    /// (compared by the comparison key, so the same base folder twice is one location — also
    /// for T3, whose candidates are `<base>/userdata`), or one of the locations it would add
    /// (derived candidates included) is the same place as an **admitted** default, platform or
    /// variable candidate of the adapter. Refused candidates never count.
    pub fn is_duplicate(
        registry: &AdapterRegistry,
        base_env: &ScanEnv,
        adapter_id: &str,
        role: Role,
        path: &Path,
        own: &[AgentLocationEntry],
    ) -> bool {
        if own.iter().any(|e| same_place(Path::new(&e.path), path)) {
            return true;
        }
        let Some(adapter) = registry.adapters().iter().find(|a| a.id() == adapter_id) else {
            return false;
        };
        let with_new = base_env.clone().with_custom(CustomLocation {
            adapter_id: adapter_id.to_string(),
            path: path.to_path_buf(),
            role,
        });
        let mut new: Vec<PathBuf> = adapter
            .location_candidates(&with_new)
            .into_iter()
            .filter(|c| c.origin == Origin::Custom)
            .map(|c| c.path)
            .collect();
        if new.is_empty() {
            // The adapter merged the new location into a lexically equal earlier candidate
            // (e.g. Gemini CLI drops lexical repeats): compare the location itself.
            new.push(path.to_path_buf());
        }
        adapter
            .location_candidates(base_env)
            .iter()
            .filter(|c| c.origin != Origin::Custom)
            .filter(|c| new.iter().any(|n| same_place(n, &c.path)))
            .any(|c| candidate_admitted(adapter_id, c, base_env))
    }

    /// Display name of a registered adapter (warnings name adapters, never paths or raw keys).
    pub fn adapter_display_name(
        registry: &AdapterRegistry,
        adapter_id: &str,
    ) -> Option<&'static str> {
        registry
            .adapters()
            .iter()
            .find(|a| a.id() == adapter_id)
            .map(|a| a.display_name())
    }

    /// The end of every warning about an ignored `settings.json` entry: how to
    /// get rid of it. No path.
    pub fn remove_from_settings_hint(count: usize) -> &'static str {
        if count == 1 {
            "remove it from settings.json"
        } else {
            "remove them from settings.json"
        }
    }

    /// Result of validating `agent_locations` from `settings.json` (start-up step 2).
    #[derive(Debug, Default, Clone)]
    pub struct ValidatedLocations {
        /// The effective custom locations (valid entries only, at most 8 per adapter).
        pub map: LocationMap,
        /// Warnings naming only adapters (display name) and fixed reasons.
        pub warnings: Vec<String>,
    }

    /// **Start-up step 2.** Every entry gets the full check of
    /// [`check_custom_location`] and [`is_duplicate`] (compared with the earlier valid entries
    /// of its adapter); the limit of [`MAX_AGENT_LOCATIONS_PER_ADAPTER`] counts only valid
    /// entries. Entries of unknown adapters, malformed, invalid and surplus entries are
    /// ignored with a warning without path — and stay in `settings.json`: this function only
    /// reads `raw`. A path that does not exist (yet) is kept: it is shown as `missing`.
    pub fn validate_agent_locations(
        raw: &AgentLocations,
        registry: &AdapterRegistry,
        base_env: &ScanEnv,
    ) -> ValidatedLocations {
        let mut out = ValidatedLocations::default();
        let mut unknown = 0usize;
        for (key, count) in &raw.malformed {
            match adapter_display_name(registry, key) {
                Some(name) => out.warnings.push(format!(
                    "Settings: {count} custom location(s) for {name} ignored: not a valid entry (path and role); {}",
                    remove_from_settings_hint(*count)
                )),
                None => unknown += count,
            }
        }
        for (adapter_id, entries) in &raw.entries {
            let Some(name) = adapter_display_name(registry, adapter_id) else {
                unknown += entries.len();
                continue;
            };
            let mut kept: Vec<AgentLocationEntry> = Vec::new();
            for entry in entries {
                let verdict = check_custom_location(base_env, adapter_id, entry.role, &entry.path)
                    .and_then(|path| {
                        if is_duplicate(registry, base_env, adapter_id, entry.role, &path, &kept) {
                            Err(REASON_DUPLICATE)
                        } else if kept.len() >= MAX_AGENT_LOCATIONS_PER_ADAPTER {
                            Err(REASON_LIMIT)
                        } else {
                            Ok(())
                        }
                    });
                match verdict {
                    Ok(()) => kept.push(entry.clone()),
                    Err(reason) => out.warnings.push(format!(
                        "Settings: custom location for {name} ignored: {reason}; {}",
                        remove_from_settings_hint(1)
                    )),
                }
            }
            if !kept.is_empty() {
                out.map.insert(adapter_id.clone(), kept);
            }
        }
        if unknown > 0 {
            out.warnings.push(format!(
                "Settings: {unknown} custom location(s) for an unknown adapter ignored; {}",
                remove_from_settings_hint(unknown)
            ));
        }
        out
    }

    /// `ScanEnv` of `base` plus every custom location of `locations`.
    pub fn env_with_custom(base: &ScanEnv, locations: &LocationMap) -> ScanEnv {
        let mut env = base.clone();
        for (adapter_id, entries) in locations {
            for entry in entries {
                env = env.with_custom(CustomLocation {
                    adapter_id: adapter_id.clone(),
                    path: PathBuf::from(&entry.path),
                    role: entry.role,
                });
            }
        }
        env
    }

    /// Every protected root with custom locations: the registry's roots for
    /// `env` — every candidate, derived ones such as T3 `<base>/userdata` included — plus each
    /// custom path itself, in case an adapter does not list one of them (fail closed).
    pub fn protected_roots_with_custom(
        registry: &AdapterRegistry,
        env: &ScanEnv,
        locations: &LocationMap,
    ) -> Vec<PathBuf> {
        let mut roots = registry.protected_roots(env);
        roots.extend(
            locations
                .values()
                .flatten()
                .map(|entry| PathBuf::from(&entry.path)),
        );
        roots.sort();
        roots.dedup();
        roots
    }

    /// `true` if the data folder `data_dir` is equal to, inside or an
    /// ancestor of any root the scan would have with `locations`: static roots, variables,
    /// every custom location and every candidate derived from it, each compared lexically and
    /// resolved (a derived `userdata` link into the data folder is a conflict). The desktop
    /// start (memory mode) and `pick_agent_location` (refusal before anything is written) call
    /// this same function.
    pub fn custom_locations_conflict(
        registry: &AdapterRegistry,
        base_env: &ScanEnv,
        locations: &LocationMap,
        data_dir: &Path,
    ) -> bool {
        conflicts_with_monitored_roots(
            data_dir,
            &protected_roots_with_custom(
                registry,
                &env_with_custom(base_env, locations),
                locations,
            ),
        )
    }

    /// Display names of the adapters whose custom locations alone overlap the data folder
    /// (never a path).
    pub fn conflicting_adapters(
        registry: &AdapterRegistry,
        base_env: &ScanEnv,
        locations: &LocationMap,
        data_dir: &Path,
    ) -> Vec<&'static str> {
        locations
            .iter()
            .filter(|(adapter_id, entries)| {
                let single: LocationMap =
                    BTreeMap::from([((*adapter_id).clone(), (*entries).clone())]);
                custom_locations_conflict(registry, base_env, &single, data_dir)
            })
            .filter_map(|(adapter_id, _)| adapter_display_name(registry, adapter_id))
            .collect()
    }

    /// Outcome of [`bootstrap_custom_locations`] (start-up steps 1–3).
    #[derive(Debug, Clone, Default)]
    pub struct CustomBootstrap {
        /// Step 1: the data folder overlaps a static or variable location; `settings.json` was
        /// not read.
        pub data_dir_conflict: bool,
        /// The settings read from `<data dir>/settings.json` (defaults when none was read),
        /// with the raw `agent_locations` exactly as in the file.
        pub settings: AppSettings,
        /// Step 2: the effective custom locations and the load warnings.
        pub validated: ValidatedLocations,
        /// Step 3: adapters whose custom locations overlap the data folder (memory mode when
        /// not empty or when [`CustomBootstrap::custom_conflict`] is set).
        pub culprits: Vec<&'static str>,
        /// Step 3: the complete roots overlap the data folder.
        pub custom_conflict: bool,
    }

    /// **Start-up steps 1–3, read-only.** Step 1: check `data_dir` against the static
    /// and variable locations of `base_env`; step 2: only then read `settings.json` (never
    /// written here) and validate its custom locations ([`validate_agent_locations`]); step 3:
    /// check the data folder against the complete roots ([`custom_locations_conflict`]). The
    /// desktop start and `convoylens` (`--json`, `--doctor`) both call this.
    pub fn bootstrap_custom_locations(
        registry: &AdapterRegistry,
        base_env: &ScanEnv,
        data_dir: Option<&Path>,
    ) -> CustomBootstrap {
        let mut out = CustomBootstrap::default();
        let Some(dir) = data_dir else {
            return out;
        };
        if conflicts_with_monitored_roots(dir, &registry.protected_roots(base_env)) {
            out.data_dir_conflict = true;
            return out;
        }
        out.settings = load_settings(Some(&settings_path_in(dir)));
        out.validated = validate_agent_locations(&out.settings.agent_locations, registry, base_env);
        if custom_locations_conflict(registry, base_env, &out.validated.map, dir) {
            out.custom_conflict = true;
            out.culprits = conflicting_adapters(registry, base_env, &out.validated.map, dir);
        }
        out
    }

    /// Notice when the data folder overlaps custom locations (desktop memory mode, CLI error):
    /// names the adapters, never a path.
    pub fn custom_location_conflict_notice(adapters: &[&str]) -> String {
        match adapters {
            [] => "The data folder overlaps a custom location. Remove it from settings.json or set CONVOYLENS_DATA_DIR.".to_string(),
            [one] => format!(
                "The data folder overlaps a custom location of {one}. Remove it from settings.json or set CONVOYLENS_DATA_DIR."
            ),
            [init @ .., last] => format!(
                "The data folder overlaps custom locations of {} and {last}. Remove them from settings.json or set CONVOYLENS_DATA_DIR.",
                init.join(", ")
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_env_never_reads_variables_and_derives_platform_dirs() {
        let env = ScanEnv::isolated(Path::new("/h"));
        assert!(env.is_isolated());
        assert!(env.var_os("CODEX_HOME").is_none());
        let win = env.clone().with_os(HostOs::Windows);
        assert_eq!(win.data_local_dir(), Path::new("/h/AppData/Local"));
        assert_eq!(win.config_dir(), Path::new("/h/AppData/Roaming"));
        let mac = env.with_os(HostOs::Macos);
        assert_eq!(
            mac.data_local_dir(),
            Path::new("/h/Library/Application Support")
        );
    }

    #[test]
    fn env_values_must_be_absolute_local_paths() {
        // Explicit path conventions: the result must not depend on the test host.
        let env = ScanEnv::isolated(Path::new("/h"))
            .with_os(HostOs::Linux)
            .with_var("CODEX_HOME", "/data/codex")
            .with_var("GROK_HOME", "relative/grok")
            .with_var("HERMES_HOME", "");
        assert_eq!(
            env.var_path("CODEX_HOME"),
            Some(PathBuf::from("/data/codex"))
        );
        assert_eq!(env.var_path("GROK_HOME"), None);
        assert_eq!(env.var_os("HERMES_HOME"), None);
        assert_eq!(
            env.ignored_vars(),
            vec![("GROK_HOME", EnvValueIssue::NotAbsolute)]
        );
        let c = env.env_candidate("CODEX_HOME", Role::AgentRoot).unwrap();
        assert_eq!(c.origin, Origin::env("CODEX_HOME"));
    }

    #[test]
    #[should_panic(expected = "allowlist")]
    fn variables_outside_the_allowlist_are_refused() {
        let _ = ScanEnv::isolated(Path::new("/h")).with_var("PATH", "/usr/bin");
    }

    /// `OPENCODE_DB=:memory:` (an in-memory OpenCode database) selects no file.
    #[test]
    fn in_memory_opencode_db_is_neither_candidate_nor_warning() {
        let env = ScanEnv::isolated(Path::new("/h"))
            .with_os(HostOs::Linux)
            .with_var("OPENCODE_DB", ":memory:");
        assert!(env.var_path("OPENCODE_DB").is_none());
        assert!(env.env_candidate("OPENCODE_DB", Role::SqliteFile).is_none());
        assert!(env.ignored_vars().is_empty());
    }

    /// The Cline v4 variables are allowlisted (usable via `with_var`, `var_path` and
    /// `env_candidate`, checked like every other value); the team and sandbox
    /// directories are not.
    #[test]
    fn cline_variables_are_allowlisted() {
        const CLINE_VARS: [&str; 4] = [
            "CLINE_DIR",
            "CLINE_DATA_DIR",
            "CLINE_SESSION_DATA_DIR",
            "CLINE_DB_DATA_DIR",
        ];
        for name in CLINE_VARS {
            assert!(ENV_ALLOWLIST.contains(&name), "{name}");
        }
        for name in ["CLINE_TEAM_DATA_DIR", "CLINE_SANDBOX_DATA_DIR"] {
            assert!(!ENV_ALLOWLIST.contains(&name), "{name}");
        }
        for (os, base) in [
            (HostOs::Linux, "/srv/cline-synthetic"),
            (HostOs::Macos, "/Volumes/cline-synthetic"),
            (HostOs::Windows, r"D:\cline-synthetic"),
        ] {
            let mut env = ScanEnv::isolated(Path::new("/h")).with_os(os);
            for name in CLINE_VARS {
                env = env.with_var(name, format!("{base}-{name}"));
            }
            assert!(env.ignored_vars().is_empty(), "{os:?}");
            for name in CLINE_VARS {
                let expected = PathBuf::from(format!("{base}-{name}"));
                assert_eq!(env.var_path(name), Some(expected.clone()), "{os:?} {name}");
                let c = env.env_candidate(name, Role::DataRoot).unwrap();
                assert_eq!(c.path, expected);
                assert_eq!(c.origin, Origin::env(name));
            }
        }
        // Invalid values are reported by name only, like every other variable.
        let env = ScanEnv::isolated(Path::new("/h"))
            .with_os(HostOs::Linux)
            .with_var("CLINE_DIR", "relative/CANARY_CLINE_VALUE")
            .with_var("CLINE_DATA_DIR", "/x/CANARY_CLINE_VALUE/../data")
            .with_var("CLINE_SESSION_DATA_DIR", "/srv/sessions");
        assert_eq!(env.var_path("CLINE_DIR"), None);
        assert_eq!(env.env_candidate("CLINE_DATA_DIR", Role::DataRoot), None);
        assert_eq!(
            env.ignored_vars(),
            vec![
                ("CLINE_DATA_DIR", EnvValueIssue::NotNormalized),
                ("CLINE_DIR", EnvValueIssue::NotAbsolute),
            ]
        );
    }

    /// `OPENCODE_DB` is no longer hidden from `ignored_vars`. A relative,
    /// non-normalized or (Windows) drive-relative or UNC value gives no candidate and is
    /// reported by name; an absolute local value is accepted and not reported.
    #[test]
    fn invalid_opencode_db_is_reported_by_name() {
        for (os, raw, issue) in [
            (
                HostOs::Linux,
                "opencode-local.db",
                EnvValueIssue::NotAbsolute,
            ),
            (HostOs::Linux, "sub/x.db", EnvValueIssue::NotAbsolute),
            (HostOs::Linux, "../x.db", EnvValueIssue::NotAbsolute),
            (
                HostOs::Linux,
                "/x/../opencode.db",
                EnvValueIssue::NotNormalized,
            ),
            (HostOs::Macos, "opencode.db", EnvValueIssue::NotAbsolute),
            (HostOs::Windows, r"C:x.db", EnvValueIssue::NotAbsolute),
            (
                HostOs::Windows,
                "/x/opencode.db",
                EnvValueIssue::NotAbsolute,
            ),
            (
                HostOs::Windows,
                r"\\srv-synthetic.invalid\s\opencode.db",
                EnvValueIssue::NetworkPath,
            ),
        ] {
            let env = ScanEnv::isolated(Path::new("/h"))
                .with_os(os)
                .with_var("OPENCODE_DB", raw);
            assert_eq!(env.var_path("OPENCODE_DB"), None, "{os:?} {raw}");
            assert_eq!(env.env_candidate("OPENCODE_DB", Role::SqliteFile), None);
            assert_eq!(
                env.ignored_vars(),
                vec![("OPENCODE_DB", issue)],
                "{os:?} {raw}"
            );
        }
        for (os, raw) in [
            (HostOs::Linux, "/data/opencode.db"),
            (HostOs::Macos, "/Volumes/data/opencode.db"),
            (HostOs::Windows, r"D:\data\opencode.db"),
        ] {
            let env = ScanEnv::isolated(Path::new("/h"))
                .with_os(os)
                .with_var("OPENCODE_DB", raw);
            assert!(env.ignored_vars().is_empty(), "{os:?} {raw}");
            let c = env.env_candidate("OPENCODE_DB", Role::SqliteFile).unwrap();
            assert_eq!(c.path, PathBuf::from(raw));
            assert_eq!(c.origin, Origin::env("OPENCODE_DB"));
        }
    }

    /// A home without a root is made absolute once (current directory); rooted homes are
    /// kept unchanged. Pure apart from reading the current directory.
    #[test]
    fn relative_home_is_made_absolute() {
        let cwd = std::env::current_dir().unwrap();
        let env = ScanEnv::isolated(Path::new("rel-synthetic-home"));
        assert!(env.home().is_absolute());
        assert_eq!(
            env.home(),
            std::path::absolute(cwd.join("rel-synthetic-home")).unwrap()
        );
        assert_eq!(
            absolute_home(Path::new("rel-synthetic-home")),
            env.home(),
            "ScanEnv::real uses the same conversion"
        );
        assert_eq!(ScanEnv::isolated(Path::new("/h")).home(), Path::new("/h"));
    }

    /// Variable values and custom locations must be absolute, local and normalized; the
    /// check is pure and follows the conventions of the given OS (explicit `HostOs`).
    #[test]
    fn user_paths_must_be_normalized() {
        let linux = HostOs::Linux;
        let win = HostOs::Windows;
        for (raw, os) in [
            ("/x/../y", linux),
            ("/x/./y", linux),
            ("/x/y/..", linux),
            ("/x/y/.", linux),
            (r"C:\x\..\y", win),
            (r"C:\x\.\y", win),
            ("C:/x/../y", win),
            (r"\\?\C:\x\..\y", win),
        ] {
            assert_eq!(
                check_user_path(OsStr::new(raw), os),
                Err(EnvValueIssue::NotNormalized),
                "{raw}"
            );
        }
        for (raw, os) in [
            ("/x/..y/.z/y..", linux),
            ("/x/a.b", linux),
            (r"C:\x\..y", win),
            // `\` is an ordinary file-name byte under Unix conventions.
            (r"/x/a\..\b", linux),
        ] {
            assert_eq!(
                check_user_path(OsStr::new(raw), os),
                Ok(PathBuf::from(raw)),
                "{raw}"
            );
        }
        // Order: network before relative before normalization.
        assert_eq!(
            check_user_path(OsStr::new(r"\\srv-synthetic.invalid\s\..\x"), win),
            Err(EnvValueIssue::NetworkPath)
        );
        assert_eq!(
            check_user_path(OsStr::new("x/../y"), linux),
            Err(EnvValueIssue::NotAbsolute)
        );
        let env = ScanEnv::isolated(Path::new("/h"))
            .with_os(linux)
            .with_var("XDG_DATA_HOME", "/x/CANARY/../data");
        assert_eq!(env.var_path("XDG_DATA_HOME"), None);
        assert_eq!(
            env.ignored_vars(),
            vec![("XDG_DATA_HOME", EnvValueIssue::NotNormalized)]
        );
    }

    #[test]
    fn windows_network_and_device_paths_are_rejected() {
        let os = HostOs::Windows;
        for raw in [
            r"\\server\share\codex",
            "//server/share/codex",
            r"\\?\UNC\server\share",
            r"\\.\pipe\x",
        ] {
            assert!(is_network_path(OsStr::new(raw), os), "{raw}");
            assert!(!is_absolute_local(OsStr::new(raw), os), "{raw}");
        }
        for raw in [r"C:\Users\u\.codex", "D:/data", r"\\?\C:\Users\u"] {
            assert!(!is_network_path(OsStr::new(raw), os), "{raw}");
            assert!(is_absolute_local(OsStr::new(raw), os), "{raw}");
        }
        assert!(!is_absolute_local(OsStr::new(r"C:relative"), os));
        assert!(!is_network_path(OsStr::new("//srv/x"), HostOs::Linux));
        assert!(!is_network_path(OsStr::new(r"\\srv\x"), HostOs::Macos));
        // Multi-byte characters right after the verbatim prefix never panic.
        for raw in [r"\\?\UN€x", r"\\?\ÄÖÜ\x", r"\\?\a€b", r"\\?\UN", r"\\?\€"] {
            assert!(!is_network_path(OsStr::new(raw), os), "{raw}");
        }
        assert!(is_network_path(OsStr::new(r"\\?\unc\srv\€"), os));
        assert!(is_absolute_local(OsStr::new("/x"), HostOs::Macos));
        assert!(!is_absolute_local(OsStr::new("/x"), HostOs::Windows));
        let env = ScanEnv::isolated(Path::new("/h"))
            .with_os(os)
            .with_var("CODEX_HOME", r"\\server\share");
        assert_eq!(
            env.ignored_vars(),
            vec![("CODEX_HOME", EnvValueIssue::NetworkPath)]
        );
    }

    #[test]
    fn custom_candidates_are_filtered_by_adapter() {
        // Explicit Linux conventions: `/x/codex` is not absolute under Windows rules, so the
        // test must not depend on the host OS (CI runs on windows-latest).
        let env = ScanEnv::isolated(Path::new("/h"))
            .with_os(HostOs::Linux)
            .with_custom(CustomLocation {
                adapter_id: "codex".into(),
                path: PathBuf::from("/x/codex"),
                role: Role::AgentRoot,
            });
        assert_eq!(env.custom_candidates("codex").len(), 1);
        assert!(env.custom_candidates("claude-code").is_empty());
    }

    #[test]
    fn dedup_keeps_first_candidate_per_place() {
        let a = LocationCandidate::new(
            PathBuf::from("/h/.codex"),
            Origin::env("CODEX_HOME"),
            Role::AgentRoot,
        );
        let b = LocationCandidate::at_default(PathBuf::from("/h/./.codex"), Role::AgentRoot);
        let c = LocationCandidate::at_default(PathBuf::from("/h/.other"), Role::AgentRoot);
        let out = dedup_candidates(vec![a.clone(), b, c.clone()]);
        assert_eq!(out, vec![a, c]);
    }
}
