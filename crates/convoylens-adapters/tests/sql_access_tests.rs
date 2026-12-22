//! Non-access proof: an SQLite authorizer (test feature `sql-access-log`) records
//! every table/column read, and no adapter may read a denied table or column. A single test in
//! its own binary, because the access log is process-global. All fixtures are SYNTHETIC.

mod common;

use common::{cline_v4, core_set, extended_set, extended_set_extra, layout};
use convoylens_adapters::admit::{open_sqlite_readonly, sql_access_log};
use convoylens_adapters::{AdapterRegistry, ScanEnv};

const NOW: f64 = 1_796_918_400.0;

/// (database file, denied table — `*` = any, denied column — `*` = any). Database files and
/// tables ending in `*` match by prefix (`opencode*` = `opencode.db` and every channel database
/// such as `opencode-local.db`).
const DENIED: &[(&str, &str, &str)] = &[
    // Hermes: message tables and identity/prompt columns.
    ("state.db", "messages*", "*"),
    ("state.db", "*", "system_prompt"),
    ("state.db", "*", "display_name"),
    ("state.db", "*", "last_activity_description"),
    ("state.db", "*", "origin_json"),
    ("state.db", "*", "chat_id"),
    ("state.db", "*", "user_id"),
    // Codex: prompt-derived thread columns.
    ("state_5.sqlite", "threads", "title"),
    ("state_5.sqlite", "threads", "first_user_message"),
    ("state_5.sqlite", "threads", "preview"),
    // T3 Code: message/activity payloads and auth tables. (`provider_session_runtime` JSON
    // columns are read on purpose through typed allowlist structs: model and resume IDs only;
    // the content canary tests cover them.)
    ("state.sqlite", "projection_messages", "*"),
    ("state.sqlite", "auth*", "*"),
    ("state.sqlite", "*", "payload"),
    // OpenCode: message parts (file contents, tool output).
    ("opencode*", "part", "*"),
    // OpenCode 2.x: message parts, inbox payloads, assets, credentials, key-value store,
    // prompt-bearing `session_v2` columns.
    ("opencode*", "session_part", "*"),
    ("opencode*", "session_inbox", "*"),
    ("opencode*", "session_asset", "*"),
    ("opencode*", "account", "*"),
    ("opencode*", "credential", "*"),
    ("opencode*", "env_secret", "*"),
    ("opencode*", "kv", "*"),
    ("opencode*", "event", "*"),
    ("opencode*", "session_v2", "summary_diffs"),
    ("opencode*", "session_v2", "permission"),
    ("opencode*", "session_v2", "share_url"),
    ("opencode*", "session_v2", "revert"),
    // Cursor: conversation bubbles live in `cursorDiskKV` (`bubbleId:*` key ranges). Which
    // `ItemTable` keys are queried cannot be seen by the authorizer (it reports tables and
    // columns only); `admission_tests::cursor_queries_only_allowlisted_item_table_keys` checks
    // that statically.
    ("state.vscdb", "cursorDiskKV", "*"),
    // `composerHeaders` columns outside the header allowlist.
    ("state.vscdb", "composerHeaders", "recency"),
    ("state.vscdb", "composerHeaders", "checkpointAt"),
    ("state.vscdb", "composerHeaders", "subagentTypeName"),
    // Antigravity: previews, raw summaries, full-text index, step payloads.
    ("conversation_summaries.db", "*", "preview"),
    ("conversation_summaries.db", "*", "raw_summary"),
    ("conversation_summaries.db", "conversations_fts*", "*"),
    // Battle/group bookkeeping, parent graph and search schema tables.
    ("conversation_summaries.db", "*", "battle_id"),
    ("conversation_summaries.db", "*", "winning_conversation_id"),
    ("conversation_summaries.db", "*", "group_id"),
    ("conversation_summaries.db", "conversation_parents", "*"),
    ("conversation_summaries.db", "search_schema_version", "*"),
    ("agy-conv-1.db", "steps", "*"),
    ("agy-conv-1.db", "executor_metadata", "*"),
    ("agy-conv-1.db", "parent_references", "*"),
    ("agy-conv-1.db", "trajectory_meta", "*"),
    ("agy-conv-1.db", "trajectory_metadata_blob", "*"),
    ("agy-conv-1.db", "battle_mode_infos", "*"),
    // Cline v4: prompt/title/path/process columns, spawn queue and schedules, other
    // databases. (`state.db` of Hermes also has a `sessions` table; the file name separates them.)
    ("sessions.db", "sessions", "prompt"),
    ("sessions.db", "sessions", "metadata_json"),
    ("sessions.db", "sessions", "transcript_path"),
    ("sessions.db", "sessions", "hook_path"),
    ("sessions.db", "sessions", "messages_path"),
    ("sessions.db", "sessions", "pid"),
    ("sessions.db", "subagent_spawn_queue", "*"),
    ("sessions.db", "schedules", "*"),
    ("cron.db", "*", "*"),
    ("connectors.db", "*", "*"),
    ("tasks.db", "*", "*"),
    ("teams.db", "*", "*"),
];

