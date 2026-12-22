//! Single source of truth for the ConvoyLens application data directory.
//!
//! ConvoyLens writes ONLY to one validated application data directory containing
//! [`SETTINGS_FILENAME`], [`PRICE_CATALOG_FILENAME`], and [`CACHE_FILENAME`].
//!
//! Resolution precedence (see [`resolve_data_dir_with`]):
//! 1. `CONVOYLENS_DATA_DIR`: explicit absolute directory without symlink components that is
//!    neither inside nor an ancestor of a monitored agent root ([`monitored_agent_roots`]).
//!    An invalid value yields [`DataDirResolution::InvalidOverride`] — never a silent fallback
//!    to the real home.
//! 2. Isolated home (`--home` / `CONVOYLENS_HOME`): `<home>/Data/convoylens`.
//! 3. OS default `dirs::data_local_dir()/convoylens`.

use std::ffi::OsStr;
use std::io;
use std::path::{Component, Path, PathBuf};

pub const APP_DIR_NAME: &str = "convoylens";
pub const SETTINGS_FILENAME: &str = "settings.json";
pub const CACHE_FILENAME: &str = "cache.db";
pub const PRICE_CATALOG_FILENAME: &str = "openrouter-prices.json";
pub const ENV_DATA_DIR: &str = "CONVOYLENS_DATA_DIR";
pub const ENV_HOME: &str = "CONVOYLENS_HOME";

/// Outcome of resolving the application data directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataDirResolution {
    /// A usable data directory path (it may not exist yet).
    Resolved(PathBuf),
    /// An explicit override (`CONVOYLENS_DATA_DIR` or isolated home) was set but is unsafe.
    /// Callers must fall back to in-memory state and must NOT touch the real user home.
    InvalidOverride(String),
    /// No home / OS data directory could be determined.
    Unavailable,
}

impl DataDirResolution {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Resolved(p) => Some(p.as_path()),
            _ => None,
        }
    }

    pub fn into_path(self) -> Option<PathBuf> {
        match self {
            Self::Resolved(p) => Some(p),
            _ => None,
        }
    }
}

/// `true` only if `path` exists and is itself a symbolic link (the link is not followed).
pub fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// Agent dot-directories (relative to the user home) monitored by ConvoyLens adapters.
const MONITORED_DOTDIRS: [&str; 10] = [
    ".claude", ".codex", ".grok", ".hermes", ".t3", ".gemini", ".copilot", ".aider", ".cursor",
    ".cline",
];

/// Editor products whose user-data directories hold Cline / Roo Code / Cursor stores.
const EDITOR_PRODUCTS: [&str; 7] = [
    "Code",
    "Code - Insiders",
    "Code - OSS",
    "VSCodium",
    "VSCodium - Insiders",
    "Cursor",
    "Windsurf",
];

/// Remote/server editor data directories (relative to the user home).
const EDITOR_SERVER_DIRS: [&str; 8] = [
    ".vscode-server",
    ".vscode-server-insiders",
    ".vscode-server-oss",
    ".vscodium-server",
    ".vscodium-server-insiders",
    ".vscode-remote",
    ".cursor-server",
    ".windsurf-server",
];

/// Flatpak application directories of editors (relative to the user home).
const EDITOR_FLATPAK_IDS: [&str; 5] = [
    "com.visualstudio.code",
    "com.visualstudio.code.insiders",
    "com.visualstudio.code.oss",
    "com.vscodium.codium",
    "com.vscodium.codium-insiders",
];

/// Additional monitored agent files/directories (relative to the user home).
const MONITORED_EXTRA_PATHS: [&[&str]; 9] = [
    &[".claude.json"],
    &[".aider.analytics.jsonl"],
    &[".config", "aider"],
    &[".local", "share", "opencode"],
    &["Library", "Application Support", "opencode"],
    &["AppData", "Roaming", "opencode"],
    &["AppData", "Local", "hermes"],
    &[".gemini", "antigravity"],
    // Gemini CLI under the macOS Seatbelt sandbox (`SANDBOX=sandbox-exec`).
    &[".cache", ".gemini"],
];

