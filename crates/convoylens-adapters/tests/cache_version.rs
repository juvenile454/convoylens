//! The metadata cache is never deleted unless it is positively our own AND its
//! schema version is known and not newer — also when it is damaged.
//!
//! Combination cases (damage × version × ownership). Every fixture is SYNTHETIC and lives in a
//! fresh temporary directory; no real ConvoyLens data folder is touched.

use convoylens_adapters::MetadataCache;
use convoylens_adapters::cache::{
    NOTICE_FOREIGN_CACHE, NOTICE_NEWER_CACHE, NOTICE_UNCONFIRMED_CACHE,
};
use rusqlite::Connection;
use std::path::Path;
use tempfile::TempDir;

/// SQLite `application_id` ConvoyLens stamps on its cache (`"CLC1"`).
const CLC1: i32 = 0x434C_4331;
const PAGE: usize = 4096;

fn header_i32(bytes: &[u8], at: usize) -> i32 {
    i32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
}

/// A SYNTHETIC ConvoyLens-shaped cache with the given header stamps and `meta` version, large
/// enough that `meta` (pages 2 and 3, table and key index) and the data pages (page 4 and
/// later) are separate.
fn synthetic_cache(path: &Path, app_id: i32, user_version: i32, meta_version: Option<i64>) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(&format!(
        "PRAGMA page_size = {PAGE};
         PRAGMA application_id = {app_id};
         PRAGMA user_version = {user_version};
         CREATE TABLE meta (key TEXT PRIMARY KEY, val INTEGER NOT NULL);
         CREATE TABLE jsonl_cache (adapter TEXT, path TEXT, state_json TEXT);"
    ))
    .unwrap();
    if let Some(v) = meta_version {
        conn.execute(
            "INSERT INTO meta (key, val) VALUES ('schema_version', ?1)",
            [v],
        )
        .unwrap();
    }
    for i in 0..300 {
        conn.execute(
            "INSERT INTO jsonl_cache VALUES ('synthetic', ?1, ?2)",
            [format!("/synthetic/{i}"), "x".repeat(64)],
        )
        .unwrap();
    }
    let data_root: i64 = conn
        .query_row(
            "SELECT min(rootpage) FROM sqlite_master WHERE tbl_name = 'jsonl_cache'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        data_root, DATA_PAGE as i64,
        "fixture: meta lives on pages 2-3"
    );
}

/// First page (1-based) after the `meta` table and its key index.
const DATA_PAGE: usize = 4;
/// Byte offset of [`DATA_PAGE`].
const DATA_OFFSET: usize = (DATA_PAGE - 1) * PAGE;

/// Overwrite every byte from `from` on (the header and the earlier pages stay intact).
fn damage_from(path: &Path, from: usize) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    assert!(bytes.len() > from + PAGE, "fixture: data pages exist");
    for b in bytes.iter_mut().skip(from) {
        *b = 0xA5;
    }
    std::fs::write(path, &bytes).unwrap();
    bytes
}

/// Open the cache and assert the file stayed byte-identical with an in-memory fallback.
fn assert_left_unchanged(dir: &TempDir, path: &Path, before: &[u8], notice: &str) {
    let listing = |d: &Path| {
        let mut names: Vec<String> = std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let names_before = listing(dir.path());
    let cache = MetadataCache::open(Some(path));
    assert!(!cache.is_persistent(), "must fall back to in-memory");
    assert_eq!(cache.notice(), Some(notice));
    drop(cache);
    assert_eq!(
        std::fs::read(path).unwrap(),
        before,
        "cache.db must stay byte-identical"
    );
    assert_eq!(
        listing(dir.path()),
        names_before,
        "no file created or removed"
    );
}

#[test]
fn damaged_and_newer_by_header_stays_unchanged() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.db");
    synthetic_cache(&path, CLC1, 999, Some(999));
    // Everything after the 100-byte header is damaged: only the header names the version.
    let before = damage_from(&path, 100);
    assert_eq!(header_i32(&before, 68), CLC1);
    assert_left_unchanged(&dir, &path, &before, NOTICE_NEWER_CACHE);
}

