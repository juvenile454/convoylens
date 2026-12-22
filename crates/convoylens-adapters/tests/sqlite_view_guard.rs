//! Central SQLite view/trigger read guard.
//!
//! Every admitted SQLite connection carries an authorizer that refuses `SQLITE_READ` when the
//! access runs through a view or trigger (`AuthContext.accessor` set). Without it, a monitored
//! store whose expected table is a *view* over another table (e.g. Codex `threads` as
//! `SELECT first_user_message AS name FROM saved_threads`) leaks prompt text into every output
//! channel, because `PRAGMA table_info` reports the view's column names like a table's.
//!
//! One `#[test]` in its own binary because the SQL access log is process-global. All fixtures
//! are SYNTHETIC.

mod common;

use common::kit::{assert_absent, collect_channels_with};
use convoylens_adapters::AdapterRegistry;
use convoylens_adapters::ScanEnv;
use convoylens_adapters::admit::sql_access_log;
use rusqlite::Connection;
use std::fs;
use std::path::Path;

const NOW: f64 = 1_796_918_400.0;

/// Prompt text hidden behind the Codex `threads` view (SYNTHETIC).
const CANARY_CODEX_VIEW: &str = "CANARY_VIEWGUARD_FORBIDDEN_CODEX_VIEW_PROMPT_01";
/// Prompt text hidden behind the Antigravity `conversation_summaries` view (SYNTHETIC).
const CANARY_AGY_VIEW: &str = "CANARY_VIEWGUARD_FORBIDDEN_AGY_VIEW_PROMPT_02";
/// Allowed metadata in real tables of the control home: must reach the output.
const CONTROL_CODEX_NAME: &str = "Synthetic control: codex thread name";
const CONTROL_AGY_TITLE: &str = "Synthetic control: antigravity title";

/// SYNTHETIC Codex home: one rollout plus a `state_5.sqlite`. `as_view` turns `threads` into a
/// view over `saved_threads` whose `name` column is the prompt text.
fn codex_home(home: &Path, as_view: bool) {
    let codex = home.join(".codex");
    let sessions = codex.join("sessions").join("2026").join("12").join("10");
    fs::create_dir_all(&sessions).unwrap();
    let rollout = format!(
        "{}\n{}\n",
        serde_json::json!({
            "timestamp": "2026-12-10T10:00:00Z",
            "type": "session_meta",
            "payload": {"id": "syn-view-thread", "cwd": "/synthetic/proj", "cli_version": "0.50.0"}
        }),
        serde_json::json!({
            "timestamp": "2026-12-10T10:01:00Z",
            "type": "turn_context",
            "payload": {"turn_id": "t1", "model": "gpt-5"}
        }),
    );
    fs::write(
        sessions.join("rollout-2026-12-10T10-00-00-syn-view-thread.jsonl"),
        rollout,
    )
    .unwrap();

    let conn = Connection::open(codex.join("state_5.sqlite")).unwrap();
    if as_view {
        conn.execute_batch(
            "CREATE TABLE saved_threads (
                id TEXT PRIMARY KEY, rollout_path TEXT, created_at INTEGER, updated_at INTEGER,
                model TEXT, tokens_used INTEGER, archived INTEGER, cwd TEXT,
                first_user_message TEXT
            );
            CREATE VIEW threads AS SELECT id, rollout_path, created_at, updated_at, model,
                tokens_used, archived, cwd, first_user_message AS name FROM saved_threads;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO saved_threads VALUES ('syn-view-thread', NULL, ?1, ?1, 'gpt-5', 10, 0,
                '/synthetic/proj', ?2)",
            rusqlite::params![(NOW - 600.0) as i64, CANARY_CODEX_VIEW],
        )
        .unwrap();
    } else {
        conn.execute_batch(
            "CREATE TABLE threads (
                id TEXT PRIMARY KEY, rollout_path TEXT, created_at INTEGER, updated_at INTEGER,
                model TEXT, tokens_used INTEGER, archived INTEGER, cwd TEXT, name TEXT
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO threads VALUES ('syn-view-thread', NULL, ?1, ?1, 'gpt-5', 10, 0,
                '/synthetic/proj', ?2)",
            rusqlite::params![(NOW - 600.0) as i64, CONTROL_CODEX_NAME],
        )
        .unwrap();
    }
}