/// Every monitored agent root under `home` (dot-directories, Claude's `.claude.json`, Aider,
/// OpenCode, Hermes on Windows, and the editor user-data, server and Flatpak directories used by
/// Cline / Roo Code / Cursor on every platform layout). ConvoyLens must never write into — or use
/// as its data directory — any of these paths, their children, or their ancestors.
///
/// Locations from environment variables and custom settings are added by the adapter registry
/// (`AdapterRegistry::protected_roots`).
pub fn monitored_agent_roots(home: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = MONITORED_DOTDIRS.iter().map(|d| home.join(d)).collect();
    roots.extend(MONITORED_EXTRA_PATHS.iter().map(|parts| {
        let mut p = home.to_path_buf();
        p.extend(parts.iter());
        p
    }));
    for product in EDITOR_PRODUCTS {
        roots.push(home.join(".config").join(product));
        roots.push(
            home.join("Library")
                .join("Application Support")
                .join(product),
        );
        roots.push(home.join("AppData").join("Roaming").join(product));
    }
    roots.extend(EDITOR_SERVER_DIRS.iter().map(|d| home.join(d)));
    roots.extend(
        EDITOR_FLATPAK_IDS
            .iter()
            .map(|id| home.join(".var").join("app").join(id)),
    );
    roots
}

/// `true` if any EXISTING component of `path` (from the root down to `path` itself) is a
/// symbolic link. Links are never followed; non-existent trailing components are ignored.
///
/// On Unix, symlinks owned by root (uid 0) are trusted system links (e.g. macOS
/// `/var -> /private/var`, `/tmp -> /private/tmp`): replacing them already requires root.
pub fn has_symlink_component(path: &Path) -> bool {
    let mut cursor = PathBuf::new();
    for component in path.components() {
        cursor.push(component.as_os_str());
        if matches!(component, Component::Normal(_)) && is_untrusted_symlink(&cursor) {
            return true;
        }
    }
    false
}

fn is_untrusted_symlink(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    meta.file_type().is_symlink() && !is_root_owned(&meta)
}

/// Symlinks owned by root (system links such as `/var -> private/var` on macOS) are trusted.
#[cfg(unix)]
fn is_root_owned(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == 0
}

#[cfg(not(unix))]
fn is_root_owned(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Lexically normalize an absolute path (`.` dropped, `..` pops; never escapes the root).
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Remove the Windows verbatim prefix that `canonicalize` adds (`\\?\C:\…` → `C:\…`,
/// `\\?\UNC\srv\…` → `\\srv\…`) so canonical and lexical forms are comparable.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let b = rest.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            return PathBuf::from(rest);
        }
    }
    path
}

fn case_fold(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path
    }
}

/// The two comparison forms of a path (the comparison key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareForms {
    /// The deepest existing ancestor canonicalized (symlinks resolved) with the not yet existing
    /// rest appended. `..` inside the existing part follows file system semantics. A dangling
    /// symlink is resolved to its (future) target.
    pub resolved: PathBuf,
    /// The absolute, lexically normalized path.
    pub lexical: PathBuf,
}

/// Maximum number of symbolic links followed while resolving one path (like Linux `MAXSYMLINKS`).
const MAX_LINK_HOPS: usize = 40;

