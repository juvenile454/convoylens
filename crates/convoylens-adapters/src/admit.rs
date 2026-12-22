//! File admission: the only place that opens files inside monitored agent
//! locations.
//!
//! Every read of an agent file goes through these helpers. They enforce:
//! 1. Only regular files are read (no symlinks as final component, devices, FIFOs or sockets).
//! 2. Below the authorized root there are no symbolic links or Windows reparse points, and the
//!    path stays lexically inside the root. **Root policy:** the root itself may be a symlink,
//!    junction or other reparse point (the user's choice, e.g. `~/.claude` pointing to another
//!    disk); everything below it may not. **Root rule:** a root from an environment
//!    variable or a custom location must not contain a denylisted directory, neither lexically
//!    nor resolved ([`admit_user_root`]); default roots keep the plain root policy.
//! 3. A central denylist of file names and directory names that hold credentials, agent
//!    configuration or conversation content is never opened. Directories on the denylist are
//!    never opened either (not even listed).
//! 4. Explicit file locations (`SqliteFile`, `AnalyticsFile`) are checked more strictly
//!    (extension, SQLite header, size limit, no denylisted directory anywhere in the path).
//! 5. Network (UNC) paths are refused where they enter: environment variables and custom
//!    locations (`crate::locations`). Paths derived from the home directory are
//!    admitted like local paths, so a home on a network share keeps working.
//!
//! **Threat model.** These rules hold for links, reparse points, special files and denylisted
//! names that exist when a location is scanned. For the final path component they are also
//! enforced at the moment of opening, on the opened handle (`O_NOFOLLOW` + `fstat` identity
//! check on Unix, `FILE_FLAG_OPEN_REPARSE_POINT` + handle attributes on Windows). A concurrently
//! running process of the same user could still swap an *intermediate* directory between the
//! check and the open. That residual risk is accepted: such a process already has every right of
//! the user, and `openat2`/`RESOLVE_BENEATH` is not portable. Whatever is read additionally only
//! passes through the typed allowlist parsers.
//!
//! **Rules binding for this module:**
//! - **Concurrency.** Every race with a concurrently running process of the same user is
//!   a documented residual risk: intermediate directories, the final component, SQLite's own
//!   re-open of the path and of its sidecars, and a FIFO swap. Required is only (a) correct
//!   handling of every state that **exists when the location is scanned** and (b) the cheap OS
//!   switches where the API offers them: `O_NOFOLLOW | O_NONBLOCK` for files and
//!   `SQLITE_OPEN_NOFOLLOW` for SQLite on Unix. No custom SQLite VFS.
//! - **SQLite hard links (Unix).** SQLite opens `-shm` with `O_RDWR | O_CREAT` even for a
//!   read-only database (`sqlite3.c:45687` in the pinned `libsqlite3-sys` 0.39.1), so a hard
//!   link `-shm` → foreign file would let SQLite write the foreign file. The database and every
//!   existing sidecar (`-wal`, `-shm`, `-journal`) must therefore have exactly one link
//!   (`nlink == 1`) and pairwise different `(dev, ino)`; otherwise the store is refused. The same
//!   check runs for cache signatures (`common::db_signature`). Windows: `std` has no stable
//!   link-count API, so this check is Unix-only (documented limit).
//! - **SQLite re-open (Unix).** SQLite re-opens the path by name. It receives
//!   `canonicalize(root)` + the admitted rest below the root (which has no links by rule 2), so
//!   the whole path is link-free, and `SQLITE_OPEN_NOFOLLOW` makes SQLite refuse any link in
//!   the path (`sqlite3.c:47614-47617` counts every link component in `appendOnePathElement`,
//!   `:47688` turns it into `SQLITE_OK_SYMLINK`, `:63807-63809` refuses it as
//!   `SQLITE_CANTOPEN_SYMLINK` under `NOFOLLOW`; URI file names take the same pager path).
//!   Windows: unchanged (`winFullPathname` does not report links).
//! - **Variables and custom locations** are validated as pure functions before any
//!   file system access (`crate::locations`).
//! - **OS watcher.** Inside admitted agent roots the recursive OS watcher may register
//!   denylisted subdirectories (inotify/FSEvents/ReadDirectoryChanges walk the tree). Only names
//!   and events arise there; no content is read and nothing is emitted. Documented, not changed.
//! - **Platform tests.** End-to-end tests comparing exact path strings may be
//!   `#[cfg(unix)]`; Windows path behaviour is covered by pure unit tests with explicit
//!   `HostOs` / backslash inputs. No test touches a network path on any OS.
//!
//! A structural test (`tests/admission_tests.rs`) fails if any other adapter source file
//! opens files, directories or databases directly.

use crate::locations::Role;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

/// Size limit for explicit analytics log files (`AnalyticsFile`).
pub const MAX_EXPLICIT_LOG_BYTES: u64 = 512 * 1024 * 1024;
/// Size limit for explicit SQLite files (`SqliteFile`).
pub const MAX_EXPLICIT_SQLITE_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// Exact file names that are never opened (credentials, account identifiers, agent
/// configuration, conversation text). Compared case-insensitively. The names are listed per agent
/// in `docs/PRIVACY.md` (section 1); none of them is a file an adapter reads.
const DENYLIST_NAMES: &[&str] = &[
    "auth.json",
    "oauth-keys.env",
    "config.toml",
    "settings.json",
    "config.json",
    "config.yaml",
    ".aider.conf.yml",
    "chat_history.jsonl",
    "system_prompt.txt",
    "prompt_context.json",
    ".aider.chat.history.md",
    ".aider.input.history",
    ".aider.llm.history",
    "history.jsonl",
    // Claude Code: login credentials and account file.
    ".credentials.json",
    ".claude.json",
    // Gemini CLI: credentials, accounts and installation/user identifiers; the project
    // registry and shell history are never read either.
    "oauth_creds.json",
    "google_accounts.json",
    "google_account_id",
    "mcp-oauth-tokens.json",
    "a2a-oauth-tokens.json",
    "installation_id",
    "user_id",
    "projects.json",
    ".project_root",
    "shell_history",
    // Antigravity: OAuth token fallback and plugin tokens.
    "antigravity-oauth-token",
    "token.json",
    // OpenCode: MCP OAuth tokens next to `auth.json`.
    "mcp-auth.json",
    // Grok: MCP credentials.
    "mcp_credentials.json",
    // GitHub Copilot CLI: provider keys and MCP configuration.
    "providers.json",
    "mcp-config.json",
    "permissions-config.json",
    // Cursor: never-opened databases and VS Code storage.
    "state.vscdb.backup",
    "conversation-search.db",
    "storage.json",
    // Cline / Roo Code: conversation, task-history and settings files.
    "api_conversation_history.json",
    "context_history.json",
    "task_metadata.json",
    "history_item.json",
    "_index.json",
    "taskhistory.json",
    "secrets.json",
    "cline_mcp_settings.json",
    "mcp_settings.json",
    // Every remaining file name docs/PRIVACY.md section 1 lists as never read.
    // T3 Code: usage scan cache.
    "usage-scan-cache.json",
    // Cursor: `anysphere.cursor-agent-host/data.sqlite`.
    "data.sqlite",
    // Cline v4: hook telemetry next to the session files.
    "hooks.jsonl",
    // Aider: installation UUID and analytics flags (the read log is `analytics.jsonl`).
    "analytics.json",
    // GitHub Copilot CLI: session metadata, plan and the cross-session search index.
    "workspace.yaml",
    "plan.md",
    "session-store.db",
];

/// Codex keeps further versioned SQLite databases next to `state_<N>.sqlite`; none of them is
/// read (they hold thread items, logs, goals, memories, queues and UI caches). Matched as
/// `<prefix>_<N>.sqlite` (and `memories_v<M>_<N>.sqlite`), compared case-insensitively.
const DENYLIST_VERSIONED_SQLITE: [&str; 6] = [
    "thread_history",
    "turn_metadata",
    "goals",
    "memories",
    "queue",
    "logs",
];

/// `true` for `<prefix>_<digits>.sqlite` with a prefix of [`DENYLIST_VERSIONED_SQLITE`]
/// (`memories` also as `memories_v<digits>_<digits>.sqlite`). `lower` is lower-case.
fn is_denylisted_versioned_sqlite(lower: &str) -> bool {
    let is_number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let Some(stem) = lower.strip_suffix(".sqlite") else {
        return false;
    };
    let Some((prefix, version)) = stem.rsplit_once('_') else {
        return false;
    };
    if !is_number(version) {
        return false;
    }
    if DENYLIST_VERSIONED_SQLITE.contains(&prefix) {
        return true;
    }
    prefix.strip_prefix("memories_v").is_some_and(is_number)
}

/// Directory names that are never entered below an agent root (and never appear anywhere in the
/// path of an explicit file location).
const DENYLIST_DIRS: [&str; 5] = [
    "secrets",
    ".ssh",
    "credentials",
    // GitHub Copilot CLI: MCP OAuth configuration and MCP secrets.
    "mcp-oauth-config",
    "mcp-secrets",
];

/// Why a path was not admitted. The reason strings never contain paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    Missing,
    NotRegularFile,
    NotDirectory,
    SymlinkBelowRoot,
    OutsideRoot,
    Denylisted,
    NetworkPath,
    WrongExtension,
    BadHeader,
    TooLarge,
    /// The file changed between admission and opening (other object, link, special file).
    Changed,
    /// A SQLite sidecar (`-wal`, `-shm`, `-journal`) is a link or a special file.
    UnsafeSidecar,
    /// A SQLite database or sidecar has more than one hard link, or two of them are the same
    /// file (Unix). SQLite would open `-shm` for writing through such a link.
    HardLinked,
    /// A location from an environment variable or a custom location is, or resolves into, a
    /// denylisted directory (root rule, [`admit_user_root`]).
    DenylistedRoot,
    Unreadable(io::ErrorKind),
}

