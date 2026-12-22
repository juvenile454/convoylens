//! Shared adapter trait, read-only SQLite opener, strict typed JSON reader,
//! and streaming pre-filtered incremental JSONL parser.

use crate::admit::{AdmittedFile, Rejection, admit_file, admit_sqlite};
use crate::cache::{CachedFileEntry, MetadataCache};
use crate::liveness::OpenFileIndex;
use crate::locations::{HostOs, LocationCandidate, ScanEnv, is_network_path};
use chrono::DateTime;
use convoylens_core::model::{BUCKET_SECONDS, RECENT_SECONDS, Session, Status, UsageBucket};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const RECENT_FALLBACK_SECS: f64 = RECENT_SECONDS;
const MAX_JSONL_LINE_BYTES: usize = 32 * 1024 * 1024;
const JSONL_BUF_SHRINK_THRESHOLD: usize = 256 * 1024;
const PREFIX_HASH_LEN: usize = 256;
const STALE_EOF_SECS: f64 = 10.0;

pub struct CollectContext<'a> {
    /// The scanned home (`env.home()`).
    pub home: &'a Path,
    /// Scan environment: path conventions, allowlisted variables and custom locations.
    pub env: &'a ScanEnv,
    pub now: f64,
    pub cache: Option<&'a MetadataCache>,
    pub open_files: &'a OpenFileIndex,
}

/// The warning for a store whose format is not recognized. Emit exactly one per
/// store and run. The path is rendered for shareable output: `~/…` inside the
/// home, the origin label outside it.
pub fn unknown_format_warning(
    source: &str,
    store: &convoylens_core::sources::StoreReport,
    expected: &str,
) -> String {
    format!(
        "{source}: store found at {} but its format is not recognized ({expected}). \
         Sessions from it are not shown; ConvoyLens may need an update.",
        store.path.display_shared(&store.origin)
    )
}

/// Result of the cheap presence probe. `Indicators` means the adapter found
/// something worth collecting (a store file with a matching name, a session folder, …); the
/// registry then always calls `collect`, so unknown or unreadable stores still produce a
/// status instead of silently counting as "absent".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    Absent,
    Indicators { detail: Option<String> },
}

impl Presence {
    pub fn indicators(detail: Option<String>) -> Self {
        Self::Indicators { detail }
    }

    pub fn is_present(&self) -> bool {
        matches!(self, Self::Indicators { .. })
    }
}

#[derive(Debug, Default)]
pub struct AdapterOutput {
    pub sessions: Vec<Session>,
    pub warnings: Vec<String>,
    /// Every store found, with its status. Adapters report each store they
    /// found — also unknown, empty or unreadable ones — so the user sees why nothing shows.
    pub stores: Vec<convoylens_core::sources::StoreReport>,
}

/// Result of an incremental JSONL read.
#[derive(Debug)]
pub struct JsonlReadResult<S> {
    pub state: S,
    pub malformed: usize,
    pub io_warning: Option<String>,
}

/// Strictly typed timestamp field (number or string; any unexpected JSON type is ignored
/// without allocating strings or values).
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum RawTimestamp {
    Num(f64),
    Str(String),
    Other(serde::de::IgnoredAny),
}

impl Clone for RawTimestamp {
    fn clone(&self) -> Self {
        match self {
            Self::Num(n) => Self::Num(*n),
            Self::Str(s) => Self::Str(s.clone()),
            Self::Other(_) => Self::Other(serde::de::IgnoredAny),
        }
    }
}

pub fn parse_raw_timestamp(ts: Option<&RawTimestamp>) -> Option<f64> {
    match ts? {
        RawTimestamp::Num(n) => parse_epoch_f64(*n),
        RawTimestamp::Str(s) => parse_epoch_str(s),
        RawTimestamp::Other(_) => None,
    }
}

/// File metadata signature for in-process SQLite/file cache invalidation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSig {
    pub file_id: u64,
    pub size: u64,
    pub mtime_ns: i64,
}

/// Combined signature of a SQLite database file and its sidecars:
/// the database and `-wal` metadata, plus whether `-shm` exists, whether `-journal` exists and
/// whether it is non-empty. These decide how the database is opened (or refused), so a change
/// in any of them must never be served from a cache. The `-shm` modification time is
/// deliberately not part of it (readers update it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbSignature {
    pub db: Option<FileSig>,
    pub wal: Option<FileSig>,
    pub shm_present: bool,
    pub journal_present: bool,
    pub journal_non_empty: bool,
}

