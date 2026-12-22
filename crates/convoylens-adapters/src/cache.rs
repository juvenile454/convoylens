//! Persistent + in-memory incremental metadata cache (`<data dir>/cache.db`, see
//! [`convoylens_core::paths`]).
//!
//! Stores ONLY parsed metadata/counter states (never transcripts, prompts, or credentials).
//! Enables near-instant restarts and incremental tail-reading for growing JSONL files.
//!
//! Safety: the cache file is tagged with `PRAGMA application_id = 0x434C4331` ("CLC1") and
//! `PRAGMA user_version = SCHEMA_VERSION`, both readable from the 100-byte file header without
//! SQLite. Foreign databases, newer-schema caches, symlinks, and locked/unreadable files are
//! NEVER modified or deleted — the cache falls back to in-memory mode instead and reports a
//! sanitized notice ([`MetadataCache::notice`]). A regular `cache.db` that SQLite reports as
//! corrupt is removed and rebuilt once only when it is positively identified as a ConvoyLens
//! cache (SQLite magic header plus `CLC1` application id) AND its schema version is known and
//! not newer than this build: the header `user_version`, else the readable
//! `meta.schema_version`. A corrupt cache whose version is unknown or newer stays
//! byte-identical. The stamp is the very first write to a new cache, before WAL mode, so a
//! non-empty file without it is never ours: it is not opened, changed or deleted.

