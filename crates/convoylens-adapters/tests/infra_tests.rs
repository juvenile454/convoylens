//! Synthetic unit tests for shared adapter infrastructure (`common`, `cache`, `liveness`, `registry`).

use convoylens_adapters::cache::MetadataCache;
use convoylens_adapters::common::{
    Adapter, AdapterOutput, CollectContext, Presence, RawTimestamp, decode_file_uri,
    is_safe_id_component, open_sqlite_readonly, parse_raw_timestamp, read_json_typed,
    read_jsonl_incremental, sanitize_json_err,
};
use convoylens_adapters::liveness::{argv_entrypoint_matches, exec_name_matches, inspect_pid};
use convoylens_adapters::locations::{LocationCandidate, ScanEnv};
use convoylens_adapters::registry::AdapterRegistry;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
struct LineCountState {
    count: usize,
    sum: u64,
}

#[derive(Deserialize)]
struct SampleLine {
    n: u64,
}

#[test]
fn uri_decoding_safe_id_and_sanitized_errors() {
    assert_eq!(
        decode_file_uri("file:///home/user/my%20repo/%C3%A4bc"),
        Some("/home/user/my repo/äbc".to_string())
    );
    assert_eq!(
        decode_file_uri("file:///C:/Users/Alice/My%20Project"),
        Some("C:/Users/Alice/My Project".to_string())
    );
    assert_eq!(
        decode_file_uri("file://localhost/tmp/project%201?foo=bar#baz"),
        Some("/tmp/project 1".to_string())
    );
    assert_eq!(
        decode_file_uri("vscode-remote://ssh-remote+box/home/a"),
        None
    );
    assert_eq!(
        decode_file_uri("/plain/path"),
        Some("/plain/path".to_string())
    );

    assert!(is_safe_id_component("abc-123_def"));
    assert!(!is_safe_id_component(""));
    assert!(!is_safe_id_component("."));
    assert!(!is_safe_id_component(".."));
    assert!(!is_safe_id_component("../secret"));
    assert!(!is_safe_id_component("a/b"));
    assert!(!is_safe_id_component("a\\b"));
    assert!(!is_safe_id_component("bad\0id"));

    let secret_json = r#"{"prompt": "CANARY_ERR_SECRET_999" INVALID}"#;
    let err = serde_json::from_str::<SampleLine>(secret_json)
        .err()
        .unwrap();
    let msg = sanitize_json_err(&err);
    assert!(!msg.contains("CANARY_ERR_SECRET_999"));
    assert!(msg.contains("line 1"));

    let ts_num: RawTimestamp = serde_json::from_str("1700000000000").unwrap();
    assert_eq!(parse_raw_timestamp(Some(&ts_num)), Some(1_700_000_000.0));
    let ts_str: RawTimestamp = serde_json::from_str(r#""2026-01-02T03:04:05Z""#).unwrap();
    assert!(parse_raw_timestamp(Some(&ts_str)).is_some());
    let ts_bad: RawTimestamp = serde_json::from_str(r#"{"unexpected": true}"#).unwrap();
    assert_eq!(parse_raw_timestamp(Some(&ts_bad)), None);
}

#[test]
fn incremental_jsonl_handles_append_in_place_rewrite_and_batch_cache() {
    let dir = TempDir::new().unwrap();
    let log = dir.path().join("synthetic_session.jsonl");
    let cache_path = dir.path().join("cache.db");

    // Write enough lines to exceed the 256-byte prefix hash boundary
    let mut initial = String::new();
    for i in 1..=20u64 {
        initial.push_str(&format!("{{\"n\":{i},\"pad\":\"aaaaaaaaaaaaaaaaaaaa\"}}\n"));
    }
    std::fs::write(&log, &initial).unwrap();

    let cache = MetadataCache::open(Some(&cache_path));
    let consume = |st: &mut LineCountState, line: &[u8]| -> Result<(), ()> {
        let parsed: SampleLine = serde_json::from_slice(line).map_err(|_| ())?;
        st.count += 1;
        st.sum += parsed.n;
        Ok(())
    };

    let r1 = read_jsonl_incremental(
        "test",
        log.parent().unwrap(),
        &log,
        Some(&cache),
        LineCountState::default,
        |_| true,
        consume,
    );
    assert!(r1.io_warning.is_none());
    assert_eq!(
        r1.state,
        LineCountState {
            count: 20,
            sum: 210
        }
    );

    // Append 2 more lines -> incremental tail read must keep sum exact
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        writeln!(f, "{{\"n\":21,\"pad\":\"bbbbbbbbbbbbbbbbbbbb\"}}").unwrap();
        writeln!(f, "{{\"n\":22,\"pad\":\"cccccccccccccccccccc\"}}").unwrap();
    }
    let r2 = read_jsonl_incremental(
        "test",
        log.parent().unwrap(),
        &log,
        Some(&cache),
        LineCountState::default,
        |_| true,
        consume,
    );
    assert_eq!(
        r2.state,
        LineCountState {
            count: 22,
            sum: 253
        }
    );

    // Persist in a single transaction, reopen from disk, verify warm reload
    cache.flush();
    drop(cache);
    let cache2 = MetadataCache::open(Some(&cache_path));
    let r3 = read_jsonl_incremental(
        "test",
        log.parent().unwrap(),
        &log,
        Some(&cache2),
        LineCountState::default,
        |_| true,
        consume,
    );
    assert_eq!(
        r3.state,
        LineCountState {
            count: 22,
            sum: 253
        }
    );

    // In-place rewrite (longer file, different prefix): prefix_hash must trigger full re-read!
    let mut rewritten = String::new();
    for _ in 0..25 {
        rewritten.push_str("{\"n\":10,\"pad\":\"zzzzzzzzzzzzzzzzzzzz\"}\n");
    }
    std::fs::write(&log, &rewritten).unwrap();
    let r4 = read_jsonl_incremental(
        "test",
        log.parent().unwrap(),
        &log,
        Some(&cache2),
        LineCountState::default,
        |_| true,
        consume,
    );
    assert_eq!(
        r4.state,
        LineCountState {
            count: 25,
            sum: 250
        }
    );

    // Pruning removes deleted files cleanly
    cache2.flush();
    std::fs::remove_file(&log).unwrap();
    let pruned = cache2.prune_missing_paths();
    assert_eq!(pruned, 1);
}

#[test]
fn cache_recovers_from_corrupt_db_and_supports_whole_file_cache() {
    let dir = TempDir::new().unwrap();
    let cache_path = dir.path().join("cache.db");
    // Create a genuine ConvoyLens cache (CLC1 application id) ...
    {
        let cache = MetadataCache::open(Some(&cache_path));
        assert!(cache.is_persistent());
    }
    assert!(!dir.path().join("cache.db-wal").exists());
    // ... then corrupt every B-tree page after the 100-byte SQLite header, so the header (and
    // its CLC1 stamp) survives while SQLite reports the file as corrupt.
    let mut bytes = std::fs::read(&cache_path).unwrap();
    assert!(bytes.len() > 100);
    for b in bytes.iter_mut().skip(100) {
        *b = 0xA5;
    }
    std::fs::write(&cache_path, &bytes).unwrap();
    assert_eq!(&bytes[..16], b"SQLite format 3\0");
    assert_eq!(i32::from_be_bytes(bytes[68..72].try_into().unwrap()), CLC1);

    let cache = MetadataCache::open(Some(&cache_path));
    assert!(
        cache.is_persistent(),
        "corrupt own cache must be rebuilt persistently"
    );
    assert_ne!(
        std::fs::read(&cache_path).unwrap(),
        bytes,
        "corrupt cache must be rebuilt"
    );
    let json_file = dir.path().join("sample.json");
    std::fs::write(&json_file, r#"{"n": 42}"#).unwrap();

    let parsed: SampleLine = read_json_typed(dir.path(), &json_file, 1024).unwrap();
    assert_eq!(parsed.n, 42);
    assert!(read_json_typed::<SampleLine>(dir.path(), &json_file, 4).is_err());

    let meta = std::fs::metadata(&json_file).unwrap();
    cache.put_file_cached(
        "sample",
        &json_file,
        &meta,
        &LineCountState { count: 1, sum: 42 },
    );
    cache.flush();
    drop(cache);

    let reloaded = MetadataCache::open(Some(&cache_path));
    let hit: Option<LineCountState> = reloaded.get_file_cached("sample", &json_file, &meta);
    assert_eq!(hit, Some(LineCountState { count: 1, sum: 42 }));
    assert!(reloaded.is_persistent());
}

/// SQLite `application_id` ConvoyLens stamps on its cache (`"CLC1"`).
const CLC1: i32 = 0x434C_4331;

fn read_app_id(path: &Path) -> i32 {
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    conn.query_row("PRAGMA application_id", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn cache_stamps_application_id_on_fresh_db() {
    let dir = TempDir::new().unwrap();
    let cache_path = dir.path().join("cache.db");
    let cache = MetadataCache::open(Some(&cache_path));
    assert!(cache.is_persistent());
    drop(cache);
    assert_eq!(read_app_id(&cache_path), CLC1);
    // Reopening our own cache keeps it persistent.
    assert!(MetadataCache::open(Some(&cache_path)).is_persistent());
}

#[test]
fn cache_never_touches_foreign_database() {
    let dir = TempDir::new().unwrap();
    let cache_path = dir.path().join("cache.db");
    {
        // Synthetic foreign application database that happens to be named cache.db
        let conn = rusqlite::Connection::open(&cache_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO users (name) VALUES ('synthetic-user');",
        )
        .unwrap();
    }
    let before = std::fs::read(&cache_path).unwrap();

    let cache = MetadataCache::open(Some(&cache_path));
    assert!(
        !cache.is_persistent(),
        "foreign DB must fall back to in-memory"
    );
    // In-memory fallback still works
    let json_file = dir.path().join("x.json");
    std::fs::write(&json_file, "{}").unwrap();
    let meta = std::fs::metadata(&json_file).unwrap();
    cache.put_file_cached(
        "sample",
        &json_file,
        &meta,
        &LineCountState { count: 1, sum: 1 },
    );
    cache.flush();
    drop(cache);

    assert_eq!(
        std::fs::read(&cache_path).unwrap(),
        before,
        "foreign DB modified"
    );
    assert!(!dir.path().join("cache.db-wal").exists());
}

#[test]
fn cache_never_downgrades_newer_schema() {
    let dir = TempDir::new().unwrap();
    let cache_path = dir.path().join("cache.db");
    {
        let conn = rusqlite::Connection::open(&cache_path).unwrap();
        conn.execute_batch(&format!(
            "PRAGMA application_id = {CLC1};
             CREATE TABLE meta (key TEXT PRIMARY KEY, val INTEGER NOT NULL);
             INSERT INTO meta (key, val) VALUES ('schema_version', 999);
             CREATE TABLE jsonl_cache (adapter TEXT, path TEXT, future_col BLOB);"
        ))
        .unwrap();
    }
    let before = std::fs::read(&cache_path).unwrap();

    let cache = MetadataCache::open(Some(&cache_path));
    assert!(
        !cache.is_persistent(),
        "newer schema must fall back to in-memory"
    );
    drop(cache);

    assert_eq!(
        std::fs::read(&cache_path).unwrap(),
        before,
        "newer-schema DB modified"
    );
}

#[cfg(unix)]
#[test]
fn cache_rejects_symlinked_file_and_directory() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new().unwrap();
    // Symlinked cache.db -> target stays byte-identical, link stays a link
    let victim = dir.path().join("victim.bin");
    std::fs::write(&victim, b"SYNTHETIC VICTIM BYTES - NOT A DATABASE").unwrap();
    let link = dir.path().join("cache.db");
    symlink(&victim, &link).unwrap();

    let cache = MetadataCache::open(Some(&link));
    assert!(!cache.is_persistent());
    drop(cache);
    assert_eq!(
        std::fs::read(&victim).unwrap(),
        b"SYNTHETIC VICTIM BYTES - NOT A DATABASE"
    );
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );

    // Symlinked parent directory -> nothing created inside the real directory
    let real = dir.path().join("real-dir");
    std::fs::create_dir_all(&real).unwrap();
    let link_dir = dir.path().join("convoylens");
    symlink(&real, &link_dir).unwrap();
    let cache = MetadataCache::open(Some(&link_dir.join("cache.db")));
    assert!(!cache.is_persistent());
    drop(cache);
    assert_eq!(std::fs::read_dir(&real).unwrap().count(), 0);
}

#[test]
fn cache_never_deletes_foreign_non_sqlite_file_named_cache_db() {
    let dir = TempDir::new().unwrap();
    let cache_path = dir.path().join("cache.db");
    // 8 KiB of synthetic non-SQLite bytes (no "SQLite format 3\0" header).
    let foreign: Vec<u8> = (0..8192u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&cache_path, &foreign).unwrap();
    let before_listing = dir_inventory(dir.path());

    let cache = MetadataCache::open(Some(&cache_path));
    assert!(
        !cache.is_persistent(),
        "non-SQLite cache.db must fall back to in-memory"
    );
    drop(cache);

    assert_eq!(
        std::fs::read(&cache_path).unwrap(),
        foreign,
        "foreign non-SQLite file must stay byte-identical"
    );
    assert_eq!(dir_inventory(dir.path()), before_listing);

    // A short text file named cache.db is not touched either.
    std::fs::write(&cache_path, b"NOT A VALID SQLITE DATABASE FILE!!!").unwrap();
    let cache = MetadataCache::open(Some(&cache_path));
    assert!(!cache.is_persistent());
    drop(cache);
    assert_eq!(
        std::fs::read(&cache_path).unwrap(),
        b"NOT A VALID SQLITE DATABASE FILE!!!"
    );
}

#[test]
fn cache_never_deletes_corrupt_foreign_sqlite_named_cache_db() {
    let dir = TempDir::new().unwrap();
    let cache_path = dir.path().join("cache.db");
    {
        let conn = rusqlite::Connection::open(&cache_path).unwrap();
        conn.execute_batch(
            "PRAGMA application_id = 1234;
             CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO users (name) VALUES ('synthetic-user');",
        )
        .unwrap();
    }
    let mut bytes = std::fs::read(&cache_path).unwrap();
    for b in bytes.iter_mut().skip(100) {
        *b = 0x5A;
    }
    std::fs::write(&cache_path, &bytes).unwrap();

    let cache = MetadataCache::open(Some(&cache_path));
    assert!(!cache.is_persistent());
    drop(cache);
    assert_eq!(
        std::fs::read(&cache_path).unwrap(),
        bytes,
        "corrupt foreign SQLite file must never be deleted"
    );
}

#[test]
fn cache_never_touches_databases_without_app_id() {
    let dir = TempDir::new().unwrap();
    let cache_path = dir.path().join("cache.db");
    {
        // SYNTHETIC database of unknown origin: the table names match, the CLC1 stamp is missing.
        let conn = rusqlite::Connection::open(&cache_path).unwrap();
        conn.execute_batch(
            "PRAGMA page_size = 4096;
             CREATE TABLE meta (key TEXT PRIMARY KEY, val INTEGER NOT NULL);
             CREATE TABLE jsonl_cache (adapter TEXT, path TEXT, state_json TEXT);",
        )
        .unwrap();
        for i in 0..200 {
            conn.execute(
                "INSERT INTO jsonl_cache VALUES ('synthetic', ?1, ?2)",
                [format!("/synthetic/{i}"), "x".repeat(64)],
            )
            .unwrap();
        }
    }
    let intact = std::fs::read(&cache_path).unwrap();
    let cache = MetadataCache::open(Some(&cache_path));
    assert!(!cache.is_persistent());
    drop(cache);
    assert_eq!(std::fs::read(&cache_path).unwrap(), intact);

    let mut bytes = intact;
    assert_eq!(i32::from_be_bytes(bytes[68..72].try_into().unwrap()), 0);
    assert!(bytes.len() > 3 * 4096);
    // Keep page 1 (schema) intact, corrupt all data pages.
    for b in bytes.iter_mut().skip(4096) {
        *b = 0xA5;
    }
    std::fs::write(&cache_path, &bytes).unwrap();

    let cache = MetadataCache::open(Some(&cache_path));
    assert!(!cache.is_persistent());
    drop(cache);
    assert_eq!(std::fs::read(&cache_path).unwrap(), bytes);

    // An empty database counts as foreign too, also when another program's settings so far exist
    // in its WAL only. Nothing is written, not even a side file.
    std::fs::remove_file(&cache_path).unwrap();
    let foreign = rusqlite::Connection::open(&cache_path).unwrap();
    foreign
        .execute_batch("PRAGMA journal_mode = WAL; PRAGMA user_version = 5;")
        .unwrap();
    let before = dir_inventory(dir.path());
    let cache = MetadataCache::open(Some(&cache_path));
    assert!(!cache.is_persistent());
    drop(cache);
    assert_eq!(dir_inventory(dir.path()), before);
    drop(foreign);
}

/// The stamp and the version are in the header of the main file as soon as the cache is open, so
/// a cache that is never closed cleanly still identifies itself.
#[test]
fn new_cache_is_stamped_on_disk_while_it_is_still_open() {
    let dir = TempDir::new().unwrap();
    let cache_path = dir.path().join("cache.db");
    let cache = MetadataCache::open(Some(&cache_path));
    assert!(cache.is_persistent());
    let copy = dir.path().join("crashed").join("cache.db");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::copy(&cache_path, &copy).unwrap();
    let header = std::fs::read(&copy).unwrap();
    assert_eq!(i32::from_be_bytes(header[68..72].try_into().unwrap()), CLC1);
    assert!(i32::from_be_bytes(header[60..64].try_into().unwrap()) > 0);
    assert!(MetadataCache::open(Some(&copy)).is_persistent());

    // Stopped right after the stamp, before any table: still our own cache.
    let early = dir.path().join("early").join("cache.db");
    std::fs::create_dir_all(early.parent().unwrap()).unwrap();
    rusqlite::Connection::open(&early)
        .unwrap()
        .execute_batch(&format!("PRAGMA application_id = {CLC1};"))
        .unwrap();
    assert!(MetadataCache::open(Some(&early)).is_persistent());
}

#[test]
fn cache_never_deletes_corrupt_file_with_foreign_name() {
    let dir = TempDir::new().unwrap();
    // Corrupt bytes, but not named cache.db -> never deleted, in-memory fallback
    let other = dir.path().join("important.sqlite");
    std::fs::write(&other, b"NOT A VALID SQLITE DATABASE FILE!!!").unwrap();
    let cache = MetadataCache::open(Some(&other));
    assert!(!cache.is_persistent());
    drop(cache);
    assert_eq!(
        std::fs::read(&other).unwrap(),
        b"NOT A VALID SQLITE DATABASE FILE!!!"
    );
}

struct PanickingSyntheticAdapter;

impl Adapter for PanickingSyntheticAdapter {
    fn id(&self) -> &'static str {
        "panicking-synthetic"
    }
    fn display_name(&self) -> &'static str {
        "Panicking Synthetic"
    }
    fn accent_color(&self) -> &'static str {
        "#ffffff"
    }
    fn location_candidates(&self, _env: &ScanEnv) -> Vec<LocationCandidate> {
        Vec::new()
    }
    fn watch_roots(&self, _env: &ScanEnv) -> Vec<PathBuf> {
        Vec::new()
    }
    fn detect(&self, _env: &ScanEnv) -> Presence {
        Presence::indicators(None)
    }
    fn collect(&self, _ctx: &CollectContext<'_>) -> AdapterOutput {
        panic!("synthetic adapter boom");
    }
}

