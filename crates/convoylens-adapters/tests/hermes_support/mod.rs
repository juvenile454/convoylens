//! SYNTHETIC Hermes fixtures shared by `hermes_portability.rs` and `hermes_sql_access.rs`.
//!
//! The `sessions` table follows the column names of the upstream schema (version 35)
//! closely enough for the adapter, including every column the
//! adapter must never read; those carry canaries. Nothing here is real agent data.
#![allow(dead_code)]

use rusqlite::{Connection, params};
use std::path::Path;

pub const NOW: f64 = 1_796_918_400.0;

/// `sessions` columns the adapter must never read (AGENTS.md plus the source
/// package list of content columns).
pub const FORBIDDEN_SESSION_COLUMNS: &[&str] = &[
    "user_id",
    "session_key",
    "chat_id",
    "chat_type",
    "thread_id",
    "display_name",
    "origin_json",
    "system_prompt",
    "system_prompt_hash",
    "title_source",
    "last_activity_description",
    "last_activity_provenance",
    "tool_names",
    "handoff_error",
    "compression_failure_error",
    "billing_base_url",
    "prompt_cache_clock",
];

/// Canary written into forbidden column `column`.
pub fn canary(column: &str) -> String {
    format!(
        "CANARY_PORT_HERMES_FORBIDDEN_{}",
        column.to_ascii_uppercase()
    )
}

/// Every canary the fixtures plant in forbidden places (columns and tables).
pub fn all_canaries() -> Vec<String> {
    let mut out: Vec<String> = FORBIDDEN_SESSION_COLUMNS
        .iter()
        .map(|c| canary(c))
        .collect();
    out.extend(
        [
            "messages_content",
            "messages_fts_content",
            "system_prompts_prompt",
            "async_event",
            "async_result",
            "async_task",
            "subagent_record",
            "gateway_entry",
            "worker_result",
        ]
        .map(canary),
    );
    out
}

/// One synthetic Hermes session row. `None` becomes SQL `NULL`.
#[derive(Clone)]
pub struct Sess {
    pub id: &'static str,
    pub model: &'static str,
    pub parent: Option<&'static str>,
    pub last_activity: f64,
    pub ended: Option<f64>,
    pub input: Option<i64>,
    pub output: Option<i64>,
    pub cache_read: Option<i64>,
    pub cache_write: Option<i64>,
    pub reasoning: Option<i64>,
}

impl Sess {
    /// A finished session with plain counters (input 1000, output 200, no cache).
    pub fn new(id: &'static str, model: &'static str) -> Self {
        Self {
            id,
            model,
            parent: None,
            last_activity: NOW - 3600.0,
            ended: Some(NOW - 3600.0),
            input: Some(1000),
            output: Some(200),
            cache_read: Some(0),
            cache_write: Some(0),
            reasoning: Some(0),
        }
    }
}

