//! Non-access proof for T3 Code: an SQLite authorizer records every
//! table/column the T3 adapter reads from `statev2.sqlite` and `state.sqlite`. The JSON
//! column `payload_json` may only be read from the three V2 projection tables of the closed
//! path list; message, item, event, request, context, node, attempt, checkpoint, subagent and
//! auth tables and the frozen V1 thread copy inside `statev2.sqlite` are never read.
//!
//! Exactly one `#[test]` in its own binary, because the access log is process-global. All
//! fixtures are SYNTHETIC.

use convoylens_adapters::AdapterRegistry;
use convoylens_adapters::admit::{open_sqlite_readonly, sql_access_log};
use convoylens_adapters::locations::ScanEnv;
use convoylens_adapters::t3::T3Adapter;
use rusqlite::Connection;
use std::path::Path;

const NOW: f64 = 1_796_918_400.0;

/// Tables whose `payload_json` the adapter may read (via `json_extract`/`json_type`).
const JSON_TABLES: [&str; 3] = [
    "orchestration_v2_projection_threads",
    "orchestration_v2_projection_provider_threads",
    "orchestration_v2_projection_provider_turns",
];

/// Table-name fragments that must never be read in either T3 database.
const DENIED_TABLE_PARTS: [&str; 13] = [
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
    "auth",
    "message_search",
    "orchestration_events",
];

/// Columns that must never be read anywhere (content or error text).
const DENIED_COLUMNS: [&str; 6] = [
    "text",
    "search_text",
    "last_error",
    "scripts_json",
    "credential",
    "context_json",
];

const V1_TABLES: &str = "
CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT NOT NULL,
  workspace_root TEXT NOT NULL, scripts_json TEXT NOT NULL, created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL);
CREATE TABLE projection_threads (thread_id TEXT PRIMARY KEY, project_id TEXT NOT NULL,
  title TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, deleted_at TEXT,
  model_selection_json TEXT, archived_at TEXT, latest_user_message_at TEXT);
CREATE TABLE projection_thread_sessions (thread_id TEXT PRIMARY KEY, status TEXT NOT NULL,
  provider_name TEXT, active_turn_id TEXT, last_error TEXT, updated_at TEXT NOT NULL,
  provider_instance_id TEXT);
CREATE TABLE projection_turns (thread_id TEXT NOT NULL, turn_id TEXT, state TEXT NOT NULL,
  requested_at TEXT NOT NULL, started_at TEXT, completed_at TEXT);
CREATE TABLE provider_session_runtime (thread_id TEXT PRIMARY KEY, provider_name TEXT NOT NULL,
  status TEXT NOT NULL, last_seen_at TEXT NOT NULL, resume_cursor_json TEXT,
  runtime_payload_json TEXT);
CREATE TABLE projection_thread_messages (message_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL,
  text TEXT NOT NULL, context_json TEXT);
CREATE TABLE projection_thread_activities (activity_id TEXT PRIMARY KEY, thread_id TEXT,
  summary TEXT, payload_json TEXT);
CREATE TABLE orchestration_events (sequence INTEGER PRIMARY KEY, payload_json TEXT);
CREATE TABLE auth_pairing_links (id TEXT PRIMARY KEY, credential TEXT NOT NULL);
";