pub fn file_sig(path: &Path) -> Option<FileSig> {
    let meta = std::fs::metadata(path).ok()?;
    Some(file_sig_of(&meta))
}

fn file_sig_of(meta: &std::fs::Metadata) -> FileSig {
    let (file_id, size, mtime_ns) = file_identity(meta);
    FileSig {
        file_id,
        size,
        mtime_ns,
    }
}

/// Cache signature of a SQLite database inside the agent location `root`.
///
/// Admits the database and its `-wal`/`-shm`/`-journal` sidecars first (including the Unix
/// single-hard-link rule) and builds the signature from their non-following (`lstat`)
/// metadata. Call it **before** every cache decision: a rejected database (e.g. a sidecar
/// replaced by a symlink or a hard link) must never be served from an in-process cache.
pub fn db_signature(root: &Path, database: &Path) -> Result<DbSignature, Rejection> {
    let admitted = admit_sqlite(root, database)?;
    Ok(DbSignature {
        db: Some(file_sig_of(admitted.file.metadata())),
        wal: admitted.wal.as_ref().map(file_sig_of),
        shm_present: admitted.shm.is_some(),
        journal_present: admitted.journal.is_some(),
        journal_non_empty: admitted.journal.as_ref().is_some_and(|m| m.len() > 0),
    })
}

/// Plug-and-play trait implemented by every AI agent / harness adapter.
pub trait Adapter: Send + Sync {
    /// Stable lowercase slug (e.g. `"claude-code"`, `"opencode"`).
    fn id(&self) -> &'static str;
    /// Display name shown in UI and `Session.source` (e.g. `"Claude Code"`).
    fn display_name(&self) -> &'static str;
    /// Semantic accent hex color (used only as badge/stripe/bar, never text).
    fn accent_color(&self) -> &'static str;
    /// Every place this adapter looks for stores, in priority order. Pure: no
    /// file system access. Used for the Sources view, protected roots and deduplication.
    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate>;
    /// Directories to watch recursively with `notify` and scan for open files.
    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf>;
    /// Directories to watch non-recursively with `notify` (e.g. parent dir of SQLite DB + WAL
    /// files, avoiding thousands of unrelated cache/venv subdirectories).
    fn watch_dirs_non_recursive(&self, _env: &ScanEnv) -> Vec<PathBuf> {
        Vec::new()
    }
    /// Cheap presence probe without full collection: `Indicators` (with an
    /// optional display detail) makes the registry call `collect`.
    fn detect(&self, env: &ScanEnv) -> Presence;
    /// Collect all sessions for this adapter. Must be strictly read-only and open files only
    /// through `crate::admit`.
    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput;
}

pub use crate::admit::open_sqlite_readonly;

/// Sanitize a `serde_json::Error` so error messages never leak unexpected tokens or prompt fragments.
pub fn sanitize_json_err(err: &serde_json::Error) -> String {
    let kind = match err.classify() {
        serde_json::error::Category::Io => "I/O error",
        serde_json::error::Category::Syntax => "JSON syntax error",
        serde_json::error::Category::Data => "JSON schema mismatch",
        serde_json::error::Category::Eof => "unexpected EOF",
    };
    format!("{kind} at line {} col {}", err.line(), err.column())
}

/// Validate that a session/conversation identifier is a single safe path segment
/// (no traversal, separators, drive prefixes, NUL, or control bytes).
pub fn is_safe_id_component(id: &str) -> bool {
    if id.is_empty()
        || id.len() > 256
        || id.contains('/')
        || id.contains('\\')
        || id.contains('\0')
        || id == "."
        || id == ".."
        || id.bytes().any(|b| b < 0x20)
    {
        return false;
    }
    let mut comps = Path::new(id).components();
    matches!(
        (comps.next(), comps.next()),
        (Some(Component::Normal(_)), None)
    )
}

/// [`decode_file_uri_for`] under the conventions of the OS ConvoyLens was compiled for.
pub fn decode_file_uri(uri: &str) -> Option<String> {
    decode_file_uri_for(uri, HostOs::current())
}