impl Rejection {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Missing => "not found",
            Self::NotRegularFile => "not a regular file",
            Self::NotDirectory => "not a directory",
            Self::SymlinkBelowRoot => "symbolic link or reparse point below the agent location",
            Self::OutsideRoot => "outside the agent location",
            Self::Denylisted => "file holds credentials, configuration or conversation text",
            Self::NetworkPath => "network paths are not scanned",
            Self::WrongExtension => "unexpected file type",
            Self::BadHeader => "not a SQLite database",
            Self::TooLarge => "file exceeds the size limit",
            Self::Changed => "file changed during admission",
            Self::UnsafeSidecar => "SQLite sidecar file is not a regular file",
            Self::HardLinked => "SQLite file or sidecar has more than one hard link",
            Self::DenylistedRoot => {
                "location is or lies in a folder that holds credentials or secrets"
            }
            Self::Unreadable(_) => "cannot be inspected",
        }
    }
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason())
    }
}

/// `true` if `name` is on the central file-name denylist (case-insensitive). Names are compared
/// through `to_string_lossy`: every denylist pattern is ASCII, so invalid bytes (replaced by
/// U+FFFD) can never form one, while the valid parts of non-UTF-8 names are still checked.
pub fn is_denylisted_name(name: &OsStr) -> bool {
    let lower = name.to_string_lossy().to_ascii_lowercase();
    DENYLIST_NAMES.iter().any(|d| lower == *d)
        || is_denylisted_versioned_sqlite(&lower)
        // Cline v4 `<id>.compaction.json` holds a conversation summary (never read).
        || lower.ends_with(".compaction.json")
        || lower.starts_with(".env")
        || lower.ends_with(".key")
        || lower.ends_with(".pem")
        || lower.contains("credential")
        || lower.contains("secret")
}

fn is_denylisted_dir(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    DENYLIST_DIRS.iter().any(|d| name.eq_ignore_ascii_case(d))
}

/// `true` if the entry is a symbolic link or (on Windows) any reparse point (junctions,
/// cloud placeholders). Reparse points are refused: following them can leave the agent
/// location or trigger network access.
fn is_link_like(meta: &Metadata) -> bool {
    meta.file_type().is_symlink() || is_reparse_point(meta)
}

#[cfg(windows)]
fn is_reparse_point(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_meta: &Metadata) -> bool {
    false
}

fn lstat(path: &Path) -> Result<Metadata, Rejection> {
    std::fs::symlink_metadata(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Rejection::Missing,
        kind => Rejection::Unreadable(kind),
    })
}

/// The components of `path` below `root`. Fails unless `path` lies lexically inside `root`
/// using only plain names (no `..`, `.` or prefixes).
fn relative_components(root: &Path, path: &Path) -> Result<Vec<PathBuf>, Rejection> {
    let rest = path
        .strip_prefix(root)
        .map_err(|_| Rejection::OutsideRoot)?;
    let mut prefixes = Vec::new();
    let mut cursor = root.to_path_buf();
    for component in rest.components() {
        match component {
            Component::Normal(name) => {
                cursor.push(name);
                prefixes.push(cursor.clone());
            }
            _ => return Err(Rejection::OutsideRoot),
        }
    }
    Ok(prefixes)
}

/// Check every directory strictly between `root` and `path` (exclusive of `path`): it must not
/// be a link and must not be a denylisted directory.
fn check_intermediate_dirs(prefixes: &[PathBuf]) -> Result<(), Rejection> {
    let Some((_, dirs)) = prefixes.split_last() else {
        return Ok(());
    };
    for dir in dirs {
        if dir.file_name().is_some_and(is_denylisted_dir) {
            return Err(Rejection::Denylisted);
        }
        let meta = lstat(dir)?;
        if is_link_like(&meta) {
            return Err(Rejection::SymlinkBelowRoot);
        }
        if !meta.is_dir() {
            return Err(Rejection::NotDirectory);
        }
    }
    Ok(())
}

/// Identity of the admitted object: device + inode on Unix. Windows has no stable file ID API
/// in `std`; there the opened handle is checked for "regular file, no reparse point" instead.
#[cfg(unix)]
fn object_identity(meta: &Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

/// A file that passed admission. Open it only through [`AdmittedFile::open`].
#[derive(Debug, Clone)]
pub struct AdmittedFile {
    /// The authorized location the file was admitted under (equal to `path` for explicit
    /// single-file locations).
    root: PathBuf,
    path: PathBuf,
    meta: Metadata,
}

impl AdmittedFile {
    /// The authorized location the file was admitted under.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn len(&self) -> u64 {
        self.meta.len()
    }

    pub fn is_empty(&self) -> bool {
        self.meta.len() == 0
    }

    /// The `lstat` metadata recorded at admission (links are never followed).
    pub fn metadata(&self) -> &Metadata {
        &self.meta
    }

    /// Open the admitted file for reading. The final component is opened without following
    /// links and without blocking on special files; the opened handle must be a regular file
    /// and (Unix) the very object that was admitted. Anything else fails with kind
    /// `InvalidData` ("file changed during admission").
    pub fn open(&self) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(&self.path)?;
        let handle_meta = file.metadata()?;
        if !self.same_object(&handle_meta) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                Rejection::Changed.reason(),
            ));
        }
        Ok(file)
    }

    /// `true` if `meta` (of the opened handle or a fresh `lstat`) still describes the admitted
    /// regular file.
    fn same_object(&self, meta: &Metadata) -> bool {
        !is_link_like(meta) && meta.is_file() && self.same_identity(meta)
    }

    /// Unix: same device and inode as the admitted file. Elsewhere no stable identity is
    /// available here, so the type checks above decide.
    #[cfg(unix)]
    fn same_identity(&self, meta: &Metadata) -> bool {
        object_identity(meta) == object_identity(&self.meta)
    }

    #[cfg(not(unix))]
    fn same_identity(&self, _meta: &Metadata) -> bool {
        true
    }

    /// Re-check the path (`lstat`, links not followed) against the admitted identity.
    pub fn verify_unchanged(&self) -> Result<(), Rejection> {
        let meta = lstat(&self.path)?;
        if self.same_object(&meta) {
            Ok(())
        } else {
            Err(Rejection::Changed)
        }
    }
}

/// Admit a regular file inside the authorized agent location `root`.
///
/// `path == root` is allowed for single-file locations; the final component must never be a
/// symlink, even then.
pub fn admit_file(root: &Path, path: &Path) -> Result<AdmittedFile, Rejection> {
    let prefixes = relative_components(root, path)?;
    check_intermediate_dirs(&prefixes)?;
    if path.file_name().is_some_and(is_denylisted_name) {
        return Err(Rejection::Denylisted);
    }
    let meta = lstat(path)?;
    if is_link_like(&meta) {
        return Err(Rejection::SymlinkBelowRoot);
    }
    if !meta.is_file() {
        return Err(Rejection::NotRegularFile);
    }
    Ok(AdmittedFile {
        root: root.to_path_buf(),
        path: path.to_path_buf(),
        meta,
    })
}