use crate::common::file_identity;
use convoylens_core::paths::{self, CACHE_FILENAME};
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Bump when a persisted per-file state changes shape (v6: Aider/Copilot store-status fields;
/// v7: Claude/Copilot state shape and zstd multi-frame/checksum results;
/// v8: Copilot per-model shutdown merge (`cache_fallbacks`);
/// v9: Gemini CLI `GeminiFileState` for JSON + JSONL, Cline/Roo `ClineTaskState`
/// with `elements`/`recognized` and Roo input semantics plus Cline v4 `V4FileState`;
/// v10: JSONL state `{state, malformed, ctime_ns}`, `cache_dropped` for Copilot, Aider and
/// Cline/Roo).
const SCHEMA_VERSION: i64 = 10;
/// SQLite `application_id` marking a ConvoyLens metadata cache (`"CLC1"`).
const CACHE_APP_ID: i32 = 0x434C_4331;

/// Why a persistent cache could not be opened.
#[derive(Debug)]
enum CacheInitError {
    /// Target or its parent directory is a symbolic link (never touched).
    Symlink,
    /// Existing database belongs to another application (never touched).
    ForeignDatabase,
    /// Existing cache was written by a newer ConvoyLens schema (never downgraded).
    NewerSchema,
    /// SQLite reports the file as not-a-database / corrupt. Deleted only after a positive
    /// ConvoyLens ownership proof (magic header + `CLC1` id) with a known, not
    /// newer schema version ([`rebuild_allowed`]).
    Corrupt,
    /// Any other SQLite error (busy, locked, permission, I/O...) — never deleted.
    Sqlite,
    /// Filesystem error while preparing the data directory — never deleted.
    Io,
}

impl From<rusqlite::Error> for CacheInitError {
    fn from(err: rusqlite::Error) -> Self {
        match err.sqlite_error_code() {
            Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => Self::Corrupt,
            _ => Self::Sqlite,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CachedFileEntry {
    pub file_id: u64,
    pub size: u64,
    pub mtime_ns: i64,
    pub offset: u64,
    pub prefix_hash: u64,
    pub state_json: String,
}

pub struct MetadataCache {
    db: Option<Mutex<Connection>>,
    mem: Mutex<HashMap<(String, String), CachedFileEntry>>,
    dirty: Mutex<HashSet<(String, String)>>,
    /// Sanitized, path-free note when an existing `cache.db` was left untouched and this run
    /// uses the in-memory fallback instead (newer, unknown-version or foreign file).
    notice: Option<&'static str>,
}

/// Notice: a cache written by a newer ConvoyLens schema was left unchanged.
pub const NOTICE_NEWER_CACHE: &str = "The metadata cache (cache.db) was written by a newer \
    version of ConvoyLens and was left unchanged; this run uses an in-memory cache.";
/// Notice: a damaged cache whose ownership or version cannot be confirmed was left unchanged.
pub const NOTICE_UNCONFIRMED_CACHE: &str = "The metadata cache (cache.db) is damaged and its \
    origin or version cannot be confirmed, so it was left unchanged; this run uses an \
    in-memory cache. Delete cache.db in the ConvoyLens data folder to rebuild it.";
/// Notice: the file named `cache.db` belongs to another application.
pub const NOTICE_FOREIGN_CACHE: &str = "The file cache.db in the ConvoyLens data folder is not \
    a ConvoyLens cache and was left unchanged; this run uses an in-memory cache.";

/// Default cache path inside the resolved application data directory
/// (`None` when unavailable or when `CONVOYLENS_DATA_DIR` is invalid).
pub fn default_cache_path() -> Option<PathBuf> {
    paths::default_cache_path()
}

impl MetadataCache {
    /// Create an in-memory-only cache (ideal for tests and benchmarks).
    pub fn in_memory() -> Self {
        Self {
            db: None,
            mem: Mutex::new(HashMap::new()),
            dirty: Mutex::new(HashSet::new()),
            notice: None,
        }
    }

    /// In-memory fallback that reports why an existing `cache.db` was left untouched.
    fn in_memory_with(notice: Option<&'static str>) -> Self {
        let mut cache = Self::in_memory();
        cache.notice = notice;
        cache
    }

    /// `true` when backed by a persistent SQLite file (false for the in-memory fallback).
    pub fn is_persistent(&self) -> bool {
        self.db.is_some()
    }

    /// Sanitized, path-free notice when an existing `cache.db` was left unchanged (newer,
    /// damaged with an unconfirmed origin or version, or foreign) and this run uses an
    /// in-memory cache instead. `None` otherwise.
    pub fn notice(&self) -> Option<&'static str> {
        self.notice
    }

    /// Open (or initialize) a persistent SQLite metadata cache under `path`.
    ///
    /// Falls back to in-memory on symlinks, foreign or newer-schema databases, lock/permission
    /// errors — without deleting or modifying anything. Only a regular `cache.db` reported as
    /// corrupt by SQLite, positively identified as a ConvoyLens cache (SQLite magic header
    /// plus `CLC1` application id) and with a known schema version that is not newer than this
    /// build is removed and rebuilt once.
    /// Non-SQLite files named `cache.db` are never deleted.
    pub fn open(path: Option<&Path>) -> Self {
        let owned;
        let target = match path {
            Some(p) => p,
            None => match default_cache_path() {
                Some(p) => {
                    owned = p;
                    &owned
                }
                None => return Self::in_memory(),
            },
        };

        match open_and_init_cache_db(target) {
            Ok((conn, mem_map)) => Self::from_db(conn, mem_map),
            Err(CacheInitError::Corrupt) if rebuild_allowed(target) => {
                remove_cache_files(target);
                match open_and_init_cache_db(target) {
                    Ok((conn, mem_map)) => Self::from_db(conn, mem_map),
                    Err(_) => Self::in_memory(),
                }
            }
            Err(CacheInitError::Corrupt) => Self::in_memory_with(Some(NOTICE_UNCONFIRMED_CACHE)),
            Err(CacheInitError::NewerSchema) => Self::in_memory_with(Some(NOTICE_NEWER_CACHE)),
            Err(CacheInitError::ForeignDatabase) => {
                Self::in_memory_with(Some(NOTICE_FOREIGN_CACHE))
            }
            Err(CacheInitError::Symlink | CacheInitError::Sqlite | CacheInitError::Io) => {
                Self::in_memory()
            }
        }
    }

    fn from_db(conn: Connection, mem_map: CacheMap) -> Self {
        let cache = Self {
            db: Some(Mutex::new(conn)),
            mem: Mutex::new(mem_map),
            dirty: Mutex::new(HashSet::new()),
            notice: None,
        };
        cache.prune_missing_paths();
        cache
    }

    pub fn get<T: DeserializeOwned>(
        &self,
        adapter: &str,
        path_key: &str,
    ) -> Option<(CachedFileEntry, T)> {
        let entry = {
            let guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .get(&(adapter.to_string(), path_key.to_string()))?
                .clone()
        };
        let state = serde_json::from_str::<T>(&entry.state_json).ok()?;
        Some((entry, state))
    }

    /// Update the in-memory cache and queue the entry for batched persistence via [`Self::flush`].
    pub fn put<T: Serialize>(
        &self,
        adapter: &str,
        path_key: &str,
        entry: CachedFileEntry,
        state: &T,
    ) {
        let Ok(state_json) = serde_json::to_string(state) else {
            return;
        };
        let full = CachedFileEntry {
            state_json,
            ..entry
        };
        let key = (adapter.to_string(), path_key.to_string());
        {
            let mut guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(key.clone(), full);
        }
        if self.db.is_some() {
            let mut dirty = self.dirty.lock().unwrap_or_else(|e| e.into_inner());
            dirty.insert(key);
        }
    }

    /// Look up a cached whole-file metadata state (e.g. JSON session files) when file identity
    /// (`file_id`, `size`, `mtime_ns`) is unchanged.
    pub fn get_file_cached<T: DeserializeOwned>(
        &self,
        adapter: &str,
        path: &Path,
        meta: &std::fs::Metadata,
    ) -> Option<T> {
        let (file_id, size, mtime_ns) = file_identity(meta);
        let path_key = path.to_string_lossy();
        let (entry, state) = self.get::<T>(adapter, &path_key)?;
        if entry.file_id == file_id && entry.size == size && entry.mtime_ns == mtime_ns {
            Some(state)
        } else {
            None
        }
    }

    /// Cache a whole-file metadata state (counter/header struct only — never prompts or content).
    pub fn put_file_cached<T: Serialize>(
        &self,
        adapter: &str,
        path: &Path,
        meta: &std::fs::Metadata,
        state: &T,
    ) {
        let (file_id, size, mtime_ns) = file_identity(meta);
        let path_key = path.to_string_lossy();
        self.put(
            adapter,
            &path_key,
            CachedFileEntry {
                file_id,
                size,
                mtime_ns,
                offset: size,
                prefix_hash: 0,
                state_json: String::new(),
            },
            state,
        );
    }

    /// Persist all queued `put()` updates to SQLite in a single transaction.
    pub fn flush(&self) {
        let Some(ref db) = self.db else {
            return;
        };
        let dirty_keys: Vec<(String, String)> = {
            let mut dirty = self.dirty.lock().unwrap_or_else(|e| e.into_inner());
            if dirty.is_empty() {
                return;
            }
            dirty.drain().collect()
        };

        let batch: Vec<(String, String, CachedFileEntry)> = {
            let mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            dirty_keys
                .into_iter()
                .filter_map(|k| mem.get(&k).cloned().map(|e| (k.0, k.1, e)))
                .collect()
        };
        if batch.is_empty() {
            return;
        }

        let mut conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(tx) = conn.transaction() else {
            return;
        };
        let write_ok = (|| -> rusqlite::Result<()> {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO jsonl_cache
                 (adapter, path, file_id, size, mtime_ns, offset, prefix_hash, state_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for (adapter, path_key, entry) in &batch {
                stmt.execute(params![
                    adapter,
                    path_key,
                    entry.file_id as i64,
                    entry.size as i64,
                    entry.mtime_ns,
                    entry.offset as i64,
                    entry.prefix_hash as i64,
                    entry.state_json,
                ])?;
            }
            Ok(())
        })();
        if write_ok.is_ok() {
            let _ = tx.commit();
        }
    }

    /// Remove cached entries whose backing files no longer exist on disk.
    pub fn prune_missing_paths(&self) -> usize {
        let stale: Vec<(String, String)> = {
            let mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            mem.keys()
                .filter(|(_, p)| !Path::new(p).exists())
                .cloned()
                .collect()
        };
        if stale.is_empty() {
            return 0;
        }
        {
            let mut mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            let mut dirty = self.dirty.lock().unwrap_or_else(|e| e.into_inner());
            for key in &stale {
                mem.remove(key);
                dirty.remove(key);
            }
        }
        if let Some(ref db) = self.db {
            let mut conn = db.lock().unwrap_or_else(|e| e.into_inner());
            if let Ok(tx) = conn.transaction() {
                let delete_ok = (|| -> rusqlite::Result<()> {
                    let mut stmt = tx.prepare_cached(
                        "DELETE FROM jsonl_cache WHERE adapter = ?1 AND path = ?2",
                    )?;
                    for (adapter, path_key) in &stale {
                        stmt.execute(params![adapter, path_key])?;
                    }
                    Ok(())
                })();
                if delete_ok.is_ok() {
                    let _ = tx.commit();
                }
            }
        }
        stale.len()
    }
}

impl Drop for MetadataCache {
    fn drop(&mut self) {
        self.flush();
    }
}

/// Only a regular, non-symlink file literally named `cache.db` inside a non-symlink directory
/// may ever be deleted (and only after SQLite reported it as corrupt).
fn is_deletable_cache_file(target: &Path) -> bool {
    if target.file_name().and_then(|n| n.to_str()) != Some(CACHE_FILENAME) {
        return false;
    }
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty())
        && paths::is_symlink(parent)
    {
        return false;
    }
    std::fs::symlink_metadata(target).is_ok_and(|m| m.file_type().is_file())
}

/// SQLite magic header (first 16 bytes of every SQLite 3 database file).
const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// The fields of the 100-byte SQLite file header that identify a ConvoyLens cache, read
/// directly from the file (no SQLite, works for damaged databases too).
struct CacheHeader {
    /// `PRAGMA application_id` (offset 68, big-endian).
    app_id: i32,
    /// `PRAGMA user_version` (offset 60, big-endian); ConvoyLens stores its `SCHEMA_VERSION`.
    user_version: i32,
}

/// The header of an existing `cache.db`, or `None` when it is shorter than a SQLite header or
/// lacks the SQLite magic (not identifiable). The caller has refused symlinks already.
fn read_cache_header(target: &Path) -> Option<CacheHeader> {
    use std::io::Read;
    let file = std::fs::File::open(target).ok()?;
    let mut header = Vec::with_capacity(100);
    file.take(100).read_to_end(&mut header).ok()?;
    if header.len() < 100 || &header[..16] != SQLITE_MAGIC {
        return None;
    }
    let be = |at: usize| {
        i32::from_be_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]])
    };
    Some(CacheHeader {
        app_id: be(68),
        user_version: be(60),
    })
}