/// The single place that turns a `file:` URI (or a plain path) from an agent store into a
/// local path string. Pure: no file system access, so a network location is refused
/// before anything could touch it. Display metadata only (`cwd`); never opened.
///
/// - Scheme: `file:` in any case (`FILE:`). Every other scheme (`vscode-remote:`, `https:`,
///   `untitled:` …) is not a local path → `None`. A single letter before `:` is a drive.
/// - Authority: empty, `localhost` (any case) or a drive (`file://C:/…`); any other host
///   (`file://server/share/…`) is a UNC location → `None`.
/// - Query and fragment are cut **before** percent-decoding, so `%3F`/`%23` stay literal
///   `?`/`#`. Every `%HH` is decoded exactly once (`%25` → `%`); a malformed escape, invalid
///   UTF-8 or a NUL byte → `None` (never a lossy or partial path).
/// - `/C:/…` → `C:/…` (drive letter URIs), on every OS as before.
/// - Network and device syntax → `None` on every OS: a leading `//` or `\\` (UNC,
///   `file:////server/…`), `\\?\UNC\…`, `\\.\…` and verbatim prefixes without a drive
///   (`\\?\GLOBALROOT\…`). A verbatim drive path `\\?\C:\…` loses its prefix.
/// - Separators: only under Windows, `\` and `/` both become `/`. Under Unix `\` is an
///   ordinary file name character and is kept.
pub fn decode_file_uri_for(uri: &str, os: HostOs) -> Option<String> {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = match split_uri_scheme(trimmed) {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("file") => file_uri_path(rest)?,
        Some(_) => return None,
        None => trimmed.to_string(),
    };
    local_path_string(path, os)
}

/// `(scheme, rest)` if `s` starts with an RFC 3986 scheme of at least two characters
/// (`ALPHA *( ALPHA / DIGIT / "+" / "-" / "." ) ":"`). A one-letter "scheme" is a drive.
fn split_uri_scheme(s: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = s.split_once(':')?;
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && scheme.len() >= 2;
    valid.then_some((scheme, rest))
}

/// `X:` followed by nothing or a separator (`/`, `\`).
fn is_drive_spec(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && b.get(2).is_none_or(|&c| matches!(c, b'/' | b'\\'))
}

/// The decoded path of the part after `file:`; `None` for a remote host, a relative path or
/// malformed percent-encoding.
fn file_uri_path(rest: &str) -> Option<String> {
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let raw_path = match rest.strip_prefix("//") {
        Some(after) => {
            let (authority, path) = match after.find('/') {
                Some(pos) => after.split_at(pos),
                None => (after, ""),
            };
            if authority.is_empty() || authority.eq_ignore_ascii_case("localhost") {
                path.to_string()
            } else if is_drive_spec(authority) {
                // Common malformed form `file://C:/…`: the "host" is a drive letter.
                format!("{authority}{path}")
            } else {
                return None;
            }
        }
        None => rest.to_string(),
    };
    let decoded = percent_decode_strict(&raw_path)?;
    // `/C:/Users/...` -> `C:/Users/...`
    let path = match decoded.strip_prefix('/') {
        Some(after) if is_drive_spec(after) => after.to_string(),
        _ => decoded,
    };
    (path.starts_with('/') || is_drive_spec(&path)).then_some(path)
}

