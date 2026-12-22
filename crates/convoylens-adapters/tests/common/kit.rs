//! Privacy test kit. All fixtures are SYNTHETIC.
//!
//! - [`collect_channels`] / [`collect_channels_with`]: full registry run with a persistent
//!   cache, cold and — after reopening the cache — warm; returns every output channel as text.
//!   The cache file and its WAL are captured both while the cache is open and after it was
//!   dropped, and persistence is proven by the row count of the reopened `cache.db`.
//! - [`WalState`] / [`set_wal_state`] / [`apply_checkpointed`] / [`dir_inventory`]: WAL probe for
//!   every SQLite reader with an adapter-relevant mutation in the WAL part.
//! - Malformed and oversized protobuf fixtures carrying canaries (the valid helpers live in
//!   `extended_set`).

use convoylens_adapters::{AdapterRegistry, MetadataCache, ScanEnv};
use convoylens_core::health::doctor_report_with_home;
use convoylens_core::model::CollectionSnapshot;
use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// Canaries inside the malformed / oversized protobuf fixtures: they must never reach any
/// output channel.
pub const CANARY_PB_TRUNCATED: &str = "CANARY_KIT_FORBIDDEN_PB_TRUNCATED_01";
pub const CANARY_PB_BEYOND: &str = "CANARY_KIT_FORBIDDEN_PB_BEYOND_02";
pub const CANARY_PB_OVERSIZED: &str = "CANARY_KIT_FORBIDDEN_PB_OVERSIZED_03";
pub const CANARY_PB_PREFIX: &str = "CANARY_KIT_FORBIDDEN_PB_";

/// Every output channel of one cold and one warm run, as text.
pub struct Channels {
    pub snapshot: String,
    pub warnings: String,
    pub doctor: String,
    pub cli_json: String,
    /// `cache.db` + `-wal`, read while the cache was open and again after it was dropped.
    pub cache: String,
    /// Rows in the reopened `cache.db` after the cache was dropped (persistence proof).
    pub cache_rows: usize,
}

