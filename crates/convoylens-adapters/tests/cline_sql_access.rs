//! Cline v4 non-access proof: an SQLite authorizer (test feature
//! `sql-access-log`) records every table/column read through `open_sqlite_readonly`.
//!
//! From `db/sessions.db` only the allowlisted columns of `sessions` are read; `prompt`,
//! `metadata_json`, `transcript_path`, `hook_path`, `messages_path`, `pid`, the tables
//! `subagent_spawn_queue` and `schedules`, and the other Cline databases (`cron.db`,
//! `connectors.db`, `tasks.db`, `teams.db`) are never touched.
//!
//! A single test in its own binary, because the access log is process-global. All fixtures are
//! SYNTHETIC.

mod common;

use common::layout;
use convoylens_adapters::admit::{open_sqlite_readonly, sql_access_log};
use convoylens_adapters::cline::{ClineAdapter, SESSIONS_DB_COLUMNS};
use convoylens_adapters::{AdapterRegistry, ScanEnv};
use rusqlite::Connection;
use std::path::Path;

const NOW: f64 = 1_796_918_400.0;

/// Columns of `sessions` that hold prompts, titles, paths or process data (Table 3.4).
const DENIED_COLUMNS: [&str; 6] = [
    "prompt",
    "metadata_json",
    "transcript_path",
    "hook_path",
    "messages_path",
    "pid",
];
const DENIED_TABLES: [&str; 2] = ["subagent_spawn_queue", "schedules"];
const NEVER_OPENED: [&str; 4] = ["cron.db", "connectors.db", "tasks.db", "teams.db"];

fn sessions_db(path: &Path) {
    let conn = Connection::open(path).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    conn.execute_batch(
        "CREATE TABLE sessions (
            session_id TEXT PRIMARY KEY, source TEXT NOT NULL, pid INTEGER NOT NULL,
            started_at TEXT NOT NULL, ended_at TEXT, exit_code INTEGER, status TEXT NOT NULL,
            status_lock INTEGER NOT NULL DEFAULT 0, interactive INTEGER NOT NULL,
            provider TEXT NOT NULL, model TEXT NOT NULL, cwd TEXT NOT NULL,
            workspace_root TEXT NOT NULL, team_name TEXT, enable_tools INTEGER NOT NULL,
            enable_spawn INTEGER NOT NULL, enable_teams INTEGER NOT NULL,
            parent_session_id TEXT, parent_agent_id TEXT, agent_id TEXT, conversation_id TEXT,
            is_subagent INTEGER NOT NULL DEFAULT 0, prompt TEXT, metadata_json TEXT,
            transcript_path TEXT NOT NULL DEFAULT '', hook_path TEXT NOT NULL,
            messages_path TEXT, updated_at TEXT NOT NULL);
         CREATE TABLE subagent_spawn_queue (id INTEGER PRIMARY KEY, task TEXT, system_prompt TEXT);
         CREATE TABLE schedules (id INTEGER PRIMARY KEY, prompt TEXT);
         INSERT INTO sessions (session_id, source, pid, started_at, status, interactive, provider,
           model, cwd, workspace_root, enable_tools, enable_spawn, enable_teams, prompt,
           metadata_json, transcript_path, hook_path, messages_path, updated_at)
         VALUES ('sql-1', 'cli', 1, '2026-12-16T11:00:00Z', 'completed', 1, 'anthropic',
           'claude-sonnet-4-6', '/synthetic', '/synthetic', 1, 1, 0,
           'CANARY_PORT_CLINE_SQL_PROMPT_01', '{\"title\":\"CANARY_PORT_CLINE_SQL_TITLE_02\"}',
           '/synthetic/t', '/synthetic/h', '/synthetic/m', '2026-12-16T11:05:00Z');
         INSERT INTO subagent_spawn_queue (task) VALUES ('CANARY_PORT_CLINE_SQL_TASK_03');
         INSERT INTO schedules (prompt) VALUES ('CANARY_PORT_CLINE_SQL_SCHEDULE_04');",
    )
    .unwrap();
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
}

#[test]
fn cline_reads_only_allowlisted_sessions_columns_and_no_other_database() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let env = ScanEnv::isolated(&home);
    let db_dir = layout::cline_data_dir(&env).join("db");
    std::fs::create_dir_all(&db_dir).unwrap();
    sessions_db(&db_dir.join("sessions.db"));
    for name in NEVER_OPENED {
        let conn = Connection::open(db_dir.join(name)).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (session_id TEXT, prompt TEXT);
             INSERT INTO sessions VALUES ('other', 'CANARY_PORT_CLINE_SQL_OTHER_05');",
        )
        .unwrap();
    }

    // Negative control: the log sees deliberately forbidden reads.
    sql_access_log::start();
    let conn = open_sqlite_readonly(&db_dir, &db_dir.join("sessions.db")).unwrap();
    for column in DENIED_COLUMNS {
        let _: i64 = conn
            .query_row(&format!("SELECT COUNT({column}) FROM sessions"), [], |r| {
                r.get(0)
            })
            .unwrap();
    }
    for table in DENIED_TABLES {
        let _: i64 = conn
            .query_row(&format!("SELECT COUNT(id) FROM {table}"), [], |r| r.get(0))
            .unwrap();
    }
    drop(conn);
    let conn = open_sqlite_readonly(&db_dir, &db_dir.join("cron.db")).unwrap();
    let _: i64 = conn
        .query_row("SELECT COUNT(prompt) FROM sessions", [], |r| r.get(0))
        .unwrap();
    drop(conn);
    let control = sql_access_log::stop();
    for column in DENIED_COLUMNS {
        assert!(
            control
                .iter()
                .any(|r| r.db_file == "sessions.db" && r.table == "sessions" && r.column == column),
            "access log must record the control read of {column}: {control:?}"
        );
    }
    for table in DENIED_TABLES {
        assert!(
            control
                .iter()
                .any(|r| r.db_file == "sessions.db" && r.table == table),
            "access log must record the control read of {table}"
        );
    }
    assert!(control.iter().any(|r| r.db_file == "cron.db"));

    // Real run: cold scan without cache, Cline only.
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(ClineAdapter));
    sql_access_log::start();
    let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
    let reads = sql_access_log::stop();
    let refused = sql_access_log::denied();

    assert!(
        snap.sessions.iter().any(|s| s.id == "cline:default:sql-1"),
        "positive control: {:?}",
        snap.sessions
    );
    assert!(
        reads.iter().any(|r| r.db_file == "sessions.db"
            && r.table == "sessions"
            && r.column == "session_id"),
        "positive control: {reads:?}"
    );
    assert!(refused.is_empty(), "{refused:?}");
    for r in &reads {
        assert_eq!(r.db_file, "sessions.db", "other database opened: {r:?}");
        match r.table.as_str() {
            "sqlite_master" => {}
            "sessions" => assert!(
                SESSIONS_DB_COLUMNS.contains(&r.column.as_str())
                    && !DENIED_COLUMNS.contains(&r.column.as_str()),
                "column outside the allowlist: {r:?}"
            ),
            _ => panic!("table outside the allowlist: {r:?}"),
        }
    }
    let json = serde_json::to_string(&snap).unwrap();
    assert!(
        !json.contains("CANARY_PORT_CLINE_SQL_"),
        "canary in snapshot"
    );
}