/// Admit an explicit single-file location (`SqliteFile` or `AnalyticsFile`): no component of
/// the absolute path is a denylisted directory, the file name is not denylisted, the final
/// component is not a symlink, the extension matches the role, SQLite files carry the SQLite
/// header and the file is below the size limit.
pub fn admit_explicit_file(path: &Path, role: Role) -> Result<AdmittedFile, Rejection> {
    let allowed: &[&str] = match role {
        Role::SqliteFile => &["db", "sqlite", "sqlite3"],
        Role::AnalyticsFile => &["jsonl", "json", "log"],
        _ => return Err(Rejection::WrongExtension),
    };
    let absolute = std::path::absolute(path).map_err(|e| Rejection::Unreadable(e.kind()))?;
    let in_denylisted_dir = absolute.parent().is_some_and(|parent| {
        parent
            .components()
            .any(|c| matches!(c, Component::Normal(name) if is_denylisted_dir(name)))
    });
    if in_denylisted_dir || path.file_name().is_some_and(is_denylisted_name) {
        return Err(Rejection::Denylisted);
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    if !ext.is_some_and(|e| allowed.contains(&e.as_str())) {
        return Err(Rejection::WrongExtension);
    }
    let file = admit_file(path, path)?;
    let limit = match role {
        Role::SqliteFile => MAX_EXPLICIT_SQLITE_BYTES,
        _ => MAX_EXPLICIT_LOG_BYTES,
    };
    if file.len() > limit {
        return Err(Rejection::TooLarge);
    }
    if role == Role::SqliteFile && !has_sqlite_magic(&file) {
        return Err(Rejection::BadHeader);
    }
    Ok(file)
}

/// Read up to `len` leading bytes through the admitted handle. Any failure (including a file
/// that changed since admission) is an error, never "no header".
fn read_header(file: &AdmittedFile, len: usize) -> io::Result<Vec<u8>> {
    let handle = file.open()?;
    let mut buf = Vec::with_capacity(len);
    handle.take(len as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

fn has_sqlite_magic(file: &AdmittedFile) -> bool {
    read_header(file, 16).is_ok_and(|b| b.as_slice() == b"SQLite format 3\0")
}

/// Admit a directory inside `root` (or `root` itself, which may be a symlink or reparse point).
pub fn admit_dir(root: &Path, dir: &Path) -> Result<(), Rejection> {
    let prefixes = relative_components(root, dir)?;
    if prefixes.is_empty() {
        // The root itself: following a root symlink / junction is allowed (root policy).
        return match std::fs::metadata(dir) {
            Ok(m) if m.is_dir() => Ok(()),
            Ok(_) => Err(Rejection::NotDirectory),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Rejection::Missing),
            Err(e) => Err(Rejection::Unreadable(e.kind())),
        };
    }
    check_intermediate_dirs(&prefixes)?;
    if dir.file_name().is_some_and(is_denylisted_dir) {
        return Err(Rejection::Denylisted);
    }
    let meta = lstat(dir)?;
    if is_link_like(&meta) {
        return Err(Rejection::SymlinkBelowRoot);
    }
    if !meta.is_dir() {
        return Err(Rejection::NotDirectory);
    }
    Ok(())
}

/// **Root rule for user-supplied locations.** A location from an environment variable
/// (`Origin::Env`) or a custom location (`Origin::Custom`) is refused when its lexical path or
/// its resolved path contains a denylisted directory component (`secrets`, `.ssh`,
/// `credentials`, …). The root policy (rule 2) lets a root be a link; for user-supplied roots
/// this check closes the gap that a link could lead straight into such a folder.
///
/// * Lexical: `path` split at the separators of `os` (Windows also `\`), case-insensitive.
/// * Resolved (native `os` only): `convoylens_core::paths::compare_forms`, i.e. the existing
///   prefix canonicalized and the missing rest appended; network syntax is never resolved
///   (local links, junctions and mapped drives that point to a network share cannot be
///   detected: documented limit). Fail closed: an unresolvable path is refused as uninspectable.
///
/// Callers apply it only to `Env`/`Custom` values ([`crate::locations::ScanEnv`]); default
/// roots are unchanged. The reason never contains the path.
pub fn admit_user_root(path: &Path, os: crate::locations::HostOs) -> Result<(), Rejection> {
    use crate::locations::HostOs;
    let text = path.as_os_str().to_string_lossy();
    let is_sep = |c: char| c == '/' || (os == HostOs::Windows && c == '\\');
    if text
        .split(is_sep)
        .any(|part| is_denylisted_dir(OsStr::new(part)))
    {
        return Err(Rejection::DenylistedRoot);
    }
    if os != HostOs::current() {
        // Foreign path conventions (pure tests): lexical only, no file system access.
        return Ok(());
    }
    let forms = convoylens_core::paths::compare_forms(path)
        .ok_or(Rejection::Unreadable(io::ErrorKind::Other))?;
    let resolved_denied = forms
        .resolved
        .components()
        .any(|c| matches!(c, Component::Normal(name) if is_denylisted_dir(name)));
    if resolved_denied {
        return Err(Rejection::DenylistedRoot);
    }
    Ok(())
}

/// Admit a file system watch target of a location: the target equals the
/// location `root` or lies lexically inside it, and no component between the root (exclusive)
/// and the target (inclusive) is a link, reparse point or denylisted directory. The root itself
/// may be a link (root policy). The target must be an existing directory.
pub fn admit_watch_target(root: &Path, target: &Path) -> Result<(), Rejection> {
    admit_dir(root, target)
}

/// Kind of an admitted directory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryKind {
    File,
    Dir,
}

#[cfg(test)]
thread_local! {
    /// Test-only record of every directory this thread actually opened for listing.
    static OPENED_DIRS: std::cell::RefCell<Vec<PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// List the plain files and directories of an admitted directory. Links, reparse points,
/// special files and denylisted names are skipped. Entries are sorted by path. Errors carry
/// no path.
pub fn list_dir(root: &Path, dir: &Path) -> io::Result<Vec<(PathBuf, EntryKind)>> {
    admit_dir(root, dir).map_err(rejection_to_io)?;
    #[cfg(test)]
    OPENED_DIRS.with(|log| log.borrow_mut().push(dir.to_path_buf()));
    let mut out: Vec<(PathBuf, EntryKind)> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let meta = std::fs::symlink_metadata(entry.path()).ok()?;
            if is_link_like(&meta) {
                return None;
            }
            let name = entry.file_name();
            if meta.is_dir() && !is_denylisted_dir(&name) {
                Some((entry.path(), EntryKind::Dir))
            } else if meta.is_file() && !is_denylisted_name(&name) {
                Some((entry.path(), EntryKind::File))
            } else {
                None
            }
        })
        .collect();
    out.sort();
    Ok(out)
}

/// Recursively collect the plain files below `start` (an admitted directory inside `root`).
/// The recursion only descends into directories that [`list_dir`] returned, so linked,
/// reparse-point and denylisted directories are never opened. `max_depth` counts from `start`
/// like `walkdir` (files directly in `start` have depth 1). Sorted by path.
pub fn walk_files(root: &Path, start: &Path, max_depth: Option<usize>) -> Vec<PathBuf> {
    if admit_dir(root, start).is_err() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(start.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let child_depth = depth + 1;
        if max_depth.is_some_and(|max| child_depth > max) {
            continue;
        }
        let Ok(entries) = list_dir(root, &dir) else {
            continue;
        };
        for (path, kind) in entries {
            match kind {
                EntryKind::File => out.push(path),
                EntryKind::Dir => stack.push((path, child_depth)),
            }
        }
    }
    out.sort();
    out
}

/// Physical identity of a file for deduplication before parsing: device + inode
/// on Unix; elsewhere the shared comparison key (`convoylens_core::paths::compare_forms`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PhysicalId {
    Inode(u64, u64),
    Path(PathBuf),
}

/// The physical identity of an existing file or directory, following symlinks.
pub fn physical_id(path: &Path) -> Option<PhysicalId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).ok()?;
        Some(PhysicalId::Inode(meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        std::fs::metadata(path).ok()?;
        convoylens_core::paths::compare_forms(path).map(|f| PhysicalId::Path(f.resolved))
    }
}

/// Tracks physical files already read in one collection run, so the same file reached through
/// two locations (alias, variable pointing at the default) is parsed only once.
#[derive(Debug, Default)]
pub struct PhysicalDedup {
    seen: std::collections::HashSet<PhysicalId>,
}

impl PhysicalDedup {
    /// `true` the first time a physical file is offered; `false` for repeats. Paths whose
    /// identity cannot be determined are always accepted.
    pub fn first_visit(&mut self, path: &Path) -> bool {
        match physical_id(path) {
            Some(id) => self.seen.insert(id),
            None => true,
        }
    }
}

/// Open a file inside `root` after admission.
pub fn open_file(root: &Path, path: &Path) -> io::Result<File> {
    let file = admit_file(root, path).map_err(rejection_to_io)?;
    file.open()
}

/// Test-only: a writable connection for building SYNTHETIC fixture databases in unit tests of
/// other modules (the structural test keeps `Connection::open` inside this module). Production
/// code never opens a database for writing.
#[cfg(test)]
pub(crate) fn open_test_fixture_db(path: &Path) -> Connection {
    Connection::open(path).expect("SYNTHETIC test fixture database")
}

/// Map a rejection to an `io::Error` (kind `NotFound` for missing files) with a path-free message.
pub fn rejection_to_io(rejection: Rejection) -> io::Error {
    match rejection {
        Rejection::Missing => io::Error::new(io::ErrorKind::NotFound, rejection.reason()),
        Rejection::Unreadable(kind) => io::Error::new(kind, rejection.reason()),
        other => io::Error::new(io::ErrorKind::PermissionDenied, other.reason()),
    }
}

/// Map a rejection to a clean, path-free `SQLITE_CANTOPEN` error.
pub fn rejection_to_sqlite(rejection: Rejection) -> rusqlite::Error {
    sqlite_open_refused(rejection.reason())
}

// ---------------------------------------------------------------------------------------------
// Read-only SQLite
// ---------------------------------------------------------------------------------------------

/// A SQLite database admitted together with its sidecars. Every sidecar that exists is a
/// regular file (not a link); its `lstat` metadata is recorded.
#[derive(Debug, Clone)]
pub struct AdmittedSqlite {
    pub file: AdmittedFile,
    pub wal: Option<Metadata>,
    pub shm: Option<Metadata>,
    pub journal: Option<Metadata>,
}

impl AdmittedSqlite {
    fn wal_non_empty(&self) -> bool {
        self.wal.as_ref().is_some_and(|m| m.len() > 0)
    }

    fn journal_non_empty(&self) -> bool {
        self.journal.as_ref().is_some_and(|m| m.len() > 0)
    }
}

/// `lstat` a sidecar: absent is fine, a regular file is recorded, anything else is refused.
fn admit_sidecar(db: &Path, suffix: &str) -> Result<Option<Metadata>, Rejection> {
    match std::fs::symlink_metadata(sidecar_path(db, suffix)) {
        Ok(meta) if is_link_like(&meta) || !meta.is_file() => Err(Rejection::UnsafeSidecar),
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Rejection::Unreadable(e.kind())),
    }
}

fn admit_sidecars(file: AdmittedFile) -> Result<AdmittedSqlite, Rejection> {
    let admitted = AdmittedSqlite {
        wal: admit_sidecar(file.path(), "-wal")?,
        shm: admit_sidecar(file.path(), "-shm")?,
        journal: admit_sidecar(file.path(), "-journal")?,
        file,
    };
    check_single_links(&admitted)?;
    Ok(admitted)
}

