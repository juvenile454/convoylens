//! SYNTHETIC Cline v4 data folder `~/.cline/data`, shared by
//! `privacy_kit_tests`, `sql_access_tests` and `seam_extended_set`. It stays OUTSIDE
//! `extended_set::create_synthetic_extended_set_home`, so the Golden reference is unchanged.
//!
//! Canaries carry the prefix [`CANARY_PREFIX`] (`CANARY_PORT_CLINE_FORBIDDEN_`).

use super::layout;
use convoylens_adapters::ScanEnv;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

// ------------------------------------------------------------------------------------------
// Synthetic canaries (must never reach any output channel)
// ------------------------------------------------------------------------------------------

pub const CANARY_V4_CONTENT: &str = "CANARY_PORT_CLINE_FORBIDDEN_V4_CONTENT_01";
pub const CANARY_V4_THINKING: &str = "CANARY_PORT_CLINE_FORBIDDEN_V4_THINKING_02";
pub const CANARY_V4_SYSTEM: &str = "CANARY_PORT_CLINE_FORBIDDEN_V4_SYSTEM_PROMPT_03";
pub const CANARY_V4_TASKTYPE: &str = "CANARY_PORT_CLINE_FORBIDDEN_V4_TASKTYPE_04";
pub const CANARY_DB_PROMPT: &str = "CANARY_PORT_CLINE_FORBIDDEN_DB_PROMPT_05";
pub const CANARY_DB_TITLE: &str = "CANARY_PORT_CLINE_FORBIDDEN_DB_METADATA_TITLE_06";
pub const CANARY_DB_TRANSCRIPT: &str = "CANARY_PORT_CLINE_FORBIDDEN_DB_TRANSCRIPT_07";
pub const CANARY_DB_SPAWN: &str = "CANARY_PORT_CLINE_FORBIDDEN_DB_SPAWN_QUEUE_08";
pub const CANARY_DB_SCHEDULE: &str = "CANARY_PORT_CLINE_FORBIDDEN_DB_SCHEDULE_09";
pub const CANARY_UI_REQUEST: &str = "CANARY_PORT_CLINE_FORBIDDEN_UI_REQUEST_10";
pub const CANARY_UI_TEXT: &str = "CANARY_PORT_CLINE_FORBIDDEN_UI_TEXT_11";
pub const CANARY_TASK_HISTORY: &str = "CANARY_PORT_CLINE_FORBIDDEN_TASKHISTORY_TASK_12";
pub const CANARY_HISTORY_ITEM: &str = "CANARY_PORT_CLINE_FORBIDDEN_HISTORY_ITEM_TASK_13";
pub const CANARY_COMPLETION: &str = "CANARY_PORT_CLINE_FORBIDDEN_COMPLETION_SUMMARY_14";
pub const CANARY_API_HISTORY: &str = "CANARY_PORT_CLINE_FORBIDDEN_API_HISTORY_15";
pub const CANARY_FILES_IN_CONTEXT: &str = "CANARY_PORT_CLINE_FORBIDDEN_FILES_IN_CONTEXT_16";
pub const CANARY_HOST_NAME: &str = "CANARY_PORT_CLINE_FORBIDDEN_HOST_NAME_17";
pub const CANARY_SECRETS: &str = "CANARY_PORT_CLINE_FORBIDDEN_SECRETS_18";
pub const CANARY_ROO_SETTINGS: &str = "CANARY_PORT_CLINE_FORBIDDEN_ROO_SETTINGS_19";
pub const CANARY_MANIFEST_TITLE: &str = "CANARY_PORT_CLINE_FORBIDDEN_MANIFEST_TITLE_20";
pub const CANARY_COMPACTION: &str = "CANARY_PORT_CLINE_FORBIDDEN_COMPACTION_21";
pub const CANARY_HOOKS: &str = "CANARY_PORT_CLINE_FORBIDDEN_HOOKS_22";
pub const CANARY_ROO_INDEX: &str = "CANARY_PORT_CLINE_FORBIDDEN_ROO_INDEX_23";
pub const CANARY_MCP: &str = "CANARY_PORT_CLINE_FORBIDDEN_MCP_SETTINGS_24";
pub const CANARY_CONTEXT_HISTORY: &str = "CANARY_PORT_CLINE_FORBIDDEN_CONTEXT_HISTORY_25";
pub const CANARY_OTHER_DB: &str = "CANARY_PORT_CLINE_FORBIDDEN_OTHER_DB_26";
pub const CANARY_OVERSIZED: &str = "CANARY_PORT_CLINE_FORBIDDEN_OVERSIZED_27";
pub const CANARY_UNKNOWN_VERSION: &str = "CANARY_PORT_CLINE_FORBIDDEN_UNKNOWN_VERSION_28";
pub const CANARY_PREFIX: &str = "CANARY_PORT_CLINE_FORBIDDEN_";

