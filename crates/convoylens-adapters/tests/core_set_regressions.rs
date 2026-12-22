//! Regression tests for the core-set adapters (Hermes, Claude Code, Codex, T3 Code, Aider, Copilot
//! CLI, Grok):
//!
//! - Hermes reads a minimal `sessions(id)` schema and no warning carries SQL.
//! - Claude cache counters stay `None` when never reported.
//! - Codex zstd rollouts: the content checksum is verified and every frame is read.
//! - Codex: refused newer databases and rollout folders are reported.
//! - Admission before physical deduplication (T3, Aider).
//! - T3 copies of one thread count once, even with another project path.
//! - Copilot run counters and buckets.
//! - `UnknownFormat` stores materialize no sessions.
//!
//! Every fixture is SYNTHETIC: generated here, or (one zstd frame with a content checksum)
//! produced once by the libzstd CLI from the synthetic JSONL lines quoted next to it. No real
//! agent store is read.
// Several fixtures need Unix symlinks.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use convoylens_adapters::aider::AiderAdapter;
use convoylens_adapters::claude::ClaudeAdapter;
use convoylens_adapters::codex::CodexAdapter;
use convoylens_adapters::convoylens_core::model::{CollectionSnapshot, Session};
use convoylens_adapters::convoylens_core::sources::{PathRef, StoreReport, StoreStatus};
use convoylens_adapters::convoylens_core::usage::breakdown;
use convoylens_adapters::copilot::CopilotCliAdapter;
use convoylens_adapters::grok::GrokAdapter;
use convoylens_adapters::hermes::HermesAdapter;
use convoylens_adapters::t3::T3Adapter;
use convoylens_adapters::{Adapter, AdapterRegistry, MetadataCache, ScanEnv};
use rusqlite::Connection;
use ruzstd::encoding::{CompressionLevel, compress_to_vec};
use serde_json::json;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const NOW: f64 = 1_796_918_400.0;

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

fn setup() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    (dir, home)
}

fn registry(adapter: Box<dyn Adapter>) -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(adapter);
    registry
}

fn scan(adapter: Box<dyn Adapter>, env: &ScanEnv) -> CollectionSnapshot {
    registry(adapter).collect_snapshot_with_env(env, Some(NOW), None)
}

/// Cold scan, then two scans with one shared cache (fill, hit). All three must agree.
fn scan_cold_and_warm(make: fn() -> Box<dyn Adapter>, env: &ScanEnv) -> CollectionSnapshot {
    let cold = scan(make(), env);
    let cache = MetadataCache::in_memory();
    let reg = registry(make());
    let _fill = reg.collect_snapshot_with_env(env, Some(NOW), Some(&cache));
    let warm = reg.collect_snapshot_with_env(env, Some(NOW), Some(&cache));
    assert_eq!(
        serde_json::to_string(&cold.sessions).unwrap(),
        serde_json::to_string(&warm.sessions).unwrap(),
        "cold and warm sessions differ"
    );
    assert_eq!(cold.adapters[0].stores, warm.adapters[0].stores);
    assert_eq!(cold.warnings, warm.warnings);
    cold
}

fn ids(snap: &CollectionSnapshot) -> Vec<String> {
    let mut ids: Vec<String> = snap.sessions.iter().map(|s| s.id.clone()).collect();
    ids.sort();
    ids
}

fn session<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("session {id} missing in {:?}", ids(snap)))
}

fn stores(snap: &CollectionSnapshot) -> &[StoreReport] {
    &snap.adapters[0].stores
}

fn store_named<'a>(snap: &'a CollectionSnapshot, name: &str) -> &'a StoreReport {
    stores(snap)
        .iter()
        .find(|s| match &s.path {
            PathRef::Home { rel } => rel.ends_with(name),
            PathRef::External { path } => path.ends_with(name),
        })
        .unwrap_or_else(|| panic!("no store {name} in {:?}", stores(snap)))
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn jsonl(lines: &[serde_json::Value]) -> String {
    lines.iter().map(|l| format!("{l}\n")).collect()
}