/// Unix: the database and every existing sidecar have exactly one hard link and pairwise
/// different `(dev, ino)` (see the module doc: SQLite opens `-shm` for writing, so a hard link
/// to a foreign file would be written through). Windows has no stable link-count API in `std`;
/// there this check is a documented no-op.
#[cfg(unix)]
fn check_single_links(admitted: &AdmittedSqlite) -> Result<(), Rejection> {
    use std::os::unix::fs::MetadataExt;
    let mut seen: Vec<(u64, u64)> = Vec::with_capacity(4);
    for meta in [
        Some(admitted.file.metadata()),
        admitted.wal.as_ref(),
        admitted.shm.as_ref(),
        admitted.journal.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        let id = object_identity(meta);
        if meta.nlink() != 1 || seen.contains(&id) {
            return Err(Rejection::HardLinked);
        }
        seen.push(id);
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_single_links(_admitted: &AdmittedSqlite) -> Result<(), Rejection> {
    Ok(())
}

/// The path handed to SQLite, which re-opens the file (and its sidecars) by name.
///
/// Unix: `canonicalize(root)` joined with the admitted rest below the root. The root may be a
/// link (root policy); the rest has no link (admission), so the whole path is link-free and
/// `SQLITE_OPEN_NOFOLLOW` refuses any link that appears later. For explicit single-file
/// locations (`root == path`) the parent directory is canonicalized and the file name
/// appended, so the final component is never resolved. Other platforms: the admitted path.
#[cfg(unix)]
fn sqlite_open_path(file: &AdmittedFile) -> Option<PathBuf> {
    let (base, rest) = if file.path == file.root {
        (file.path.parent()?, Path::new(file.path.file_name()?))
    } else {
        (
            file.root.as_path(),
            file.path.strip_prefix(&file.root).ok()?,
        )
    };
    let mut out = std::fs::canonicalize(base).ok()?;
    if !rest.as_os_str().is_empty() {
        out.push(rest);
    }
    Some(out)
}

#[cfg(not(unix))]
fn sqlite_open_path(file: &AdmittedFile) -> Option<PathBuf> {
    Some(file.path.clone())
}

/// `flags` plus `SQLITE_OPEN_NOFOLLOW` on Unix (SQLite then refuses a path with any symbolic
/// link component). Windows: unchanged.
fn nofollow(flags: OpenFlags) -> OpenFlags {
    #[cfg(unix)]
    {
        flags | OpenFlags::SQLITE_OPEN_NOFOLLOW
    }
    #[cfg(not(unix))]
    {
        flags
    }
}

/// The single place that hands a path (or a `file:` URI) to SQLite.
fn sqlite_connect<P: AsRef<Path>>(target: P, flags: OpenFlags) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(target, nofollow(flags))
}

/// Admit a SQLite database inside `root` together with its `-wal`, `-shm` and `-journal`
/// sidecars. Used before opening *and* for cache signatures, so a cache hit can
/// never bypass admission.
pub fn admit_sqlite(root: &Path, path: &Path) -> Result<AdmittedSqlite, Rejection> {
    admit_sidecars(admit_file(root, path)?)
}

/// Open a SQLite database inside the agent location `root` strictly read-only
/// (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`) after admission. Never writes, creates,
/// or checkpoints WAL files, and never creates `-wal`/`-shm` sidecars inside a monitored agent
/// directory — even when that directory is writable. Sidecars that are links are refused.
///
/// Decision table (journal mode from the database header, bytes 18/19: 2/2 = WAL, 1/1 =
/// rollback journal; a header that cannot be read is refused):
/// 1. WAL database without a non-empty `-wal` (absent or 0 bytes) and without the complete
///    `-wal` + `-shm` pair: opened directly via a `mode=ro&immutable=1` URI. All committed data
///    lives in the main file, and SQLite creates no sidecars at all.
/// 2. WAL database with a non-empty `-wal` but no `-shm` index: refused with
///    `SQLITE_CANTOPEN`. A normal open would create `-shm` in the monitored directory, and
///    `immutable=1` would silently ignore committed WAL frames (stale data).
/// 3. WAL database whose `-wal` and `-shm` already exist, rollback-journal databases, and files
///    without a SQLite header (empty or foreign files; SQLite rejects the latter): regular
///    `SQLITE_OPEN_READ_ONLY` open. On `SQLITE_READONLY` / `SQLITE_CANTOPEN` with neither a
///    non-empty `-wal` nor a non-empty (possibly hot) `-journal`, falls back to `immutable=1`.
/// 4. Unknown states are refused: an unknown journal-mode byte pair, a WAL database with a
///    non-empty `-journal`, or a rollback-journal database with a non-empty `-wal`.
///
/// A read probe on `sqlite_master` runs inside this function because SQLite only opens and
/// validates the WAL/`-shm` sidecars on the first table read, not on `Connection::open`.
/// After the probe the database path must still be the admitted object (`lstat` identity) and
/// every sidecar a regular file; otherwise the connection is dropped and the open refused.
pub fn open_sqlite_readonly(root: &Path, path: &Path) -> rusqlite::Result<Connection> {
    let admitted = admit_sqlite(root, path).map_err(rejection_to_sqlite)?;
    open_admitted_sqlite_with(&admitted)
}

/// Open an admitted SQLite file read-only (see [`open_sqlite_readonly`]).
pub fn open_admitted_sqlite(file: &AdmittedFile) -> rusqlite::Result<Connection> {
    let admitted = admit_sidecars(file.clone()).map_err(rejection_to_sqlite)?;
    open_admitted_sqlite_with(&admitted)
}

fn open_admitted_sqlite_with(admitted: &AdmittedSqlite) -> rusqlite::Result<Connection> {
    let mut conn = open_admitted_sqlite_inner(admitted)?;
    // Re-check after the probe: still the admitted object, sidecars still regular files.
    admitted
        .file
        .verify_unchanged()
        .and_then(|()| admit_sidecars(admitted.file.clone()).map(|_| ()))
        .map_err(rejection_to_sqlite)?;
    install_read_guard(&mut conn, admitted.file.path())?;
    Ok(conn)
}

/// `true` for a column read that SQLite performs on behalf of a view or trigger
/// (`AuthContext.accessor` is the inner-most view/trigger responsible for the access).
fn is_indirect_read(ctx: &AuthContext<'_>) -> bool {
    matches!(ctx.action, AuthAction::Read { .. }) && ctx.accessor.is_some()
}

/// `true` if a `sqlite_master` row of type `table` describes a virtual table: its SQL starts
/// with `CREATE VIRTUAL TABLE` (any case and spacing), or it has no b-tree (`rootpage` 0 or not
/// an integer). Ordinary tables always own a root page.
fn is_virtual_table_row(sql: &str, rootpage: Option<i64>) -> bool {
    let mut words = sql.split_whitespace().map(str::to_ascii_lowercase);
    let declared_virtual = words.next().as_deref() == Some("create")
        && words.next().as_deref() == Some("virtual")
        && words.next().as_deref() == Some("table");
    declared_virtual || rootpage.is_none_or(|page| page <= 0)
}

/// Schema facts of one connection that the read guard refuses,
/// collected once when the connection is opened. A schema change between this snapshot and a
/// later query is an accepted residual risk (concurrency rule in the module docs).
#[derive(Debug, Default)]
struct GuardedSchema {
    /// ASCII-lower-case names of virtual tables listed in `sqlite_master`.
    virtual_tables: HashSet<String>,
    /// ASCII-lower-case names of ordinary tables whose columns could not be listed: every read
    /// of them is refused (fail closed).
    opaque_tables: HashSet<String>,
    /// (table, column), ASCII-lower-case, of generated columns (`pragma_table_xinfo`
    /// `hidden` 2 = virtual, 3 = stored).
    generated: HashSet<(String, String)>,
}

impl GuardedSchema {
    /// Reads `sqlite_master` and `pragma_table_xinfo` (before the authorizer is installed).
    fn collect(conn: &Connection) -> rusqlite::Result<Self> {
        let mut schema = Self::default();
        let mut tables: Vec<String> = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT name, rootpage, coalesce(sql, '') FROM sqlite_master WHERE type = 'table'",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let name: String = row.get(0)?;
                let rootpage = row.get_ref(1)?.as_i64().ok();
                let sql = row.get_ref(2)?.as_str().unwrap_or_default().to_string();
                if is_virtual_table_row(&sql, rootpage) {
                    schema.virtual_tables.insert(name.to_ascii_lowercase());
                } else {
                    tables.push(name);
                }
            }
        }
        for table in tables {
            let lower = table.to_ascii_lowercase();
            match generated_columns(conn, &table) {
                Ok(columns) => schema
                    .generated
                    .extend(columns.into_iter().map(|c| (lower.clone(), c))),
                Err(_) => {
                    schema.opaque_tables.insert(lower);
                }
            }
        }
        Ok(schema)
    }

    /// `true` for a read of a virtual table, of an opaque table or of a generated column.
    fn refuses(&self, ctx: &AuthContext<'_>) -> bool {
        let AuthAction::Read {
            table_name,
            column_name,
        } = ctx.action
        else {
            return false;
        };
        if self.virtual_tables.is_empty()
            && self.opaque_tables.is_empty()
            && self.generated.is_empty()
        {
            return false;
        }
        let table = table_name.to_ascii_lowercase();
        self.virtual_tables.contains(&table)
            || self.opaque_tables.contains(&table)
            || self
                .generated
                .contains(&(table, column_name.to_ascii_lowercase()))
    }
}

/// Lower-case names of the generated columns of the ordinary table `table`.
fn generated_columns(conn: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name, hidden FROM pragma_table_xinfo(?1)")?;
    let mut rows = stmt.query([table])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let name: String = row.get(0)?;
        let hidden: i64 = row.get(1)?;
        if matches!(hidden, 2 | 3) {
            out.push(name.to_ascii_lowercase());
        }
    }
    Ok(out)
}

/// Central read guard on every admitted SQLite connection.
///
/// An adapter names the table it reads and projects allowlisted columns, but SQLite resolves
/// that name to whatever the monitored store defines: a *view* named like the expected table
/// (e.g. Codex `threads` as `SELECT first_user_message AS name FROM saved_threads`) would turn
/// an allowlisted column into prompt text, and `PRAGMA table_info` reports a view's columns
/// like a table's. The authorizer therefore refuses (`SQLITE_DENY`, the statement fails to
/// prepare with `SQLITE_AUTH`) every `SQLITE_READ` that runs through a view or trigger. Reads
/// on real tables (top-level code, including anonymous subqueries and table-valued functions
/// such as `json_each`) are unaffected; so are `PRAGMA` and `sqlite_master` reads (SQLite
/// resolves view column names for `PRAGMA table_info` with the authorizer disabled). A named
/// CTE (`WITH x AS (…)`) is an auth context like a view and is refused too: adapter SQL must
/// read tables at top level or through anonymous subqueries.
///
/// A *real* table can still compute a column from another one. The
/// guard therefore also refuses every `SQLITE_READ` of a **generated column**
/// (`pragma_table_xinfo` `hidden` 2 or 3, e.g. Cursor `ItemTable.value` computed from a
/// `prompt` column) and every read of a **virtual table** listed in `sqlite_master` (its module
/// decides what a column returns). SQLite reports the generated column itself, not its base
/// columns, when it is read (pinned by `read_guard_refuses_generated_columns_and_virtual_tables`
/// for the bundled SQLite). Built-in table-valued functions such as `json_each` and pragma
/// functions are not in `sqlite_master` and stay allowed. The schema is collected once when the
/// connection is opened; a change afterwards is an accepted residual risk (concurrency rule in
/// the module docs). A table whose columns cannot be listed is refused entirely (fail closed).
///
/// There is only one authorizer per connection: with the test feature `sql-access-log` the
/// same callback also records allowed and refused reads.
fn install_read_guard(conn: &mut Connection, path: &Path) -> rusqlite::Result<()> {
    #[cfg(feature = "sql-access-log")]
    let db_file = sql_access_log::db_file_name(path);
    #[cfg(not(feature = "sql-access-log"))]
    let _ = path;
    let schema = GuardedSchema::collect(conn)?;
    conn.authorizer(Some(move |ctx: AuthContext<'_>| {
        let refused = is_indirect_read(&ctx) || schema.refuses(&ctx);
        #[cfg(feature = "sql-access-log")]
        sql_access_log::record(&db_file, &ctx, refused);
        if refused {
            Authorization::Deny
        } else {
            Authorization::Allow
        }
    }))
}