/// Apply the network/verbatim/separator rules of [`decode_file_uri_for`] to a path string.
fn local_path_string(path: String, os: HostOs) -> Option<String> {
    if path.is_empty() || path.contains('\0') {
        return None;
    }
    // Windows prefix syntax is recognized on every OS: on Unix a leading `//` or `\\` never
    // names a local project directory of an agent store either.
    let mut path = path;
    if path.starts_with("//") || path.starts_with(r"\\") || os == HostOs::Windows {
        // Reuses the central pure classification (locations): UNC, `\\?\UNC\…`, `\\.\…`.
        if is_network_path(OsStr::new(&path), HostOs::Windows) {
            return None;
        }
        let unified = path.replace('/', r"\");
        if let Some(rest) = unified.strip_prefix(r"\\?\") {
            // Verbatim: only a local drive path is kept (`\\?\GLOBALROOT\…`, `\\?\Volume{…}` are not).
            if !is_drive_spec(rest) {
                return None;
            }
            path = path.get(4..)?.to_string();
        }
    }
    if os == HostOs::Windows {
        path = path.replace('\\', "/");
    }
    (!path.is_empty()).then_some(path)
}

/// Strict UTF-8 percent-decoding: every `%` needs two hex digits; the result must be valid
/// UTF-8 without NUL. Anything else is `None` (no lossy replacement characters).
fn percent_decode_strict(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = hex_val(*bytes.get(i + 1)?)?;
            let lo = hex_val(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    (!decoded.contains('\0')).then_some(decoded)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Stream-deserialize a JSON file directly into a strict typed allowlist struct `T`,
/// enforcing a hard byte cap (`max_bytes`) and sanitizing any serde errors.
///
/// `root` is the authorized agent location; the file is opened only after admission.
pub fn read_json_typed<T: DeserializeOwned>(
    root: &Path,
    path: &Path,
    max_bytes: u64,
) -> Result<T, String> {
    let file = admit_file(root, path)
        .map_err(|r| format!("not read: {r}"))?
        .open()
        .map_err(|e| format!("open failed: {e}"))?;
    let meta = file.metadata().map_err(|e| format!("stat failed: {e}"))?;
    if meta.len() > max_bytes {
        return Err(format!("file exceeds {max_bytes}-byte limit"));
    }
    let reader = BufReader::with_capacity(16 * 1024, file.take(max_bytes.saturating_add(1)));
    serde_json::from_reader(reader).map_err(|e| sanitize_json_err(&e))
}

/// Parse common local timestamps: Unix seconds, Unix milliseconds (> 1e10), or ISO-8601/RFC3339.
pub fn parse_epoch_f64(num: f64) -> Option<f64> {
    if !num.is_finite() || num <= 0.0 {
        return None;
    }
    Some(if num > 10_000_000_000.0 {
        num / 1000.0
    } else {
        num
    })
}

pub fn parse_epoch_str(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(num) = trimmed.parse::<f64>() {
        return parse_epoch_f64(num);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.timestamp() as f64 + (dt.timestamp_subsec_nanos() as f64) / 1e9);
    }
    // Space-separated RFC3339 (e.g. SQLite/Go/Rust `2026-12-10 17:02:18.286+00:00`)
    if trimmed.len() > 11 && trimmed.as_bytes()[10] == b' ' {
        let mut normalized = trimmed.to_string();
        normalized.replace_range(10..11, "T");
        if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
            return Some(dt.timestamp() as f64 + (dt.timestamp_subsec_nanos() as f64) / 1e9);
        }
    }
    // Try ISO-8601 without timezone (assume UTC)
    if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f"))
    {
        return Some(
            ndt.and_utc().timestamp() as f64
                + (ndt.and_utc().timestamp_subsec_nanos() as f64) / 1e9,
        );
    }
    None
}

pub fn file_mtime_epoch(path: &Path) -> Option<f64> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(dur.as_secs_f64())
}

/// Cache counters of one usage record that may be kept.
///
/// Contract: input includes cache read and cache write. A record that reports cache counters
/// without an input, or with more cache than input, is not comparable: its cache counters are
/// dropped (`None`), the input stays as reported (never invented), and `dropped` tells the
/// adapter to emit one content-free warning per store or file. Every adapter that sums records
/// passes each record through this check before summing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckedCache {
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub dropped: bool,
}

pub fn checked_record_cache(
    input: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
) -> CheckedCache {
    if cache_read.is_none() && cache_write.is_none() {
        return CheckedCache {
            cache_read,
            cache_write,
            dropped: false,
        };
    }
    // Overflow means "more than any input": not covered.
    let cache = cache_read
        .unwrap_or(0)
        .checked_add(cache_write.unwrap_or(0));
    match (input, cache) {
        (Some(input), Some(cache)) if cache <= input => CheckedCache {
            cache_read,
            cache_write,
            dropped: false,
        },
        _ => CheckedCache {
            cache_read: None,
            cache_write: None,
            dropped: true,
        },
    }
}

pub fn add_bucket(buckets: &mut BTreeMap<i64, u64>, at: Option<f64>, tokens: u64) {
    if tokens == 0 {
        return;
    }
    let Some(ts) = at else { return };
    if !ts.is_finite() || ts <= 0.0 {
        return;
    }
    let key = (ts.floor() as i64).div_euclid(BUCKET_SECONDS) * BUCKET_SECONDS;
    let entry = buckets.entry(key).or_insert(0);
    *entry = entry.saturating_add(tokens);
}

pub fn bucket_list(buckets: &BTreeMap<i64, u64>) -> Option<Vec<UsageBucket>> {
    if buckets.is_empty() {
        None
    } else {
        Some(
            buckets
                .iter()
                .map(|(&k, &v)| UsageBucket(k as f64, v))
                .collect(),
        )
    }
}

