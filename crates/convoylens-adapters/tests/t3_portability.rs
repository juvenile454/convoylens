//! T3 Code V2 (`statev2.sqlite`), V1/V2 decision matrix, `T3CODE_HOME`, store status.
//!
//! All fixtures are SYNTHETIC: every row is invented. Canaries start with [`CANARY_PREFIX`].

mod common;

use common::kit::{
    WAL_STATES, WalState, apply_checkpointed, assert_absent, collect_channels_with, dir_inventory,
    pin_mtimes, sessions_json, set_wal_state,
};
use convoylens_adapters::AdapterRegistry;
use convoylens_adapters::common::Adapter;
use convoylens_adapters::locations::{HostOs, LocationCandidate, Origin, Role, ScanEnv};
use convoylens_adapters::t3::T3Adapter;
use convoylens_core::model::{AdapterDiscovery, CollectionSnapshot, Session, Status};
use convoylens_core::sources::{PathRef, StoreReport, StoreStatus};
use rusqlite::{Connection, params};
use serde_json::json;
use std::path::{Path, PathBuf};

const NOW: f64 = 1_796_918_400.0;

pub const CANARY_PREFIX: &str = "CANARY_PORT_T3_";
const CANARY_GOAL: &str = "CANARY_PORT_T3_GOAL_OBJECTIVE_01";
const CANARY_NATIVE_TITLE: &str = "CANARY_PORT_T3_NATIVE_METADATA_TITLE_02";
const CANARY_PAYLOAD_TITLE: &str = "CANARY_PORT_T3_THREAD_PAYLOAD_TITLE_03";
const CANARY_OPTION: &str = "CANARY_PORT_T3_SECRET_OPTION_04";
const CANARY_MSG_V2: &str = "CANARY_PORT_T3_V2_MESSAGE_05";
const CANARY_ITEM: &str = "CANARY_PORT_T3_TURN_ITEM_06";
const CANARY_EVENT: &str = "CANARY_PORT_T3_EVENT_07";
const CANARY_REQUEST: &str = "CANARY_PORT_T3_RUNTIME_REQUEST_08";
const CANARY_CONTEXT: &str = "CANARY_PORT_T3_CONTEXT_HANDOFF_09";
const CANARY_AUTH: &str = "CANARY_PORT_T3_AUTH_CREDENTIAL_10";
const CANARY_FROZEN_TITLE: &str = "CANARY_PORT_T3_FROZEN_V1_COPY_TITLE_11";
const CANARY_MSG_V1: &str = "CANARY_PORT_T3_V1_MESSAGE_12";
const CANARY_RUNTIME_PAYLOAD: &str = "CANARY_PORT_T3_RUNTIME_PAYLOAD_13";
const CANARY_TURN_MODEL: &str = "CANARY_PORT_T3_TURN_PAYLOAD_14";
const CANARY_RUN_OUTPUT: &str = "CANARY_PORT_T3_RUN_OUTPUT_15";
const CANARY_NODE: &str = "CANARY_PORT_T3_NODE_16";

fn iso(epoch: f64) -> String {
    chrono::DateTime::from_timestamp(epoch as i64, 0)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// ------------------------------------------------------------------------------------------
// SYNTHETIC fixtures
// ------------------------------------------------------------------------------------------

/// SYNTHETIC V1 `state.sqlite` (columns as in `ddl-lokal.md`, reduced): thread `t3-1` wraps
/// Grok session `g-1`, thread `cx-thread` wraps Codex `cx-1`, thread `v1-only` exists only in
/// V1 (it was never migrated). Forbidden tables carry canaries.
fn write_v1(db: &Path) {
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = Connection::open(db).unwrap();
    conn.execute_batch(V1_SCHEMA).unwrap();
    insert_v1_rows(&conn, true);
}

const V1_SCHEMA: &str = "
CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT NOT NULL,
  workspace_root TEXT NOT NULL, scripts_json TEXT NOT NULL, created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL, deleted_at TEXT);
CREATE TABLE projection_threads (thread_id TEXT PRIMARY KEY, project_id TEXT NOT NULL,
  title TEXT NOT NULL, branch TEXT, worktree_path TEXT, latest_turn_id TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, deleted_at TEXT,
  model_selection_json TEXT, archived_at TEXT, latest_user_message_at TEXT);
CREATE TABLE projection_thread_sessions (thread_id TEXT PRIMARY KEY, status TEXT NOT NULL,
  provider_name TEXT, provider_session_id TEXT, provider_thread_id TEXT, active_turn_id TEXT,
  last_error TEXT, updated_at TEXT NOT NULL, provider_instance_id TEXT);
CREATE TABLE projection_turns (row_id INTEGER PRIMARY KEY, thread_id TEXT NOT NULL,
  turn_id TEXT, state TEXT NOT NULL, requested_at TEXT NOT NULL, started_at TEXT,
  completed_at TEXT);
CREATE TABLE provider_session_runtime (thread_id TEXT PRIMARY KEY, provider_name TEXT NOT NULL,
  adapter_key TEXT NOT NULL, status TEXT NOT NULL, last_seen_at TEXT NOT NULL,
  resume_cursor_json TEXT, runtime_payload_json TEXT, provider_instance_id TEXT);
CREATE TABLE projection_thread_messages (message_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL,
  role TEXT NOT NULL, text TEXT NOT NULL);
CREATE TABLE auth_pairing_links (id TEXT PRIMARY KEY, credential TEXT NOT NULL);
";