/// What a name resolves to in a monitored SQLite schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaObject {
    /// No table or view of that name.
    Absent,
    /// An ordinary table: the only object adapters read from.
    Table,
    /// A view or virtual table carrying the name. Adapters treat this as an unsupported
    /// schema (store `UnknownFormat`, one warning), never as "absent" with a silent fallback
    /// to an older generation.
    Other,
}

/// Resolves `name` like SQLite does: table and view names are case-insensitive, so
/// `SESSION_V2` is the same object as `session_v2`. Reads only `sqlite_master` (allowed by
/// the read guard). Every adapter checks table presence through this function instead of
/// comparing names byte for byte.
pub fn schema_object(conn: &Connection, name: &str) -> rusqlite::Result<SchemaObject> {
    let mut stmt = conn.prepare(
        "SELECT type, rootpage, coalesce(sql, '') FROM sqlite_master \
         WHERE name = ?1 COLLATE NOCASE AND type IN ('table', 'view')",
    )?;
    let mut rows = stmt.query([name])?;
    let mut found = SchemaObject::Absent;
    while let Some(row) = rows.next()? {
        let kind = row.get_ref(0)?.as_str().unwrap_or_default().to_string();
        let rootpage = row.get_ref(1)?.as_i64().ok();
        let sql = row.get_ref(2)?.as_str().unwrap_or_default().to_string();
        if kind == "table" && !is_virtual_table_row(&sql, rootpage) {
            found = SchemaObject::Table;
        } else {
            return Ok(SchemaObject::Other);
        }
    }
    Ok(found)
}

/// Journal mode declared by the database header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeaderMode {
    Wal,
    Rollback,
    /// Shorter than a SQLite header or without the magic string (empty or foreign file).
    NotSqlite,
    Unknown,
}

fn header_mode(header: &[u8]) -> HeaderMode {
    if header.len() < 20 || &header[..16] != b"SQLite format 3\0" {
        return HeaderMode::NotSqlite;
    }
    match (header[18], header[19]) {
        (2, 2) => HeaderMode::Wal,
        (1, 1) => HeaderMode::Rollback,
        _ => HeaderMode::Unknown,
    }
}

fn open_admitted_sqlite_inner(admitted: &AdmittedSqlite) -> rusqlite::Result<Connection> {
    let open_path =
        sqlite_open_path(&admitted.file).ok_or_else(|| sqlite_open_refused(REFUSED_UNRESOLVED))?;
    let path = open_path.as_path();
    let header =
        read_header(&admitted.file, 20).map_err(|_| sqlite_open_refused(REFUSED_HEADER))?;
    let wal_non_empty = admitted.wal_non_empty();
    let journal_non_empty = admitted.journal_non_empty();
    match header_mode(&header) {
        HeaderMode::Unknown => {
            return Err(sqlite_open_refused(REFUSED_JOURNAL_MODE));
        }
        HeaderMode::Wal => {
            if journal_non_empty {
                return Err(sqlite_open_refused(REFUSED_WAL_WITH_JOURNAL));
            }
            let sidecar_pair_exists = admitted.wal.is_some() && admitted.shm.is_some();
            if !wal_non_empty && !sidecar_pair_exists {
                // Case 1: fully checkpointed WAL database — immutable open creates no sidecars.
                return open_sqlite_immutable(path)
                    .ok_or_else(|| sqlite_open_refused(REFUSED_IMMUTABLE));
            }
            if wal_non_empty && admitted.shm.is_none() {
                // Case 2: refuse instead of creating `-shm` or reading stale data.
                return Err(sqlite_open_refused(REFUSED_NO_SHM));
            }
        }
        HeaderMode::Rollback | HeaderMode::NotSqlite => {
            if wal_non_empty {
                return Err(sqlite_open_refused(REFUSED_JOURNAL_WITH_WAL));
            }
        }
    }
    // Case 3: regular strictly read-only open.
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    match sqlite_connect(path, flags).and_then(|conn| {
        conn.execute_batch("PRAGMA query_only = ON; PRAGMA busy_timeout = 500;")?;
        probe_sqlite_read(&conn)?;
        Ok(conn)
    }) {
        Ok(conn) => Ok(conn),
        Err(first_err) => {
            let should_try_immutable = matches!(
                first_err,
                rusqlite::Error::SqliteFailure(ref e, _)
                    if matches!(e.code, ErrorCode::ReadOnly | ErrorCode::CannotOpen)
            );
            if should_try_immutable
                && !wal_non_empty
                && !journal_non_empty
                && let Some(conn) = open_sqlite_immutable(path)
            {
                return Ok(conn);
            }
            Err(first_err)
        }
    }
}

/// Open `path` via a `mode=ro&immutable=1` URI (no locking, no sidecar files) and probe it.
fn open_sqlite_immutable(path: &Path) -> Option<Connection> {
    let uri = sqlite_immutable_uri(path)?;
    let uri_flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    let conn = sqlite_connect(&uri, uri_flags).ok()?;
    conn.execute_batch("PRAGMA query_only = ON;").ok()?;
    probe_sqlite_read(&conn).ok()?;
    Some(conn)
}

/// A clean, path-free `SQLITE_CANTOPEN` error for databases we refuse to open. `reason` is
/// one of `OPEN_REFUSALS` or a [`Rejection::reason`]; only these texts ever leave a
/// `rusqlite::Error` (see [`sqlite_error_category`]).
fn sqlite_open_refused(reason: &'static str) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
        Some(reason.to_string()),
    )
}

// Open refusals of `open_admitted_sqlite_inner` (path- and SQL-free, fixed texts).
const REFUSED_UNRESOLVED: &str = "database location cannot be resolved";
const REFUSED_HEADER: &str = "database header cannot be read; refusing to open";
const REFUSED_JOURNAL_MODE: &str = "unknown SQLite journal mode; refusing to open";
const REFUSED_WAL_WITH_JOURNAL: &str = "WAL database with a rollback journal; refusing to open";
const REFUSED_IMMUTABLE: &str = "WAL database could not be opened immutably";
const REFUSED_NO_SHM: &str = "WAL database has uncheckpointed frames but no -shm index; \
                              refusing to create sidecar files in a monitored directory";
const REFUSED_JOURNAL_WITH_WAL: &str =
    "rollback-journal database with WAL frames; refusing to open";

/// Every open refusal `open_admitted_sqlite_inner` produces (closed set).
const OPEN_REFUSALS: [&str; 7] = [
    REFUSED_UNRESOLVED,
    REFUSED_HEADER,
    REFUSED_JOURNAL_MODE,
    REFUSED_WAL_WITH_JOURNAL,
    REFUSED_IMMUTABLE,
    REFUSED_NO_SHM,
    REFUSED_JOURNAL_WITH_WAL,
];

/// Every [`Rejection`] (one representative for `Unreadable`, whose reason does not depend on
/// the error kind). [`rejection_list_is_complete`] keeps the list complete.
const ALL_REJECTIONS: [Rejection; 15] = [
    Rejection::Missing,
    Rejection::NotRegularFile,
    Rejection::NotDirectory,
    Rejection::SymlinkBelowRoot,
    Rejection::OutsideRoot,
    Rejection::Denylisted,
    Rejection::NetworkPath,
    Rejection::WrongExtension,
    Rejection::BadHeader,
    Rejection::TooLarge,
    Rejection::Changed,
    Rejection::UnsafeSidecar,
    Rejection::HardLinked,
    Rejection::DenylistedRoot,
    Rejection::Unreadable(io::ErrorKind::Other),
];

/// Fails to compile when a [`Rejection`] variant is added, as a reminder to extend
/// [`ALL_REJECTIONS`] (otherwise its reason would be reduced to a generic category).
#[allow(dead_code)]
const fn rejection_list_is_complete(r: Rejection) {
    match r {
        Rejection::Missing
        | Rejection::NotRegularFile
        | Rejection::NotDirectory
        | Rejection::SymlinkBelowRoot
        | Rejection::OutsideRoot
        | Rejection::Denylisted
        | Rejection::NetworkPath
        | Rejection::WrongExtension
        | Rejection::BadHeader
        | Rejection::TooLarge
        | Rejection::Changed
        | Rejection::UnsafeSidecar
        | Rejection::HardLinked
        | Rejection::DenylistedRoot
        | Rejection::Unreadable(_) => {}
    }
}

/// The admission refusal an `SQLITE_CANTOPEN` error carries, if its message is one of the
/// fixed refusal texts of this module (`OPEN_REFUSALS`, [`Rejection::reason`]). Any other
/// message (SQLite's own, or anything not produced here) yields `None`.
pub fn sqlite_open_refusal(exc: &rusqlite::Error) -> Option<&'static str> {
    match exc {
        rusqlite::Error::SqliteFailure(err, Some(message)) if err.code == ErrorCode::CannotOpen => {
            OPEN_REFUSALS
                .iter()
                .copied()
                .chain(ALL_REJECTIONS.iter().map(|r| r.reason()))
                .find(|known| *known == message.as_str())
        }
        _ => None,
    }
}