/// Resolve an absolute path: canonicalize the deepest existing ancestor and append the missing
/// rest. Fails closed (`None`) when
/// - an ancestor cannot be inspected for any reason other than "not found" (permissions,
///   symlink loops, I/O errors),
/// - the missing rest contains `..` (its meaning depends on directories that do not exist yet),
/// - a chain of dangling symlinks is longer than [`MAX_LINK_HOPS`] or cannot be read.
///
/// A dangling symlink is followed through its `read_link` chain (relative targets against the
/// link's parent directory), so the location it will point to once created is protected too.
fn resolve_existing_prefix(absolute: &Path, hops: usize) -> Option<PathBuf> {
    if hops > MAX_LINK_HOPS {
        return None;
    }
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = absolute;
    let mut base = loop {
        match std::fs::symlink_metadata(cursor) {
            Ok(meta) => match std::fs::canonicalize(cursor) {
                Ok(canonical) => break canonical,
                // An existing entry that cannot be canonicalized: only a symbolic link whose
                // target (chain) does not exist yet is resolvable, by following it by hand.
                Err(_) if meta.file_type().is_symlink() => {
                    let target = std::fs::read_link(cursor).ok()?;
                    let target = if target.is_absolute() {
                        target
                    } else {
                        cursor.parent()?.join(target)
                    };
                    break resolve_existing_prefix(&target, hops + 1)?;
                }
                Err(_) => return None,
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        match cursor.components().next_back() {
            Some(Component::Normal(name)) => suffix.push(name.to_os_string()),
            Some(Component::CurDir) => {}
            // `..` (or a prefix/root that does not exist) inside the missing rest: fail closed.
            _ => return None,
        }
        match cursor.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => cursor = parent,
            _ => return None,
        }
    };
    for part in suffix.iter().rev() {
        base.push(part);
    }
    Some(base)
}

/// `true` for native network or device paths: on Windows a UNC prefix (`\\server\share`,
/// `//server/share`, `\\?\UNC\…`), the device namespace (`\\.\…`) or a verbatim non-disk prefix
/// (`\\?\GLOBALROOT\…`). Unix has no such syntax. Pure (no file system access).
pub fn is_network_path_native(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        matches!(
            path.components().next(),
            Some(Component::Prefix(p)) if matches!(
                p.kind(),
                Prefix::UNC(..) | Prefix::VerbatimUNC(..) | Prefix::DeviceNS(..) | Prefix::Verbatim(..)
            )
        )
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Comparison forms of `path` used for every containment and identity check (data directory,
/// export target, protected roots, location deduplication). On Windows both forms drop the
/// verbatim prefix and are lower-cased (case-insensitive file systems).
///
/// Network and device paths ([`is_network_path_native`]) are compared **lexically only**: both
/// forms are the lexically normalized path and the file system is never touched (a network
/// share is never contacted by a comparison).
///
/// Fail closed: `None` if the path cannot be made absolute, an existing ancestor cannot be
/// inspected or canonicalized, the missing rest contains `..`, or a dangling symlink chain
/// cannot be followed. Callers must treat `None` as a
/// conflict / refusal.
pub fn compare_forms(path: &Path) -> Option<CompareForms> {
    if is_network_path_native(path) {
        let lexical = case_fold(strip_verbatim(lexical_normalize(path)));
        return Some(CompareForms {
            resolved: lexical.clone(),
            lexical,
        });
    }
    let absolute = std::path::absolute(path).ok()?;
    let lexical = lexical_normalize(&absolute);
    let resolved = resolve_existing_prefix(&absolute, 0)?;
    Some(CompareForms {
        resolved: case_fold(strip_verbatim(resolved)),
        lexical: case_fold(strip_verbatim(lexical)),
    })
}

/// The lexical comparison form only (absolute, `.`/`..` normalized lexically, no file system
/// access besides the current directory; Windows: no verbatim prefix, lower-cased). `None`
/// only if the path cannot be made absolute.
pub fn lexical_form(path: &Path) -> Option<PathBuf> {
    if is_network_path_native(path) {
        return Some(case_fold(strip_verbatim(lexical_normalize(path))));
    }
    let absolute = std::path::absolute(path).ok()?;
    Some(case_fold(strip_verbatim(lexical_normalize(&absolute))))
}

fn any_form(a: &CompareForms, b: &CompareForms, rel: impl Fn(&Path, &Path) -> bool) -> bool {
    rel(&a.resolved, &b.resolved)
        || rel(&a.lexical, &b.lexical)
        || rel(&a.resolved, &b.lexical)
        || rel(&a.lexical, &b.resolved)
}

/// `true` if `candidate` is equal to, inside, OR an ancestor of (e.g. `~` or `/`) any of the
/// monitored `roots`. Both the resolved (existing prefix canonicalized) and the lexical forms
/// are compared, so symlinked homes on either side are caught. Unresolvable candidates or roots
/// are treated as conflicting (fail closed).
pub fn conflicts_with_monitored_roots(candidate: &Path, roots: &[PathBuf]) -> bool {
    let Some(cand) = compare_forms(candidate) else {
        return true;
    };
    roots.iter().any(|root| {
        let Some(root) = compare_forms(root) else {
            return true;
        };
        any_form(&cand, &root, |a, b| a.starts_with(b) || b.starts_with(a))
    })
}

/// `Some(true)` if `candidate` is equal to or inside any of `roots` (ancestors do not count),
/// comparing resolved and lexical forms. Fail closed: `None` as soon as `candidate` or any root
/// cannot be resolved; the caller must refuse.
pub fn is_within_any(candidate: &Path, roots: &[PathBuf]) -> Option<bool> {
    let cand = compare_forms(candidate)?;
    let mut inside = false;
    for root in roots {
        let root = compare_forms(root)?;
        inside |= any_form(&cand, &root, |a, b| a.starts_with(b));
    }
    Some(inside)
}

/// Pure local-path check (no file system access) for every path ConvoyLens may write to or
/// treat as an isolated home: no UNC, device-namespace or verbatim non-disk prefix, and on
/// Windows a drive letter is required (`C:\…` or `\\?\C:\…`). A rooted path without a drive
/// (`\home`) or a relative path would otherwise be resolved against the working directory,
/// which may itself be a network share.
pub fn ensure_local_path(path: &Path, label: &str) -> Result<(), String> {
    if is_network_path_native(path) {
        return Err(format!(
            "{label} must be a local drive path (no UNC, device or verbatim prefix)"
        ));
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let has_drive = matches!(
            path.components().next(),
            Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        );
        if !has_drive {
            return Err(format!("{label} must start with a drive letter"));
        }
    }
    Ok(())
}

/// Validate a candidate directory node: absolute, not a symlink, not a regular file.
/// A non-existent node is accepted (it will be created on first write).
///
/// Order matters: pure checks first, then the ancestors top-down without
/// following links, and only then the node itself, so an intermediate link (e.g. to a network
/// share) is never followed by an inspection.
fn check_dir_node(path: &Path, label: &str) -> Result<(), String> {
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return Err(format!("{label} must be an absolute path"));
    }
    ensure_local_path(path, label)?;
    if let Some(parent) = path.parent()
        && has_symlink_component(parent)
    {
        return Err(format!(
            "{label} must not contain a symbolic link component"
        ));
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("{label} must not be a symbolic link"))
        }
        Ok(meta) if !meta.is_dir() => Err(format!("{label} must be a directory, not a file")),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("{label} cannot be inspected ({:?})", err.kind())),
    }
}