/// Create a synthetic `state.db` (rollback-journal mode) with `rows`, content tables carrying
/// canaries, and an active delegation / turn lease / model usage so every reader path runs.
pub fn create_state_db(path: &Path, rows: &[Sess]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    let forbidden_columns: String = FORBIDDEN_SESSION_COLUMNS
        .iter()
        .map(|c| format!("{c} TEXT"))
        .collect::<Vec<_>>()
        .join(", ");
    conn.execute_batch(&format!(
        "CREATE TABLE sessions (
            id TEXT PRIMARY KEY, source TEXT NOT NULL, model TEXT, model_config TEXT,
            parent_session_id TEXT, started_at REAL NOT NULL, ended_at REAL, end_reason TEXT,
            message_count INTEGER DEFAULT 0, tool_call_count INTEGER DEFAULT 0,
            input_tokens INTEGER DEFAULT 0, output_tokens INTEGER DEFAULT 0,
            cache_read_tokens INTEGER DEFAULT 0, cache_write_tokens INTEGER DEFAULT 0,
            reasoning_tokens INTEGER DEFAULT 0, cwd TEXT, git_branch TEXT, git_repo_root TEXT,
            estimated_cost_usd REAL, actual_cost_usd REAL, cost_status TEXT, title TEXT,
            last_activity_at REAL, api_call_count INTEGER DEFAULT 0, {forbidden_columns}
        );
        CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, role TEXT, content TEXT,
            tool_calls TEXT, reasoning TEXT, token_count INTEGER);
        CREATE TABLE messages_fts (rowid INTEGER PRIMARY KEY, content TEXT);
        CREATE TABLE system_prompts (hash TEXT PRIMARY KEY, prompt TEXT);
        CREATE TABLE session_turn_leases (conversation_id TEXT, expires_at REAL);
        CREATE TABLE session_model_usage (
            session_id TEXT, model TEXT, task TEXT NOT NULL DEFAULT '', api_call_count INTEGER,
            input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER,
            cache_write_tokens INTEGER, reasoning_tokens INTEGER, actual_cost_usd REAL,
            estimated_cost_usd REAL, cost_status TEXT, first_seen REAL, last_seen REAL
        );
        CREATE TABLE async_delegations (id TEXT, parent_session_id TEXT, state TEXT,
            owner_pid INTEGER, event_json TEXT, result_json TEXT, task_json TEXT);
        CREATE TABLE resumable_subagents (id TEXT, record_json TEXT);
        CREATE TABLE gateway_routing (id TEXT, entry_json TEXT);
        CREATE TABLE worker_receipts (id TEXT, result_json TEXT);"
    ))
    .unwrap();

    for row in rows {
        let mut values: Vec<rusqlite::types::Value> = vec![
            row.id.to_string().into(),
            row.model.to_string().into(),
            row.parent.map(str::to_string).into(),
            (row.last_activity - 600.0).into(),
            row.ended.into(),
            row.last_activity.into(),
            row.input.into(),
            row.output.into(),
            row.cache_read.into(),
            row.cache_write.into(),
            row.reasoning.into(),
            format!("Synthetic title {}", row.id).into(),
        ];
        values.extend(
            FORBIDDEN_SESSION_COLUMNS
                .iter()
                .map(|c| rusqlite::types::Value::Text(canary(c))),
        );
        let placeholders = (13..13 + FORBIDDEN_SESSION_COLUMNS.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        conn.execute(
            &format!(
                "INSERT INTO sessions (id, source, model, parent_session_id, started_at, \
                 ended_at, last_activity_at, input_tokens, output_tokens, cache_read_tokens, \
                 cache_write_tokens, reasoning_tokens, title, {cols}) \
                 VALUES (?1, 'cli', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, {placeholders})",
                cols = FORBIDDEN_SESSION_COLUMNS.join(", "),
            ),
            rusqlite::params_from_iter(values),
        )
        .unwrap();
    }

    let first = rows.first().map_or("none", |r| r.id);
    conn.execute(
        "INSERT INTO messages VALUES (1, ?1, 'user', ?2, ?2, ?2, 5)",
        params![first, canary("messages_content")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages_fts VALUES (1, ?1)",
        params![canary("messages_fts_content")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO system_prompts VALUES ('h', ?1)",
        params![canary("system_prompts_prompt")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO session_turn_leases VALUES (?1, ?2)",
        params![first, NOW + 600.0],
    )
    .unwrap();
    // A running delegation without a process id: it reads `async_delegations` but proves no
    // liveness (the owner PID is unknown).
    conn.execute(
        "INSERT INTO async_delegations VALUES ('d1', ?1, 'running', NULL, ?2, ?3, ?4)",
        params![
            first,
            canary("async_event"),
            canary("async_result"),
            canary("async_task")
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO resumable_subagents VALUES ('r1', ?1)",
        params![canary("subagent_record")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO gateway_routing VALUES ('g1', ?1)",
        params![canary("gateway_entry")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO worker_receipts VALUES ('w1', ?1)",
        params![canary("worker_result")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO session_model_usage VALUES (?1, ?2, '', 2, 100, 20, 10, 5, 3, 0.5, NULL, \
         'actual', ?3, ?3)",
        params![first, rows.first().map_or("m", |r| r.model), NOW - 100.0],
    )
    .unwrap();
}

/// A `state.db` whose `sessions` table has no rows.
pub fn create_empty_state_db(path: &Path) {
    create_state_db(path, &[]);
}

/// A valid SQLite database without a `sessions` table.
pub fn create_foreign_db(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("CREATE TABLE unrelated (a TEXT); INSERT INTO unrelated VALUES ('x');")
        .unwrap();
}

/// A `sessions` table without an `id` column.
pub fn create_db_without_id_column(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("CREATE TABLE sessions (name TEXT); INSERT INTO sessions VALUES ('x');")
        .unwrap();
}