/// The one content-free description of a `rusqlite::Error` for every output channel
/// (warnings, store details, doctor, CLI JSON, diagnostic report). SQLite's own messages can
/// quote the failing statement or names taken from the database (`malformed database schema
/// (…)`, `no such collation sequence: …`, `access to … is prohibited`), so no text of the
/// error is ever passed through: only the error class, or an admission refusal from the closed
/// set of [`sqlite_open_refusal`]. Every adapter uses this function.
pub fn sqlite_error_category(exc: &rusqlite::Error) -> &'static str {
    if let Some(refusal) = sqlite_open_refusal(exc) {
        return refusal;
    }
    match exc {
        rusqlite::Error::SqliteFailure(err, _) => match err.code {
            ErrorCode::CannotOpen => "database could not be opened",
            ErrorCode::NotADatabase => "not a SQLite database",
            ErrorCode::DatabaseCorrupt => "database is corrupt",
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => "database is locked",
            ErrorCode::PermissionDenied | ErrorCode::ReadOnly => "permission denied",
            ErrorCode::SystemIoFailure => "I/O error",
            ErrorCode::OutOfMemory => "out of memory",
            ErrorCode::AuthorizationForStatementDenied => "read refused by the read guard",
            _ => "query failed (unsupported schema)",
        },
        _ => "query failed",
    }
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Forces SQLite to open the schema (and WAL/`-shm` sidecars) with a strictly reading query.
fn probe_sqlite_read(conn: &Connection) -> rusqlite::Result<()> {
    conn.query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |_| Ok(()))
        .optional()?;
    Ok(())
}

/// Raw path bytes for the URI. Unix keeps every byte unchanged (`\` is an ordinary file-name
/// byte there); Windows uses UTF-8, drops the verbatim prefix and turns `\` into `/`.
#[cfg(unix)]
fn uri_path_bytes(path: &Path) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    Some(path.as_os_str().as_bytes().to_vec())
}

#[cfg(windows)]
fn uri_path_bytes(path: &Path) -> Option<Vec<u8>> {
    let raw = path.to_str()?;
    let plain = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        raw.strip_prefix(r"\\?\").unwrap_or(raw).to_string()
    };
    Some(plain.replace('\\', "/").into_bytes())
}

#[cfg(not(any(unix, windows)))]
fn uri_path_bytes(path: &Path) -> Option<Vec<u8>> {
    Some(path.to_str()?.as_bytes().to_vec())
}

