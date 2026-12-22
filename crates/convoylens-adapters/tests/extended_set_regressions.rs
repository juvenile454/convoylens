//! Regression tests for the extended-set adapters.
//!
//! Every fixture is SYNTHETIC: an isolated temporary home, the real adapters through the
//! registry. Each test was red before the fix and is green after it.
//!
//! - Gemini CLI opens only documented session file names (`chats/session-*.json[l]`,
//!   sub-agents `chats/<sanitized parent>/<sanitized id>.jsonl`, v0.37–v0.38
//!   `<base36 id>.json`); credential and registry files are never opened or cached.
//! - Admission before deduplication (a refused alias never displaces an admitted store).
//! - Per-record cache check before summing (`common::checked_record_cache`).
//! - Hard-linked files are parsed once per collection run.
//! - No phantom sessions; one warning per unknown store, one per broken file.
//! - Table names resolve like SQLite (case-insensitive); a view or virtual table under an
//!   expected name is an unknown format, never a silent fallback to an older generation.
//! - `OPENCODE_DB` naming the default database yields exactly one store report.

use convoylens_adapters::{AdapterRegistry, MetadataCache, ScanEnv};
use convoylens_core::model::{CollectionSnapshot, Session};
use convoylens_core::sources::{StoreReport, StoreStatus};
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

const NOW: f64 = 1_796_918_400.0;
/// Epoch milliseconds of the SYNTHETIC records (shortly before [`NOW`]).
const TM: i64 = 1_796_918_000_000;

// ------------------------------------------------------------------------------------------
// Helpers
// ------------------------------------------------------------------------------------------

fn home() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    (dir, home)
}

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn put_json(path: &Path, value: serde_json::Value) {
    put(path, &format!("{value}\n"));
}

fn put_lines(path: &Path, lines: &[serde_json::Value]) {
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    put(path, &text);
}

fn sql(path: &Path, ddl: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(ddl).unwrap();
}

fn scan(env: &ScanEnv) -> CollectionSnapshot {
    AdapterRegistry::all().collect_snapshot_with_env(env, Some(NOW), None)
}

fn scan_cached(env: &ScanEnv, cache: &MetadataCache) -> CollectionSnapshot {
    AdapterRegistry::all().collect_snapshot_with_env(env, Some(NOW), Some(cache))
}

fn ids(snap: &CollectionSnapshot) -> Vec<&str> {
    let mut v: Vec<&str> = snap.sessions.iter().map(|s| s.id.as_str()).collect();
    v.sort_unstable();
    v
}

fn session<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("session {id} missing: {:?} {:?}", ids(snap), snap.warnings))
}

fn stores<'a>(snap: &'a CollectionSnapshot, adapter: &str) -> &'a [StoreReport] {
    &snap
        .adapters
        .iter()
        .find(|a| a.id == adapter)
        .unwrap_or_else(|| panic!("adapter {adapter} missing"))
        .stores
}

fn detected(snap: &CollectionSnapshot, adapter: &str) -> bool {
    snap.adapters
        .iter()
        .find(|a| a.id == adapter)
        .is_some_and(|a| a.detected)
}

fn warnings_with<'a>(snap: &'a CollectionSnapshot, needle: &str) -> Vec<&'a String> {
    snap.warnings
        .iter()
        .filter(|w| w.contains(needle))
        .collect()
}

fn is_unknown(s: &StoreReport) -> bool {
    matches!(s.status, StoreStatus::UnknownFormat { .. })
}

fn is_recognized(s: &StoreReport) -> bool {
    matches!(s.status, StoreStatus::Recognized { .. })
}

#[cfg(unix)]
fn is_rejected(s: &StoreReport) -> bool {
    matches!(s.status, StoreStatus::Rejected { .. })
}

fn opencode_dir(home: &Path) -> PathBuf {
    home.join(".local").join("share").join("opencode")
}

fn gemini_chats(home: &Path) -> PathBuf {
    home.join(".gemini").join("tmp").join("p").join("chats")
}