/// SYNTHETIC Antigravity home: `conversation_summaries.db` whose `conversation_summaries` is a
/// view over `raw_summaries` with the prompt text as `title` (`as_view`), or a real table.
fn agy_home(home: &Path, as_view: bool) {
    let base = home.join(".gemini").join("antigravity");
    fs::create_dir_all(base.join("brain").join("syn-agy-conv")).unwrap();
    let conn = Connection::open(base.join("conversation_summaries.db")).unwrap();
    let (table, title) = if as_view {
        ("raw_summaries", CANARY_AGY_VIEW)
    } else {
        ("conversation_summaries", CONTROL_AGY_TITLE)
    };
    conn.execute_batch(&format!(
        "CREATE TABLE {table} (
            conversation_id TEXT PRIMARY KEY, {title_col} TEXT, step_count INTEGER,
            last_modified_time TEXT, workspace_uris TEXT, status TEXT, source TEXT,
            agent_name TEXT, parent_conversation_id TEXT, not_fully_idle INTEGER,
            killed INTEGER, last_user_input_time TEXT
        );",
        title_col = if as_view { "prompt_text" } else { "title" },
    ))
    .unwrap();
    if as_view {
        conn.execute_batch(
            "CREATE VIEW conversation_summaries AS SELECT conversation_id,
                prompt_text AS title, step_count, last_modified_time, workspace_uris, status,
                source, agent_name, parent_conversation_id, not_fully_idle, killed,
                last_user_input_time FROM raw_summaries;",
        )
        .unwrap();
    }
    conn.execute(
        &format!(
            "INSERT INTO {table} VALUES ('syn-agy-conv', ?1, 3, '2026-12-10 11:05:00+00:00',
                '[\"file:///synthetic/proj\"]', 'CASCADE_RUN_STATUS_IDLE', '', NULL, NULL, 0, 0,
                '2026-12-10 11:00:00+00:00')"
        ),
        rusqlite::params![title],
    )
    .unwrap();
}

#[test]
fn sqlite_reads_through_views_are_refused_for_every_adapter() {
    let registry = AdapterRegistry::all();

    // Control: the same columns in real tables reach the output (the canary path exists).
    let control_home = tempfile::tempdir().unwrap();
    let control_data = tempfile::tempdir().unwrap();
    codex_home(control_home.path(), false);
    agy_home(control_home.path(), false);

    // Attack: the expected tables are views over tables carrying prompt text.
    let view_home = tempfile::tempdir().unwrap();
    let view_data = tempfile::tempdir().unwrap();
    codex_home(view_home.path(), true);
    agy_home(view_home.path(), true);

    sql_access_log::start();
    let (control_snap, control) = collect_channels_with(
        &registry,
        &ScanEnv::isolated(control_home.path()),
        NOW,
        control_data.path(),
    );
    let (view_snap, view) = collect_channels_with(
        &registry,
        &ScanEnv::isolated(view_home.path()),
        NOW,
        view_data.path(),
    );
    let reads = sql_access_log::stop();
    let denied = sql_access_log::denied();

    // Positive control: real tables are read and their allowed metadata is shown.
    assert!(
        control.snapshot.contains(CONTROL_CODEX_NAME),
        "control: Codex `threads.name` must reach the snapshot"
    );
    assert!(
        control.snapshot.contains(CONTROL_AGY_TITLE),
        "control: Antigravity `conversation_summaries.title` must reach the snapshot"
    );
    assert!(
        control_snap
            .sessions
            .iter()
            .any(|s| s.id.ends_with("syn-view-thread")),
        "control: Codex session present"
    );
    for (db, table) in [
        ("state_5.sqlite", "threads"),
        ("conversation_summaries.db", "conversation_summaries"),
    ] {
        assert!(
            reads.iter().any(|r| r.db_file == db && r.table == table),
            "control: {db}.{table} read directly: {reads:#?}"
        );
    }

    // The view variant: no prompt text in any channel, cold or warm.
    assert_absent(&view.named(), &[CANARY_CODEX_VIEW, CANARY_AGY_VIEW]);
    // The rollout still yields the Codex session (the guard refuses the view, not the store).
    assert!(
        view_snap
            .sessions
            .iter()
            .any(|s| s.id.ends_with("syn-view-thread")),
        "view home: Codex session from the rollout still present"
    );

    // The base tables behind the views were never read…
    let leaked: Vec<_> = reads
        .iter()
        .filter(|r| r.table == "saved_threads" || r.table == "raw_summaries")
        .collect();
    assert!(leaked.is_empty(), "view base tables read: {leaked:#?}");
    // Both adapters resolve the expected name through `admit::schema_object`: a view
    // under that name is an unknown format and is never queried, so the guard has nothing to
    // refuse — it is not silently empty either: the store says so. (Codex used to query the
    // `threads` view and this test asserted that the guard refused
    // `state_5.sqlite.saved_threads`.)
    for (db, table) in [
        ("state_5.sqlite", "saved_threads"),
        ("conversation_summaries.db", "raw_summaries"),
    ] {
        assert!(
            !denied.iter().any(|r| r.db_file == db),
            "the {db} view was queried (base table {table}): {denied:#?}"
        );
    }
    for (adapter, db) in [
        ("codex", "state_5.sqlite"),
        ("antigravity", "conversation_summaries.db"),
    ] {
        let store = view_snap
            .adapters
            .iter()
            .find(|a| a.id == adapter)
            .unwrap_or_else(|| panic!("{adapter} adapter"))
            .stores
            .iter()
            .find(|s| format!("{:?}", s.path).contains(db))
            .unwrap_or_else(|| panic!("{db} store reported"));
        assert!(
            matches!(
                store.status,
                convoylens_core::sources::StoreStatus::UnknownFormat { .. }
            ),
            "a view under the expected name of {db} is an unknown format: {store:#?}"
        );
    }
    // Real tables were never refused.
    assert!(
        !denied
            .iter()
            .any(|r| r.table == "threads" || r.table == "conversation_summaries"),
        "reads on real tables refused: {denied:#?}"
    );
}