#[test]
fn registry_isolates_adapter_panics_and_liveness_inspects_self() {
    let dir = TempDir::new().unwrap();
    let mut reg = AdapterRegistry::all();
    reg.register(Box::new(PanickingSyntheticAdapter));

    let snap = reg.collect_snapshot(dir.path(), Some(1_700_000_000.0), None);
    assert!(
        snap.warnings.iter().any(
            |w| w == "Panicking Synthetic: adapter panicked during collection (internal error)"
        ),
        "expected sanitized panic warning, got: {:?}",
        snap.warnings
    );
    // The raw panic payload must never leak into user-visible warnings.
    assert!(
        !snap
            .warnings
            .iter()
            .any(|w| w.contains("synthetic adapter boom")),
        "raw panic payload leaked: {:?}",
        snap.warnings
    );

    let self_info = inspect_pid(std::process::id()).unwrap();
    assert!(self_info.alive);
    assert_eq!(self_info.pid, std::process::id());
}

// ---------------------------------------------------------------------------------------------
// Bounded process entrypoint matching (synthetic argv fixtures only).
// ---------------------------------------------------------------------------------------------

#[test]
fn entrypoint_matching_ignores_flag_arguments_and_inline_prompts() {
    let node_script = b"node\0/usr/local/bin/claude\0-p\0CANARY_SECRET_PROMPT\0";
    assert!(argv_entrypoint_matches(node_script, "claude"));
    assert!(!argv_entrypoint_matches(node_script, "canary"));
    assert!(!argv_entrypoint_matches(node_script, "secret"));

    let py_module = b"python3\0-m\0hermes_cli\0--prompt\0CANARY_SECRET\0";
    assert!(argv_entrypoint_matches(py_module, "hermes"));
    assert!(!argv_entrypoint_matches(py_module, "canary"));

    // `-c` is not `-m`: the inline shell command is never inspected.
    let bash_inline = b"bash\0-c\0claude --secret CANARY\0";
    assert!(!argv_entrypoint_matches(bash_inline, "claude"));
    assert!(!argv_entrypoint_matches(bash_inline, "canary"));
}