fn bucket_sum(s: &Session) -> u64 {
    s.usage_buckets.iter().flatten().map(|b| b.1).sum()
}

fn is_unknown(store: &StoreReport) -> bool {
    matches!(store.status, StoreStatus::UnknownFormat { .. })
}

// ---------------------------------------------------------------------------------------------
// Hermes minimal schema `sessions(id)`
// ---------------------------------------------------------------------------------------------

#[test]
fn hermes_minimal_sessions_table_is_read_and_no_warning_carries_sql() {
    let (_dir, home) = setup();
    let db = home.join(".hermes/state.db");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE sessions(id TEXT); INSERT INTO sessions VALUES('minimal-synthetic');",
    )
    .unwrap();
    drop(conn);

    let snap = scan(Box::new(HermesAdapter), &ScanEnv::isolated(&home));
    assert_eq!(ids(&snap), vec!["hermes:default:minimal-synthetic"]);
    assert!(
        matches!(
            store_named(&snap, ".hermes/state.db").status,
            StoreStatus::Recognized { .. }
        ),
        "{:?}",
        stores(&snap)
    );
    for w in &snap.warnings {
        for sql in ["SELECT", "ORDER BY", "FROM sessions"] {
            assert!(!w.contains(sql), "raw SQL in warning: {w}");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Claude: missing cache counters stay `None`
// ---------------------------------------------------------------------------------------------

#[test]
fn claude_cache_counters_are_none_when_never_reported() {
    let (_dir, home) = setup();
    let proj = home.join(".claude/projects/p");
    let usage = |sid: &str, req: &str, usage: serde_json::Value| {
        json!({"type": "assistant", "sessionId": sid, "requestId": req, "timestamp": NOW - 60.0,
               "message": {"model": "m-synthetic", "usage": usage}})
    };
    write(
        &proj.join("partial.jsonl"),
        jsonl(&[usage(
            "partial",
            "r1",
            json!({"input_tokens": 100, "output_tokens": 20}),
        )]),
    );
    write(
        &proj.join("mixed.jsonl"),
        jsonl(&[
            usage(
                "mixed",
                "r1",
                json!({"input_tokens": 100, "output_tokens": 20, "cache_read_input_tokens": 40}),
            ),
            usage(
                "mixed",
                "r2",
                json!({"input_tokens": 100, "output_tokens": 20}),
            ),
        ]),
    );

    let snap = scan_cold_and_warm(|| Box::new(ClaudeAdapter), &ScanEnv::isolated(&home));
    let partial = session(&snap, "claude-code:default:partial");
    assert_eq!(partial.input_tokens, Some(100));
    assert_eq!(partial.output_tokens, Some(20));
    assert_eq!(partial.cache_read_tokens, None);
    assert_eq!(partial.cache_write_tokens, None);
    let per_model = partial.model_usage.as_ref().unwrap();
    assert_eq!(per_model.len(), 1);
    assert_eq!(per_model[0].cache_read_tokens, None);
    assert_eq!(per_model[0].cache_write_tokens, None);

    // One request reports cache reads, the other does not: the known part is kept.
    let mixed = session(&snap, "claude-code:default:mixed");
    assert_eq!(mixed.input_tokens, Some(240));
    assert_eq!(mixed.cache_read_tokens, Some(40));
    assert_eq!(mixed.cache_write_tokens, None);
}

// ---------------------------------------------------------------------------------------------
// Codex zstd: content checksum and further frames
// ---------------------------------------------------------------------------------------------

/// SYNTHETIC rollout written by the libzstd CLI 1.5.5 (`zstd -3 --check`): one frame with a
/// content checksum (XXH64 `f0f3f4d9`), decoding to the two lines
/// `{"timestamp":1796917000,"type":"session_meta","payload":{"id":"zck-1","cwd":"/synthetic/zck"}}`
/// and a `token_count` event with `total_token_usage` 100 in / 20 out / 120 total.
const CHECKSUMMED_ROLLOUT: &[u8] = &[
    0x28, 0xb5, 0x2f, 0xfd, 0x64, 0x04, 0x00, 0xfd, 0x04, 0x00, 0xa2, 0x89, 0x1e, 0x1c, 0x70, 0x25,
    0xd6, 0x01, 0x80, 0x6f, 0x54, 0x13, 0xb6, 0x56, 0x59, 0xe4, 0xd5, 0x48, 0x85, 0x5b, 0x40, 0xd5,
    0xa7, 0x81, 0x75, 0xeb, 0xa7, 0x54, 0x00, 0x2a, 0x14, 0x9a, 0xc2, 0x9c, 0x73, 0x22, 0x82, 0x68,
    0x09, 0x7f, 0x10, 0x4a, 0xea, 0xdc, 0x32, 0xae, 0x53, 0x84, 0xb1, 0x5c, 0x0a, 0x6b, 0xd8, 0x10,
    0x60, 0xdd, 0xcf, 0x7b, 0x25, 0x6c, 0x6b, 0x35, 0x81, 0x8d, 0xf0, 0x5b, 0xbd, 0x2a, 0xa0, 0x49,
    0x98, 0xf3, 0x49, 0x63, 0x86, 0xe6, 0x5a, 0x03, 0x7a, 0x17, 0x1e, 0x06, 0xda, 0xcf, 0x93, 0x20,
    0x69, 0xcc, 0xd5, 0x0f, 0xf7, 0x46, 0xfd, 0x60, 0x50, 0x59, 0x58, 0xfc, 0x39, 0x6b, 0x7d, 0x6b,
    0xa1, 0x63, 0x56, 0xbe, 0xba, 0xc6, 0xa5, 0x7f, 0x10, 0x42, 0x45, 0x32, 0x06, 0x46, 0x91, 0xd4,
    0xe3, 0x63, 0xcd, 0xfa, 0x5c, 0xbf, 0x09, 0x0d, 0x00, 0x49, 0x05, 0xf0, 0xba, 0x80, 0x35, 0xd6,
    0xbd, 0xc9, 0x3d, 0x18, 0x8d, 0x33, 0xe8, 0x9f, 0x29, 0x78, 0x0c, 0x01, 0xf8, 0xcc, 0x7e, 0x41,
    0x1e, 0xc0, 0x97, 0x18, 0x3e, 0x24, 0x61, 0xcd, 0x28, 0xd9, 0xf4, 0xf3, 0xf0,
];

fn codex_sessions(home: &Path) -> PathBuf {
    home.join(".codex/sessions/2026/12/10")
}

#[test]
fn codex_zstd_content_checksum_is_verified() {
    let (_dir, home) = setup();
    let sessions = codex_sessions(&home);
    // Positive control: the intact frame (checksum present and correct) is read.
    write(
        &sessions.join("rollout-2026-12-10T10-00-00-zck-1.jsonl.zst"),
        CHECKSUMMED_ROLLOUT,
    );
    // The same frame with a flipped bit in the stored checksum.
    let mut broken = CHECKSUMMED_ROLLOUT.to_vec();
    *broken.last_mut().unwrap() ^= 1;
    write(
        &sessions.join("rollout-2026-12-10T10-00-01-zck-broken.jsonl.zst"),
        &broken,
    );
    let snap = scan_cold_and_warm(|| Box::new(CodexAdapter), &ScanEnv::isolated(&home));
    let ok = session(&snap, "codex:default:zck-1");
    assert_eq!(ok.own_total(), Some(120));
    assert!(
        ok.path.ends_with("zck-1.jsonl.zst"),
        "the broken copy must not be the shown file: {}",
        ok.path
    );
    let broken_warnings: Vec<&String> = snap
        .warnings
        .iter()
        .filter(|w| w.contains("zck-broken"))
        .collect();
    assert_eq!(broken_warnings.len(), 1, "{:?}", snap.warnings);
    assert!(
        broken_warnings[0].contains("checksum"),
        "{:?}",
        broken_warnings
    );
}

#[test]
fn codex_zstd_every_frame_is_read() {
    let (_dir, home) = setup();
    let meta = format!(
        "{}\n",
        json!({"timestamp": NOW - 90.0, "type": "session_meta",
               "payload": {"id": "split-1", "cwd": "/synthetic/split"}})
    );
    let tokens = format!(
        "{}\n",
        json!({"timestamp": NOW - 60.0, "type": "event_msg",
               "payload": {"type": "token_count", "info": {"total_token_usage":
                   {"input_tokens": 100, "output_tokens": 20, "total_tokens": 120}}}})
    );
    let mut two_frames = compress_to_vec(meta.as_bytes(), CompressionLevel::Fastest);
    two_frames.extend(compress_to_vec(
        tokens.as_bytes(),
        CompressionLevel::Fastest,
    ));
    write(
        &codex_sessions(&home).join("rollout-2026-12-10T10-00-00-split-1.jsonl.zst"),
        &two_frames,
    );
    // Trailing bytes that are not a zstd frame make the file corrupt (never half counted).
    let trail_meta = meta.replace("split-1", "trail-1");
    let mut trailing = compress_to_vec(trail_meta.as_bytes(), CompressionLevel::Fastest);
    trailing.extend(b"not a frame");
    write(
        &codex_sessions(&home).join("rollout-2026-12-10T10-00-01-trail-1.jsonl.zst"),
        &trailing,
    );

    let snap = scan_cold_and_warm(|| Box::new(CodexAdapter), &ScanEnv::isolated(&home));
    let split = session(&snap, "codex:default:split-1");
    assert_eq!(split.input_tokens, Some(100));
    assert_eq!(split.output_tokens, Some(20));
    assert!(!ids(&snap).contains(&"codex:default:trail-1".to_string()));
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("trail-1") && w.contains("corrupt")),
        "{:?}",
        snap.warnings
    );
}