/// Every path recorded in the persistent cache (JSONL and whole-file entries).
fn cached_paths(cache_db: &Path) -> Vec<String> {
    let conn =
        Connection::open_with_flags(cache_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut out = Vec::new();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect();
    for table in tables {
        let has_path = conn
            .prepare(&format!("PRAGMA table_info(\"{table}\")"))
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .flatten()
            .any(|c| c == "path");
        if has_path {
            let rows: Vec<String> = conn
                .prepare(&format!("SELECT path FROM \"{table}\""))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .flatten()
                .collect();
            out.extend(rows);
        }
    }
    out
}

// ------------------------------------------------------------------------------------------
// Gemini opens only documented session file names
// ------------------------------------------------------------------------------------------

const GEMINI_FOREIGN_NAMES: [&str; 6] = [
    "oauth_creds.json",
    "google_accounts.json",
    "mcp-oauth-tokens.json",
    "a2a-oauth-tokens.json",
    "projects.json",
    "settings.json",
];

/// Credential and registry names next to the chats, directly
/// in `chats/` and in a sub-agent folder `chats/parent/`. None of them is opened, cached or
/// turned into a session; the store stays empty without warnings. A file in the sub-agent
/// folder with a valid legacy session body proves the name (not the content) decides.
#[test]
fn gemini_never_opens_credential_or_registry_names() {
    let (dir, home) = home();
    let chats = gemini_chats(&home);
    for name in GEMINI_FOREIGN_NAMES {
        for folder in [home.join(".gemini"), chats.clone(), chats.join("parent")] {
            put(&folder.join(name), "{}");
        }
    }
    // A valid legacy body under a credential name: still never read.
    put_json(
        &chats.join("parent").join("mcp-oauth-tokens.json"),
        json!({"sessionId": "SYNTHETIC-leak", "messages": [
            {"id": "m", "type": "gemini", "tokens": {"input": 5, "output": 1}}]}),
    );
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let cache_db = data.join("cache.db");
    let cache = MetadataCache::open(Some(&cache_db));
    assert!(cache.is_persistent());
    let snap = scan_cached(&ScanEnv::isolated(&home), &cache);
    drop(cache);

    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    let gem = stores(&snap, "gemini-cli");
    assert_eq!(gem.len(), 1, "{gem:#?}");
    assert!(
        matches!(gem[0].status, StoreStatus::RecognizedEmpty { .. }),
        "{gem:#?}"
    );
    let cached = cached_paths(&cache_db);
    for name in GEMINI_FOREIGN_NAMES {
        assert!(
            !cached.iter().any(|p| p.ends_with(name)),
            "{name} was opened and cached: {cached:?}"
        );
    }
}

/// The documented sub-agent names stay readable: `<sanitized id>.jsonl` (v0.39+) and the
/// v0.37–v0.38 `<base36 id>.json`; other names in the folder are ignored.
#[test]
fn gemini_reads_documented_subagent_names_only() {
    let (_dir, home) = home();
    let chats = gemini_chats(&home);
    let parent = "11111111-2222-3333-4444-555555555555";
    put_lines(
        &chats.join("session-2026-12-10T10-00-11111111.jsonl"),
        &[
            json!({"sessionId": parent, "projectHash": "p"}),
            json!({"id": "g", "type": "gemini", "tokens": {"input": 10, "output": 1}}),
        ],
    );
    let sub = |sid: &str| {
        vec![
            json!({"sessionId": sid, "projectHash": "p", "kind": "subagent"}),
            json!({"id": "s", "type": "gemini", "tokens": {"input": 4, "output": 1}}),
        ]
    };
    put_lines(
        &chats
            .join(parent)
            .join("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee.jsonl"),
        &sub("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"),
    );
    put_json(
        &chats.join(parent).join("k3x9q1.json"),
        json!({"sessionId": "k3x9q1", "kind": "subagent", "messages": [
            {"id": "s", "type": "gemini", "tokens": {"input": 3, "output": 1}}]}),
    );
    // Not a documented sub-agent name: a dotted stem, a long `.json` stem.
    put_lines(&chats.join(parent).join("notes.v2.jsonl"), &sub("dotted"));
    put_json(
        &chats.join(parent).join("conversation.json"),
        json!({"sessionId": "long-json", "messages": [
            {"id": "s", "type": "gemini", "tokens": {"input": 3, "output": 1}}]}),
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(
        ids(&snap),
        [
            "gemini-cli:default:11111111-2222-3333-4444-555555555555",
            "gemini-cli:default:aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            "gemini-cli:default:k3x9q1",
        ],
        "{:?}",
        snap.warnings
    );
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
}

// ------------------------------------------------------------------------------------------
// Admission before deduplication
// ------------------------------------------------------------------------------------------

#[cfg(unix)]
fn cline_alias_home(home: &Path) -> (PathBuf, PathBuf) {
    let sessions = home.join("ext").join("sessions");
    put_json(
        &sessions.join("ok").join("ok.messages.json"),
        json!({"version": 1, "sessionId": "ok", "messages": [
            {"id": "0", "role": "assistant", "ts": TM, "modelInfo": {"id": "demo"},
             "metrics": {"inputTokens": 10, "outputTokens": 3}}]}),
    );
    let db_dir = home.join("ext").join("db");
    sql(
        &db_dir.join("sessions.db"),
        "CREATE TABLE sessions(session_id TEXT); INSERT INTO sessions VALUES('dbok');",
    );
    (sessions, db_dir)
}

/// Cline: the default `~/.cline/data/{sessions,db}` are
/// links to the two folders named by `CLINE_SESSION_DATA_DIR`/`CLINE_DB_DATA_DIR`. The links
/// are refused and reported; both variable stores are still read.
#[cfg(unix)]
#[test]
fn cline_refused_default_links_never_displace_the_variable_stores() {
    let (_dir, home) = home();
    let (sessions, db_dir) = cline_alias_home(&home);
    let env = ScanEnv::isolated(&home)
        .with_var("CLINE_SESSION_DATA_DIR", sessions.as_os_str())
        .with_var("CLINE_DB_DATA_DIR", db_dir.as_os_str());
    let before = scan(&env);
    assert_eq!(ids(&before), ["cline:default:dbok", "cline:default:ok"]);

    let data = home.join(".cline").join("data");
    fs::create_dir_all(&data).unwrap();
    std::os::unix::fs::symlink(&sessions, data.join("sessions")).unwrap();
    std::os::unix::fs::symlink(&db_dir, data.join("db")).unwrap();
    let after = scan(&env);
    assert_eq!(
        ids(&after),
        ["cline:default:dbok", "cline:default:ok"],
        "{:?}",
        after.warnings
    );
    assert!(detected(&after, "cline"));
    let cl = stores(&after, "cline");
    assert_eq!(cl.iter().filter(|s| is_rejected(s)).count(), 2, "{cl:#?}");
    assert_eq!(cl.iter().filter(|s| is_recognized(s)).count(), 2, "{cl:#?}");
    assert_eq!(cl.len(), 4, "{cl:#?}");
}

/// The same class for OpenCode: `OPENCODE_DB` is a link (refused) to a database that a later
/// custom location names directly. The link never hides the real file.
#[cfg(unix)]
#[test]
fn opencode_refused_link_never_hides_a_later_explicit_database() {
    use convoylens_adapters::locations::{CustomLocation, Role};
    let (_dir, home) = home();
    let real = home.join("ext").join("x.db");
    sql(
        &real,
        &format!(
            "CREATE TABLE session_v2(id TEXT, time_created INTEGER, time_updated INTEGER); \
             INSERT INTO session_v2 VALUES('ext', {TM}, {TM});"
        ),
    );
    let link = home.join("ext").join("link.db");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let env = ScanEnv::isolated(&home)
        .with_var("OPENCODE_DB", link.as_os_str())
        .with_custom(CustomLocation {
            adapter_id: "opencode".to_string(),
            path: real.clone(),
            role: Role::SqliteFile,
        });
    let snap = scan(&env);
    assert_eq!(ids(&snap), ["opencode:default:ext"], "{:?}", snap.warnings);
    let oc = stores(&snap, "opencode");
    assert_eq!(oc.iter().filter(|s| is_rejected(s)).count(), 1, "{oc:#?}");
    assert_eq!(oc.iter().filter(|s| is_recognized(s)).count(), 1, "{oc:#?}");
}

// ------------------------------------------------------------------------------------------
// Per-record cache check
// ------------------------------------------------------------------------------------------

/// Two turns: input 10 / output 3, then a record without input
/// but with 100 cache-read tokens and output 4. Expected per session and per model: input 10,
/// output 7, cache `None`, exactly one content-free warning per file or store, and no
/// registry contract violation.
fn assert_counters(snap: &CollectionSnapshot, id: &str, with_models: bool) {
    let s = session(snap, id);
    assert_eq!(
        (
            s.input_tokens,
            s.output_tokens,
            s.cache_read_tokens,
            s.cache_write_tokens
        ),
        (Some(10), Some(7), None, None),
        "{id}"
    );
    if with_models {
        let models = s.model_usage.as_ref().expect("model usage");
        assert_eq!(models.len(), 1, "{id}: {models:?}");
        let m = &models[0];
        assert_eq!(
            (
                m.input_tokens,
                m.output_tokens,
                m.cache_read_tokens,
                m.cache_write_tokens
            ),
            (Some(10), Some(7), None, None),
            "{id}"
        );
    }
}

#[test]
fn opencode_v2_gemini_and_cline_v4_drop_uncovered_cache_per_record() {
    let (_dir, home) = home();
    // OpenCode v2 (`session_message`).
    let db = opencode_dir(&home).join("opencode.db");
    sql(
        &db,
        &format!(
            "CREATE TABLE session_v2(id TEXT PRIMARY KEY, time_created INTEGER, time_updated INTEGER); \
             INSERT INTO session_v2 VALUES('oc', {TM}, {TM}); \
             CREATE TABLE session_message(session_id TEXT, type TEXT, time_created INTEGER, data TEXT);"
        ),
    );
    let conn = Connection::open(&db).unwrap();
    for tokens in [
        json!({"input": 10, "output": 3}),
        json!({"cache": {"read": 100}, "output": 4}),
    ] {
        conn.execute(
            "INSERT INTO session_message VALUES('oc', 'assistant', ?1, ?2)",
            rusqlite::params![
                TM,
                json!({"tokens": tokens, "model": {"id": "demo"}}).to_string()
            ],
        )
        .unwrap();
    }
    drop(conn);
    // Gemini CLI JSONL.
    put_lines(
        &gemini_chats(&home).join("session-gm.jsonl"),
        &[
            json!({"sessionId": "gm", "projectHash": "p"}),
            json!({"id": "0", "type": "gemini", "timestamp": TM, "model": "demo",
                   "tokens": {"input": 10, "output": 3}}),
            json!({"id": "1", "type": "gemini", "timestamp": TM, "model": "demo",
                   "tokens": {"cached": 100, "output": 4}}),
        ],
    );
    // Cline v4 `messages.json`.
    put_json(
        &home
            .join(".cline")
            .join("data")
            .join("sessions")
            .join("cl")
            .join("cl.messages.json"),
        json!({"version": 1, "sessionId": "cl", "messages": [
            {"id": "0", "role": "assistant", "ts": TM, "modelInfo": {"id": "demo"},
             "metrics": {"inputTokens": 10, "outputTokens": 3}},
            {"id": "1", "role": "assistant", "ts": TM, "modelInfo": {"id": "demo"},
             "metrics": {"cacheReadTokens": 100, "outputTokens": 4}}]}),
    );
    // Cline legacy task (`~/.cline/data/tasks`).
    let ui =
        |t: serde_json::Value| json!({"ts": TM, "say": "api_req_started", "text": t.to_string()});
    put_json(
        &home
            .join(".cline")
            .join("data")
            .join("tasks")
            .join("legacy")
            .join("ui_messages.json"),
        json!([
            ui(json!({"tokensIn": 10, "tokensOut": 3})),
            ui(json!({"cacheReads": 100, "tokensOut": 4}))
        ]),
    );

    let snap = scan(&ScanEnv::isolated(&home));
    assert_counters(&snap, "opencode:default:oc", true);
    assert_counters(&snap, "gemini-cli:default:gm", true);
    assert_counters(&snap, "cline:default:cl", true);
    assert_counters(&snap, "cline:default:legacy", false);
    assert!(
        warnings_with(&snap, "violated contract").is_empty(),
        "{:?}",
        snap.warnings
    );
    for (needle, n) in [
        ("opencode.db", 1),
        ("session-gm.jsonl", 1),
        ("cl.messages.json", 1),
        ("ui_messages.json", 1),
    ] {
        assert_eq!(
            warnings_with(&snap, needle).len(),
            n,
            "{needle}: {:?}",
            snap.warnings
        );
    }
    assert_eq!(snap.warnings.len(), 4, "{:?}", snap.warnings);
}

/// Roo Code (`tokensIn` includes the cache) and OpenCode v1 and the legacy JSON storage use
/// the same per-record check.
#[cfg(target_os = "linux")]
#[test]
fn roo_opencode_v1_and_json_storage_drop_uncovered_cache_per_record() {
    let (_dir, home) = home();
    let ui =
        |t: serde_json::Value| json!({"ts": TM, "say": "api_req_started", "text": t.to_string()});
    put_json(
        &home
            .join(".config/Code/User/globalStorage/rooveterinaryinc.roo-cline/tasks/roo")
            .join("ui_messages.json"),
        json!([
            ui(json!({"tokensIn": 10, "tokensOut": 3})),
            ui(json!({"cacheReads": 100, "tokensOut": 4}))
        ]),
    );
    // OpenCode v1 `message` rows.
    let db = opencode_dir(&home).join("opencode-v1.db");
    sql(
        &db,
        &format!(
            "CREATE TABLE session(id TEXT, time_created INTEGER, time_updated INTEGER); \
             INSERT INTO session VALUES('v1', {TM}, {TM}); \
             CREATE TABLE message(session_id TEXT, time_created INTEGER, data TEXT);"
        ),
    );
    let conn = Connection::open(&db).unwrap();
    for tokens in [
        json!({"input": 10, "output": 3}),
        json!({"cache": {"read": 100}, "output": 4}),
    ] {
        conn.execute(
            "INSERT INTO message VALUES('v1', ?1, ?2)",
            rusqlite::params![
                TM,
                json!({"role": "assistant", "modelID": "demo", "tokens": tokens}).to_string()
            ],
        )
        .unwrap();
    }
    drop(conn);
    // OpenCode legacy JSON storage.
    let storage = opencode_dir(&home).join("storage");
    put_json(
        &storage.join("session").join("p").join("js.json"),
        json!({"id": "js", "time": {"created": TM}}),
    );
    for (name, tokens) in [
        ("m1.json", json!({"input": 10, "output": 3})),
        ("m2.json", json!({"cache": {"read": 100}, "output": 4})),
    ] {
        put_json(
            &storage.join("message").join("js").join(name),
            json!({"role": "assistant", "modelID": "demo", "tokens": tokens}),
        );
    }
    let snap = scan(&ScanEnv::isolated(&home));
    assert_counters(&snap, "roo-code:default:roo", false);
    assert_counters(&snap, "opencode:default:v1", true);
    assert_counters(&snap, "opencode:default:js", true);
    assert!(
        warnings_with(&snap, "violated contract").is_empty(),
        "{:?}",
        snap.warnings
    );
    assert_eq!(snap.warnings.len(), 3, "{:?}", snap.warnings);
}

// ------------------------------------------------------------------------------------------
// Hard links are parsed once
// ------------------------------------------------------------------------------------------

/// The same OpenCode message as `m1.json` and `m2.json`.
#[cfg(unix)]
#[test]
fn opencode_hard_linked_message_counts_once() {
    let (_dir, home) = home();
    let storage = opencode_dir(&home).join("storage");
    put_json(
        &storage.join("session").join("p").join("ok.json"),
        json!({"id": "ok", "time": {"created": TM}}),
    );
    let m1 = storage.join("message").join("ok").join("m1.json");
    put_json(
        &m1,
        json!({"id": "m1", "role": "assistant", "tokens": {"input": 40, "output": 7}}),
    );
    fs::hard_link(&m1, m1.with_file_name("m2.json")).unwrap();
    let snap = scan(&ScanEnv::isolated(&home));
    let s = session(&snap, "opencode:default:ok");
    assert_eq!((s.input_tokens, s.output_tokens), (Some(40), Some(7)));
}

/// A headerless JSONL as `session-a` and `session-b`.
#[cfg(unix)]
#[test]
fn gemini_hard_linked_session_file_is_one_session() {
    let (_dir, home) = home();
    let a = gemini_chats(&home).join("session-a.jsonl");
    put_json(
        &a,
        json!({"id": "m", "type": "gemini", "tokens": {"input": 40, "output": 7}}),
    );
    fs::hard_link(&a, a.with_file_name("session-b.jsonl")).unwrap();
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(ids(&snap), ["gemini-cli:default:session-a"]);
    let s = session(&snap, "gemini-cli:default:session-a");
    assert_eq!((s.input_tokens, s.output_tokens), (Some(40), Some(7)));
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
}

/// One transcript inode in two brain folders of two bases.
#[cfg(unix)]
#[test]
fn antigravity_hard_linked_transcript_counts_once() {
    let (_dir, home) = home();
    let transcript = |base: &str, id: &str| {
        home.join(".gemini")
            .join(base)
            .join("brain")
            .join(id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl")
    };
    let first = transcript("antigravity-cli", "first");
    put_json(
        &first,
        json!({"type": "PLANNER_RESPONSE", "input_tokens": 35, "output_tokens": 2}),
    );
    let second = transcript("antigravity", "second");
    fs::create_dir_all(second.parent().unwrap()).unwrap();
    fs::hard_link(&first, &second).unwrap();
    let snap = scan(&ScanEnv::isolated(&home));
    let with_tokens: Vec<(&str, Option<u64>)> = snap
        .sessions
        .iter()
        .filter(|s| s.id.starts_with("antigravity:"))
        .filter(|s| s.input_tokens.is_some())
        .map(|s| (s.id.as_str(), s.input_tokens))
        .collect();
    assert_eq!(with_tokens.len(), 1, "{with_tokens:?}");
    assert_eq!(with_tokens[0].1, Some(35));
    let total: u64 = snap
        .sessions
        .iter()
        .filter(|s| s.id.starts_with("antigravity:"))
        .filter_map(|s| s.input_tokens)
        .sum();
    assert_eq!(total, 35);
}

// ------------------------------------------------------------------------------------------
// No phantom sessions; warning counts
// ------------------------------------------------------------------------------------------

/// Only `storage/session/p/other.json` with `{"notASession":true}`.
#[test]
fn opencode_legacy_file_without_required_fields_is_no_session() {
    let (_dir, home) = home();
    put_json(
        &opencode_dir(&home)
            .join("storage")
            .join("session")
            .join("p")
            .join("other.json"),
        json!({"notASession": true}),
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
    let oc = stores(&snap, "opencode");
    assert_eq!(oc.len(), 1, "{oc:#?}");
    assert!(is_unknown(&oc[0]), "{oc:#?}");
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
    assert!(!detected(&snap, "opencode"));
}

/// A single broken file is one `UnknownFormat` warning, not two;
/// next to a recognized file a broken one is exactly one warning.
#[test]
fn opencode_broken_file_warning_counts() {
    let (_dir, home) = home();
    let sess = opencode_dir(&home)
        .join("storage")
        .join("session")
        .join("p");
    put(&sess.join("y.json"), "{");
    let snap = scan(&ScanEnv::isolated(&home));
    assert!(snap.sessions.is_empty());
    assert!(is_unknown(&stores(&snap, "opencode")[0]));
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);

    put_json(
        &sess.join("x.json"),
        json!({"id": "x", "time": {"created": TM}}),
    );
    put_json(&sess.join("z.json"), json!({"notASession": true}));
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(ids(&snap), ["opencode:default:x"]);
    assert!(is_recognized(&stores(&snap, "opencode")[0]));
    assert_eq!(
        warnings_with(&snap, "y.json").len(),
        1,
        "{:?}",
        snap.warnings
    );
    assert_eq!(
        warnings_with(&snap, "z.json").len(),
        1,
        "{:?}",
        snap.warnings
    );
    assert_eq!(snap.warnings.len(), 2, "{:?}", snap.warnings);
}

/// Same rule for Gemini CLI and Cline v4: unknown store → one warning, no session; broken
/// file next to a recognized one → exactly one warning for it.
#[test]
fn gemini_and_cline_v4_warning_counts() {
    let (_dir, home) = home();
    let chats = gemini_chats(&home);
    put(&chats.join("session-bad.jsonl"), "{ broken\n");
    put(&chats.join("session-odd.json"), "{\"v\": 9}\n");
    let sessions = home.join(".cline").join("data").join("sessions");
    put(&sessions.join("bad").join("bad.messages.json"), "{");
    let snap = scan(&ScanEnv::isolated(&home));
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
    assert!(stores(&snap, "gemini-cli").iter().all(is_unknown));
    assert!(stores(&snap, "cline").iter().all(is_unknown));
    assert_eq!(snap.warnings.len(), 2, "{:?}", snap.warnings);

    put_lines(
        &chats.join("session-ok.jsonl"),
        &[json!({"sessionId": "ok", "projectHash": "p"})],
    );
    put_json(
        &sessions.join("ok").join("ok.messages.json"),
        json!({"version": 1, "sessionId": "ok", "messages": []}),
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(ids(&snap), ["cline:default:ok", "gemini-cli:default:ok"]);
    for needle in ["session-bad.jsonl", "session-odd.json", "bad.messages.json"] {
        assert_eq!(
            warnings_with(&snap, needle).len(),
            1,
            "{needle}: {:?}",
            snap.warnings
        );
    }
    assert_eq!(snap.warnings.len(), 3, "{:?}", snap.warnings);
}

/// Antigravity: a brain store whose transcripts carry no recognized record is an unknown
/// format with one warning and yields no session; next to a recognized transcript the
/// unrecognized one is exactly one warning and no session.
#[test]
fn antigravity_unrecognized_transcripts() {
    let (_dir, home) = home();
    let transcript = |id: &str| {
        home.join(".gemini")
            .join("antigravity-cli")
            .join("brain")
            .join(id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl")
    };
    put(&transcript("junk"), "{\"foo\": 1}\n{broken\n");
    let snap = scan(&ScanEnv::isolated(&home));
    let ag: Vec<&Session> = snap
        .sessions
        .iter()
        .filter(|s| s.id.starts_with("antigravity:"))
        .collect();
    assert!(ag.is_empty(), "{:?}", ids(&snap));
    let st = stores(&snap, "antigravity");
    assert_eq!(st.len(), 1, "{st:#?}");
    assert!(is_unknown(&st[0]), "{st:#?}");
    assert_eq!(
        warnings_with(&snap, "Antigravity").len(),
        1,
        "{:?}",
        snap.warnings
    );

    put_json(
        &transcript("good"),
        json!({"type": "PLANNER_RESPONSE", "input_tokens": 5, "output_tokens": 1}),
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(ids(&snap), ["antigravity:cli:good"], "{:?}", snap.warnings);
    assert!(is_recognized(&stores(&snap, "antigravity")[0]));
    assert_eq!(warnings_with(&snap, "junk").len(), 1, "{:?}", snap.warnings);
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
}

// ------------------------------------------------------------------------------------------
// Table names through `admit::schema_object`
// ------------------------------------------------------------------------------------------

#[cfg(target_os = "linux")]
fn cursor_global(home: &Path) -> PathBuf {
    home.join(".config/Cursor/User/globalStorage/state.vscdb")
}

/// The new generation under an upper-case table name wins.
#[cfg(target_os = "linux")]
#[test]
fn case_variants_resolve_like_sqlite() {
    let (_dir, home) = home();
    sql(
        &opencode_dir(&home).join("opencode.db"),
        &format!(
            "CREATE TABLE session(id TEXT, title TEXT); INSERT INTO session VALUES('same', 'old'); \
             CREATE TABLE SESSION_V2(ID TEXT, title TEXT, TIME_CREATED INTEGER, time_updated INTEGER); \
             INSERT INTO SESSION_V2 VALUES('same', 'new', {TM}, {TM});"
        ),
    );
    sql(
        &cursor_global(&home),
        r#"CREATE TABLE ItemTable(key TEXT PRIMARY KEY, value TEXT);
           INSERT INTO ItemTable VALUES('composer.composerHeaders','{"allComposers":[{"composerId":"same","name":"old"}]}');
           CREATE TABLE ComposerHeaders(composerId TEXT, value TEXT);
           INSERT INTO ComposerHeaders VALUES('same','{"name":"new"}');"#,
    );
    sql(
        &home.join(".cline/data/db/sessions.db"),
        "CREATE TABLE SESSIONS(SESSION_ID TEXT); INSERT INTO SESSIONS VALUES('upper');",
    );
    sql(
        &home.join(".gemini/antigravity/conversation_summaries.db"),
        "CREATE TABLE CONVERSATION_SUMMARIES(CONVERSATION_ID TEXT, title TEXT); \
         INSERT INTO CONVERSATION_SUMMARIES VALUES('agy', 'upper');",
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(
        session(&snap, "opencode:default:same").title.as_deref(),
        Some("new"),
        "{:?}",
        snap.warnings
    );
    assert_eq!(
        session(&snap, "cursor:default:same").title.as_deref(),
        Some("new")
    );
    session(&snap, "cline:default:upper");
    assert_eq!(
        session(&snap, "antigravity:default:agy").title.as_deref(),
        Some("upper")
    );
}

/// A view under the expected new-generation name is
/// an unknown format with one warning, never a silent fallback to the older generation.
#[cfg(target_os = "linux")]
#[test]
fn views_under_expected_names_are_unknown_without_fallback() {
    let (_dir, home) = home();
    sql(
        &opencode_dir(&home).join("opencode.db"),
        "CREATE TABLE session(id TEXT); INSERT INTO session VALUES('stale'); \
         CREATE VIEW session_v2 AS SELECT 'current' AS id, 1 AS time_created, 2 AS time_updated;",
    );
    sql(
        &cursor_global(&home),
        r#"CREATE TABLE ItemTable(key TEXT PRIMARY KEY, value TEXT);
           INSERT INTO ItemTable VALUES('composer.composerHeaders','{"allComposers":[{"composerId":"stale"}]}');
           CREATE VIEW composerHeaders AS SELECT 'current' AS composerId, '{}' AS value;"#,
    );
    sql(
        &home.join(".gemini/antigravity/conversation_summaries.db"),
        "CREATE TABLE base(conversation_id TEXT); INSERT INTO base VALUES('agy'); \
         CREATE VIEW conversation_summaries AS SELECT conversation_id FROM base;",
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
    for adapter in ["opencode", "cursor", "antigravity"] {
        let st = stores(&snap, adapter);
        assert_eq!(st.len(), 1, "{adapter}: {st:#?}");
        assert!(is_unknown(&st[0]), "{adapter}: {st:#?}");
    }
    assert_eq!(snap.warnings.len(), 3, "{:?}", snap.warnings);
}

// ------------------------------------------------------------------------------------------
// OpenCode: one report for `OPENCODE_DB` = default database
// ------------------------------------------------------------------------------------------

/// `OPENCODE_DB` names the default `opencode.db`; valid or not,
/// there is exactly one store report and at most one warning.
#[test]
fn opencode_db_naming_the_default_is_one_store_even_when_invalid() {
    let (_dir, home) = home();
    let db = opencode_dir(&home).join("opencode.db");
    put(&db, "SYNTHETIC NOT A DATABASE");
    let env = ScanEnv::isolated(&home).with_var("OPENCODE_DB", db.as_os_str());
    let snap = scan(&env);
    let oc = stores(&snap, "opencode");
    assert_eq!(oc.len(), 1, "{oc:#?}");
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);

    fs::remove_file(&db).unwrap();
    sql(&db, "CREATE TABLE session(id TEXT);");
    let snap = scan(&env);
    let oc = stores(&snap, "opencode");
    assert_eq!(oc.len(), 1, "{oc:#?}");
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
}

// ------------------------------------------------------------------------------------------
// Duplicate session files, admission roots and cache-only records
// ------------------------------------------------------------------------------------------

/// Two legacy session files with the same ID in different
/// project folders share one message directory. The discarded (older) duplicate never claims
/// the message files; the winner keeps its message count and counters.
#[test]
fn opencode_duplicate_session_files_never_steal_the_winners_messages() {
    let (_dir, home) = home();
    let st = opencode_dir(&home).join("storage");
    let session_file = |proj: &str, title: &str, dt: i64| {
        put_json(
            &st.join("session").join(proj).join("ses_1.json"),
            json!({"id": "ses_1", "projectID": proj, "title": title,
                   "time": {"created": TM, "updated": TM + dt}}),
        );
    };
    session_file("z", "new", 60_000);
    put_json(
        &st.join("message").join("ses_1").join("msg_1.json"),
        json!({"id": "msg_1", "sessionID": "ses_1", "role": "assistant", "modelID": "demo",
               "tokens": {"input": 40, "output": 7}}),
    );
    let env = ScanEnv::isolated(&home);
    let expect = |snap: &CollectionSnapshot, title: &str| {
        assert_eq!(ids(snap), ["opencode:default:ses_1"], "{:?}", snap.warnings);
        let s = session(snap, "opencode:default:ses_1");
        assert_eq!(s.title.as_deref(), Some(title));
        assert_eq!(s.message_count, Some(1));
        assert_eq!((s.input_tokens, s.output_tokens), (Some(40), Some(7)));
        assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    };
    expect(&scan(&env), "new");
    // Older duplicate in a folder that is visited first.
    session_file("a", "old", 0);
    expect(&scan(&env), "new");
    // The duplicate becomes the newest: it wins and gets the messages.
    session_file("a", "newest", 90_000);
    expect(&scan(&env), "newest");
}

/// The variables name the default link paths themselves. Below the default
/// root the links are refused; as explicit variable roots the same paths are admitted, so both
/// stores are read.
#[cfg(unix)]
#[test]
fn cline_same_path_under_a_different_admission_root_is_still_read() {
    let (_dir, home) = home();
    let (sessions, db_dir) = cline_alias_home(&home);
    let data = home.join(".cline").join("data");
    fs::create_dir_all(&data).unwrap();
    std::os::unix::fs::symlink(&sessions, data.join("sessions")).unwrap();
    std::os::unix::fs::symlink(&db_dir, data.join("db")).unwrap();
    let env = ScanEnv::isolated(&home)
        .with_var("CLINE_SESSION_DATA_DIR", data.join("sessions").as_os_str())
        .with_var("CLINE_DB_DATA_DIR", data.join("db").as_os_str());
    let snap = scan(&env);
    assert_eq!(
        ids(&snap),
        ["cline:default:dbok", "cline:default:ok"],
        "{:?}",
        snap.warnings
    );
    assert!(detected(&snap, "cline"));
    let cl = stores(&snap, "cline");
    assert_eq!(cl.iter().filter(|s| is_rejected(s)).count(), 2, "{cl:#?}");
    assert_eq!(cl.iter().filter(|s| is_recognized(s)).count(), 2, "{cl:#?}");
}

/// An OpenCode v2 message with only a cache-read counter keeps cache
/// `None` and still yields the one content-free store warning.
#[test]
fn opencode_v2_cache_only_record_is_dropped_with_a_warning() {
    let (_dir, home) = home();
    let db = opencode_dir(&home).join("opencode.db");
    sql(
        &db,
        &format!(
            "CREATE TABLE session_v2(id TEXT PRIMARY KEY, time_created INTEGER, \
             time_updated INTEGER); INSERT INTO session_v2 VALUES('oc', {TM}, {TM}); \
             CREATE TABLE session_message(session_id TEXT, type TEXT, time_created INTEGER, \
             data TEXT);"
        ),
    );
    Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO session_message VALUES('oc', 'assistant', ?1, ?2)",
            rusqlite::params![
                TM,
                json!({"tokens": {"cache": {"read": 100}}, "model": {"id": "demo"}}).to_string()
            ],
        )
        .unwrap();
    let snap = scan(&ScanEnv::isolated(&home));
    let s = session(&snap, "opencode:default:oc");
    assert_eq!(s.cache_read_tokens, None);
    assert_eq!(s.input_tokens, None);
    assert_eq!(
        warnings_with(&snap, "without a covering input").len(),
        1,
        "{:?}",
        snap.warnings
    );
}