#[test]
fn exec_name_matches_own_process_without_reading_arguments() {
    let pid = std::process::id();
    // The test harness binary is named `infra_tests-<hash>` (comm / exe basename).
    assert!(exec_name_matches(pid, "infra_tests"));
    assert!(!exec_name_matches(pid, "CANARY_SECRET_NOT_AN_EXECUTABLE"));
    assert!(!exec_name_matches(pid, ""));
    assert!(!exec_name_matches(0, "infra_tests"));
}

// ---------------------------------------------------------------------------------------------
// SQLite read-only WAL verification (synthetic databases only).
// ---------------------------------------------------------------------------------------------

const WAL_CHECKPOINTED_ROWS: i64 = 3;
const WAL_ONLY_ROWS: i64 = 2;

fn sidecar(db: &Path, suffix: &str) -> PathBuf {
    let mut os = db.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Sorted file-name inventory of `dir` (detects created/removed sidecars).
fn dir_inventory(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Full byte snapshot of `.db` and `-wal` (`None` if absent) for byte-for-byte comparison.
fn db_and_wal_bytes(db: &Path) -> (Vec<u8>, Option<Vec<u8>>) {
    (
        std::fs::read(db).unwrap(),
        std::fs::read(sidecar(db, "-wal")).ok(),
    )
}

fn count_rows(conn: &rusqlite::Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM synthetic_rows", [], |r| r.get(0))
        .unwrap()
}

fn assert_wal_mode_header(db: &Path) {
    let bytes = std::fs::read(db).unwrap();
    assert_eq!(
        (bytes[18], bytes[19]),
        (2, 2),
        "fixture must be a WAL-mode database"
    );
}

/// Builds a synthetic WAL-mode database in `dst_dir/synthetic.db` whose `-wal` holds
/// `WAL_ONLY_ROWS` uncheckpointed rows. Files are copied while the writer is still open, so the
/// copies keep the uncheckpointed `-wal` (and optionally `-shm`). Returns the db path.
fn build_wal_db_with_live_wal(work: &Path, dst_dir: &Path, copy_shm: bool) -> PathBuf {
    let src = work.join("writer.db");
    let writer = rusqlite::Connection::open(&src).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE synthetic_rows (id INTEGER PRIMARY KEY, label TEXT NOT NULL);",
        )
        .unwrap();
    for i in 0..WAL_CHECKPOINTED_ROWS {
        writer
            .execute(
                "INSERT INTO synthetic_rows (label) VALUES (?1)",
                [format!("synthetic-main-{i}")],
            )
            .unwrap();
    }
    writer
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    for i in 0..WAL_ONLY_ROWS {
        writer
            .execute(
                "INSERT INTO synthetic_rows (label) VALUES (?1)",
                [format!("synthetic-wal-{i}")],
            )
            .unwrap();
    }
    let dst = dst_dir.join("synthetic.db");
    std::fs::copy(&src, &dst).unwrap();
    std::fs::copy(sidecar(&src, "-wal"), sidecar(&dst, "-wal")).unwrap();
    if copy_shm {
        std::fs::copy(sidecar(&src, "-shm"), sidecar(&dst, "-shm")).unwrap();
    }
    drop(writer);
    assert_wal_mode_header(&dst);
    assert!(
        std::fs::metadata(sidecar(&dst, "-wal")).unwrap().len() > 0,
        "fixture -wal must hold uncheckpointed frames"
    );
    dst
}

/// Builds a synthetic fully checkpointed WAL-mode database `dst_dir/synthetic.db` without any
/// `-wal`/`-shm` sidecars. Returns the db path.
fn build_wal_db_without_sidecars(work: &Path, dst_dir: &Path) -> PathBuf {
    let src = work.join("writer.db");
    {
        let writer = rusqlite::Connection::open(&src).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE synthetic_rows (id INTEGER PRIMARY KEY, label TEXT NOT NULL);",
            )
            .unwrap();
        for i in 0..(WAL_CHECKPOINTED_ROWS + WAL_ONLY_ROWS) {
            writer
                .execute(
                    "INSERT INTO synthetic_rows (label) VALUES (?1)",
                    [format!("synthetic-row-{i}")],
                )
                .unwrap();
        }
    } // last connection closes -> checkpoint + sidecars removed
    let dst = dst_dir.join("synthetic.db");
    std::fs::copy(&src, &dst).unwrap();
    assert_wal_mode_header(&dst);
    assert!(!sidecar(&dst, "-wal").exists());
    assert!(!sidecar(&dst, "-shm").exists());
    dst
}