/// Isolated data directory `<home>/Data/convoylens` for an explicit custom home.
pub fn data_dir_for_home(home: &Path) -> Result<PathBuf, String> {
    check_dir_node(home, "isolated home (--home / CONVOYLENS_HOME)")?;
    if has_symlink_component(home) {
        return Err(
            "isolated home (--home / CONVOYLENS_HOME) must not contain a symbolic link component"
                .to_string(),
        );
    }
    let data = home.join("Data");
    check_dir_node(&data, "isolated home Data directory")?;
    let dir = data.join(APP_DIR_NAME);
    check_dir_node(&dir, "isolated home data directory")?;
    Ok(dir)
}

/// Validate an explicit `CONVOYLENS_DATA_DIR`: absolute, not a symlink or file, no symlink in
/// any existing ancestor, and neither equal to, inside, nor an ancestor of a monitored agent
/// root under the user home or the isolated home (e.g. `~/.claude`, `~`, `/` are rejected).
fn validate_data_dir_override(
    dir: &Path,
    custom_home: Option<&Path>,
    user_home: Option<&Path>,
) -> Result<(), String> {
    // Windows device/UNC/verbatim non-disk paths (`\\.\C:\…`, `\\server\share`) are only ever
    // compared lexically, so they could alias a monitored root; and writing to a share would be
    // network access. Refuse them before any file system check.
    if is_network_path_native(dir) {
        return Err(format!(
            "{ENV_DATA_DIR} must be a local drive path (no UNC, device or verbatim prefix)"
        ));
    }
    check_dir_node(dir, ENV_DATA_DIR)?;
    if has_symlink_component(dir) {
        return Err(format!(
            "{ENV_DATA_DIR} must not contain a symbolic link component"
        ));
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for home in [user_home, custom_home].into_iter().flatten() {
        roots.extend(monitored_agent_roots(home));
    }
    if conflicts_with_monitored_roots(dir, &roots) {
        return Err(format!(
            "{ENV_DATA_DIR} must not be, contain, or lie inside a monitored agent directory"
        ));
    }
    Ok(())
}

/// Pure, race-free data directory resolution (no environment access).
///
/// * `env_data_dir`: raw `CONVOYLENS_DATA_DIR` value (empty is treated as unset).
/// * `custom_home`: isolated home from `--home` or `CONVOYLENS_HOME`.
/// * `os_data_local`: `dirs::data_local_dir()`.
/// * `user_home`: `dirs::home_dir()` (monitored roots and the XDG fallback).
pub fn resolve_data_dir_with(
    env_data_dir: Option<&OsStr>,
    custom_home: Option<&Path>,
    os_data_local: Option<&Path>,
    user_home: Option<&Path>,
) -> DataDirResolution {
    // An explicit isolated home must be local and absolute before anything else (the entry
    // points make it absolute with `absolutize_custom_home`): its monitored roots could only be
    // compared lexically and scanning a share would be network access; a relative home would
    // be resolved against the working directory later.
    if let Some(home) = custom_home {
        if let Err(reason) = validate_custom_home(home) {
            return DataDirResolution::InvalidOverride(reason);
        }
        if !home.is_absolute() {
            return DataDirResolution::InvalidOverride(format!(
                "{ENV_HOME} must be an absolute path"
            ));
        }
    }
    // Priority 1: explicit data directory override.
    if let Some(raw) = env_data_dir.filter(|v| !v.is_empty()) {
        let dir = PathBuf::from(raw);
        return match validate_data_dir_override(&dir, custom_home, user_home) {
            Ok(()) => DataDirResolution::Resolved(dir),
            Err(reason) => DataDirResolution::InvalidOverride(reason),
        };
    }

    // Priority 2: isolated home.
    if let Some(home) = custom_home {
        return match data_dir_for_home(home) {
            Ok(dir) => DataDirResolution::Resolved(dir),
            Err(reason) => DataDirResolution::InvalidOverride(reason),
        };
    }

    // Priority 3: OS standard location.
    match (os_data_local, user_home) {
        (Some(base), _) => DataDirResolution::Resolved(base.join(APP_DIR_NAME)),
        (None, Some(home)) => {
            DataDirResolution::Resolved(home.join(".local").join("share").join(APP_DIR_NAME))
        }
        (None, None) => DataDirResolution::Unavailable,
    }
}

/// Validate an explicit isolated home (`CONVOYLENS_HOME`, CLI `--home`): it must be a local
/// path. UNC, device-namespace (`\\.\…`) and verbatim non-disk prefixes are refused (pure, no
/// file system access); such a home is never scanned and nothing is persisted for it.
pub fn validate_custom_home(home: &Path) -> Result<(), String> {
    ensure_local_path(home, ENV_HOME).map_err(|reason| format!("{reason}; nothing is scanned"))
}

/// Make an explicit isolated home absolute and validate **both** the raw and the absolute form
/// ([`validate_custom_home`]). A relative or drive-less rooted home resolved against a UNC
/// working directory becomes a network path and is refused.
/// `std::path::absolute` performs no file system access. Every entry point taking an isolated
/// home must use this.
pub fn absolutize_custom_home(home: &Path) -> Result<PathBuf, String> {
    if is_network_path_native(home) {
        return validate_custom_home(home).map(|()| home.to_path_buf());
    }
    let absolute = std::path::absolute(home)
        .map_err(|_| format!("{ENV_HOME} cannot be made absolute; nothing is scanned"))?;
    validate_custom_home(&absolute)?;
    Ok(absolute)
}

fn env_custom_home() -> Option<PathBuf> {
    std::env::var_os(ENV_HOME)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Resolve the data directory from the process environment (`CONVOYLENS_DATA_DIR`,
/// `CONVOYLENS_HOME`) and OS defaults. A relative `CONVOYLENS_HOME` is made absolute and
/// validated first ([`absolutize_custom_home`]).
pub fn resolve_data_dir() -> DataDirResolution {
    match env_custom_home().map(|h| absolutize_custom_home(&h)) {
        Some(Err(reason)) => DataDirResolution::InvalidOverride(reason),
        Some(Ok(home)) => resolve_data_dir_with_home(Some(&home)),
        None => resolve_data_dir_with_home(None),
    }
}

/// Resolve the data directory honoring `CONVOYLENS_DATA_DIR` and an explicit isolated home
/// (e.g. the CLI `--home` flag) instead of `CONVOYLENS_HOME`.
pub fn resolve_data_dir_with_home(custom_home: Option<&Path>) -> DataDirResolution {
    let env_data_dir = std::env::var_os(ENV_DATA_DIR);
    resolve_data_dir_with(
        env_data_dir.as_deref(),
        custom_home,
        dirs::data_local_dir().as_deref(),
        dirs::home_dir().as_deref(),
    )
}

/// Resolved default data directory, or `None` when unavailable or the override is invalid.
pub fn default_data_dir() -> Option<PathBuf> {
    resolve_data_dir().into_path()
}

pub fn settings_path_in(dir: &Path) -> PathBuf {
    dir.join(SETTINGS_FILENAME)
}

pub fn cache_path_in(dir: &Path) -> PathBuf {
    dir.join(CACHE_FILENAME)
}

pub fn price_catalog_path_in(dir: &Path) -> PathBuf {
    dir.join(PRICE_CATALOG_FILENAME)
}

pub fn default_settings_path() -> Option<PathBuf> {
    default_data_dir().map(|d| settings_path_in(&d))
}

pub fn default_cache_path() -> Option<PathBuf> {
    default_data_dir().map(|d| cache_path_in(&d))
}

pub fn default_catalog_path() -> Option<PathBuf> {
    default_data_dir().map(|d| price_catalog_path_in(&d))
}

/// Size limit for `settings.json` when it is read.
pub const MAX_SETTINGS_BYTES: u64 = 4 * 1024 * 1024;
/// Size limit for the stored price catalog when it is read.
pub const MAX_PRICE_CATALOG_BYTES: u64 = 64 * 1024 * 1024;

/// Read a ConvoyLens data file (`settings.json`, the price catalog) only if it is a regular,
/// non-link file of at most `max_bytes`. Links, FIFOs, sockets and devices are refused from
/// `lstat` **before** any open, so reading never blocks on a special file. The
/// opened handle must be the same regular file (Unix: same device and inode); a swap between
/// check and open by a concurrently running process of the same user is the documented residual
/// risk of the threat model. `NotFound` is passed through unchanged (first start).
pub fn read_data_file_to_string(path: &Path, max_bytes: u64) -> io::Result<String> {
    use std::io::Read;
    let refused = |what: &str| io::Error::new(io::ErrorKind::InvalidInput, what.to_string());
    let before = std::fs::symlink_metadata(path)?;
    if !before.file_type().is_file() {
        return Err(refused("not a regular file"));
    }
    if before.len() > max_bytes {
        return Err(refused("file exceeds the size limit"));
    }
    let file = std::fs::File::open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(refused("not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino()) != (opened.dev(), opened.ino()) {
            return Err(refused("file changed while it was opened"));
        }
    }
    let mut text = String::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_string(&mut text)?;
    if text.len() as u64 > max_bytes {
        return Err(refused("file exceeds the size limit"));
    }
    Ok(text)
}

/// Ensure `dir` exists as a real (non-symlink) directory before writing into it.
///
/// Rejects symlinks and non-directories. Missing directories are created; on Unix the leaf
/// directory is restricted to `0o700` when it was newly created or is the ConvoyLens app dir.
pub fn ensure_safe_dir(dir: &Path) -> io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    let existed = match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to use a symbolic link as data directory",
            ));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "data directory path exists but is not a directory",
            ));
        }
        Ok(_) => true,
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(err) => return Err(err),
    };
    if !existed {
        std::fs::create_dir_all(dir)?;
        // Re-check after creation to close the create/replace race window.
        let meta = std::fs::symlink_metadata(dir)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "data directory was replaced by a non-directory",
            ));
        }
    }
    #[cfg(unix)]
    if !existed || dir.file_name().and_then(|s| s.to_str()) == Some(APP_DIR_NAME) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Pure tests of the network-path classification that keeps `compare_forms`