/// A lossless `file:` URI for `path` with `mode=ro&immutable=1`: every byte outside a small
/// unreserved set is percent-encoded (SQLite decodes `%HH` back to the raw byte), and the
/// authority is always empty (`file://` followed by an absolute path).
///
/// Relative paths without a root (`a/b.db`, Windows `C:a.db`) are refused (`None`): the URI
/// would turn them into `/a/b.db`, a different file than the admitted one. A rooted Windows
/// path without a drive (`\a.db`) keeps its meaning (current drive) in SQLite as in the OS.
fn sqlite_immutable_uri(path: &Path) -> Option<String> {
    use std::fmt::Write;
    if !path.has_root() {
        return None;
    }
    let bytes = uri_path_bytes(path)?;
    let mut encoded = String::with_capacity(bytes.len() * 3 + 32);
    encoded.push_str("file://");
    if bytes.first() != Some(&b'/') {
        encoded.push('/');
    }
    for &b in &bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            encoded.push(char::from(b));
        } else {
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    encoded.push_str("?mode=ro&immutable=1");
    Some(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SYNTHETIC schema: names resolve case-insensitively; views and virtual tables are `Other`.
    #[test]
    fn schema_object_resolves_like_sqlite() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE SESSION_V2(id TEXT); CREATE TABLE plain(id TEXT); \
             CREATE VIEW composerHeaders AS SELECT 1 AS id; \
             CREATE VIRTUAL TABLE vt USING fts5(body);",
        )
        .unwrap();
        assert_eq!(
            schema_object(&conn, "session_v2").unwrap(),
            SchemaObject::Table
        );
        assert_eq!(schema_object(&conn, "Plain").unwrap(), SchemaObject::Table);
        assert_eq!(
            schema_object(&conn, "ComposerHeaders").unwrap(),
            SchemaObject::Other
        );
        assert_eq!(schema_object(&conn, "VT").unwrap(), SchemaObject::Other);
        assert_eq!(
            schema_object(&conn, "missing").unwrap(),
            SchemaObject::Absent
        );
    }

    /// SYNTHETIC: no text of a `rusqlite::Error` survives the category, neither a
    /// synthetic message nor a real SQLite message that quotes names from the database; the
    /// fixed admission refusals are kept verbatim.
    #[test]
    fn sqlite_error_category_never_passes_error_text() {
        const CANARY: &str = "CANARY_GRC_SQLERR_TEXT";
        for reason in OPEN_REFUSALS
            .iter()
            .copied()
            .chain(ALL_REJECTIONS.iter().map(|r| r.reason()))
        {
            let err = sqlite_open_refused(reason);
            assert_eq!(sqlite_open_refusal(&err), Some(reason));
            assert_eq!(sqlite_error_category(&err), reason);
        }
        assert_eq!(
            sqlite_error_category(&rejection_to_sqlite(Rejection::HardLinked)),
            Rejection::HardLinked.reason()
        );
        let failure = |code: i32, msg: String| {
            rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), Some(msg))
        };
        let synthetic = [
            failure(rusqlite::ffi::SQLITE_CANTOPEN, format!("{CANARY} refusing")),
            failure(rusqlite::ffi::SQLITE_CANTOPEN, CANARY.to_string()),
            failure(
                rusqlite::ffi::SQLITE_ERROR,
                format!("no such table: {CANARY}"),
            ),
            failure(
                rusqlite::ffi::SQLITE_CORRUPT,
                format!("malformed ({CANARY})"),
            ),
            failure(rusqlite::ffi::SQLITE_AUTH, format!("access to {CANARY}.x")),
            failure(rusqlite::ffi::SQLITE_NOTADB, CANARY.to_string()),
            rusqlite::Error::InvalidColumnName(CANARY.to_string()),
            rusqlite::Error::InvalidParameterName(CANARY.to_string()),
        ];
        for err in &synthetic {
            assert!(!sqlite_error_category(err).contains(CANARY), "{err:?}");
            assert_eq!(sqlite_open_refusal(err), None, "{err:?}");
        }

        // Real SQLite messages that quote names taken from the database.
        let dir = tempfile::tempdir().unwrap();
        let broken_schema = dir.path().join("schema.db");
        let unknown_collation = dir.path().join("collation.db");
        for (path, sql) in [
            (
                &broken_schema,
                format!(
                    "INSERT INTO sqlite_master (type, name, tbl_name, rootpage, sql)
                       VALUES ('table', '{CANARY}_OBJ', '{CANARY}_OBJ', 0, 'CREATE TABLE x (');"
                ),
            ),
            (
                &unknown_collation,
                format!(
                    "UPDATE sqlite_master SET sql = 'CREATE TABLE t (a TEXT COLLATE {CANARY}_C)'
                       WHERE name = 't';"
                ),
            ),
        ] {
            let conn = Connection::open(path).unwrap();
            conn.execute_batch(&format!(
                "CREATE TABLE t (a TEXT); PRAGMA writable_schema = ON; {sql}"
            ))
            .unwrap();
        }
        let conn = Connection::open(&broken_schema).unwrap();
        let schema = conn
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_err();
        assert!(schema.to_string().contains(CANARY), "control: {schema}");
        assert_eq!(sqlite_error_category(&schema), "database is corrupt");
        let conn = Connection::open(&unknown_collation).unwrap();
        let collation = conn
            .prepare("SELECT a FROM t ORDER BY a")
            .map(|_| ())
            .unwrap_err();
        assert!(
            collation.to_string().contains(CANARY),
            "control: {collation}"
        );
        assert_eq!(
            sqlite_error_category(&collation),
            "query failed (unsupported schema)"
        );
    }

    #[test]
    fn denylist_matches_credentials_config_and_content_files() {
        for name in [
            "auth.json",
            "AUTH.JSON",
            ".env",
            ".env.local",
            "id.key",
            "cert.pem",
            ".credentials.json",
            "client_secret.json",
            "config.toml",
            "settings.json",
            "chat_history.jsonl",
            ".aider.chat.history.md",
            "history.jsonl",
            ".envrc",
            ".env-production",
            ".ENVIRONMENT",
        ] {
            assert!(is_denylisted_name(OsStr::new(name)), "{name}");
        }
        assert!(is_denylisted_dir(OsStr::new("Secrets")));
        // Credential, account and never-read files of every supported agent.
        for name in [
            ".credentials.json",
            ".claude.json",
            "oauth_creds.json",
            "google_accounts.json",
            "google_account_id",
            "mcp-oauth-tokens.json",
            "a2a-oauth-tokens.json",
            "installation_id",
            "user_id",
            "projects.json",
            ".project_root",
            "shell_history",
            "antigravity-oauth-token",
            "token.json",
            "plugin-secrets.json",
            "mcp-auth.json",
            "mcp_credentials.json",
            "providers.json",
            "mcp-config.json",
            "permissions-config.json",
            "state.vscdb.backup",
            "conversation-search.db",
            "storage.json",
            "api_conversation_history.json",
            "context_history.json",
            "task_metadata.json",
            "history_item.json",
            "_index.json",
            "taskHistory.json",
            "secrets.json",
            "cline_mcp_settings.json",
            "mcp_settings.json",
            "OAUTH_CREDS.JSON",
            // The remaining never-read names of docs/PRIVACY.md section 1.
            "usage-scan-cache.json",
            "data.sqlite",
            "hooks.jsonl",
            "analytics.json",
            "workspace.yaml",
            "plan.md",
            "session-store.db",
            "Session-Store.DB",
            "thread_history_1.sqlite",
            "turn_metadata_1.sqlite",
            "goals_1.sqlite",
            "memories_1.sqlite",
            "memories_v2_1.sqlite",
            "queue_1.sqlite",
            "logs_2.sqlite",
            "LOGS_12.SQLITE",
        ] {
            assert!(is_denylisted_name(OsStr::new(name)), "{name}");
        }
        // The versioned Codex pattern is exact: other names stay readable.
        for name in [
            "logs_.sqlite",
            "logs_x.sqlite",
            "logs_2.db",
            "logs_2.sqlite.bak",
            "xlogs_2.sqlite",
            "memories_v_1.sqlite",
            "memories_vx_1.sqlite",
            "state_5.sqlite",
        ] {
            assert!(!is_denylisted_name(OsStr::new(name)), "{name}");
        }
        for dir in ["mcp-oauth-config", "MCP-Secrets", ".ssh", "credentials"] {
            assert!(is_denylisted_dir(OsStr::new(dir)), "{dir}");
        }
        // No collision with a file an adapter reads. (`logs_2.sqlite` used to stand here: it is
        // no file an adapter reads, the entry only recorded that the Codex sibling databases
        // were not yet centrally denylisted; they are denylisted now.)
        for name in [
            "state.db",
            "state_5.sqlite",
            "statev2.sqlite",
            "rollout-1.jsonl",
            "rollout-1.jsonl.zst",
            "summary.json",
            "signals.json",
            "usage.json",
            "updates.jsonl",
            "ui_messages.json",
            "s1.messages.json",
            "sessions.db",
            "analytics.jsonl",
            ".aider.analytics.jsonl",
            "events.jsonl",
            "workspace.json",
            "active_sessions.json",
            "resources_state.json",
            "server-runtime.json",
            "opencode.db",
            "opencode-local.db",
            "state.vscdb",
            "conversation_summaries.db",
            "transcript.jsonl",
            "transcript_full.jsonl",
            "session-abc.json",
            "session-abc.jsonl",
            "s-one.jsonl",
            "ses_1.json",
            "msg_1.json",
        ] {
            assert!(!is_denylisted_name(OsStr::new(name)), "{name}");
        }
        for dir in [
            "chats", "sessions", "projects", "tasks", "brain", "storage", "db", "data",
        ] {
            assert!(!is_denylisted_dir(OsStr::new(dir)), "{dir}");
        }
        for name in [
            "state.db",
            "state_5.sqlite",
            "rollout-1.jsonl",
            "summary.json",
            "ui_messages.json",
            "analytics.jsonl",
            "events.jsonl",
        ] {
            assert!(!is_denylisted_name(OsStr::new(name)), "{name}");
        }
    }

    #[test]
    fn relative_components_reject_escape_and_foreign_paths() {
        let root = Path::new("/r/agent");
        assert_eq!(
            relative_components(root, Path::new("/r/agent/a/b"))
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            relative_components(root, Path::new("/r/other/a")),
            Err(Rejection::OutsideRoot)
        );
        assert_eq!(
            relative_components(root, Path::new("/r/agent/../x")),
            Err(Rejection::OutsideRoot)
        );
    }

    /// Names that are not valid UTF-8 are no longer admitted wholesale: their valid parts are
    /// checked against the (ASCII) denylist.
    #[cfg(unix)]
    #[test]
    fn non_utf8_names_are_still_checked() {
        use std::os::unix::ffi::OsStrExt;
        assert!(is_denylisted_name(OsStr::from_bytes(b".env\xff")));
        assert!(is_denylisted_name(OsStr::from_bytes(b"my-secret\xfe.json")));
        assert!(is_denylisted_name(OsStr::from_bytes(b"\xffauth.key")));
        assert!(!is_denylisted_name(OsStr::from_bytes(
            b"session-\xff.jsonl"
        )));
        assert!(is_denylisted_dir(OsStr::from_bytes(b"secrets")));
    }

    /// The recursion never opens rejected directories (denylisted, linked): proven with the
    /// test-only protocol of directories actually opened by `list_dir`.
    #[test]
    fn walk_never_opens_rejected_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("agent");
        for sub in ["a/b", "secrets/inner", ".ssh", "Credentials/x"] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        std::fs::write(root.join("a/b/s.jsonl"), b"{}\n").unwrap();
        std::fs::write(root.join("secrets/inner/leak.jsonl"), b"{}\n").unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("leak.jsonl"), b"{}\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("a/linked")).unwrap();

        OPENED_DIRS.with(|log| log.borrow_mut().clear());
        let files = walk_files(&root, &root, None);
        let opened = OPENED_DIRS.with(|log| std::mem::take(&mut *log.borrow_mut()));

        assert_eq!(files, vec![root.join("a/b/s.jsonl")]);
        let mut opened_sorted = opened.clone();
        opened_sorted.sort();
        assert_eq!(
            opened_sorted,
            vec![root.clone(), root.join("a"), root.join("a/b")],
            "only admitted directories are opened"
        );

        // `max_depth` matches walkdir: depth 1 = files directly in `start`, and directories
        // whose children would exceed the limit are not even opened.
        std::fs::write(root.join("top.jsonl"), b"{}\n").unwrap();
        OPENED_DIRS.with(|log| log.borrow_mut().clear());
        assert_eq!(
            walk_files(&root, &root, Some(1)),
            vec![root.join("top.jsonl")]
        );
        let opened = OPENED_DIRS.with(|log| std::mem::take(&mut *log.borrow_mut()));
        assert_eq!(opened, vec![root.clone()]);
        assert!(walk_files(&root, &root, Some(0)).is_empty());
    }

    #[test]
    fn header_modes_and_unknown_states() {
        let mut header = b"SQLite format 3\0".to_vec();
        header.extend_from_slice(&[0x10, 0x00, 2, 2]);
        assert_eq!(header_mode(&header), HeaderMode::Wal);
        header[18] = 1;
        header[19] = 1;
        assert_eq!(header_mode(&header), HeaderMode::Rollback);
        header[19] = 2;
        assert_eq!(header_mode(&header), HeaderMode::Unknown);
        assert_eq!(header_mode(b""), HeaderMode::NotSqlite);
        assert_eq!(header_mode(b"not a database at all"), HeaderMode::NotSqlite);
    }

    #[cfg(unix)]
    #[test]
    fn immutable_uri_is_lossless_on_unix() {
        let uri = sqlite_immutable_uri(Path::new(r"/d/a\b %?#.db")).unwrap();
        assert_eq!(uri, "file:///d/a%5Cb%20%25%3F%23.db?mode=ro&immutable=1");
        use std::os::unix::ffi::OsStrExt;
        let raw = Path::new(OsStr::from_bytes(b"/d/\xff.db"));
        assert_eq!(
            sqlite_immutable_uri(raw).unwrap(),
            "file:///d/%FF.db?mode=ro&immutable=1"
        );
        // A leading `//` never becomes a URI authority.
        assert_eq!(
            sqlite_immutable_uri(Path::new("//srv/x.db")).unwrap(),
            "file:////srv/x.db?mode=ro&immutable=1"
        );
    }

    #[cfg(windows)]
    #[test]
    fn immutable_uri_normalizes_windows_separators() {
        assert_eq!(
            sqlite_immutable_uri(Path::new(r"\\?\C:\Users\u\a b.db")).unwrap(),
            "file:///C:/Users/u/a%20b.db?mode=ro&immutable=1"
        );
    }

    /// A relative path would become `file:///rel/x.db` — another file. Refused.
    #[test]
    fn immutable_uri_refuses_relative_paths() {
        for raw in ["rel/x.db", "x.db", "./x.db", "../x.db"] {
            assert_eq!(sqlite_immutable_uri(Path::new(raw)), None, "{raw}");
        }
        #[cfg(windows)]
        assert_eq!(sqlite_immutable_uri(Path::new(r"C:rel\x.db")), None);
        assert!(open_sqlite_immutable(Path::new("rel/x.db")).is_none());
    }

    /// With `SQLITE_OPEN_NOFOLLOW` SQLite itself refuses a symbolic link anywhere in the
    /// path it is given (final component or intermediate directory), for plain paths and for
    /// `file:` URIs; without the flag it would follow the link.
    #[cfg(unix)]
    #[test]
    fn sqlite_nofollow_refuses_links_anywhere_in_the_path() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let db = sub.join("x.db");
        Connection::open(&db)
            .unwrap()
            .execute_batch("CREATE TABLE t (v TEXT);")
            .unwrap();
        let ro = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let real_dir = std::fs::canonicalize(&sub).unwrap();
        let real_db = real_dir.join("x.db");
        assert!(sqlite_connect(&real_db, ro).is_ok(), "positive control");
        assert!(
            open_sqlite_immutable(&real_db).is_some(),
            "positive control"
        );

        let final_link = real_dir.join("final-link.db");
        symlink(&real_db, &final_link).unwrap();
        let middle_link = std::fs::canonicalize(dir.path()).unwrap().join("dir-link");
        symlink(&real_dir, &middle_link).unwrap();
        for linked in [final_link.clone(), middle_link.join("x.db")] {
            match sqlite_connect(&linked, ro) {
                Err(rusqlite::Error::SqliteFailure(e, _)) => assert_eq!(
                    e.extended_code.get(),
                    rusqlite::ffi::SQLITE_CANTOPEN_SYMLINK,
                    "{}",
                    linked.display()
                ),
                other => panic!("{}: not refused: {other:?}", linked.display()),
            }
            assert!(open_sqlite_immutable(&linked).is_none());
            // Without the flag SQLite follows the link: the flag is what refuses.
            assert!(Connection::open_with_flags(&linked, ro).is_ok());
        }
    }

    /// The path handed to SQLite is the canonical root plus the admitted rest (Unix).
    #[cfg(unix)]
    #[test]
    fn sqlite_open_path_resolves_only_the_root() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap().join("real");
        std::fs::create_dir_all(real.join("a")).unwrap();
        std::fs::write(real.join("a").join("x.db"), b"").unwrap();
        let linked = dir.path().join("linked");
        symlink(&real, &linked).unwrap();
        let admitted = admit_file(&linked, &linked.join("a").join("x.db")).unwrap();
        assert_eq!(
            sqlite_open_path(&admitted),
            Some(real.join("a").join("x.db"))
        );
        // Explicit single-file location: the parent is resolved, the file name kept.
        let explicit = admit_file(
            &linked.join("a").join("x.db"),
            &linked.join("a").join("x.db"),
        )
        .unwrap();
        assert_eq!(
            sqlite_open_path(&explicit),
            Some(real.join("a").join("x.db"))
        );
    }

    /// The central read guard refuses column reads that run through a
    /// view, and nothing else (SYNTHETIC database).
    #[test]
    fn read_guard_refuses_view_reads_only() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("g.db");
        Connection::open(&db)
            .unwrap()
            .execute_batch(
                "CREATE TABLE t (id TEXT, secret TEXT, n INTEGER);
                 INSERT INTO t VALUES ('a', 'SYNTHETIC_SECRET', 1), ('b', 'SYNTHETIC_SECRET', 2);
                 CREATE VIEW v AS SELECT id, secret AS name FROM t;",
            )
            .unwrap();
        let conn = open_sqlite_readonly(dir.path(), &db).unwrap();
        let count = |sql: &str| -> rusqlite::Result<i64> {
            conn.query_row(sql, [], |r| r.get::<_, i64>(0))
        };
        // Real tables: plain, anonymous subquery with a window function (T3 shape),
        // table-valued function, schema reads.
        assert_eq!(count("SELECT COUNT(id) FROM t").unwrap(), 2);
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM (SELECT id, ROW_NUMBER() OVER (PARTITION BY id \
                 ORDER BY n DESC) AS _rn FROM t WHERE id IN (SELECT value FROM json_each('[\"a\"]'))) \
                 WHERE _rn = 1"
            )
            .unwrap(),
            1
        );
        assert_eq!(
            count("SELECT COUNT(*) FROM sqlite_master WHERE type = 'view'").unwrap(),
            1
        );
        // `PRAGMA table_info` on the view still works (SQLite resolves it unauthorized) …
        let cols: Vec<String> = conn
            .prepare("PRAGMA table_info(v)")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(cols, ["id", "name"]);
        // … but every read through the view is refused, also inside a subquery.
        for sql in [
            "SELECT name FROM v",
            "SELECT id FROM v",
            "SELECT COUNT(*) FROM (SELECT name FROM v)",
            "SELECT id FROM t WHERE id IN (SELECT id FROM v)",
            // A named CTE is an auth context like a view: refused as well (no adapter uses one).
            "WITH x AS (SELECT id FROM t) SELECT COUNT(*) FROM x",
        ] {
            match conn.prepare(sql) {
                Err(rusqlite::Error::SqliteFailure(e, _)) => {
                    assert_eq!(e.code, ErrorCode::AuthorizationForStatementDenied, "{sql}")
                }
                Err(other) => panic!("{sql}: unexpected error {other:?}"),
                Ok(_) => panic!("{sql}: view read not refused"),
            }
        }
    }

    /// SYNTHETIC database: reads of generated columns (virtual and
    /// stored) and of virtual tables are refused; base columns, `json_each` and pragma table
    /// functions stay readable. Also pins what the bundled SQLite reports to the authorizer
    /// when a generated column is read: the generated column itself, never its base column.
    #[test]
    fn read_guard_refuses_generated_columns_and_virtual_tables() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("g.db");
        Connection::open(&db)
            .unwrap()
            .execute_batch(
                "CREATE TABLE ItemTable (key TEXT PRIMARY KEY, prompt TEXT,
                   value TEXT GENERATED ALWAYS AS (upper(prompt)) VIRTUAL,
                   Stored TEXT AS (prompt || '!') STORED);
                 INSERT INTO ItemTable (key, prompt) VALUES ('k', 'SYNTHETIC_PROMPT_CANARY');
                 CREATE VIRTUAL TABLE notes USING fts5(body);
                 INSERT INTO notes VALUES ('SYNTHETIC_FTS_CANARY');",
            )
            .unwrap();

        // Empirical: which (table, column) does SQLite report for a generated column read?
        let mut raw = Connection::open(&db).unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let log = std::sync::Arc::clone(&seen);
        raw.authorizer(Some(move |ctx: AuthContext<'_>| {
            if let AuthAction::Read {
                table_name,
                column_name,
            } = ctx.action
            {
                log.lock()
                    .unwrap()
                    .push((table_name.to_string(), column_name.to_string()));
            }
            Authorization::Allow
        }))
        .unwrap();
        raw.query_row("SELECT value FROM ItemTable", [], |_| Ok(()))
            .unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            [("ItemTable".to_string(), "value".to_string())],
            "SQLite reports the generated column, not its base column"
        );
        drop(raw);

        let conn = open_sqlite_readonly(dir.path(), &db).unwrap();
        let text = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, String>(0));
        assert_eq!(text("SELECT key FROM ItemTable").unwrap(), "k");
        assert_eq!(
            text("SELECT value FROM json_each('[\"j\"]')").unwrap(),
            "j",
            "built-in table-valued functions stay allowed"
        );
        assert_eq!(
            text("SELECT name FROM pragma_table_xinfo('ItemTable') WHERE hidden = 2").unwrap(),
            "value"
        );
        for sql in [
            "SELECT value FROM ItemTable",
            "SELECT VALUE FROM itemtable",
            "SELECT stored FROM ItemTable",
            "SELECT key FROM ItemTable WHERE value IS NOT NULL",
            "SELECT length(value) FROM ItemTable",
            "SELECT * FROM ItemTable",
            "SELECT body FROM notes",
            "SELECT COUNT(*) FROM notes",
            "SELECT key FROM ItemTable WHERE key IN (SELECT body FROM notes)",
        ] {
            match conn.prepare(sql) {
                Err(rusqlite::Error::SqliteFailure(e, _)) => {
                    assert_eq!(e.code, ErrorCode::AuthorizationForStatementDenied, "{sql}")
                }
                Err(other) => panic!("{sql}: unexpected error {other:?}"),
                Ok(_) => panic!("{sql}: read not refused"),
            }
        }
        // Presence checks see the virtual table as `Other`, never as a readable table.
        assert_eq!(schema_object(&conn, "NOTES").unwrap(), SchemaObject::Other);
        assert_eq!(
            schema_object(&conn, "itemtable").unwrap(),
            SchemaObject::Table
        );
    }

    #[test]
    fn virtual_table_rows_are_recognized_by_sql_or_missing_root_page() {
        assert!(is_virtual_table_row(
            "CREATE VIRTUAL TABLE f USING fts5(b)",
            Some(0)
        ));
        assert!(is_virtual_table_row(
            "create\n  virtual\ttable f using x",
            Some(7)
        ));
        assert!(is_virtual_table_row("CREATE TABLE t (a)", Some(0)));
        assert!(is_virtual_table_row("CREATE TABLE t (a)", None));
        assert!(!is_virtual_table_row("CREATE TABLE t (a)", Some(2)));
        assert!(!is_virtual_table_row(
            "CREATE TABLE virtual_things (a)",
            Some(2)
        ));
    }

    /// A file that changed after admission (identity differs) fails the post-open re-check.
    #[cfg(unix)]
    #[test]
    fn verify_unchanged_detects_replaced_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        std::fs::write(&path, b"a").unwrap();
        let admitted = admit_file(dir.path(), &path).unwrap();
        assert_eq!(admitted.verify_unchanged(), Ok(()));
        let other = dir.path().join("other.jsonl");
        std::fs::write(&other, b"b").unwrap();
        std::fs::rename(&other, &path).unwrap();
        assert_eq!(admitted.verify_unchanged(), Err(Rejection::Changed));
        assert!(admitted.open().is_err());
    }
}