/// The V1 rows. `with_v1_only` adds the never-migrated thread `v1-only`.
fn insert_v1_rows(conn: &Connection, with_v1_only: bool) {
    let t = |d: f64| iso(NOW - d);
    conn.execute(
        "INSERT INTO projection_projects VALUES ('p1', 'convoylens', '/synthetic/convoylens', '[]', ?1, ?1, NULL)",
        params![t(9000.0)],
    )
    .unwrap();
    let selection = json!({
        "instanceId": "grok",
        "model": "grok-4",
        "options": [{"id": "reasoningEffort", "value": "xhigh"}, {"id": "secretPrompt", "value": CANARY_OPTION}]
    })
    .to_string();
    let codex_selection =
        json!({"model": "gpt-6-astra", "options": [{"id": "reasoningEffort", "value": "high"}]})
            .to_string();
    let mut threads = vec![
        (
            "t3-1",
            "Synthetic: T3 Wrapper Thread",
            selection.clone(),
            5000.0,
        ),
        (
            "cx-thread",
            "Synthetic: Codex wrapper",
            codex_selection,
            4000.0,
        ),
    ];
    if with_v1_only {
        threads.push(("v1-only", "Synthetic: never migrated", selection, 3000.0));
    }
    for (id, title, sel, age) in threads {
        conn.execute(
            "INSERT INTO projection_threads VALUES (?1, 'p1', ?2, NULL, NULL, NULL, ?3, ?4, NULL, ?5, NULL, ?4)",
            params![id, title, t(age + 1000.0), t(age), sel],
        )
        .unwrap();
    }
    conn.execute_batch(&format!(
        "INSERT INTO projection_thread_sessions VALUES ('t3-1', 'stopped', 'grok', NULL, NULL, NULL, NULL, '{a}', 'grok');
         INSERT INTO projection_thread_sessions VALUES ('cx-thread', 'stopped', 'codex', NULL, NULL, NULL, NULL, '{b}', 'codex');
         INSERT INTO projection_turns VALUES (1, 't3-1', 'turn-1', 'completed', '{a}', '{a}', '{a}');
         INSERT INTO projection_thread_messages VALUES ('m1', 't3-1', 'user', '{msg}');
         INSERT INTO auth_pairing_links VALUES ('a1', '{auth}');",
        a = t(5000.0),
        b = t(4000.0),
        msg = CANARY_MSG_V1,
        auth = CANARY_AUTH,
    ))
    .unwrap();
    let payload = json!({"model": "grok-4", "secret": CANARY_RUNTIME_PAYLOAD}).to_string();
    conn.execute(
        "INSERT INTO provider_session_runtime VALUES ('t3-1', 'grok', 'grok', 'stopped', ?1, '{\"sessionId\":\"g-1\"}', ?2, 'grok')",
        params![t(5000.0), payload],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO provider_session_runtime VALUES ('cx-thread', 'codex', 'codex', 'stopped', ?1, '{\"threadId\":\"cx-1\"}', NULL, 'codex')",
        params![t(4000.0)],
    )
    .unwrap();
}

/// What a SYNTHETIC `statev2.sqlite` contains.
#[derive(Clone, Copy, PartialEq, Eq)]
enum V2Kind {
    /// Full schema with threads (imported `t3-1`/`cx-thread` plus V2-native threads).
    Full,
    /// Full schema, no threads.
    Empty,
    /// Full schema except `orchestration_v2_projection_runs`.
    Partial,
}

const V2_SCHEMA: &str = "
CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL, title TEXT NOT NULL, default_provider TEXT NOT NULL,
  runtime_mode TEXT NOT NULL, interaction_mode TEXT NOT NULL, active_provider_thread_id TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, archived_at TEXT, deleted_at TEXT,
  payload_json TEXT NOT NULL, provider_instance_id TEXT, fork_run_ids_json TEXT);
CREATE TABLE orchestration_v2_projection_runs (run_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL,
  ordinal INTEGER NOT NULL, provider TEXT NOT NULL, provider_thread_id TEXT, status TEXT NOT NULL,
  requested_at TEXT NOT NULL, completed_at TEXT, payload_json TEXT NOT NULL,
  provider_instance_id TEXT);
CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT PRIMARY KEY,
  thread_id TEXT, owner_node_id TEXT, provider TEXT NOT NULL, provider_session_id TEXT,
  status TEXT NOT NULL, first_run_ordinal INTEGER, last_run_ordinal INTEGER,
  updated_at TEXT NOT NULL, payload_json TEXT NOT NULL, driver TEXT, provider_instance_id TEXT);