/// `meta.schema_version` of `target` if it can be read (strictly read-only open); `None` when
/// the table, the row or the database itself is unreadable.
fn meta_schema_version(target: &Path) -> Option<i64> {
    let conn = Connection::open_with_flags(
        target,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    conn.execute_batch("PRAGMA query_only = ON;").ok()?;
    conn.query_row(
        "SELECT val FROM meta WHERE key = 'schema_version'",
        [],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

/// A corrupt `cache.db` may only be removed and rebuilt when it is
/// 1. a regular, non-symlink file named `cache.db` ([`is_deletable_cache_file`]),
/// 2. positively a ConvoyLens cache: SQLite magic plus the `CLC1` application id, and
/// 3. of a known schema version that is not newer than this build. The version comes from the
///    header `user_version` and, if readable, `meta.schema_version`; at least one must be
///    known and neither may be newer.
///
/// Everything else — unknown or newer version, unreadable header, foreign id — stays
/// byte-identical.
fn rebuild_allowed(target: &Path) -> bool {
    if !is_deletable_cache_file(target) {
        return false;
    }
    let Some(header) = read_cache_header(target) else {
        return false;
    };
    if header.app_id != CACHE_APP_ID {
        return false;
    }
    let header_version = (header.user_version != 0).then_some(i64::from(header.user_version));
    let versions = [header_version, meta_schema_version(target)];
    if versions
        .iter()
        .flatten()
        .any(|v| *v < 0 || *v > SCHEMA_VERSION)
    {
        return false;
    }
    versions.iter().any(Option::is_some)
}

fn remove_cache_files(target: &Path) {
    let _ = std::fs::remove_file(target);
    for suffix in ["-wal", "-shm"] {
        let mut side = target.as_os_str().to_os_string();
        side.push(suffix);
        let side = PathBuf::from(side);
        // Never follow or delete symlinked side files.
        if std::fs::symlink_metadata(&side).is_ok_and(|m| m.file_type().is_file()) {
            let _ = std::fs::remove_file(side);
        }
    }
}

type CacheMap = HashMap<(String, String), CachedFileEntry>;

/// Read-only inspection of an existing, non-empty database file BEFORE any write/migration.
/// Classifies foreign, newer-schema, and corrupt databases without modifying a single byte.
/// The version is checked before `quick_check`, so a newer cache is recognized as newer even
/// when it is also damaged.
fn inspect_existing_db(target: &Path) -> Result<(), CacheInitError> {
    // Header first, without SQLite: a file without our stamp or with a newer `user_version`
    // never reaches a SQLite open (which could already touch a `-shm` file).
    let Some(header) = read_cache_header(target) else {
        return Err(CacheInitError::Corrupt);
    };
    if header.app_id != CACHE_APP_ID {
        return Err(CacheInitError::ForeignDatabase);
    }
    if header.user_version < 0 || i64::from(header.user_version) > SCHEMA_VERSION {
        return Err(CacheInitError::NewerSchema);
    }

    let conn = Connection::open_with_flags(
        target,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.execute_batch("PRAGMA query_only = ON;")?;

    // Again through SQLite: a newer version may so far exist in the WAL only.
    let user_version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !(0..=SCHEMA_VERSION).contains(&user_version) {
        return Err(CacheInitError::NewerSchema);
    }

    let has_meta: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta')",
        [],
        |r| r.get(0),
    )?;
    let stored: rusqlite::Result<Option<i64>> = if has_meta {
        conn.query_row(
            "SELECT val FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .optional()
    } else {
        Ok(None)
    };
    if let Ok(Some(v)) = stored
        && v > SCHEMA_VERSION
    {
        return Err(CacheInitError::NewerSchema);
    }

    let check: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if !check.eq_ignore_ascii_case("ok") {
        return Err(CacheInitError::Corrupt);
    }
    stored?;
    Ok(())
}

fn open_and_init_cache_db(target: &Path) -> Result<(Connection, CacheMap), CacheInitError> {
    // Never follow symlinks on the cache file or its directory.
    if paths::is_symlink(target) {
        return Err(CacheInitError::Symlink);
    }
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        if paths::is_symlink(parent) {
            return Err(CacheInitError::Symlink);
        }
        paths::ensure_safe_dir(parent).map_err(|_| CacheInitError::Io)?;
    }

    match std::fs::symlink_metadata(target) {
        Ok(meta) if !meta.file_type().is_file() => return Err(CacheInitError::Io),
        Ok(meta) if meta.len() > 0 => inspect_existing_db(target)?,
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(CacheInitError::Io),
    }

    let mut conn = Connection::open(target)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o600));
    }

    conn.execute_batch("PRAGMA busy_timeout = 2000;")?;

    // Quick corruption probe before loading or migrating
    let check: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if !check.eq_ignore_ascii_case("ok") {
        return Err(CacheInitError::Corrupt);
    }

    // Stamp a new cache before anything else and before WAL mode: from its first page on, the
    // file on disk identifies itself, also after a crash.
    let app_id: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if app_id != CACHE_APP_ID {
        let pages: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        if pages != 0 {
            return Err(CacheInitError::ForeignDatabase);
        }
        conn.execute_batch(&format!("PRAGMA application_id = {CACHE_APP_ID};"))?;
    }
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;",
    )?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, val INTEGER NOT NULL);",
    )?;

    let stored_version: Option<i64> = conn
        .query_row(
            "SELECT val FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .optional()?;

    if stored_version.is_some_and(|v| v > SCHEMA_VERSION) {
        return Err(CacheInitError::NewerSchema);
    }

    if stored_version != Some(SCHEMA_VERSION) {
        let tx = conn.transaction()?;
        tx.execute_batch(&format!(
            "DROP TABLE IF EXISTS jsonl_cache;
             CREATE TABLE jsonl_cache (
                 adapter TEXT NOT NULL,
                 path TEXT NOT NULL,
                 file_id INTEGER NOT NULL,
                 size INTEGER NOT NULL,
                 mtime_ns INTEGER NOT NULL,
                 offset INTEGER NOT NULL,
                 prefix_hash INTEGER NOT NULL DEFAULT 0,
                 state_json TEXT NOT NULL,
                 PRIMARY KEY (adapter, path)
             );
             PRAGMA user_version = {SCHEMA_VERSION};"
        ))?;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, val) VALUES ('schema_version', ?1)",
            params![SCHEMA_VERSION],
        )?;
        tx.commit()?;
        // Best effort: the new version also belongs in the header of the main file.
        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    } else {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS jsonl_cache (
                 adapter TEXT NOT NULL,
                 path TEXT NOT NULL,
                 file_id INTEGER NOT NULL,
                 size INTEGER NOT NULL,
                 mtime_ns INTEGER NOT NULL,
                 offset INTEGER NOT NULL,
                 prefix_hash INTEGER NOT NULL DEFAULT 0,
                 state_json TEXT NOT NULL,
                 PRIMARY KEY (adapter, path)
             );",
        )?;
    }

    // Preload into in-memory map for microsecond hot lookups during parallel rayon scan
    let mut mem_map = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT adapter, path, file_id, size, mtime_ns, offset, prefix_hash, state_json
             FROM jsonl_cache",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                CachedFileEntry {
                    file_id: r.get::<_, i64>(2)? as u64,
                    size: r.get::<_, i64>(3)? as u64,
                    mtime_ns: r.get::<_, i64>(4)?,
                    offset: r.get::<_, i64>(5)? as u64,
                    prefix_hash: r.get::<_, i64>(6)? as u64,
                    state_json: r.get::<_, String>(7)?,
                },
            ))
        })?;
        for row in rows {
            let (adapter, path, entry) = row?;
            mem_map.insert((adapter, path), entry);
        }
    }

    Ok((conn, mem_map))
}