/// Restores `0o755` on drop so `TempDir` cleanup works even if an assertion panics.
#[cfg(unix)]
struct RestoreWritable(PathBuf);

#[cfg(unix)]
impl Drop for RestoreWritable {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

/// Makes `dir` read-only (`0o555`). Returns `None` (test skipped) if the process can still write
/// into it, e.g. when running as root.
#[cfg(unix)]
fn make_dir_read_only(dir: &Path) -> Option<RestoreWritable> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let guard = RestoreWritable(dir.to_path_buf());
    let probe = dir.join(".write-probe");
    if std::fs::write(&probe, b"x").is_ok() {
        let _ = std::fs::remove_file(&probe);
        eprintln!("skipping read-only directory test: directory still writable (root?)");
        return None;
    }
    Some(guard)
}

#[test]
fn sqlite_ro_writable_dir_reads_uncheckpointed_wal_without_modifying_files() {
    let work = TempDir::new().unwrap();
    let dst_dir = work.path().join("monitored");
    std::fs::create_dir_all(&dst_dir).unwrap();
    let db = build_wal_db_with_live_wal(work.path(), &dst_dir, true);
    assert!(sidecar(&db, "-shm").exists());

    let inventory_before = dir_inventory(&dst_dir);
    let (db_before, wal_before) = db_and_wal_bytes(&db);
    assert!(wal_before.as_ref().is_some_and(|w| !w.is_empty()));

    {
        let conn = open_sqlite_readonly(db.parent().unwrap(), &db).unwrap();
        assert_eq!(
            count_rows(&conn),
            WAL_CHECKPOINTED_ROWS + WAL_ONLY_ROWS,
            "uncheckpointed WAL rows must be visible"
        );
        let wal_labels: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM synthetic_rows WHERE label LIKE 'synthetic-wal-%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(wal_labels, WAL_ONLY_ROWS);
        assert!(
            conn.execute("INSERT INTO synthetic_rows (label) VALUES ('x')", [])
                .is_err(),
            "read-only connection must reject writes"
        );
    }

    let (db_after, wal_after) = db_and_wal_bytes(&db);
    assert_eq!(db_after, db_before, ".db modified (checkpoint?)");
    assert_eq!(wal_after, wal_before, "-wal modified or removed");
    assert_eq!(dir_inventory(&dst_dir), inventory_before);
}