const V1_ROWS: &str = "
INSERT INTO projection_projects VALUES ('p1', 'synthetic', '/synthetic/project', '[\"SYNTHETIC script\"]',
  '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
INSERT INTO projection_threads VALUES ('t-1', 'p1', 'Synthetic thread', '2026-12-01T00:00:00.000Z',
  '2026-12-02T00:00:00.000Z', NULL,
  '{\"model\":\"gpt-synthetic\",\"options\":[{\"id\":\"reasoningEffort\",\"value\":\"high\"}]}', NULL, NULL);
INSERT INTO projection_thread_sessions VALUES ('t-1', 'stopped', 'codex', NULL, 'SYNTHETIC error',
  '2026-12-02T00:00:00.000Z', 'codex');
INSERT INTO projection_turns VALUES ('t-1', 'turn-1', 'completed', '2026-12-02T00:00:00.000Z', NULL, NULL);
INSERT INTO provider_session_runtime VALUES ('t-1', 'codex', 'stopped', '2026-12-02T00:00:00.000Z',
  '{\"threadId\":\"cx-1\"}', '{\"model\":\"gpt-synthetic\",\"secret\":\"SYNTHETIC\"}');
INSERT INTO projection_thread_messages VALUES ('m1', 't-1', 'SYNTHETIC message', NULL);
INSERT INTO projection_thread_activities VALUES ('a1', 't-1', 'SYNTHETIC', '{}');
INSERT INTO orchestration_events VALUES (1, '{}');
INSERT INTO auth_pairing_links VALUES ('l1', 'SYNTHETIC credential');
";

const V2_TABLES: &str = "
CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL, title TEXT NOT NULL, default_provider TEXT NOT NULL,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, archived_at TEXT, deleted_at TEXT,
  payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_runs (run_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL,
  ordinal INTEGER NOT NULL, status TEXT NOT NULL, requested_at TEXT NOT NULL, completed_at TEXT,
  payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT PRIMARY KEY,
  thread_id TEXT, status TEXT NOT NULL, updated_at TEXT NOT NULL, payload_json TEXT NOT NULL,
  driver TEXT);
CREATE TABLE orchestration_v2_projection_provider_turns (provider_turn_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, status TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_legacy_imports (thread_id TEXT PRIMARY KEY,
  source_updated_at TEXT NOT NULL, shell_imported_at TEXT NOT NULL, last_error TEXT);
CREATE TABLE orchestration_v2_projection_messages (message_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, payload_json TEXT NOT NULL, search_text TEXT);
CREATE TABLE orchestration_v2_projection_turn_items (turn_item_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_events (sequence INTEGER PRIMARY KEY, thread_id TEXT NOT NULL,
  payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_runtime_requests (runtime_request_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_context_handoffs (id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_nodes (node_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL,
  payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_run_attempts (attempt_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_checkpoints (checkpoint_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_subagents (subagent_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE TABLE auth_sessions (session_id TEXT PRIMARY KEY, client_user_agent TEXT);
";

const V2_ROWS: &str = "
INSERT INTO orchestration_v2_projection_threads VALUES ('t-1', 'p1', 'Synthetic thread', 'codex',
  '2026-12-01T00:00:00.000Z', '2026-12-03T00:00:00.000Z', NULL, NULL,
  '{\"title\":\"SYNTHETIC\",\"modelSelection\":{\"model\":\"gpt-synthetic\",\"options\":{\"reasoningEffort\":\"high\"}}}');
INSERT INTO orchestration_v2_projection_threads VALUES ('t-2', 'p1', 'Synthetic V2 thread', 'claudeAgent',
  '2026-12-03T00:00:00.000Z', '2026-12-04T00:00:00.000Z', NULL, NULL,
  '{\"modelSelection\":{\"model\":\"claude-synthetic\",\"options\":[{\"id\":\"effort\",\"value\":\"max\"}]},\"lineage\":{\"parentThreadId\":\"t-1\"}}');
INSERT INTO orchestration_v2_legacy_imports VALUES ('t-1', '2026-12-02T00:00:00.000Z', '2026-12-03T00:00:00.000Z', NULL);
INSERT INTO orchestration_v2_projection_runs VALUES ('r-1', 't-2', 1, 'completed', '2026-12-04T00:00:00.000Z', NULL, '{\"output\":{\"value\":\"SYNTHETIC\"}}');
INSERT INTO orchestration_v2_projection_provider_threads VALUES ('pt-1', 't-2', 'idle', '2026-12-04T00:00:00.000Z',
  '{\"nativeThreadRef\":{\"driver\":\"claudeAgent\",\"nativeId\":\"cl-1\",\"strength\":\"strong\"},\"goal\":{\"objective\":\"SYNTHETIC\"}}', 'claudeAgent');
INSERT INTO orchestration_v2_projection_provider_turns VALUES ('pturn-1', 't-2', 'completed',
  '{\"turnTokenUsage\":{\"usageStatus\":\"complete\",\"inputTokens\":10,\"outputTokens\":5}}');
INSERT INTO orchestration_v2_projection_messages VALUES ('m1', 't-2', '{\"text\":\"SYNTHETIC\"}', 'SYNTHETIC');
INSERT INTO orchestration_v2_projection_turn_items VALUES ('i1', 't-2', '{}');
INSERT INTO orchestration_v2_events VALUES (1, 't-2', '{}');
INSERT INTO orchestration_v2_projection_runtime_requests VALUES ('q1', 't-2', '{}');
INSERT INTO orchestration_v2_projection_context_handoffs VALUES ('h1', 't-2', '{}');
INSERT INTO orchestration_v2_projection_nodes VALUES ('n1', 't-2', '{}');
INSERT INTO orchestration_v2_projection_run_attempts VALUES ('a1', 't-2', '{}');
INSERT INTO orchestration_v2_projection_checkpoints VALUES ('c1', 't-2', '{}');
INSERT INTO orchestration_v2_projection_subagents VALUES ('s1', 't-2', '{}');
INSERT INTO auth_sessions VALUES ('as1', 'SYNTHETIC agent');
";

fn create(db: &Path, sql: &[&str]) {
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = Connection::open(db).unwrap();
    for s in sql {
        conn.execute_batch(s).unwrap();
    }
}

fn violation(db: &str, table: &str, column: &str) -> Option<String> {
    let t3_db = db == "statev2.sqlite" || db == "state.sqlite";
    if !t3_db {
        return None;
    }
    let reason = if DENIED_TABLE_PARTS.iter().any(|p| table.contains(p)) {
        "denied table"
    } else if DENIED_COLUMNS.contains(&column) {
        "denied column"
    } else if column == "payload_json" && !JSON_TABLES.contains(&table) {
        "JSON column outside the closed table list"
    } else if db == "statev2.sqlite" && table == "projection_threads" {
        "frozen V1 thread copy inside statev2.sqlite"
    } else {
        return None;
    };
    Some(format!("{reason}: {db} {table}.{column}"))
}

#[test]
fn t3_reads_json_only_from_the_closed_table_list_and_never_content_tables() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let v2 = home.join(".t3").join("userdata").join("statev2.sqlite");
    // statev2.sqlite keeps the copied V1 tables.
    create(&v2, &[V1_TABLES, V1_ROWS, V2_TABLES, V2_ROWS]);
    // A second location (T3CODE_HOME) with a V1-only store, so the V1 reader runs too.
    let base = dir.path().join("t3-v1");
    let v1 = base.join("userdata").join("state.sqlite");
    create(&v1, &[V1_TABLES, V1_ROWS]);

    // Negative control: the log records a deliberately forbidden read, and the rule flags it.
    sql_access_log::start();
    let root = v2.parent().unwrap();
    let conn = open_sqlite_readonly(root, &v2).unwrap();
    let _: i64 = conn
        .query_row(
            "SELECT COUNT(payload_json) FROM orchestration_v2_projection_messages",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let _: i64 = conn
        .query_row("SELECT COUNT(title) FROM projection_threads", [], |r| {
            r.get(0)
        })
        .unwrap();
    drop(conn);
    let control = sql_access_log::stop();
    for table in ["orchestration_v2_projection_messages", "projection_threads"] {
        assert!(
            control
                .iter()
                .any(|r| r.table == table && violation(&r.db_file, &r.table, &r.column).is_some()),
            "control read of {table} must be recorded and flagged: {control:?}"
        );
    }

    // Real run: cold, no cache, T3 adapter only.
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(T3Adapter));
    let env = ScanEnv::isolated(&home).with_var("T3CODE_HOME", base.as_os_str());
    sql_access_log::start();
    let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
    let reads = sql_access_log::stop();

    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert!(
        snap.sessions.len() >= 2,
        "positive control: both stores read"
    );
    for (db, table, column) in [
        ("statev2.sqlite", JSON_TABLES[0], "payload_json"),
        ("statev2.sqlite", JSON_TABLES[1], "payload_json"),
        ("statev2.sqlite", JSON_TABLES[2], "payload_json"),
        (
            "statev2.sqlite",
            "provider_session_runtime",
            "resume_cursor_json",
        ),
        ("state.sqlite", "projection_threads", "model_selection_json"),
        (
            "state.sqlite",
            "provider_session_runtime",
            "runtime_payload_json",
        ),
    ] {
        assert!(
            reads
                .iter()
                .any(|r| r.db_file == db && r.table == table && r.column == column),
            "positive control: no read of {db} {table}.{column} recorded: {reads:#?}"
        );
    }
    let mut violations: Vec<String> = reads
        .iter()
        .filter_map(|r| violation(&r.db_file, &r.table, &r.column))
        .collect();
    // The frozen V1 link of an imported thread needs only the resume cursor.
    violations.extend(
        reads
            .iter()
            .filter(|r| r.db_file == "statev2.sqlite" && r.column == "runtime_payload_json")
            .map(|r| format!("runtime payload read inside statev2.sqlite: {}", r.table)),
    );
    assert!(violations.is_empty(), "{violations:#?}");
}