pub fn conservative_status(
    updated_at: Option<f64>,
    now: f64,
    active: bool,
    completed: bool,
) -> (Status, String) {
    if active {
        return (
            Status::Active,
            "explicit live-session evidence in source log".to_string(),
        );
    }
    if let Some(updated) = updated_at {
        if now - updated <= RECENT_FALLBACK_SECS {
            return (
                Status::Recent,
                "recent heuristic from recorded update time (<=1h; not live proof)".to_string(),
            );
        }
        if completed {
            return (
                Status::Idle,
                "latest recorded turn completed; no live-session evidence".to_string(),
            );
        }
        return (
            Status::Idle,
            "recorded session activity; no live-session evidence".to_string(),
        );
    }
    (
        Status::Unknown,
        "no usable update time or live-session evidence".to_string(),
    )
}

pub fn file_identity(meta: &std::fs::Metadata) -> (u64, u64, i64) {
    let size = meta.len();
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    #[cfg(unix)]
    let file_id = {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    };
    #[cfg(not(unix))]
    let file_id = 0u64;
    (file_id, size, mtime_ns)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x00000100000001b3);
    }
    hash
}

fn read_prefix_hash(file: &mut std::fs::File) -> std::io::Result<Option<u64>> {
    file.seek(SeekFrom::Start(0))?;
    let mut prefix = [0u8; PREFIX_HASH_LEN];
    let mut filled = 0usize;
    while filled < PREFIX_HASH_LEN {
        let n = file.read(&mut prefix[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    if filled == PREFIX_HASH_LEN {
        Ok(Some(fnv1a_64(&prefix)))
    } else {
        Ok(None)
    }
}

enum LineRead {
    Eof,
    Line {
        bytes_read: usize,
        terminated: bool,
        oversized: bool,
    },
}

fn read_line_bounded<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<LineRead> {
    buf.clear();
    let mut total_read = 0usize;
    let mut oversized = false;

    loop {
        let avail = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if avail.is_empty() {
            if total_read == 0 {
                return Ok(LineRead::Eof);
            }
            return Ok(LineRead::Line {
                bytes_read: total_read,
                terminated: false,
                oversized,
            });
        }

        if let Some(pos) = memchr::memchr(b'\n', avail) {
            let chunk_len = pos + 1;
            if !oversized {
                if buf.len() + chunk_len <= max_bytes {
                    buf.extend_from_slice(&avail[..chunk_len]);
                } else {
                    oversized = true;
                    buf.clear();
                }
            }
            reader.consume(chunk_len);
            total_read += chunk_len;
            return Ok(LineRead::Line {
                bytes_read: total_read,
                terminated: true,
                oversized,
            });
        } else {
            let chunk_len = avail.len();
            if !oversized {
                if buf.len() + chunk_len <= max_bytes {
                    buf.extend_from_slice(avail);
                } else {
                    oversized = true;
                    buf.clear();
                }
            }
            reader.consume(chunk_len);
            total_read += chunk_len;
        }
    }
}

/// Streaming incremental JSONL reader with optional persistent metadata cache and fast line pre-filter.
///
/// Cache correctness rules (binding):
/// - The persisted offset always ends after the last `\n`-terminated line. An unterminated
///   trailing fragment never enters the cached state. While the file is younger than the
///   10 s EOF grace period the fragment is deferred (not parsed, no warning); afterwards it is
///   parsed into the *returned* state only (and counted as malformed if it is not a valid
///   record), and every later scan reads it again from the cached offset.
/// - A cached state is continued only when the file **grew** (size larger than recorded), has
///   the same identity (`file_id`) and the same 256-byte prefix fingerprint, and the byte
///   before the cached offset is `\n`. A file with the same size but a different modification
///   or change time, a smaller file or any other mismatch is read completely again. An
///   unchanged file (identity, size, modification and change time) is served from the cache,
///   re-reading only the unterminated fragment once the grace period has passed.
/// - Diagnostics (the number of malformed records before the cached offset) are part of the
///   cached state and are returned on a cache hit, so warm and cold scans agree on values and
///   warnings. `malformed` in the result always counts the whole file.
/// - Enforces a 32 MiB line cap, shrinks oversized line buffers, and NEVER caches partial state
///   when an I/O error occurs mid-file.
///
/// Residual risk: an in-place rewrite of bytes behind the 256-byte prefix that also grows the
/// file and keeps `\n` before the cached offset is read as an append (documented; writers of
/// the supported agents append or replace files via `rename`).
///
/// `root` is the authorized agent location; the file is opened only after admission.
pub fn read_jsonl_incremental<S, FFilter, FConsume>(
    adapter_id: &str,
    root: &Path,
    path: &Path,
    cache: Option<&MetadataCache>,
    make_state: fn() -> S,
    line_filter: FFilter,
    consume: FConsume,
) -> JsonlReadResult<S>
where
    S: Serialize + DeserializeOwned,
    FFilter: Fn(&[u8]) -> bool,
    FConsume: FnMut(&mut S, &[u8]) -> Result<(), ()>,
{
    match admit_file(root, path) {
        Ok(admitted) => read_jsonl_admitted(
            adapter_id,
            &admitted,
            cache,
            make_state,
            line_filter,
            consume,
        ),
        Err(crate::admit::Rejection::Missing) => JsonlReadResult {
            state: make_state(),
            malformed: 0,
            io_warning: None,
        },
        Err(rejection) => JsonlReadResult {
            state: make_state(),
            malformed: 0,
            io_warning: Some(format!("skipped a file: {rejection}")),
        },
    }
}

/// [`read_jsonl_incremental`] for a file that already passed admission (e.g. an explicit
/// `AnalyticsFile` admitted with [`crate::admit::admit_explicit_file`]). The cache decision
/// uses the admission-time (`lstat`) metadata; the file is opened only through
/// [`AdmittedFile::open`].
pub fn read_jsonl_admitted<S, FFilter, FConsume>(
    adapter_id: &str,
    admitted: &AdmittedFile,
    cache: Option<&MetadataCache>,
    make_state: fn() -> S,
    line_filter: FFilter,
    mut consume: FConsume,
) -> JsonlReadResult<S>
where
    S: Serialize + DeserializeOwned,
    FFilter: Fn(&[u8]) -> bool,
    FConsume: FnMut(&mut S, &[u8]) -> Result<(), ()>,
{
    let path = admitted.path();
    let pre_sig = JsonlFileSig::of(admitted.metadata());
    let path_key = path.to_string_lossy();
    let fresh = |io_warning: Option<String>| JsonlReadResult {
        state: make_state(),
        malformed: 0,
        io_warning,
    };

    let cached: Option<(CachedFileEntry, JsonlCacheState<S>)> =
        cache.and_then(|c| c.get::<JsonlCacheState<S>>(adapter_id, &path_key));
    if let Some((entry, hit)) = cached.as_ref()
        && pre_sig.matches(entry, hit.ctime_ns)
        && (entry.offset >= entry.size || !eof_grace_passed(admitted.metadata()))
        && let Some((_, hit)) = cached
    {
        // Unchanged file. An entry that stops before EOF (an unterminated last line) is served
        // only while the EOF grace period still runs, i.e. exactly when a cold read defers the
        // same fragment; afterwards the fragment is re-read below (warm == cold).
        return JsonlReadResult {
            state: hit.state,
            malformed: hit.malformed,
            io_warning: None,
        };
    }

    let mut file = match admitted.open() {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return fresh(None),
        Err(e) => return fresh(Some(format!("open {}: {e}", path.display()))),
    };

    // Re-stat the open FD to avoid TOCTOU mismatch between path stat and opened inode.
    let fd_meta = match file.metadata() {
        Ok(m) => m,
        Err(e) => return fresh(Some(format!("fstat {}: {e}", path.display()))),
    };
    let sig = JsonlFileSig::of(&fd_meta);
    let stale_eof = eof_grace_passed(&fd_meta);

    let prefix_hash = match read_prefix_hash(&mut file) {
        Ok(h) => h.unwrap_or(0),
        Err(e) => return fresh(Some(format!("read prefix {}: {e}", path.display()))),
    };

    // Continue the cached state only after an append (or, for an unchanged file, to re-read
    // the unterminated fragment); anything else is a complete re-read.
    let resume = cached.and_then(|(entry, hit)| {
        let unchanged = sig.matches(&entry, hit.ctime_ns);
        let appended = entry.file_id == sig.file_id
            && sig.size > entry.size
            && entry.offset >= PREFIX_HASH_LEN as u64
            && entry.prefix_hash != 0
            && entry.prefix_hash == prefix_hash;
        let at_line_start = entry.offset <= sig.size
            && byte_before_is_newline(&mut file, entry.offset).unwrap_or(false);
        ((unchanged || appended) && at_line_start).then_some((entry.offset, hit))
    });
    let (mut state, mut offset, mut malformed_lines) = match resume {
        Some((offset, hit)) => (hit.state, offset, hit.malformed),
        None => (make_state(), 0, 0),
    };

    if let Err(e) = file.seek(SeekFrom::Start(offset)) {
        if offset == 0 {
            return fresh(Some(format!("seek {}: {e}", path.display())));
        }
        state = make_state();
        offset = 0;
        malformed_lines = 0;
        if let Err(e2) = file.seek(SeekFrom::Start(0)) {
            return fresh(Some(format!("seek {}: {e2}", path.display())));
        }
    }

    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut buf = Vec::with_capacity(8 * 1024);
    // Set when the unterminated fragment was parsed into `state`: the state at the last
    // complete line (what is cached), `None` inside if it could not be copied.
    let mut before_fragment: Option<Option<S>> = None;
    let mut fragment_malformed = 0usize;
    let mut io_warning: Option<String> = None;

    loop {
        match read_line_bounded(&mut reader, &mut buf, MAX_JSONL_LINE_BYTES) {
            Err(e) => {
                io_warning = Some(format!("read {}: {e}", path.display()));
                break;
            }
            Ok(LineRead::Eof) => break,
            Ok(LineRead::Line {
                bytes_read,
                terminated,
                oversized,
            }) => {
                if !terminated {
                    // Unterminated trailing fragment: deferred while the file may still be
                    // written; afterwards parsed into the returned state only, never cached.
                    if stale_eof {
                        before_fragment = Some(copy_state(&state));
                        let bad = oversized || {
                            let trimmed = trim_ascii_whitespace(&buf);
                            !trimmed.is_empty()
                                && line_filter(trimmed)
                                && consume(&mut state, trimmed).is_err()
                        };
                        fragment_malformed += usize::from(bad);
                    }
                    break;
                }
                offset = offset.saturating_add(bytes_read as u64);

                if oversized {
                    malformed_lines += 1;
                } else {
                    let trimmed = trim_ascii_whitespace(&buf);
                    if !trimmed.is_empty()
                        && line_filter(trimmed)
                        && consume(&mut state, trimmed).is_err()
                    {
                        malformed_lines += 1;
                    }
                }

                if buf.capacity() > JSONL_BUF_SHRINK_THRESHOLD {
                    buf.clear();
                    buf.shrink_to(8 * 1024);
                }
            }
        }
    }

    // NEVER cache partial state if an I/O error aborted reading mid-file, and never a state
    // that contains the unterminated fragment.
    if io_warning.is_none()
        && let Some(c) = cache
    {
        let cached_state = match &before_fragment {
            None => Some(&state),
            Some(copy) => copy.as_ref(),
        };
        if let Some(cached_state) = cached_state {
            c.put(
                adapter_id,
                &path_key,
                CachedFileEntry {
                    file_id: sig.file_id,
                    size: sig.size,
                    mtime_ns: sig.mtime_ns,
                    offset,
                    prefix_hash: if offset >= PREFIX_HASH_LEN as u64 {
                        prefix_hash
                    } else {
                        0
                    },
                    state_json: String::new(),
                },
                &JsonlCacheStateRef {
                    state: cached_state,
                    malformed: malformed_lines,
                    ctime_ns: sig.ctime_ns,
                },
            );
        }
    }

    JsonlReadResult {
        state,
        malformed: malformed_lines.saturating_add(fragment_malformed),
        io_warning,
    }
}

/// Persisted form of one JSONL file in the metadata cache: the
/// adapter state after the last complete line, the malformed records among those lines (a
/// cache hit reports the same diagnostics as a cold read) and the file's change time.
#[derive(Deserialize)]
#[serde(bound(deserialize = "S: DeserializeOwned"))]
struct JsonlCacheState<S> {
    state: S,
    malformed: usize,
    ctime_ns: i64,
}

/// Borrowing twin of [`JsonlCacheState`] for writing (same JSON shape).
#[derive(Serialize)]
struct JsonlCacheStateRef<'a, S: Serialize> {
    state: &'a S,
    malformed: usize,
    ctime_ns: i64,
}

/// Identity, size, modification and change time of a JSONL file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct JsonlFileSig {
    file_id: u64,
    size: u64,
    mtime_ns: i64,
    ctime_ns: i64,
}

impl JsonlFileSig {
    fn of(meta: &std::fs::Metadata) -> Self {
        let (file_id, size, mtime_ns) = file_identity(meta);
        Self {
            file_id,
            size,
            mtime_ns,
            ctime_ns: change_time_ns(meta),
        }
    }

    /// `true` if the cached entry describes this very file content (same identity, size,
    /// modification and change time).
    fn matches(&self, entry: &CachedFileEntry, cached_ctime_ns: i64) -> bool {
        entry.file_id == self.file_id
            && entry.size == self.size
            && entry.mtime_ns == self.mtime_ns
            && cached_ctime_ns == self.ctime_ns
    }
}

/// Deep copy of an adapter state through its (allowlisted) serialized form; `None` if the
/// state does not round-trip.
fn copy_state<S: Serialize + DeserializeOwned>(state: &S) -> Option<S> {
    serde_json::to_string(state)
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok())
}