impl Channels {
    pub fn named(&self) -> [(&'static str, &str); 5] {
        [
            ("snapshot", &self.snapshot),
            ("warnings", &self.warnings),
            ("doctor", &self.doctor),
            ("CLI JSON", &self.cli_json),
            ("cache file + WAL", &self.cache),
        ]
    }

    /// The shareable channels only (doctor, warnings, CLI JSON).
    pub fn shareable(&self) -> [(&'static str, &str); 3] {
        [
            ("warnings", &self.warnings),
            ("doctor", &self.doctor),
            ("CLI JSON", &self.cli_json),
        ]
    }
}

/// Assert that no needle appears in any of the given channels.
pub fn assert_absent(channels: &[(&'static str, &str)], needles: &[&str]) {
    for (name, text) in channels {
        for needle in needles {
            assert!(
                !text.contains(needle),
                "PRIVACY VIOLATION: {needle:?} leaked into {name}"
            );
        }
    }
}

/// Cache database plus its `-wal` sidecar, lossily decoded. A file that is absent is skipped;
/// a file that exists but cannot be read fails the test: an unreadable channel
/// must never count as "no leak".
pub fn read_cache_and_wal(cache_path: &Path) -> String {
    let mut combined = String::new();
    for path in [cache_path.to_path_buf(), sidecar(cache_path, "-wal")] {
        match std::fs::read(&path) {
            Ok(bytes) => combined.push_str(&String::from_utf8_lossy(&bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("cache channel exists but cannot be read: {e}"),
        }
    }
    combined
}

/// Number of cached entries in a (closed) cache database, opened read-only.
pub fn cache_row_count(cache_path: &Path) -> usize {
    let conn = Connection::open_with_flags(cache_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("cache.db persisted");
    conn.query_row("SELECT COUNT(*) FROM jsonl_cache", [], |r| {
        r.get::<_, i64>(0)
    })
    .map(|n| n as usize)
    .unwrap_or(0)
}

/// [`collect_channels_with`] over the full registry (`AdapterRegistry::all()`).
pub fn collect_channels(
    env: &ScanEnv,
    now: f64,
    data_dir: &Path,
) -> (CollectionSnapshot, Channels) {
    collect_channels_with(&AdapterRegistry::all(), env, now, data_dir)
}

/// Registry run over `env` with a persistent cache in `data_dir`: cold run, close, reopen,
/// warm run. Returns the warm snapshot and all channels of both runs.
pub fn collect_channels_with(
    registry: &AdapterRegistry,
    env: &ScanEnv,
    now: f64,
    data_dir: &Path,
) -> (CollectionSnapshot, Channels) {
    let cache_path = data_dir.join("cache.db");
    // Cold run; its cache file and WAL are captured while the cache is still open
    // (uncheckpointed frames live in the WAL), before it is dropped.
    let (cold, cold_cache) = {
        let cache = MetadataCache::open(Some(&cache_path));
        let snap = registry.collect_snapshot_with_env(env, Some(now), Some(&cache));
        let captured = read_cache_and_wal(&cache_path);
        drop(cache);
        (snap, captured)
    };
    let cache = MetadataCache::open(Some(&cache_path));
    let warm = registry.collect_snapshot_with_env(env, Some(now), Some(&cache));

    let mut channels = Channels {
        snapshot: String::new(),
        warnings: String::new(),
        doctor: String::new(),
        cli_json: String::new(),
        cache: cold_cache,
        cache_rows: 0,
    };
    for snap in [&cold, &warm] {
        channels
            .snapshot
            .push_str(&serde_json::to_string(snap).unwrap());
        channels.warnings.push_str(&snap.warnings.join("\n"));
        channels
            .doctor
            .push_str(&doctor_report_with_home(snap, &[], Some(env.home())));
        channels.cli_json.push_str(
            &serde_json::to_string(&registry.shareable_snapshot_json(snap, env).unwrap()).unwrap(),
        );
    }
    // Warm cache file and WAL while the cache is still open…
    channels.cache.push_str(&read_cache_and_wal(&cache_path));
    drop(cache);
    // …and after it was closed (checkpointed into the main file).
    channels.cache.push_str(&read_cache_and_wal(&cache_path));
    channels.cache_rows = cache_row_count(&cache_path);
    (warm, channels)
}

pub fn sidecar(db: &Path, suffix: &str) -> PathBuf {
    let mut s = db.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// WAL situations every SQLite reader must handle without touching the monitored directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalState {
    /// WAL-mode database, fully checkpointed (mutation in the main file), no `-wal`/`-shm`.
    NoSidecars,
    /// WAL-mode database with the mutation as uncheckpointed frames in `-wal` and an existing
    /// `-shm`.
    ActiveWal,
    /// Mutation in an uncheckpointed `-wal` but no `-shm` index.
    MissingShm,
}

pub const WAL_STATES: [WalState; 3] = [
    WalState::NoSidecars,
    WalState::ActiveWal,
    WalState::MissingShm,
];

/// Convert the synthetic database `db` in place into `state`, with `mutation` (an
/// adapter-relevant, schema-independent `DELETE`) written as WAL frames after a checkpoint of
/// the original content. For [`WalState::NoSidecars`] the mutation is checkpointed into the
/// main file as well.
pub fn set_wal_state(db: &Path, state: WalState, mutation: &str) {
    let work = tempfile::tempdir().unwrap();
    let src = work.path().join("writer.db");
    std::fs::copy(db, &src).unwrap();
    let writer = Connection::open(&src).unwrap();
    let mode: String = writer
        .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    writer
        .execute_batch("PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    writer
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    for f in [sidecar(db, "-wal"), sidecar(db, "-shm")] {
        let _ = std::fs::remove_file(f);
    }
    let changed = writer.execute(mutation, []).unwrap();
    assert!(changed > 0, "mutation {mutation:?} must change rows");
    match state {
        WalState::NoSidecars => {
            writer
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
                .unwrap();
            drop(writer);
            std::fs::copy(&src, db).unwrap();
            for f in [sidecar(&src, "-wal"), sidecar(&src, "-shm")] {
                assert!(!f.exists() || std::fs::metadata(&f).unwrap().len() == 0);
            }
        }
        WalState::ActiveWal | WalState::MissingShm => {
            std::fs::copy(&src, db).unwrap();
            std::fs::copy(sidecar(&src, "-wal"), sidecar(db, "-wal")).unwrap();
            if state == WalState::ActiveWal {
                std::fs::copy(sidecar(&src, "-shm"), sidecar(db, "-shm")).unwrap();
            }
            drop(writer);
            assert!(std::fs::metadata(sidecar(db, "-wal")).unwrap().len() > 0);
        }
    }
    let header = std::fs::read(db).unwrap();
    assert_eq!(
        (header[18], header[19]),
        (2, 2),
        "must be a WAL-mode database"
    );
}

/// The expectation for [`set_wal_state`]: the same mutation applied directly (and therefore
/// checkpointed) in the database's own journal mode.
pub fn apply_checkpointed(db: &Path, mutation: &str) {
    let conn = Connection::open(db).unwrap();
    let changed = conn.execute(mutation, []).unwrap();
    assert!(changed > 0, "mutation {mutation:?} must change rows");
}

/// Pin the modification time of every file (and, on Unix, directory) below `dir` to
/// `now - 30 days`, so mtime fallbacks of the adapters never depend on the wall clock or on
/// the moment a sidecar was written.
pub fn pin_mtimes(dir: &Path, now: f64) {
    let pinned = UNIX_EPOCH + Duration::from_secs_f64(now - 30.0 * 86_400.0);
    fn walk(dir: &Path, pinned: std::time::SystemTime) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let file_type = entry.file_type().unwrap();
            if file_type.is_dir() {
                walk(&entry.path(), pinned);
                #[cfg(unix)]
                if let Ok(handle) = std::fs::File::open(entry.path()) {
                    let _ = handle.set_modified(pinned);
                }
            } else if file_type.is_file() {
                let handle = std::fs::OpenOptions::new()
                    .write(true)
                    .open(entry.path())
                    .unwrap();
                handle.set_modified(pinned).unwrap();
            }
        }
    }
    walk(dir, pinned);
}

/// Sessions of a snapshot serialized with the scanned home replaced by `<HOME>`, for
/// comparing runs over different (synthetic) home copies.
///
/// The replacement runs on the string values of the `serde_json::Value` tree **before**
/// serialization: in serialized JSON a Windows path has escaped backslashes and
/// would never match the raw home string. Every home form (as given and canonical, with `/` and
/// `\` separators) is replaced.
pub fn sessions_json(snapshot: &CollectionSnapshot, home: &Path) -> String {
    let mut forms: Vec<String> = [std::fs::canonicalize(home).ok(), Some(home.to_path_buf())]
        .into_iter()
        .flatten()
        .flat_map(|h| {
            let text = h.to_string_lossy().into_owned();
            let verbatim_free = text.strip_prefix(r"\\?\").unwrap_or(&text).to_string();
            [
                text.clone(),
                verbatim_free.clone(),
                verbatim_free.replace('\\', "/"),
            ]
        })
        .collect();
    // Longest first, so a form never replaces only a prefix of a longer one.
    forms.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    forms.dedup();
    fn walk(value: &mut serde_json::Value, forms: &[String]) {
        match value {
            serde_json::Value::String(s) => {
                for form in forms {
                    if s.contains(form.as_str()) {
                        *s = s.replace(form.as_str(), "<HOME>");
                    }
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(|v| walk(v, forms)),
            serde_json::Value::Object(map) => map.values_mut().for_each(|v| walk(v, forms)),
            _ => {}
        }
    }
    let mut value = serde_json::to_value(&snapshot.sessions).unwrap();
    walk(&mut value, &forms);
    serde_json::to_string(&value).unwrap()
}

/// Inventory of a directory: every file name, with a content hash for everything except `-shm`
/// (SQLite may record reader marks in an existing `-shm`; that is allowed, a new file is not).
pub fn dir_inventory(dir: &Path) -> BTreeMap<String, Option<u64>> {
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let hash = if name.ends_with("-shm") || !entry.file_type().unwrap().is_file() {
            None
        } else {
            let mut h = DefaultHasher::new();
            std::fs::read(entry.path()).unwrap().hash(&mut h);
            Some(h.finish())
        };
        out.insert(name, hash);
    }
    out
}

/// Protobuf with a canary in a valid field, followed by a varint that never terminates.
pub fn pb_truncated_varint() -> Vec<u8> {
    let mut out = Vec::new();
    super::extended_set::pb_push_bytes(&mut out, 2, CANARY_PB_TRUNCATED.as_bytes());
    out.extend_from_slice(&[0x08, 0xff, 0xff, 0xff]);
    out
}

/// Protobuf whose length-delimited field claims more bytes than present (the canary follows
/// the length prefix).
pub fn pb_length_beyond_buffer() -> Vec<u8> {
    let mut out = vec![0x0a, 0x7f];
    out.extend_from_slice(CANARY_PB_BEYOND.as_bytes());
    out
}

/// Protobuf with one oversized length-delimited field of at least `len` bytes, filled with a
/// repeated canary.
pub fn pb_oversized(field_num: u32, len: usize) -> Vec<u8> {
    let mut payload = Vec::with_capacity(len + CANARY_PB_OVERSIZED.len());
    while payload.len() < len {
        payload.extend_from_slice(CANARY_PB_OVERSIZED.as_bytes());
        payload.push(b' ');
    }
    let mut out = Vec::new();
    super::extended_set::pb_push_bytes(&mut out, field_num, &payload);
    out
}