/// lexical. Only string inputs; no test touches a network path.
#[cfg(test)]
mod network_path_tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_unc_and_device_paths_are_network_paths() {
        for raw in [
            r"\\srv-synthetic.invalid\share\x",
            "//srv-synthetic.invalid/share/x",
            r"\\?\UNC\srv-synthetic.invalid\share\x",
            r"\\.\pipe\synthetic",
            r"\\?\GLOBALROOT\Device\synthetic",
        ] {
            assert!(is_network_path_native(Path::new(raw)), "{raw}");
        }
        for raw in [r"C:\Users\u\.codex", r"\\?\C:\Users\u", "D:/data", r"\x"] {
            assert!(!is_network_path_native(Path::new(raw)), "{raw}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_has_no_network_path_syntax() {
        for raw in ["//srv/share/x", r"\\srv\share\x", "/x"] {
            assert!(!is_network_path_native(Path::new(raw)), "{raw}");
        }
    }
}

// The fixtures need Unix symlinks and Unix `..` semantics (Windows: `std::path::absolute`
// already resolves `..` lexically via `GetFullPathNameW`, matching the platform's own path
// semantics, so `..` never stays in the missing rest there).
#[cfg(all(test, unix))]
mod tests {
    //! Fail-closed path comparison. All fixtures are SYNTHETIC.
    use super::*;
    use crate::export::validate_export_target;