#[test]
fn sqlite_ro_writable_dir_without_wal_keeps_db_bytes_and_creates_no_wal_content() {
    let work = TempDir::new().unwrap();
    let dst_dir = work.path().join("monitored");
    std::fs::create_dir_all(&dst_dir).unwrap();
    let db = build_wal_db_without_sidecars(work.path(), &dst_dir);
    let before_listing = dir_inventory(&dst_dir);
    let (db_before, wal_before) = db_and_wal_bytes(&db);
    assert!(wal_before.is_none());

    {
        let conn = open_sqlite_readonly(db.parent().unwrap(), &db).unwrap();
        assert_eq!(count_rows(&conn), WAL_CHECKPOINTED_ROWS + WAL_ONLY_ROWS);
        // Even while the connection is open, no sidecar may exist in the monitored dir.
        assert_eq!(
            dir_inventory(&dst_dir),
            before_listing,
            "open connection created -wal/-shm sidecars"
        );
        assert!(
            conn.execute("INSERT INTO synthetic_rows (label) VALUES ('x')", [])
                .is_err(),
            "read-only connection must reject writes"
        );
    }

    let after_listing = dir_inventory(&dst_dir);
    assert_eq!(
        before_listing, after_listing,
        "read-only open must not create -wal or -shm files in a writable monitored dir"
    );
    assert!(!sidecar(&db, "-wal").exists());
    assert!(!sidecar(&db, "-shm").exists());
    let (db_after, wal_after) = db_and_wal_bytes(&db);
    assert_eq!(db_after, db_before, ".db modified");
    assert!(wal_after.is_none());
}