// ------------------------------------------------------------------------------------------
// Fixture helpers
// ------------------------------------------------------------------------------------------

/// Classic `ui_messages.json`: a chat entry with a canary text and one `api_req_started`
/// whose payload carries a `request` canary.
pub fn ui_messages(ts_s: f64, payload: Value) -> String {
    let mut payload = payload;
    payload["request"] = json!(CANARY_UI_REQUEST);
    json!([
        {"ts": (ts_s - 60.0) * 1000.0, "type": "say", "say": "text", "text": CANARY_UI_TEXT},
        {"ts": ts_s * 1000.0, "type": "say", "say": "api_req_started", "text": payload.to_string()},
    ])
    .to_string()
}

pub fn write_task(tasks_dir: &Path, id: &str, ts_s: f64, payload: Value) -> PathBuf {
    let dir = tasks_dir.join(id);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ui_messages.json");
    fs::write(&path, ui_messages(ts_s, payload)).unwrap();
    path
}

pub fn std_payload() -> Value {
    json!({"tokensIn": 1500, "tokensOut": 350, "cacheWrites": 200, "cacheReads": 1000, "cost": 0.08})
}

/// One Cline v4 assistant message (messages.json v1) with content canaries.
pub fn assistant(id: &str, ts_s: f64, model: &str, metrics: Option<Value>) -> Value {
    let mut m = json!({
        "id": id,
        "role": "assistant",
        "content": [
            {"type": "thinking", "thinking": CANARY_V4_THINKING},
            {"type": "text", "text": CANARY_V4_CONTENT}
        ],
        "ts": ts_s * 1000.0,
        "modelInfo": {"id": model, "provider": "anthropic", "family": "synthetic"}
    });
    if let Some(metrics) = metrics {
        m["metrics"] = metrics;
    }
    m
}

pub fn user(id: &str) -> Value {
    json!({"id": id, "role": "user", "content": [{"type": "text", "text": CANARY_V4_CONTENT}]})
}

/// `<id>.messages.json` text with `messages` BEFORE `sessionId` (field order must not matter),
/// plus `system_prompt` and `taskType` canaries.
pub fn messages_file(session_id: &str, agent: &str, version: u64, messages: &[Value]) -> String {
    format!(
        "{{\"messages\":{},\"system_prompt\":{},\"taskType\":{},\"agent\":\"{agent}\",\
         \"sessionId\":\"{session_id}\",\"updated_at\":\"2026-12-16T12:00:00.000Z\",\"version\":{version}}}",
        Value::Array(messages.to_vec()),
        json!(CANARY_V4_SYSTEM),
        json!(CANARY_V4_TASKTYPE),
    )
}

pub fn write_messages(sessions: &Path, folder: &str, stem: &str, text: &str) -> PathBuf {
    let dir = sessions.join(folder);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{stem}.messages.json"));
    fs::write(&path, text).unwrap();
    path
}