// ---------------------------------------------------------------------------------------------
// Codex: refused newer databases and rollout folders are reported
// ---------------------------------------------------------------------------------------------

fn codex_state_db(path: &Path, thread: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("CREATE TABLE threads(id TEXT PRIMARY KEY, updated_at INTEGER);")
        .unwrap();
    conn.execute(
        "INSERT INTO threads VALUES (?1, ?2)",
        rusqlite::params![thread, NOW as i64 - 600],
    )
    .unwrap();
}

#[cfg(unix)]
#[test]
fn codex_linked_newer_state_db_is_rejected_without_silent_fallback() {
    use std::os::unix::fs::symlink;
    let (dir, home) = setup();
    let codex = home.join(".codex");
    codex_state_db(&codex.join("state_5.sqlite"), "older-5");
    let elsewhere = dir.path().join("elsewhere.sqlite");
    codex_state_db(&elsewhere, "linked-6");
    symlink(&elsewhere, codex.join("state_6.sqlite")).unwrap();

    let snap = scan_cold_and_warm(|| Box::new(CodexAdapter), &ScanEnv::isolated(&home));
    assert!(
        matches!(
            store_named(&snap, "state_6.sqlite").status,
            StoreStatus::Rejected { .. }
        ),
        "{:?}",
        stores(&snap)
    );
    // No stale fallback: the older database is neither read nor shown as current.
    assert!(
        snap.sessions.is_empty(),
        "stale fallback shown: {:?}",
        ids(&snap)
    );
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("Codex state database not read") && w.contains("state_6")),
        "{:?}",
        snap.warnings
    );
}