#[test]
fn sqlite_ro_writable_dir_with_live_wal_without_shm_refuses_cleanly() {
    let work = TempDir::new().unwrap();
    let dst_dir = work.path().join("monitored");
    std::fs::create_dir_all(&dst_dir).unwrap();
    let db = build_wal_db_with_live_wal(work.path(), &dst_dir, false);
    assert!(!sidecar(&db, "-shm").exists());
    let before_listing = dir_inventory(&dst_dir);
    let (db_before, wal_before) = db_and_wal_bytes(&db);
    assert!(wal_before.as_ref().is_some_and(|w| !w.is_empty()));

    let result = open_sqlite_readonly(db.parent().unwrap(), &db);
    match result {
        Err(rusqlite::Error::SqliteFailure(e, _)) => {
            assert_eq!(e.code, rusqlite::ErrorCode::CannotOpen);
        }
        Err(other) => panic!("unexpected error kind: {other:?}"),
        Ok(_) => panic!("must refuse instead of creating -shm or reading stale data"),
    }

    assert_eq!(
        dir_inventory(&dst_dir),
        before_listing,
        "refused open must not create a -shm sidecar"
    );
    let (db_after, wal_after) = db_and_wal_bytes(&db);
    assert_eq!(db_after, db_before, ".db modified");
    assert_eq!(wal_after, wal_before, "-wal modified");
}