#[test]
fn damaged_and_newer_by_meta_stays_unchanged() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.db");
    // A cache stamped before the header version existed (`user_version` 0) whose readable
    // `meta` names a newer schema; the data pages are damaged.
    synthetic_cache(&path, CLC1, 0, Some(999));
    let before = damage_from(&path, DATA_OFFSET);
    assert_left_unchanged(&dir, &path, &before, NOTICE_NEWER_CACHE);
}

#[test]
fn damaged_own_cache_of_unknown_version_stays_unchanged() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.db");
    // `CLC1`, no header version and `meta` unreadable: the version cannot be known.
    synthetic_cache(&path, CLC1, 0, Some(1));
    let before = damage_from(&path, 100);
    assert_left_unchanged(&dir, &path, &before, NOTICE_UNCONFIRMED_CACHE);
}

#[test]
fn damaged_cache_without_readable_header_stays_unchanged() {
    // (a) Shorter than a SQLite header: an own cache cut after 60 bytes.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.db");
    synthetic_cache(&path, CLC1, 1, Some(1));
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.truncate(60);
    std::fs::write(&path, &bytes).unwrap();
    assert_left_unchanged(&dir, &path, &bytes, NOTICE_UNCONFIRMED_CACHE);

    // (b) The header itself is damaged (magic, version and id gone), the pages are intact.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.db");
    synthetic_cache(&path, CLC1, 1, Some(1));
    let mut bytes = std::fs::read(&path).unwrap();
    for b in bytes.iter_mut().take(100) {
        *b = 0x5A;
    }
    std::fs::write(&path, &bytes).unwrap();
    assert_left_unchanged(&dir, &path, &bytes, NOTICE_UNCONFIRMED_CACHE);
}

#[test]
fn damaged_own_older_cache_is_rebuilt() {
    // By header version: everything after the header is damaged.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.db");
    synthetic_cache(&path, CLC1, 1, Some(1));
    let damaged = damage_from(&path, 100);
    let cache = MetadataCache::open(Some(&path));
    assert!(cache.is_persistent(), "own older cache must be rebuilt");
    assert_eq!(cache.notice(), None);
    drop(cache);
    let rebuilt = std::fs::read(&path).unwrap();
    assert_ne!(rebuilt, damaged);
    assert_eq!(header_i32(&rebuilt, 68), CLC1);
    assert!(
        header_i32(&rebuilt, 60) > 1,
        "rebuilt cache carries the current version"
    );

    // By readable `meta` version (no header version): the data pages are damaged.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.db");
    synthetic_cache(&path, CLC1, 0, Some(1));
    let damaged = damage_from(&path, DATA_OFFSET);
    let cache = MetadataCache::open(Some(&path));
    assert!(cache.is_persistent(), "own older cache must be rebuilt");
    drop(cache);
    assert_ne!(std::fs::read(&path).unwrap(), damaged);
}

#[test]
fn intact_newer_cache_by_header_is_never_opened_for_writing() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.db");
    synthetic_cache(&path, CLC1, 999, None);
    let before = std::fs::read(&path).unwrap();
    assert_left_unchanged(&dir, &path, &before, NOTICE_NEWER_CACHE);
}

#[test]
fn fresh_and_reopened_caches_carry_the_header_version() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.db");
    drop(MetadataCache::open(Some(&path)));
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(header_i32(&bytes, 68), CLC1);
    let version = header_i32(&bytes, 60);
    assert!(version > 0, "user_version stamped");
    let meta: i64 = Connection::open(&path)
        .unwrap()
        .query_row(
            "SELECT val FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(i64::from(version), meta, "header and meta agree");
}

/// A file without the `CLC1` stamp whose header version is out of range was not
/// written by ConvoyLens; it is reported as foreign (not as a newer cache) and stays unchanged.
#[test]
fn unstamped_out_of_range_version_is_foreign() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.db");
    synthetic_cache(&path, 0, 999, None);
    let before = std::fs::read(&path).unwrap();
    assert_left_unchanged(&dir, &path, &before, NOTICE_FOREIGN_CACHE);
}