fn matches(pattern: &str, value: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => value.starts_with(prefix),
        None => pattern == value,
    }
}

fn denied(db: &str, table: &str, column: &str) -> bool {
    DENIED
        .iter()
        .any(|(d, t, c)| matches(d, db) && matches(t, table) && matches(c, column))
}

#[test]
fn adapters_never_read_denied_sqlite_tables_or_columns() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    core_set::create_synthetic_core_set_home(&home, NOW);
    extended_set::create_synthetic_extended_set_home(&home, NOW);
    // Extended-set databases outside the Golden fixture, so the OpenCode 2.x, Cursor ≥ 3 and Cline v4
    // entries bite.
    let env = layout::host_env(&home);
    extended_set_extra::create_opencode_v2_store(&env, NOW);
    extended_set_extra::create_cursor_global_db(&env, NOW);
    cline_v4::create_synthetic_cline_v4_home(&env, NOW);

    // Negative control: the log sees a deliberately forbidden read.
    sql_access_log::start();
    let hermes = home.join(".hermes");
    let conn = open_sqlite_readonly(&hermes, &hermes.join("state.db")).unwrap();
    let _: i64 = conn
        .query_row("SELECT COUNT(content) FROM messages", [], |r| r.get(0))
        .unwrap();
    drop(conn);
    let cursor_ws = layout::cursor_user_dir(&layout::host_env(&home))
        .join("workspaceStorage")
        .join("ws-1");
    let conn = open_sqlite_readonly(&cursor_ws, &cursor_ws.join("state.vscdb")).unwrap();
    let _: i64 = conn
        .query_row("SELECT COUNT(value) FROM cursorDiskKV", [], |r| r.get(0))
        .unwrap();
    drop(conn);
    // The prefix database pattern and the Cline v4 entries match real reads.
    let oc_db = extended_set_extra::opencode_v2_db(&env);
    let oc_root = oc_db.parent().unwrap();
    let conn = open_sqlite_readonly(oc_root, &oc_db).unwrap();
    let _: i64 = conn
        .query_row("SELECT COUNT(data) FROM session_part", [], |r| r.get(0))
        .unwrap();
    drop(conn);
    let cline_db_dir = layout::cline_data_dir(&env).join("db");
    let conn = open_sqlite_readonly(&cline_db_dir, &cline_db_dir.join("sessions.db")).unwrap();
    let _: i64 = conn
        .query_row("SELECT COUNT(prompt) FROM sessions", [], |r| r.get(0))
        .unwrap();
    drop(conn);
    let control = sql_access_log::stop();
    for (db, table) in [
        ("state.db", "messages"),
        ("state.vscdb", "cursorDiskKV"),
        ("opencode-local.db", "session_part"),
        ("sessions.db", "sessions"),
    ] {
        assert!(
            control.iter().any(|r| r.db_file == db
                && r.table == table
                && denied(&r.db_file, &r.table, &r.column)),
            "access log must record the forbidden control read of {table}: {control:?}"
        );
    }

    // Real run: cold scan without cache, so every SQLite reader runs.
    sql_access_log::start();
    let snap = AdapterRegistry::all().collect_snapshot_with_env(
        &ScanEnv::isolated(&home),
        Some(NOW),
        None,
    );
    let reads = sql_access_log::stop();
    assert!(
        snap.sessions.len() > 20,
        "positive control: fixtures were read"
    );
    for db in [
        "state.db",
        "state_5.sqlite",
        "state.sqlite",
        "opencode.db",
        "state.vscdb",
        "conversation_summaries.db",
        "agy-conv-1.db",
        "opencode-local.db",
        "sessions.db",
    ] {
        assert!(
            reads
                .iter()
                .any(|r| r.db_file == db && r.table != "sqlite_master"),
            "positive control: no table read recorded for {db}"
        );
    }
    let violations: Vec<_> = reads
        .iter()
        .filter(|r| denied(&r.db_file, &r.table, &r.column))
        .collect();
    assert!(
        violations.is_empty(),
        "denied SQLite reads: {violations:#?}"
    );
}