/// The full upstream `sessions` schema plus the two forbidden tables.
pub const SESSIONS_DDL: &str = "CREATE TABLE sessions (
    session_id TEXT PRIMARY KEY, source TEXT NOT NULL, pid INTEGER NOT NULL,
    started_at TEXT NOT NULL, ended_at TEXT, exit_code INTEGER, status TEXT NOT NULL,
    status_lock INTEGER NOT NULL DEFAULT 0, interactive INTEGER NOT NULL, provider TEXT NOT NULL,
    model TEXT NOT NULL, cwd TEXT NOT NULL, workspace_root TEXT NOT NULL, team_name TEXT,
    enable_tools INTEGER NOT NULL, enable_spawn INTEGER NOT NULL, enable_teams INTEGER NOT NULL,
    parent_session_id TEXT, parent_agent_id TEXT, agent_id TEXT, conversation_id TEXT,
    is_subagent INTEGER NOT NULL DEFAULT 0, prompt TEXT, metadata_json TEXT,
    transcript_path TEXT NOT NULL DEFAULT '', hook_path TEXT NOT NULL, messages_path TEXT,
    updated_at TEXT NOT NULL);
  CREATE TABLE subagent_spawn_queue (id INTEGER PRIMARY KEY, task TEXT, system_prompt TEXT);
  CREATE TABLE schedules (id INTEGER PRIMARY KEY, prompt TEXT);";

/// `(session_id, status, started, ended, updated, parent, is_subagent, model)`.
pub type DbSession<'a> = (
    &'a str,
    &'a str,
    &'a str,
    Option<&'a str>,
    &'a str,
    Option<&'a str>,
    i64,
    &'a str,
);

pub fn write_sessions_db(db: &Path, rows: &[DbSession<'_>]) {
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = Connection::open(db).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    conn.execute_batch(SESSIONS_DDL).unwrap();
    for (id, status, started, ended, updated, parent, sub, model) in rows {
        conn.execute(
            "INSERT INTO sessions (session_id, source, pid, started_at, ended_at, status,
               interactive, provider, model, cwd, workspace_root, enable_tools, enable_spawn,
               enable_teams, parent_session_id, is_subagent, prompt, metadata_json,
               transcript_path, hook_path, messages_path, updated_at)
             VALUES (?1, 'cli', 4242, ?2, ?3, ?4, 1, 'anthropic', ?5, '/synthetic/convoylens',
               '/synthetic/convoylens', 1, 1, 0, ?6, ?7, ?8, ?9, ?10, '/synthetic/hooks', NULL, ?11)",
            rusqlite::params![
                id,
                started,
                ended,
                status,
                model,
                parent,
                sub,
                CANARY_DB_PROMPT,
                json!({"title": CANARY_DB_TITLE, "mode": "act"}).to_string(),
                format!("/synthetic/{CANARY_DB_TRANSCRIPT}"),
                updated
            ],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO subagent_spawn_queue (task, system_prompt) VALUES (?1, ?1)",
        [CANARY_DB_SPAWN],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO schedules (prompt) VALUES (?1)",
        [CANARY_DB_SCHEDULE],
    )
    .unwrap();
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    drop(conn);
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(super::kit::sidecar(db, suffix));
    }
}

/// Other Cline databases in the `db` folder (Table 3.4): never opened.
pub fn write_other_dbs(db_dir: &Path) {
    for name in ["cron.db", "connectors.db", "tasks.db", "teams.db"] {
        let conn = Connection::open(db_dir.join(name)).unwrap();
        conn.execute_batch("CREATE TABLE t (v TEXT);").unwrap();
        conn.execute("INSERT INTO t VALUES (?1)", [CANARY_OTHER_DB])
            .unwrap();
    }
}