CREATE TABLE orchestration_v2_projection_provider_turns (provider_turn_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, provider_thread_id TEXT NOT NULL, node_id TEXT NOT NULL,
  run_attempt_id TEXT, ordinal INTEGER NOT NULL, status TEXT NOT NULL, started_at TEXT,
  completed_at TEXT, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_legacy_imports (thread_id TEXT PRIMARY KEY,
  source_updated_at TEXT NOT NULL, shell_imported_at TEXT NOT NULL, transcript_imported_at TEXT,
  imported_message_count INTEGER NOT NULL DEFAULT 0, last_error TEXT);
CREATE TABLE orchestration_v2_projection_thread_item_counts (thread_id TEXT NOT NULL PRIMARY KEY,
  item_count INTEGER NOT NULL);
CREATE TABLE orchestration_v2_projection_messages (message_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, role TEXT NOT NULL, payload_json TEXT NOT NULL, search_text TEXT);
CREATE TABLE orchestration_v2_projection_turn_items (turn_item_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, type TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_events (sequence INTEGER PRIMARY KEY, thread_id TEXT NOT NULL,
  event_type TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_runtime_requests (runtime_request_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_context_handoffs (context_handoff_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_nodes (node_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE auth_sessions (session_id TEXT PRIMARY KEY, subject TEXT NOT NULL,
  client_user_agent TEXT);
";

fn write_v2(db: &Path, kind: V2Kind) {
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = Connection::open(db).unwrap();
    // T3 opens statev2.sqlite in WAL mode.
    let _: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
        .unwrap();
    // The copied V1 tables stay inside statev2.sqlite; the frozen thread copy carries a
    // canary title and must never be read.
    conn.execute_batch(V1_SCHEMA).unwrap();
    conn.execute_batch(V2_SCHEMA).unwrap();
    insert_v1_rows(&conn, false);
    conn.execute(
        "UPDATE projection_threads SET title = ?1",
        params![CANARY_FROZEN_TITLE],
    )
    .unwrap();
    if kind == V2Kind::Partial {
        conn.execute_batch("DROP TABLE orchestration_v2_projection_runs")
            .unwrap();
    }
    if kind == V2Kind::Full {
        insert_v2_rows(&conn);
    }
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
}

fn insert_v2_rows(conn: &Connection) {
    let t = |d: f64| iso(NOW - d);
    let thread = |id: &str,
                  title: &str,
                  age: f64,
                  deleted: Option<String>,
                  payload: serde_json::Value| {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (?1, 'p1', ?2, ?3, 'full-access', 'default', NULL, ?4, ?5, NULL, ?6, ?7, ?3, NULL)",
            params![
                id,
                title,
                payload["modelSelection"]["instanceId"].as_str().unwrap_or("codex"),
                t(age + 1000.0),
                t(age),
                deleted,
                payload.to_string()
            ],
        )
        .unwrap();
    };
    // Imported V1 threads (same IDs; no V2 provider threads or runs).
    thread(
        "t3-1",
        "Synthetic: T3 Wrapper Thread",
        5000.0,
        None,
        json!({
            "title": CANARY_PAYLOAD_TITLE,
            "historyOrigin": "v1_import",
            "modelSelection": {"instanceId": "grok", "model": "grok-4",
                "options": [{"id": "reasoningEffort", "value": "xhigh"}, {"id": "secretPrompt", "value": CANARY_OPTION}]}
        }),
    );
    thread(
        "cx-thread",
        "Synthetic: Codex wrapper",
        4000.0,
        None,
        json!({"historyOrigin": "v1_import",
               "modelSelection": {"instanceId": "codex", "model": "gpt-6-astra", "options": {"reasoningEffort": "high"}}}),
    );
    for id in ["t3-1", "cx-thread"] {
        conn.execute(
            "INSERT INTO orchestration_v2_legacy_imports VALUES (?1, ?2, ?2, NULL, 3, NULL)",
            params![id, t(3500.0)],
        )
        .unwrap();
    }
    // V2-native thread with a Claude provider thread, runs and turn usage.
    thread(
        "t3-v2",
        "Synthetic: V2 native thread",
        600.0,
        None,
        json!({
            "title": CANARY_PAYLOAD_TITLE,
            "modelSelection": {"instanceId": "claudeAgent", "model": "claude-opus-5-5",
                "options": ["stray", {"id": "fastMode", "value": false}, {"id": "effort", "value": " max "}]},
            "lineage": {"parentThreadId": null}
        }),
    );
    // Subagent-style child thread of t3-v2 (lineage), and a deleted thread.
    thread(
        "t3-child",
        "Synthetic: child thread",
        700.0,
        None,
        json!({"modelSelection": {"instanceId": "codex", "model": "gpt-6-astra"},
               "lineage": {"parentThreadId": "t3-v2"}}),
    );
    thread(
        "t3-gone",
        "Synthetic: deleted thread",
        8000.0,
        Some(t(7000.0)),
        json!({"modelSelection": {"instanceId": "codex", "model": "gpt-6-astra"}}),
    );
    let provider_thread = |pt: &str,
                           tid: &str,
                           age: f64,
                           driver: &str,
                           native: &str,
                           strength: &str| {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?1, ?2, NULL, ?3, NULL, 'idle', 1, 2, ?4, ?5, ?3, ?3)",
            params![
                pt,
                tid,
                driver,
                t(age),
                json!({
                    "nativeThreadRef": {"driver": driver, "nativeId": native, "strength": strength},
                    "goal": {"objective": CANARY_GOAL},
                    "nativeMetadata": {"title": CANARY_NATIVE_TITLE},
                    "contextUsage": {"usedTokens": 999_999}
                })
                .to_string()
            ],
        )
        .unwrap();
    };
    provider_thread("pt-old", "t3-v2", 900.0, "claudeAgent", "cl-old", "strong");
    provider_thread("pt-new", "t3-v2", 650.0, "claudeAgent", "cl-new", "strong");
    provider_thread(
        "pt-none",
        "t3-v2",
        640.0,
        "claudeAgent",
        "cl-placeholder",
        "none",
    );
    provider_thread("pt-child", "t3-child", 700.0, "codex", "cx-child", "weak");
    let run = |id: &str, tid: &str, ordinal: i64, status: &str, age: f64| {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs VALUES (?1, ?2, ?3, 'claudeAgent', NULL, ?4, ?5, NULL, ?6, NULL)",
            params![id, tid, ordinal, status, t(age), json!({"output": {"value": CANARY_RUN_OUTPUT}}).to_string()],
        )
        .unwrap();
    };
    run("run-1", "t3-v2", 1, "completed", 900.0);
    run("run-2", "t3-v2", 2, "running", 610.0);
    run("run-c", "t3-child", 1, "completed", 700.0);
    let turn = |id: &str, tid: &str, usage: serde_json::Value| {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_provider_turns VALUES (?1, ?2, 'pt-new', 'node-1', NULL, 1, 'completed', NULL, NULL, ?3)",
            params![id, tid, json!({"turnTokenUsage": usage, "model": CANARY_TURN_MODEL,
                "tokenUsage": {"usedTokens": 777_777, "inputTokens": 777_777}}).to_string()],
        )
        .unwrap();
    };
    turn(
        "turn-a",
        "t3-v2",
        json!({"usageStatus": "complete", "inputTokens": 1000, "outputTokens": 300,
               "cachedInputTokens": 600, "cacheCreationTokens": 100, "reasoningTokens": 50,
               "hasSubagents": false}),
    );
    turn(
        "turn-b",
        "t3-v2",
        json!({"usageStatus": "partial", "inputTokens": 500, "outputTokens": 200,
               "cachedInputTokens": 100}),
    );
    turn(
        "turn-c",
        "t3-v2",
        json!({"usageStatus": "unavailable", "inputTokens": 900_000, "outputTokens": 900_000}),
    );
    turn(
        "turn-d",
        "t3-v2",
        json!({"usageStatus": "complete", "inputTokens": "12", "outputTokens": -5}),
    );
    // Forbidden content tables.
    conn.execute_batch(&format!(
        "INSERT INTO orchestration_v2_projection_messages VALUES ('m1', 't3-v2', 'user', '{{\"text\":\"{msg}\"}}', '{msg}');
         INSERT INTO orchestration_v2_projection_turn_items VALUES ('i1', 't3-v2', 'assistant_message', '{{\"text\":\"{item}\"}}');
         INSERT INTO orchestration_v2_projection_thread_item_counts VALUES ('t3-v2', 42);
         INSERT INTO orchestration_v2_events VALUES (1, 't3-v2', 'thread.created', '{{\"x\":\"{event}\"}}');
         INSERT INTO orchestration_v2_projection_runtime_requests VALUES ('r1', 't3-v2', '{{\"q\":\"{request}\"}}');
         INSERT INTO orchestration_v2_projection_context_handoffs VALUES ('h1', 't3-v2', '{{\"summaryText\":\"{context}\"}}');
         INSERT INTO orchestration_v2_projection_nodes VALUES ('n1', 't3-v2', '{{\"x\":\"{node}\"}}');
         INSERT INTO auth_sessions VALUES ('s1', 'u', '{auth}');",
        msg = CANARY_MSG_V2,
        item = CANARY_ITEM,
        event = CANARY_EVENT,
        request = CANARY_REQUEST,
        context = CANARY_CONTEXT,
        node = CANARY_NODE,
        auth = CANARY_AUTH,
    ))
    .unwrap();
}

fn userdata(home: &Path) -> PathBuf {
    home.join(".t3").join("userdata")
}

fn t3_registry() -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(T3Adapter));
    registry
}