#[test]
fn sqlite_ro_writable_dir_with_empty_wal_creates_no_shm() {
    let work = TempDir::new().unwrap();
    let dst_dir = work.path().join("monitored");
    std::fs::create_dir_all(&dst_dir).unwrap();
    let db = build_wal_db_without_sidecars(work.path(), &dst_dir);
    std::fs::write(sidecar(&db, "-wal"), b"").unwrap();
    let before_listing = dir_inventory(&dst_dir);
    let (db_before, _) = db_and_wal_bytes(&db);

    {
        let conn = open_sqlite_readonly(db.parent().unwrap(), &db).unwrap();
        assert_eq!(count_rows(&conn), WAL_CHECKPOINTED_ROWS + WAL_ONLY_ROWS);
    }

    assert_eq!(dir_inventory(&dst_dir), before_listing);
    assert!(!sidecar(&db, "-shm").exists());
    let (db_after, wal_after) = db_and_wal_bytes(&db);
    assert_eq!(db_after, db_before, ".db modified");
    assert_eq!(wal_after.as_deref(), Some(&b""[..]), "-wal modified");
}

#[test]
fn sqlite_ro_rollback_journal_db_in_writable_dir_creates_no_files() {
    let work = TempDir::new().unwrap();
    let dst_dir = work.path().join("monitored");
    std::fs::create_dir_all(&dst_dir).unwrap();
    let db = dst_dir.join("synthetic.db");
    {
        let writer = rusqlite::Connection::open(&db).unwrap();
        writer
            .execute_batch(
                "CREATE TABLE synthetic_rows (id INTEGER PRIMARY KEY, label TEXT NOT NULL);
                 INSERT INTO synthetic_rows (label) VALUES ('synthetic-a'), ('synthetic-b');",
            )
            .unwrap();
    }
    let before_listing = dir_inventory(&dst_dir);
    let db_before = std::fs::read(&db).unwrap();
    {
        let conn = open_sqlite_readonly(db.parent().unwrap(), &db).unwrap();
        assert_eq!(count_rows(&conn), 2);
    }
    assert_eq!(dir_inventory(&dst_dir), before_listing);
    assert_eq!(std::fs::read(&db).unwrap(), db_before);
}