#[cfg(unix)]
#[test]
fn codex_linked_rollout_folder_is_reported_rejected() {
    use std::os::unix::fs::symlink;
    let (dir, home) = setup();
    let other = dir.path().join("other-sessions");
    write(
        &other.join("rollout-2026-12-10T10-00-00-hidden-1.jsonl"),
        format!(
            "{}\n",
            json!({"timestamp": NOW - 60.0, "type": "session_meta", "payload": {"id": "hidden-1"}})
        ),
    );
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    symlink(&other, home.join(".codex/sessions")).unwrap();

    let snap = scan_cold_and_warm(|| Box::new(CodexAdapter), &ScanEnv::isolated(&home));
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
    assert!(
        matches!(
            store_named(&snap, ".codex/sessions").status,
            StoreStatus::Rejected { .. }
        ),
        "{:?}",
        stores(&snap)
    );
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("Codex rollout folder not read")),
        "{:?}",
        snap.warnings
    );
}

// ---------------------------------------------------------------------------------------------
// Admission before physical deduplication (T3, Aider)
// ---------------------------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn t3_rejected_v2_alias_does_not_hide_the_v1_store() {
    use std::os::unix::fs::symlink;
    let (_dir, home) = setup();
    let userdata = home.join(".t3/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let conn = Connection::open(userdata.join("state.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TABLE projection_threads(thread_id TEXT);
         INSERT INTO projection_threads VALUES('valid-v1');",
    )
    .unwrap();
    drop(conn);
    symlink("state.sqlite", userdata.join("statev2.sqlite")).unwrap();

    let snap = scan_cold_and_warm(|| Box::new(T3Adapter), &ScanEnv::isolated(&home));
    assert!(
        matches!(
            store_named(&snap, "statev2.sqlite").status,
            StoreStatus::Rejected { .. }
        ),
        "{:?}",
        stores(&snap)
    );
    let v1 = store_named(&snap, "userdata/state.sqlite");
    assert!(
        matches!(v1.status, StoreStatus::Recognized { .. }),
        "{v1:?}"
    );
    assert_eq!(ids(&snap), vec!["t3-code:default:valid-v1"]);
}