fn scan_env(env: &ScanEnv) -> CollectionSnapshot {
    t3_registry().collect_snapshot_with_env(env, Some(NOW), None)
}

fn scan(home: &Path) -> CollectionSnapshot {
    scan_env(&ScanEnv::isolated(home))
}

fn t3_discovery(snap: &CollectionSnapshot) -> &AdapterDiscovery {
    snap.adapters.iter().find(|a| a.id == "t3-code").unwrap()
}

fn store<'a>(snap: &'a CollectionSnapshot, file: &str) -> &'a StoreReport {
    t3_discovery(snap)
        .stores
        .iter()
        .find(|s| match &s.path {
            PathRef::Home { rel } => rel.ends_with(file),
            PathRef::External { path } => path.ends_with(file),
        })
        .unwrap_or_else(|| {
            panic!(
                "no store report for {file}: {:?} / {:?}",
                t3_discovery(snap),
                snap.warnings
            )
        })
}

fn session<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("missing {id}: {:?}", ids(snap)))
}

fn ids(snap: &CollectionSnapshot) -> Vec<&str> {
    let mut v: Vec<&str> = snap.sessions.iter().map(|s| s.id.as_str()).collect();
    v.sort();
    v
}

fn links(s: &Session) -> Vec<&str> {
    s.links
        .iter()
        .flatten()
        .map(|l| {
            assert_eq!(l.kind, "wraps");
            l.id.as_str()
        })
        .collect()
}

fn unknown_format_warnings(snap: &CollectionSnapshot) -> usize {
    snap.warnings
        .iter()
        .filter(|w| w.contains("format is not recognized"))
        .count()
}

// ------------------------------------------------------------------------------------------
// Locations (pure, explicit HostOs)
// ------------------------------------------------------------------------------------------

#[test]
fn location_candidates_follow_t3code_home() {
    for os in [HostOs::Linux, HostOs::Macos, HostOs::Windows] {
        // A rooted home on every host (a drive path would be made absolute against the cwd
        // on Unix hosts); only the variable value follows the simulated OS.
        let home = PathBuf::from("/home/synthetic");
        let base = match os {
            HostOs::Windows => r"D:\t3-synthetic",
            _ => "/data/t3-synthetic",
        };
        let plain = ScanEnv::isolated(&home).with_os(os);
        assert_eq!(
            T3Adapter.location_candidates(&plain),
            vec![LocationCandidate::at_default(
                home.join(".t3").join("userdata"),
                Role::DataRoot
            )],
            "{os:?}: ~/.t3/userdata on every OS"
        );
        let with_var = plain.clone().with_var("T3CODE_HOME", base);
        assert_eq!(
            T3Adapter.location_candidates(&with_var),
            vec![
                LocationCandidate::new(
                    PathBuf::from(base).join("userdata"),
                    Origin::env("T3CODE_HOME"),
                    Role::DataRoot
                ),
                LocationCandidate::at_default(home.join(".t3").join("userdata"), Role::DataRoot),
            ],
            "{os:?}: T3CODE_HOME replaces the base, the store lives in its userdata"
        );
        // An invalid value is dropped by `ScanEnv` (name-only warning there).
        let bad = plain.with_var("T3CODE_HOME", "relative/t3");
        assert_eq!(T3Adapter.location_candidates(&bad).len(), 1, "{os:?}");
    }
}

// ------------------------------------------------------------------------------------------
// Decision matrix
// ------------------------------------------------------------------------------------------

#[test]
fn matrix_v2_complete_is_read_and_v1_is_a_legacy_copy() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_v1(&userdata(&home).join("state.sqlite"));
    write_v2(&userdata(&home).join("statev2.sqlite"), V2Kind::Full);
    let snap = scan(&home);

    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(
        ids(&snap),
        vec![
            "t3-code:convoylens:cx-thread",
            "t3-code:convoylens:t3-1",
            "t3-code:convoylens:t3-child",
            "t3-code:convoylens:t3-gone",
            "t3-code:convoylens:t3-v2",
        ],
        "only V2 threads; the never-migrated V1 thread is not shown as current"
    );
    assert!(
        snap.sessions
            .iter()
            .all(|s| s.path.ends_with("statev2.sqlite"))
    );
    let v2 = store(&snap, "statev2.sqlite");
    assert_eq!(
        v2.status,
        StoreStatus::Recognized {
            format: "T3 Code V2 (statev2.sqlite)".into()
        }
    );
    assert_eq!(v2.note, None);
    let v1 = store(&snap, "/state.sqlite");
    assert!(v1.status.is_recognized());
    assert!(
        v1.note
            .as_deref()
            .unwrap()
            .contains("legacy pre-migration copy"),
        "{v1:?}"
    );
    assert_eq!(v1.origin, Origin::Default);
    let disc = t3_discovery(&snap);
    assert!(disc.detected);
    assert_eq!(disc.stores.len(), 2, "exactly one report per store");
}

#[test]
fn matrix_v2_empty_is_recognized_empty_and_hides_v1() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_v1(&userdata(&home).join("state.sqlite"));
    write_v2(&userdata(&home).join("statev2.sqlite"), V2Kind::Empty);
    let snap = scan(&home);
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(
        store(&snap, "statev2.sqlite").status,
        StoreStatus::RecognizedEmpty {
            format: "T3 Code V2 (statev2.sqlite)".into()
        }
    );
    assert!(
        store(&snap, "/state.sqlite")
            .note
            .as_deref()
            .unwrap()
            .contains("not shown")
    );
    assert!(t3_discovery(&snap).detected);
}