    // Windows: `std::path::absolute` already resolves `..` lexically (`GetFullPathNameW`), which
    // matches the platform's own path semantics, so only Unix keeps `..` in the missing rest.
    #[cfg(unix)]
    #[test]
    fn missing_rest_with_parent_dir_is_unresolvable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join("..").join("x");
        assert_eq!(compare_forms(&path), None);
        // An existing `..` keeps file system semantics.
        std::fs::create_dir_all(dir.path().join("present")).unwrap();
        let ok = compare_forms(&dir.path().join("present").join("..").join("x")).unwrap();
        assert_eq!(
            ok.resolved,
            case_fold(strip_verbatim(
                std::fs::canonicalize(dir.path()).unwrap().join("x")
            ))
        );
    }

    #[cfg(unix)]
    #[test]
    fn dangling_link_root_protects_its_future_target() {
        let dir = tempfile::tempdir().unwrap();
        let future = dir.path().join("future-agent");
        let link = dir.path().join("agent-link");
        std::os::unix::fs::symlink(&future, &link).unwrap();
        // Relative dangling chain: link2 -> agent-link -> future-agent.
        let link2 = dir.path().join("agent-link2");
        std::os::unix::fs::symlink("agent-link", &link2).unwrap();
        let canonical_future = std::fs::canonicalize(dir.path())
            .unwrap()
            .join("future-agent");
        for root in [&link, &link2] {
            assert_eq!(compare_forms(root).unwrap().resolved, canonical_future);
            let roots = vec![root.clone()];
            // Data directory inside (or equal to) the future target: conflict.
            assert!(conflicts_with_monitored_roots(
                &future.join("convoylens"),
                &roots
            ));
            assert!(conflicts_with_monitored_roots(&future, &roots));
            // Export target inside the future target: refused.
            assert_eq!(is_within_any(&future.join("x.json"), &roots), Some(true));
            assert!(validate_export_target(&future.join("x.json"), &roots).is_err());
            // Positive control: an unrelated sibling stays usable.
            let sibling = dir.path().join("exports").join("x.json");
            assert_eq!(is_within_any(&sibling, &roots), Some(false));
            assert!(validate_export_target(&sibling, &roots).is_ok());
        }
    }