#[cfg(unix)]
#[test]
fn sqlite_ro_readonly_dir_without_sidecars_uses_immutable_fallback() {
    let work = TempDir::new().unwrap();
    let dst_dir = work.path().join("monitored");
    std::fs::create_dir_all(&dst_dir).unwrap();
    let db = build_wal_db_without_sidecars(work.path(), &dst_dir);
    let inventory_before = dir_inventory(&dst_dir);
    let (db_before, _) = db_and_wal_bytes(&db);

    let Some(_guard) = make_dir_read_only(&dst_dir) else {
        return;
    };
    {
        let conn = open_sqlite_readonly(db.parent().unwrap(), &db)
            .expect("immutable=1 fallback must open");
        assert_eq!(count_rows(&conn), WAL_CHECKPOINTED_ROWS + WAL_ONLY_ROWS);
    }

    assert_eq!(dir_inventory(&dst_dir), inventory_before);
    let (db_after, wal_after) = db_and_wal_bytes(&db);
    assert_eq!(db_after, db_before, ".db modified");
    assert!(wal_after.is_none());
}

#[cfg(unix)]
#[test]
fn sqlite_ro_readonly_dir_with_live_wal_never_forces_immutable() {
    let work = TempDir::new().unwrap();
    let dst_dir = work.path().join("monitored");
    std::fs::create_dir_all(&dst_dir).unwrap();
    let db = build_wal_db_with_live_wal(work.path(), &dst_dir, false);
    assert!(!sidecar(&db, "-shm").exists());
    let inventory_before = dir_inventory(&dst_dir);
    let (db_before, wal_before) = db_and_wal_bytes(&db);
    assert!(wal_before.as_ref().is_some_and(|w| !w.is_empty()));

    let Some(_guard) = make_dir_read_only(&dst_dir) else {
        return;
    };
    let result = open_sqlite_readonly(db.parent().unwrap(), &db);
    assert!(
        result.is_err(),
        "must not silently ignore committed WAL frames via immutable=1"
    );
    drop(result);

    assert_eq!(dir_inventory(&dst_dir), inventory_before);
    let (db_after, wal_after) = db_and_wal_bytes(&db);
    assert_eq!(db_after, db_before, ".db modified");
    assert_eq!(wal_after, wal_before, "-wal modified");
}