#[test]
fn matrix_v2_partial_falls_back_to_stale_v1_with_warning() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_v1(&userdata(&home).join("state.sqlite"));
    write_v2(&userdata(&home).join("statev2.sqlite"), V2Kind::Partial);
    let snap = scan(&home);

    assert_eq!(
        ids(&snap),
        vec![
            "t3-code:convoylens:cx-thread",
            "t3-code:convoylens:t3-1",
            "t3-code:convoylens:v1-only",
        ]
    );
    for s in &snap.sessions {
        assert!(s.path.ends_with("state.sqlite"), "{}", s.path);
        assert!(
            s.evidence.contains("stale pre-migration copy"),
            "{}",
            s.evidence
        );
    }
    let v2 = store(&snap, "statev2.sqlite");
    assert!(
        matches!(v2.status, StoreStatus::UnknownFormat { .. }),
        "{v2:?}"
    );
    assert!(
        v2.note
            .as_deref()
            .unwrap()
            .contains("table orchestration_v2_projection_runs")
    );
    let v1 = store(&snap, "/state.sqlite");
    assert_eq!(
        v1.status,
        StoreStatus::Recognized {
            format: "T3 Code V1 (state.sqlite)".into()
        }
    );
    assert_eq!(v1.note.as_deref(), Some("stale (pre-migration copy)"));
    assert_eq!(unknown_format_warnings(&snap), 1, "{:?}", snap.warnings);
    assert_eq!(
        snap.warnings
            .iter()
            .filter(|w| w.contains("showing the stale pre-migration copy"))
            .count(),
        1,
        "{:?}",
        snap.warnings
    );
}

#[test]
fn matrix_v2_unreadable_falls_back_to_stale_v1() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_v1(&userdata(&home).join("state.sqlite"));
    std::fs::write(
        userdata(&home).join("statev2.sqlite"),
        b"SYNTHETIC: not a database at all, just text",
    )
    .unwrap();
    let snap = scan(&home);
    assert_eq!(snap.sessions.len(), 3);
    let v2 = store(&snap, "statev2.sqlite");
    assert!(
        matches!(
            v2.status,
            StoreStatus::Unreadable { .. } | StoreStatus::Rejected { .. }
        ),
        "{v2:?}"
    );
    assert_eq!(
        store(&snap, "/state.sqlite").note.as_deref(),
        Some("stale (pre-migration copy)")
    );
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("showing the stale pre-migration copy")),
        "{:?}",
        snap.warnings
    );
}

/// A `statev2.sqlite` refused by admission (symbolic link below the location) is never opened;
/// the V1 copy is shown as stale fallback.
#[cfg(unix)]
#[test]
fn matrix_v2_refused_falls_back_to_stale_v1() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_v1(&userdata(&home).join("state.sqlite"));
    let elsewhere = dir.path().join("elsewhere").join("statev2.sqlite");
    write_v2(&elsewhere, V2Kind::Full);
    std::os::unix::fs::symlink(&elsewhere, userdata(&home).join("statev2.sqlite")).unwrap();
    let snap = scan(&home);
    assert!(matches!(
        store(&snap, "statev2.sqlite").status,
        StoreStatus::Rejected { .. }
    ));
    assert_eq!(snap.sessions.len(), 3, "{:?}", ids(&snap));
    assert!(
        snap.sessions
            .iter()
            .all(|s| s.path.ends_with("state.sqlite"))
    );
    assert_eq!(
        store(&snap, "/state.sqlite").note.as_deref(),
        Some("stale (pre-migration copy)")
    );
}

#[test]
fn matrix_only_v1_is_read_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_v1(&userdata(&home).join("state.sqlite"));
    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(snap.sessions.len(), 3);
    let v1 = store(&snap, "/state.sqlite");
    assert_eq!(
        v1.status,
        StoreStatus::Recognized {
            format: "T3 Code V1 (state.sqlite)".into()
        }
    );
    assert_eq!(v1.note, None);
    assert_eq!(t3_discovery(&snap).stores.len(), 1);
    let s = session(&snap, "t3-code:convoylens:t3-1");
    assert!(!s.evidence.contains("stale"));
    assert_eq!(s.model.as_deref(), Some("grok-4"));
    assert_eq!(s.reasoning_effort.as_deref(), Some("xhigh"));
    assert_eq!(links(s), vec!["grok:default:g-1"]);
    assert_eq!(
        links(session(&snap, "t3-code:convoylens:cx-thread")),
        vec!["codex:default:cx-1"]
    );
}

#[test]
fn matrix_no_known_schema_is_unknown_format() {
    // V1 file without a known schema.
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let ud = userdata(&home);
    std::fs::create_dir_all(&ud).unwrap();
    Connection::open(ud.join("state.sqlite"))
        .unwrap()
        .execute_batch(
            "CREATE TABLE synthetic_other (x TEXT); INSERT INTO synthetic_other VALUES ('x');",
        )
        .unwrap();
    let snap = scan(&home);
    assert!(snap.sessions.is_empty());
    assert!(matches!(
        store(&snap, "/state.sqlite").status,
        StoreStatus::UnknownFormat { .. }
    ));
    assert_eq!(unknown_format_warnings(&snap), 1, "{:?}", snap.warnings);
    assert!(!t3_discovery(&snap).detected);

    // Partial V2 and no V1: unknown, nothing shown, no fallback warning.
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_v2(&userdata(&home).join("statev2.sqlite"), V2Kind::Partial);
    let snap = scan(&home);
    assert!(snap.sessions.is_empty());
    assert!(matches!(
        store(&snap, "statev2.sqlite").status,
        StoreStatus::UnknownFormat { .. }
    ));
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
    assert_eq!(unknown_format_warnings(&snap), 1);
    assert_eq!(t3_discovery(&snap).stores.len(), 1);
}

/// Cold and warm (in-process cache hit) runs report the same stores and warnings.
#[test]
fn store_status_is_stable_cold_and_warm() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_v1(&userdata(&home).join("state.sqlite"));
    write_v2(&userdata(&home).join("statev2.sqlite"), V2Kind::Partial);
    let cold = scan(&home);
    let warm = scan(&home);
    assert_eq!(t3_discovery(&cold).stores, t3_discovery(&warm).stores);
    assert_eq!(cold.warnings, warm.warnings);
    assert_eq!(ids(&cold), ids(&warm));
}

// ------------------------------------------------------------------------------------------
// Identity across the migration, V2 content
// ------------------------------------------------------------------------------------------