    #[cfg(unix)]
    #[test]
    fn unresolvable_ancestor_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        // A symlink loop cannot be resolved (ELOOP is not "not found").
        std::os::unix::fs::symlink("loop-b", dir.path().join("loop-a")).unwrap();
        std::os::unix::fs::symlink("loop-a", dir.path().join("loop-b")).unwrap();
        let inside_loop = dir.path().join("loop-a").join("data");
        assert_eq!(compare_forms(&inside_loop), None);
        assert_eq!(compare_forms(&dir.path().join("loop-a")), None);

        let neutral = dir.path().join("neutral").join("x.json");
        let good_root = dir.path().join("agent");
        // Unresolvable candidate: conflict / refusal.
        assert!(conflicts_with_monitored_roots(
            &inside_loop,
            std::slice::from_ref(&good_root)
        ));
        assert_eq!(
            is_within_any(&inside_loop, std::slice::from_ref(&good_root)),
            None
        );
        // Unresolvable root: the whole check is unresolvable, never "skipped".
        let roots = vec![good_root, inside_loop];
        assert!(conflicts_with_monitored_roots(&neutral, &roots));
        assert_eq!(is_within_any(&neutral, &roots), None);
        assert!(validate_export_target(&neutral, &roots).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn export_refuses_missing_rest_with_parent_dir() {
        let dir = tempfile::tempdir().unwrap();
        let roots = vec![dir.path().join("agent")];
        let target = dir
            .path()
            .join("missing")
            .join("..")
            .join("agent")
            .join("x.json");
        let err = validate_export_target(&target, &roots).unwrap_err();
        assert!(err.to_string().contains("cannot be resolved"), "{err}");
        assert!(!dir.path().join("missing").exists());
        // Positive control: the same target without `..` is refused as inside the root.
        let err =
            validate_export_target(&dir.path().join("agent").join("x.json"), &roots).unwrap_err();
        assert!(err.to_string().contains("monitored"), "{err}");
    }
}

#[cfg(test)]
mod data_file_tests {
    use super::*;