#[cfg(unix)]
#[test]
fn aider_rejected_variable_alias_does_not_hide_the_default_log() {
    use std::os::unix::fs::symlink;
    let (dir, home) = setup();
    let log = home.join(".aider/analytics.jsonl");
    write(
        &log,
        jsonl(&[
            json!({"event": "message_send", "session_id": "good", "time": NOW - 60.0,
                       "properties": {"prompt_tokens": 100, "completion_tokens": 20}}),
        ]),
    );
    let alias = dir.path().join("alias.jsonl");
    symlink(&log, &alias).unwrap();
    let env = ScanEnv::isolated(&home).with_var("AIDER_ANALYTICS_LOG", &alias);

    let snap = scan_cold_and_warm(|| Box::new(AiderAdapter), &env);
    let good = session(&snap, "aider:default:good");
    assert_eq!(good.own_total(), Some(120));
    let statuses: Vec<&StoreStatus> = stores(&snap).iter().map(|s| &s.status).collect();
    assert!(
        statuses
            .iter()
            .any(|s| matches!(s, StoreStatus::Rejected { .. })),
        "{statuses:?}"
    );
    assert!(
        statuses
            .iter()
            .any(|s| matches!(s, StoreStatus::Recognized { .. })),
        "{statuses:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// T3 copies of the same thread with another project path
// ---------------------------------------------------------------------------------------------

fn t3_v2_db(path: &Path, workspace_root: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE orchestration_v2_projection_threads(thread_id, project_id, title,
            default_provider, created_at, updated_at, archived_at, deleted_at, payload_json);
         CREATE TABLE orchestration_v2_projection_runs(thread_id, ordinal, status, requested_at,
            completed_at);
         CREATE TABLE orchestration_v2_projection_provider_threads(thread_id, updated_at,
            payload_json);
         CREATE TABLE orchestration_v2_projection_provider_turns(thread_id, payload_json);
         CREATE TABLE projection_projects(project_id, title, workspace_root);
         INSERT INTO orchestration_v2_projection_threads VALUES('thread-copy', 'p', 'Synthetic',
            'codex', 1796917000, 1796917100, NULL, NULL, '{}');
         INSERT INTO orchestration_v2_projection_provider_turns VALUES('thread-copy',
            '{\"turnTokenUsage\":{\"usageStatus\":\"complete\",\"inputTokens\":100,\"outputTokens\":20}}');",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO projection_projects VALUES('p', 'same', ?1)",
        rusqlite::params![workspace_root],
    )
    .unwrap();
}

#[test]
fn t3_copies_of_one_thread_count_once_even_with_another_project_path() {
    let (dir, home) = setup();
    t3_v2_db(
        &home.join(".t3/userdata/statev2.sqlite"),
        "/synthetic/before",
    );
    let t3_home = dir.path().join("t3-env");
    t3_v2_db(&t3_home.join("userdata/statev2.sqlite"), "/synthetic/after");
    let env = ScanEnv::isolated(&home).with_var("T3CODE_HOME", &t3_home);

    let snap = scan_cold_and_warm(|| Box::new(T3Adapter), &env);
    // `T3CODE_HOME` comes first (priority order); the copy in the default location is dropped.
    assert_eq!(ids(&snap), vec!["t3-code:after:thread-copy"]);
    assert_eq!(breakdown(&snap.sessions).total, 120);
}

// ---------------------------------------------------------------------------------------------
// Copilot run counters and buckets
// ---------------------------------------------------------------------------------------------

fn copilot_usage(at: f64) -> serde_json::Value {
    json!({"type": "assistant.usage", "timestamp": at,
           "data": {"model": "m-synthetic", "inputTokens": 100, "outputTokens": 20,
                    "cacheReadTokens": 40}})
}

fn copilot_shutdown(at: f64, usage: serde_json::Value) -> serde_json::Value {
    json!({"type": "session.shutdown", "timestamp": at,
           "data": {"modelMetrics": {"m-synthetic": {"usage": usage}}}})
}

#[test]
fn copilot_runs_and_buckets_close_together() {
    let (_dir, home) = setup();
    let state = home.join(".copilot/session-state");
    let t = NOW - 7_200.0;
    // Run 1 ends without metrics (its live usage is kept); run 2 ends with its own metrics.
    write(
        &state.join("restart/events.jsonl"),
        jsonl(&[
            copilot_usage(t),
            copilot_shutdown(t + 10.0, json!({})),
            json!({"type": "session.resume", "timestamp": t + 20.0, "data": {}}),
            copilot_usage(t + 30.0),
            copilot_shutdown(
                t + 40.0,
                json!({"inputTokens": 100, "outputTokens": 20, "cacheReadTokens": 40}),
            ),
        ]),
    );
    // A shutdown that only reports output keeps the known input of the run.
    write(
        &state.join("lost/events.jsonl"),
        jsonl(&[
            copilot_usage(t),
            copilot_shutdown(t + 10.0, json!({"outputTokens": 20})),
        ]),
    );
    // A shutdown total above the live usage: the buckets follow the total.
    write(
        &state.join("timeline/events.jsonl"),
        jsonl(&[
            copilot_usage(t),
            copilot_shutdown(t + 10.0, json!({"inputTokens": 1000, "outputTokens": 200})),
        ]),
    );

    let snap = scan_cold_and_warm(|| Box::new(CopilotCliAdapter), &ScanEnv::isolated(&home));
    let restart = session(&snap, "copilot-cli:default:restart");
    assert_eq!(restart.input_tokens, Some(200));
    assert_eq!(restart.output_tokens, Some(40));
    assert_eq!(restart.cache_read_tokens, Some(80));
    assert_eq!(bucket_sum(restart), 240);

    let lost = session(&snap, "copilot-cli:default:lost");
    assert_eq!(lost.input_tokens, Some(100));
    assert_eq!(lost.output_tokens, Some(20));
    assert_eq!(lost.cache_read_tokens, Some(40));
    assert_eq!(bucket_sum(lost), 120);

    let timeline = session(&snap, "copilot-cli:default:timeline");
    assert_eq!(timeline.input_tokens, Some(1000));
    assert_eq!(timeline.output_tokens, Some(200));
    assert_eq!(bucket_sum(timeline), 1200);

    for s in &snap.sessions {
        let per_model: u64 = s
            .model_usage
            .iter()
            .flatten()
            .map(|m| m.input_tokens.unwrap_or(0) + m.output_tokens.unwrap_or(0))
            .sum();
        assert_eq!(Some(per_model), s.own_total(), "{}", s.id);
    }
}

// ---------------------------------------------------------------------------------------------
// `UnknownFormat` stores materialize no sessions
// ---------------------------------------------------------------------------------------------

#[test]
fn claude_lone_broken_subagent_meta_yields_no_session() {
    let (_dir, home) = setup();
    write(
        &home.join(".claude/projects/p/parent/subagents/agent-ghost.meta.json"),
        "{",
    );
    let snap = scan_cold_and_warm(|| Box::new(ClaudeAdapter), &ScanEnv::isolated(&home));
    assert!(is_unknown(store_named(&snap, ".claude/projects")));
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
}

#[test]
fn claude_files_without_a_confirmed_record_yield_no_session() {
    let (_dir, home) = setup();
    let proj = home.join(".claude/projects/p");
    write(
        &proj.join("ok.jsonl"),
        jsonl(&[json!({"type": "user", "sessionId": "real", "timestamp": NOW - 60.0})]),
    );
    write(
        &proj.join("unknown.jsonl"),
        jsonl(&[json!({"alien": "data"})]),
    );
    write(
        &proj.join("last.jsonl"),
        jsonl(&[
            json!({"type": "last-prompt", "lastPrompt": "SYNTHETIC_PRIVATE_LAST",
                       "sessionId": "never"}),
        ]),
    );
    let snap = scan_cold_and_warm(|| Box::new(ClaudeAdapter), &ScanEnv::isolated(&home));
    assert!(matches!(
        store_named(&snap, ".claude/projects").status,
        StoreStatus::Recognized { .. }
    ));
    assert_eq!(ids(&snap), vec!["claude-code:default:real"]);
}

#[test]
fn grok_unknown_store_with_an_empty_log_yields_no_session() {
    let (_dir, home) = setup();
    let base = home.join(".grok/sessions");
    write(&base.join("empty/updates.jsonl"), "");
    write(
        &base.join("unknown/updates.jsonl"),
        jsonl(&[json!({"alien": "data"})]),
    );
    let snap = scan_cold_and_warm(|| Box::new(GrokAdapter), &ScanEnv::isolated(&home));
    assert!(is_unknown(store_named(&snap, ".grok/sessions")));
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
    assert_eq!(snap.adapters[0].session_count, 0);
}

#[test]
fn copilot_unknown_store_with_an_empty_log_yields_no_session() {
    let (_dir, home) = setup();
    let base = home.join(".copilot/session-state");
    write(&base.join("empty/events.jsonl"), "");
    write(
        &base.join("unknown/events.jsonl"),
        jsonl(&[json!({"alien": "data"})]),
    );
    let snap = scan_cold_and_warm(|| Box::new(CopilotCliAdapter), &ScanEnv::isolated(&home));
    assert!(is_unknown(store_named(&snap, ".copilot/session-state")));
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
}

#[test]
fn copilot_unknown_event_with_a_marker_in_a_side_field_is_not_recognized() {
    let (_dir, home) = setup();
    write(
        &home.join(".copilot/session-state/false/events.jsonl"),
        jsonl(&[json!({"type": "unknown", "timestamp": NOW - 60.0,
                       "data": {"note": "session.start"}})]),
    );
    let snap = scan_cold_and_warm(|| Box::new(CopilotCliAdapter), &ScanEnv::isolated(&home));
    assert!(is_unknown(store_named(&snap, ".copilot/session-state")));
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
}