#[test]
fn same_thread_keeps_id_profile_and_wraps_link_across_migration() {
    let dir = tempfile::tempdir().unwrap();
    let v1_home = dir.path().join("v1");
    let v2_home = dir.path().join("v2");
    write_v1(&userdata(&v1_home).join("state.sqlite"));
    write_v2(&userdata(&v2_home).join("statev2.sqlite"), V2Kind::Full);
    let before = scan(&v1_home);
    let after = scan(&v2_home);
    for id in ["t3-code:convoylens:t3-1", "t3-code:convoylens:cx-thread"] {
        let (a, b) = (session(&before, id), session(&after, id));
        assert_eq!(a.profile, b.profile, "{id}");
        assert_eq!(a.project, b.project, "{id}");
        assert_eq!(a.cwd, b.cwd, "{id}");
        assert_eq!(a.title, b.title, "{id}: title column, never the JSON title");
        assert_eq!(a.model, b.model, "{id}");
        assert_eq!(a.reasoning_effort, b.reasoning_effort, "{id}");
        assert_eq!(
            a.links, b.links,
            "{id}: wraps link identical (frozen V1 link)"
        );
        assert_eq!(a.started_at, b.started_at, "{id}");
    }
    // A V2-native link uses the same public ID scheme as V1.
    let v2 = session(&after, "t3-code:convoylens:t3-v2");
    assert_eq!(
        links(v2),
        vec!["claude-code:default:cl-new", "claude-code:default:cl-old"],
        "newest provider thread first; strength `none` is not a link"
    );
    assert_eq!(
        links(session(&after, "t3-code:convoylens:t3-child")),
        vec!["codex:default:cx-child"]
    );
}

#[test]
fn v2_tokens_lineage_and_conservative_status() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_v2(&userdata(&home).join("statev2.sqlite"), V2Kind::Full);
    // A dead server PID: no live evidence.
    std::fs::write(
        userdata(&home).join("server-runtime.json"),
        json!({"version": 1, "pid": 999_999_999u64, "port": 1, "origin": "http://127.0.0.1:1",
               "startedAt": iso(NOW - 900.0)})
        .to_string(),
    )
    .unwrap();
    let snap = scan(&home);

    let v2 = session(&snap, "t3-code:convoylens:t3-v2");
    assert_eq!(v2.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(v2.reasoning_effort.as_deref(), Some("max"));
    assert_eq!(v2.title.as_deref(), Some("Synthetic: V2 native thread"));
    // complete (1000/300) + partial (500/200); `unavailable` and wrongly typed values ignored.
    assert_eq!(v2.input_tokens, Some(1500));
    assert_eq!(v2.output_tokens, Some(500));
    assert_eq!(v2.cache_read_tokens, Some(700));
    assert_eq!(v2.cache_write_tokens, Some(100));
    assert_eq!(
        v2.reasoning_tokens,
        Some(50),
        "a subset of output, not added again"
    );
    assert_eq!(v2.own_total(), Some(2000));
    assert_eq!(v2.message_count, None, "item counts are not message counts");
    assert_eq!(v2.parent_id, None);
    assert!(v2.evidence.contains("partial usage"), "{}", v2.evidence);
    assert!(
        v2.evidence.contains("provider claudeAgent"),
        "{}",
        v2.evidence
    );
    // Latest run is `running` but the server is not live: never active.
    assert_ne!(v2.status, Status::Active);
    assert!(
        v2.evidence
            .contains("latest run running without live t3code process"),
        "{}",
        v2.evidence
    );
    assert_eq!(v2.live, None);

    let child = session(&snap, "t3-code:convoylens:t3-child");
    assert_eq!(child.parent_id.as_deref(), Some("t3-code:convoylens:t3-v2"));
    assert_eq!(child.input_tokens, None, "missing is None, never 0");
    assert_eq!(child.output_tokens, None);

    let imported = session(&snap, "t3-code:convoylens:t3-1");
    assert_eq!(imported.input_tokens, None);
    assert!(
        imported.evidence.contains("provider instance grok"),
        "{}",
        imported.evidence
    );
    assert_eq!(
        session(&snap, "t3-code:convoylens:t3-gone").status,
        Status::Ended
    );
}

/// "Active" needs a live T3 server **and** an active latest run. The server PID is this test
/// process: its name (`t3_portability-…`) passes the adapter's `t3` process-name check.
#[cfg(target_os = "linux")]
#[test]
fn active_needs_live_server_and_running_latest_run() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_v2(&userdata(&home).join("statev2.sqlite"), V2Kind::Full);
    std::fs::write(
        userdata(&home).join("server-runtime.json"),
        json!({"version": 1, "pid": std::process::id(), "port": 1,
               "origin": "http://127.0.0.1:1", "startedAt": iso(NOW - 900.0)})
        .to_string(),
    )
    .unwrap();
    let snap = scan(&home);
    let v2 = session(&snap, "t3-code:convoylens:t3-v2");
    assert_eq!(v2.status, Status::Active, "{}", v2.evidence);
    assert_eq!(v2.live, Some(true));
    assert!(
        v2.evidence
            .starts_with("latest run running; live t3code pid")
    );
    for id in ["t3-code:convoylens:t3-child", "t3-code:convoylens:t3-1"] {
        assert_ne!(
            session(&snap, id).status,
            Status::Active,
            "{id}: completed or no run is never active"
        );
    }
}

// ------------------------------------------------------------------------------------------
// T3CODE_HOME and deduplication
// ------------------------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn t3code_home_is_scanned_first_and_duplicates_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let base = dir.path().join("t3-external");
    write_v2(&base.join("userdata").join("statev2.sqlite"), V2Kind::Full);
    write_v1(&userdata(&home).join("state.sqlite"));
    let env = ScanEnv::isolated(&home).with_var("T3CODE_HOME", base.as_os_str());
    let snap = scan_env(&env);

    // Same public ID in both locations: the variable's location wins (priority order).
    let t3_1 = session(&snap, "t3-code:convoylens:t3-1");
    assert!(
        t3_1.path.starts_with(base.to_str().unwrap()),
        "{}",
        t3_1.path
    );
    // The default V1 store is independent: its own V1-only thread is shown.
    assert!(
        session(&snap, "t3-code:convoylens:v1-only")
            .path
            .ends_with("state.sqlite")
    );
    let stores = &t3_discovery(&snap).stores;
    assert_eq!(stores.len(), 2, "{stores:?}");
    assert!(
        stores
            .iter()
            .any(|s| s.origin == Origin::env("T3CODE_HOME") && s.status.is_recognized())
    );
    assert_eq!(
        snap.sessions
            .iter()
            .filter(|s| s.id == "t3-code:convoylens:t3-1")
            .count(),
        1
    );

    // The variable naming the default base: one location, nothing read twice.
    let env = ScanEnv::isolated(&home).with_var("T3CODE_HOME", home.join(".t3").as_os_str());
    let snap = scan_env(&env);
    assert_eq!(t3_discovery(&snap).stores.len(), 1);
    assert_eq!(snap.sessions.len(), 3);
}