    /// SYNTHETIC: a regular file is read; a missing one reports `NotFound`; an oversized one
    /// is refused.
    #[test]
    fn regular_files_are_read_within_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        std::fs::write(&file, "{\"SYNTHETIC\":1}").unwrap();
        assert_eq!(
            read_data_file_to_string(&file, 64).unwrap(),
            "{\"SYNTHETIC\":1}"
        );
        assert!(read_data_file_to_string(&file, 4).is_err());
        let missing = read_data_file_to_string(&dir.path().join("none.json"), 64).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }

    /// A FIFO named like a data file is refused before it is opened (an open
    /// would block), and so is a link, even to a regular file. Runs in a helper thread with a
    /// deadline so a regression fails instead of hanging the test run.
    #[cfg(unix)]
    #[test]
    fn fifos_and_links_are_refused_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("settings.json");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(
            made.is_ok_and(|s| s.success()),
            "mkfifo is required for this test"
        );
        let target = dir.path().join("real.json");
        std::fs::write(&target, "{}").unwrap();
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let (f, l) = (fifo.clone(), link.clone());
        std::thread::spawn(move || {
            let r = (
                read_data_file_to_string(&f, 64).is_err(),
                read_data_file_to_string(&l, 64).is_err(),
            );
            let _ = tx.send(r);
        });
        let (fifo_refused, link_refused) = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("reading a FIFO must not block");
        assert!(fifo_refused);
        assert!(link_refused);
    }
}