/// A complete SYNTHETIC Cline v4 data folder `~/.cline/data` (shared fixture):
/// a root session with a subagent file, a session only in the index and
/// a legacy task, plus every forbidden neighbour file.
pub fn create_synthetic_cline_v4_home(env: &ScanEnv, now: f64) {
    let data = layout::cline_data_dir(env);
    let sessions = data.join("sessions");
    // Root session: two turns; `msg-a2` appears twice (the last copy wins, counted once).
    let root_msgs = [
        user("msg-u1"),
        assistant("msg-a1", now - 600.0, "claude-sonnet-4-6", None),
        assistant(
            "msg-a2",
            now - 590.0,
            "claude-sonnet-4-6",
            Some(
                json!({"inputTokens": 999, "outputTokens": 1, "cacheReadTokens": 0, "cacheWriteTokens": 0, "cost": 9.0}),
            ),
        ),
        user("msg-u2"),
        assistant(
            "msg-a2",
            now - 590.0,
            "claude-sonnet-4-6",
            Some(
                json!({"inputTokens": 1000, "outputTokens": 200, "cacheReadTokens": 600, "cacheWriteTokens": 100, "cost": 0.02}),
            ),
        ),
        assistant(
            "msg-a3",
            now - 500.0,
            "claude-sonnet-4-6",
            Some(
                json!({"inputTokens": 2000, "outputTokens": 300, "cacheReadTokens": 1500, "cacheWriteTokens": 0, "reasoningTokenCount": 50, "cost": 0.03}),
            ),
        ),
    ];
    write_messages(
        &sessions,
        "v4-root",
        "v4-root",
        &messages_file("v4-root", "lead", 1, &root_msgs),
    );
    // Subagent file in the root folder: its own session, linked to the root.
    write_messages(
        &sessions,
        "v4-root",
        "agent7",
        &messages_file(
            "v4-root__agent7",
            "subagent",
            1,
            &[assistant(
                "msg-s1",
                now - 550.0,
                "claude-haiku-4-5",
                Some(
                    json!({"inputTokens": 400, "outputTokens": 40, "cacheReadTokens": 100, "cacheWriteTokens": 0, "cost": 0.004}),
                ),
            )],
        ),
    );
    // Forbidden neighbours of a v4 session.
    let root_dir = sessions.join("v4-root");
    fs::write(
        root_dir.join("v4-root.json"),
        json!({"session_id": "v4-root", "metadata": {"title": CANARY_MANIFEST_TITLE}}).to_string(),
    )
    .unwrap();
    fs::write(root_dir.join("v4-root.compaction.json"), CANARY_COMPACTION).unwrap();
    fs::write(root_dir.join("hooks.jsonl"), format!("{CANARY_HOOKS}\n")).unwrap();

    let db_dir = data.join("db");
    write_sessions_db(
        &db_dir.join("sessions.db"),
        &[
            (
                "v4-root",
                "completed",
                "2026-12-16T11:40:00.000Z",
                Some("2026-12-16T11:52:00.000Z"),
                "2026-12-16T11:52:00.000Z",
                None,
                0,
                "claude-sonnet-4-6",
            ),
            (
                "v4-root__agent7",
                "completed",
                "2026-12-16T11:45:00.000Z",
                Some("2026-12-16T11:46:00.000Z"),
                "2026-12-16T11:46:00.000Z",
                Some("v4-root"),
                1,
                "claude-haiku-4-5",
            ),
            (
                "v4-db-only",
                "running",
                "2026-12-16T11:58:00.000Z",
                None,
                "2026-12-16T11:59:00.000Z",
                None,
                0,
                "gpt-5",
            ),
        ],
    );
    write_other_dbs(&db_dir);

    // Legacy task under `~/.cline/data/tasks` and the v3.66+ neighbours.
    let legacy = data.join("tasks");
    write_task(&legacy, "legacy-1", now - 7200.0, std_payload());
    fs::write(
        legacy
            .join("legacy-1")
            .join("api_conversation_history.json"),
        json!([{"role": "user", "content": CANARY_API_HISTORY}]).to_string(),
    )
    .unwrap();
    fs::write(
        legacy.join("legacy-1").join("task_metadata.json"),
        json!({"files_in_context": [{"path": CANARY_FILES_IN_CONTEXT}],
               "environment_history": [{"host_name": CANARY_HOST_NAME}]})
        .to_string(),
    )
    .unwrap();
    fs::write(
        legacy.join("legacy-1").join("context_history.json"),
        CANARY_CONTEXT_HISTORY,
    )
    .unwrap();
    fs::create_dir_all(data.join("state")).unwrap();
    fs::write(
        data.join("state").join("taskHistory.json"),
        json!([{"id": "legacy-1", "task": CANARY_TASK_HISTORY, "tokensIn": 1}]).to_string(),
    )
    .unwrap();
    fs::write(
        data.join("secrets.json"),
        json!({"apiKey": CANARY_SECRETS}).to_string(),
    )
    .unwrap();
    fs::create_dir_all(data.join("settings")).unwrap();
    fs::write(
        data.join("settings").join("cline_mcp_settings.json"),
        CANARY_MCP,
    )
    .unwrap();
}