/// Test-only record of every table/column an adapter reads through [`open_sqlite_readonly`]
/// (non-access proof). Compiled only with the `sql-access-log` feature, which the
/// crate enables for its own tests; release builds never contain it. Recording is off until
/// [`sql_access_log::start`] is called, so unrelated tests pay only an atomic load.
#[cfg(feature = "sql-access-log")]
pub mod sql_access_log {
    use rusqlite::hooks::{AuthAction, AuthContext};
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// One column read: database file name, table, column.
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    pub struct SqlRead {
        pub db_file: String,
        pub table: String,
        pub column: String,
    }

    static RECORDING: AtomicBool = AtomicBool::new(false);
    static LOG: Mutex<Vec<SqlRead>> = Mutex::new(Vec::new());
    static DENIED: Mutex<Vec<SqlRead>> = Mutex::new(Vec::new());

    /// Clear the log and start recording.
    pub fn start() {
        LOG.lock().unwrap_or_else(|e| e.into_inner()).clear();
        DENIED.lock().unwrap_or_else(|e| e.into_inner()).clear();
        RECORDING.store(true, Ordering::SeqCst);
    }

    /// Reads refused by the view/trigger read guard since [`start`] (sorted, deduplicated).
    /// They are not part of [`stop`]: a refused read never reaches the table.
    pub fn denied() -> Vec<SqlRead> {
        let mut log = DENIED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        log.sort();
        log.dedup();
        log
    }

    /// Stop recording and return every read since [`start`] (sorted, deduplicated).
    pub fn stop() -> Vec<SqlRead> {
        RECORDING.store(false, Ordering::SeqCst);
        let mut log = std::mem::take(&mut *LOG.lock().unwrap_or_else(|e| e.into_inner()));
        log.sort();
        log.dedup();
        log
    }

    pub(crate) fn db_file_name(path: &Path) -> String {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Record one authorizer call of the central read guard (`refused` = denied view/trigger
    /// read, logged separately from performed reads).
    pub(crate) fn record(db_file: &str, ctx: &AuthContext<'_>, refused: bool) {
        if RECORDING.load(Ordering::Relaxed)
            && let AuthAction::Read {
                table_name,
                column_name,
            } = ctx.action
        {
            let log = if refused { &DENIED } else { &LOG };
            log.lock().unwrap_or_else(|e| e.into_inner()).push(SqlRead {
                db_file: db_file.to_string(),
                table: table_name.to_string(),
                column: column_name.to_string(),
            });
        }
    }
}