// ------------------------------------------------------------------------------------------
// Privacy: canaries and WAL probe
// ------------------------------------------------------------------------------------------

#[test]
fn canaries_in_forbidden_tables_and_paths_never_reach_any_channel() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    // V2 current, plus an external V1 location so both readers run.
    write_v2(&userdata(&home).join("statev2.sqlite"), V2Kind::Full);
    let base = dir.path().join("t3-v1");
    write_v1(&base.join("userdata").join("state.sqlite"));
    let env = ScanEnv::isolated(&home).with_var("T3CODE_HOME", base.as_os_str());
    let (snap, channels) = collect_channels_with(&t3_registry(), &env, NOW, &data);
    assert!(
        snap.sessions.len() >= 6,
        "positive control: both stores read ({:?})",
        ids(&snap)
    );
    assert!(
        snap.sessions.iter().any(|s| s.input_tokens.is_some()),
        "positive control: V2 turn usage read"
    );
    let named = channels.named();
    assert_absent(&named, &[CANARY_PREFIX]);
    // The numeric decoys outside the closed path list (`tokenUsage`, `contextUsage`) are unused.
    let sessions = serde_json::to_string(&snap.sessions).unwrap();
    assert!(!sessions.contains("777777") && !sessions.contains("999999"));
}

#[test]
fn statev2_wal_probe_reads_committed_frames_or_refuses_without_touching_the_directory() {
    const MUTATION: &str =
        "DELETE FROM orchestration_v2_projection_threads WHERE thread_id = 't3-v2'";
    let build = |home: &Path| {
        write_v2(&userdata(home).join("statev2.sqlite"), V2Kind::Full);
        pin_mtimes(home, NOW);
    };
    let base = tempfile::tempdir().unwrap();
    let pristine = base.path().join("pristine");
    build(&pristine);
    let baseline = sessions_json(&scan(&pristine), &pristine);

    let exp_dir = tempfile::tempdir().unwrap();
    let exp_home = exp_dir.path().join("home");
    build(&exp_home);
    apply_checkpointed(&userdata(&exp_home).join("statev2.sqlite"), MUTATION);
    pin_mtimes(&exp_home, NOW);
    let exp_snap = scan(&exp_home);
    let expectation = sessions_json(&exp_snap, &exp_home);
    assert_ne!(
        expectation, baseline,
        "positive control: the mutation matters"
    );

    for state in WAL_STATES {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().join("home");
        build(&home);
        let db = userdata(&home).join("statev2.sqlite");
        set_wal_state(&db, state, MUTATION);
        pin_mtimes(&home, NOW);
        let before = dir_inventory(&userdata(&home));
        let snap = scan(&home);
        assert_eq!(
            dir_inventory(&userdata(&home)),
            before,
            "{state:?}: directory inventory changed"
        );
        let result = sessions_json(&snap, &home);
        match state {
            WalState::NoSidecars | WalState::ActiveWal => {
                assert_eq!(result, expectation, "{state:?}");
                assert_eq!(snap.warnings, exp_snap.warnings, "{state:?}");
            }
            WalState::MissingShm => {
                assert!(
                    snap.warnings.iter().any(|w| w.contains("no -shm index")),
                    "{:?}",
                    snap.warnings
                );
                assert!(snap.sessions.is_empty(), "stale main file must not be read");
                assert!(matches!(
                    store(&snap, "statev2.sqlite").status,
                    StoreStatus::Unreadable { .. }
                ));
            }
        }
    }
}

// ------------------------------------------------------------------------------------------
// Static proof: closed JSON path list in every SQL string of `t3.rs`
// ------------------------------------------------------------------------------------------

/// Tables whose JSON column may be read, with their closed path list.
const ALLOWED_JSON_PATHS: &[(&str, &[&str])] = &[
    (
        "orchestration_v2_projection_threads",
        &[
            "$.modelSelection.model",
            "$.modelSelection.options",
            "$.lineage.parentThreadId",
        ],
    ),
    (
        "orchestration_v2_projection_provider_threads",
        &[
            "$.nativeThreadRef.nativeId",
            "$.nativeThreadRef.driver",
            "$.nativeThreadRef.strength",
        ],
    ),
    (
        "orchestration_v2_projection_provider_turns",
        &[
            "$.turnTokenUsage.usageStatus",
            "$.turnTokenUsage.inputTokens",
            "$.turnTokenUsage.outputTokens",
            "$.turnTokenUsage.cachedInputTokens",
            "$.turnTokenUsage.cacheCreationTokens",
            "$.turnTokenUsage.reasoningTokens",
            "$.tokenUsage.inputTokens",
            "$.tokenUsage.outputTokens",
            "$.tokenUsage.cachedInputTokens",
            "$.tokenUsage.reasoningOutputTokens",
        ],
    ),
];

/// Never named in any string of `t3.rs` (tables, columns and JSON keys with content).
const FORBIDDEN_IN_SQL: &[&str] = &[
    "_messages",
    "turn_items",
    "_events",
    "activities",
    "runtime_requests",
    "context_",
    "_nodes",
    "run_attempts",
    "checkpoint",
    "subagents",
    "auth_",
    "message_search",
    "goal",
    "nativeMetadata",
    "$.title",
    "contextUsage",
    "search_text",
];