/// `true` if `offset` is 0 or the byte before it is `\n` (the cached offset is a line start).
fn byte_before_is_newline(file: &mut std::fs::File, offset: u64) -> std::io::Result<bool> {
    if offset == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::Start(offset - 1))?;
    let mut byte = [0u8; 1];
    file.read_exact(&mut byte)?;
    Ok(byte[0] == b'\n')
}

/// Change (status) time in nanoseconds on Unix; `0` elsewhere (`std` has no change time on
/// Windows; there size and modification time decide).
fn change_time_ns(meta: &std::fs::Metadata) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.ctime()
            .saturating_mul(1_000_000_000)
            .saturating_add(meta.ctime_nsec())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

/// `true` once the file's mtime is at least [`STALE_EOF_SECS`] old: an unterminated last line
/// then counts as final and is parsed (before, it is deferred as a possibly partial write).
/// Used by both the cache decision and the read itself, so warm and cold scans agree.
fn eof_grace_passed(meta: &std::fs::Metadata) -> bool {
    meta.modified()
        .ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .is_some_and(|age| age.as_secs_f64() >= STALE_EOF_SECS)
}

fn trim_ascii_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some(&first) = bytes.first() {
        if first.is_ascii_whitespace() {
            bytes = &bytes[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = bytes.last() {
        if last.is_ascii_whitespace() {
            bytes = &bytes[..bytes.len() - 1];
        } else {
            break;
        }
    }
    bytes
}

/// Fast byte-slice substring check using `memchr` on the first byte.
pub fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    let first = needle[0];
    let mut start = 0;
    while let Some(pos) = memchr::memchr(first, &haystack[start..]) {
        let idx = start + pos;
        if idx + needle.len() > haystack.len() {
            return false;
        }
        if &haystack[idx..idx + needle.len()] == needle {
            return true;
        }
        start = idx + 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SYNTHETIC counters: cache is kept only when the record's input covers it.
    #[test]
    fn record_cache_needs_a_covering_input() {
        let kept = |cr, cw| CheckedCache {
            cache_read: cr,
            cache_write: cw,
            dropped: false,
        };
        let dropped = CheckedCache {
            cache_read: None,
            cache_write: None,
            dropped: true,
        };
        assert_eq!(checked_record_cache(Some(10), None, None), kept(None, None));
        assert_eq!(checked_record_cache(None, None, None), kept(None, None));
        assert_eq!(
            checked_record_cache(Some(150), Some(100), Some(50)),
            kept(Some(100), Some(50))
        );
        assert_eq!(
            checked_record_cache(Some(100), Some(100), None),
            kept(Some(100), None)
        );
        assert_eq!(checked_record_cache(None, Some(100), None), dropped);
        assert_eq!(checked_record_cache(Some(10), Some(100), None), dropped);
        assert_eq!(
            checked_record_cache(Some(120), Some(100), Some(30)),
            dropped
        );
        assert_eq!(
            checked_record_cache(Some(u64::MAX), Some(u64::MAX), Some(0)),
            kept(Some(u64::MAX), Some(0))
        );
        // Read + write overflow: more than any input, so not covered (was saturating).
        assert_eq!(
            checked_record_cache(Some(u64::MAX), Some(u64::MAX), Some(1)),
            dropped
        );
    }
}