/// String literal contents of Rust source (comments skipped; escapes kept verbatim; raw
/// strings supported). Enough for `t3.rs`.
fn string_literals(src: &str) -> Vec<String> {
    let c: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let next = c.get(i + 1).copied();
        if c[i] == '/' && next == Some('/') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if c[i] == '/' && next == Some('*') {
            while i + 1 < c.len() && !(c[i] == '*' && c[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if c[i] == 'r'
            && (next == Some('"') || next == Some('#'))
            && (i == 0 || !(c[i - 1].is_alphanumeric() || c[i - 1] == '_'))
        {
            let mut j = i + 1;
            let mut hashes = 0;
            while j < c.len() && c[j] == '#' {
                hashes += 1;
                j += 1;
            }
            if c.get(j) != Some(&'"') {
                i += 1;
                continue;
            }
            j += 1;
            let start = j;
            loop {
                if j >= c.len() {
                    break;
                }
                if c[j] == '"' && (0..hashes).all(|k| c.get(j + 1 + k) == Some(&'#')) {
                    break;
                }
                j += 1;
            }
            out.push(c[start..j.min(c.len())].iter().collect());
            i = j + 1 + hashes;
        } else if c[i] == '"' {
            let mut j = i + 1;
            let mut s = String::new();
            while j < c.len() && c[j] != '"' {
                if c[j] == '\\' {
                    s.push(c[j]);
                    j += 1;
                }
                if j < c.len() {
                    s.push(c[j]);
                }
                j += 1;
            }
            out.push(s);
            i = j + 1;
        } else if c[i] == '\'' {
            // Char literal ('x', '\n', '"') or lifetime ('a): skip char literals whole.
            if c.get(i + 1) == Some(&'\\') {
                let mut j = i + 2;
                while j < c.len() && c[j] != '\'' {
                    j += 1;
                }
                i = j + 1;
            } else if c.get(i + 2) == Some(&'\'') {
                i += 3;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Violations of the closed-path rule in one SQL string: every whole-word `payload_json` must be
/// `json_valid(payload_json)`, or `json_type(payload_json, '<P>')` / `json_extract(payload_json,
/// '<P>')` with `<P>` allowed for the (single) V2 table the statement reads from.
fn json_rule_violations(sql: &str) -> Vec<String> {
    const COL: &str = "payload_json";
    let mut violations = Vec::new();
    let positions: Vec<usize> = sql
        .match_indices(COL)
        .map(|(p, _)| p)
        .filter(|&p| {
            let before = sql[..p].chars().next_back();
            let after = sql[p + COL.len()..].chars().next();
            !before.is_some_and(|b| b.is_alphanumeric() || b == '_')
                && !after.is_some_and(|a| a.is_alphanumeric() || a == '_')
        })
        .collect();
    // A literal that is exactly the column name is an entry of the schema-presence list
    // (`PRAGMA table_info`), not a statement; the authorizer test covers actual reads.
    if positions.is_empty() || sql == COL {
        return violations;
    }
    let tables: Vec<&(&str, &[&str])> = ALLOWED_JSON_PATHS
        .iter()
        .filter(|(t, _)| sql.contains(&format!("FROM {t}")))
        .collect();
    if tables.len() != 1 {
        violations.push(format!(
            "statement must read exactly one allowed table: {sql}"
        ));
        return violations;
    }
    let allowed = tables[0].1;
    for p in positions {
        let head = &sql[..p];
        let tail = &sql[p + COL.len()..];
        if head.ends_with("json_valid(") && tail.starts_with(')') {
            continue;
        }
        if (head.ends_with("json_extract(") || head.ends_with("json_type("))
            && let Some(rest) = tail.strip_prefix(", '")
            && let Some(end) = rest.find("')")
            && allowed.contains(&&rest[..end])
        {
            continue;
        }
        let ctx_start = p.saturating_sub(20);
        let ctx_end = (p + COL.len() + 40).min(sql.len());
        violations.push(format!("unapproved use: …{}…", &sql[ctx_start..ctx_end]));
    }
    violations
}

#[test]
fn every_sql_string_uses_only_the_closed_json_path_list() {
    // Negative controls for the checker itself.
    for bad in [
        "SELECT payload_json FROM orchestration_v2_projection_threads",
        "payload_json FROM orchestration_v2_projection_threads",
        "SELECT json_extract(payload_json, '$.title') FROM orchestration_v2_projection_threads",
        "SELECT json_extract(payload_json, '$.goal.objective') FROM orchestration_v2_projection_provider_threads",
        "SELECT json_extract(payload_json, '$.text') FROM orchestration_v2_projection_messages",
        "SELECT json_each(payload_json) FROM orchestration_v2_projection_threads",
        "SELECT json_extract(payload_json, '$.nativeThreadRef.nativeId') FROM orchestration_v2_projection_threads",
    ] {
        assert!(
            !json_rule_violations(bad).is_empty(),
            "checker missed: {bad}"
        );
    }
    assert!(
        json_rule_violations(
            "SELECT CASE WHEN json_valid(payload_json) THEN json_extract(payload_json, '$.lineage.parentThreadId') END FROM orchestration_v2_projection_threads"
        )
        .is_empty()
    );
    let literals = string_literals("let a = \"x\"; // \"skip\"\nlet b = r#\"y\"#; let c = '\"';");
    assert_eq!(literals, vec!["x".to_string(), "y".to_string()]);

    // The adapter's unit tests (`#[cfg(test)] mod tests`) build SQL fragments from helper
    // arguments; only the adapter code itself is checked.
    let src = include_str!("../src/t3.rs");
    let src = src.split("\n#[cfg(test)]\nmod tests").next().unwrap();
    assert!(
        src.contains("V2_TURN_USAGE_SQL"),
        "positive control: adapter code scanned"
    );
    let literals = string_literals(src);
    let with_json: Vec<&String> = literals
        .iter()
        .filter(|s| s.contains("payload_json"))
        .collect();
    assert!(
        with_json.len() >= 3,
        "positive control: the three V2 statements were found"
    );
    let mut violations = Vec::new();
    for sql in &literals {
        violations.extend(json_rule_violations(sql));
        for word in FORBIDDEN_IN_SQL {
            if sql.contains(word) {
                violations.push(format!("forbidden name {word:?} in: {sql}"));
            }
        }
        if sql.contains("projection_threads")
            && !sql.contains("orchestration_v2_projection_threads")
            && sql.contains("payload_json")
        {
            violations.push(format!("frozen V1 copy with JSON: {sql}"));
        }
    }
    assert!(violations.is_empty(), "{violations:#?}");
}
