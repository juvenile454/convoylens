//! Antigravity non-access proof: an SQLite authorizer (test feature
//! `sql-access-log`) records every table/column read through `open_sqlite_readonly`.
//!
//! A single test in its own binary, because the access log is process-global. All fixtures are
//! SYNTHETIC (see `antigravity_support`).

#[path = "antigravity_support/mod.rs"]
mod antigravity_support;
mod common;

use antigravity_support::{
    NOW, Row, app_base, cli_base, ide_base, step, write_conversation_db, write_summaries,
    write_transcript,
};
use convoylens_adapters::admit::{open_sqlite_readonly, sql_access_log};
use convoylens_adapters::antigravity::AntigravityAdapter;
use convoylens_adapters::{AdapterRegistry, ScanEnv};

/// The only columns of `conversation_summaries` that may be read (`app_data_dir` serves the
/// origin check of copied rows only).
const SUMMARY_ALLOWED: [&str; 13] = [
    "conversation_id",
    "title",
    "step_count",
    "last_modified_time",
    "workspace_uris",
    "status",
    "source",
    "agent_name",
    "parent_conversation_id",
    "not_fully_idle",
    "killed",
    "last_user_input_time",
    "app_data_dir",
];

/// `gen_metadata` columns that may be read: the response blob and the two numeric columns that
/// pick small, recent rows (`size`, `idx`). Never a `steps`/`executor_metadata`/… table.
const GEN_METADATA_ALLOWED: [&str; 3] = ["data", "size", "idx"];

/// (table, column) of the summaries database that must never be read. `*` = any; a trailing
/// `*` matches by prefix.
const DENIED_SUMMARIES: &[(&str, &str)] = &[
    ("*", "preview"),
    ("*", "raw_summary"),
    ("*", "battle_id"),
    ("*", "winning_conversation_id"),
    ("*", "group_id"),
    ("conversations_fts*", "*"),
    ("conversation_parents", "*"),
    ("search_schema_version", "*"),
];

/// Tables of a conversation database that must never be read, any column.
const DENIED_CONVERSATION_TABLES: &[&str] = &[
    "steps",
    "executor_metadata",
    "parent_references",
    "trajectory_meta",
    "trajectory_metadata_blob",
    "battle_mode_infos",
];

fn matches(pattern: &str, value: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => value.starts_with(prefix),
        None => pattern == value,
    }
}

fn is_summaries_db(db: &str) -> bool {
    db == "conversation_summaries.db"
}

/// `true` for a read the adapter must never perform.
fn denied(db: &str, table: &str, column: &str) -> bool {
    if matches!(
        table,
        "sqlite_master" | "sqlite_schema" | "sqlite_temp_master"
    ) {
        return false;
    }
    if is_summaries_db(db) {
        return DENIED_SUMMARIES
            .iter()
            .any(|(t, c)| matches(t, table) && matches(c, column))
            || table != "conversation_summaries"
            || !SUMMARY_ALLOWED.contains(&column);
    }
    DENIED_CONVERSATION_TABLES.contains(&table)
        || table != "gen_metadata"
        || !GEN_METADATA_ALLOWED.contains(&column)
}

#[test]
fn antigravity_reads_only_allowlisted_columns_of_summaries_and_gen_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let (app, cli, ide) = (app_base(&home), cli_base(&home), ide_base(&home));

    // App: x1 with transcript, conversation DB and a second summary row; CLI: its own c1 and a
    // copy of the app row x1; IDE: i1 with a conversation DB only plus an orphan DB that has no
    // session (it must never be opened).
    write_summaries(
        &app,
        &[
            Row::new("x1", "Synthetic app one", 900.0),
            Row::new("x2", "Synthetic app two", 800.0).parent("x1"),
        ],
    );
    write_transcript(&app, "x1", &[step(1, 100, 400, 20, 600.0)]);
    write_conversation_db(&app, "x1", &["app-old", "app-new"]);
    write_summaries(
        &cli,
        &[
            Row::new("c1", "Synthetic cli one", 700.0).source("CLI"),
            Row::new("x1", "Synthetic cli copy", 650.0).app_data_dir("antigravity"),
        ],
    );
    write_transcript(&cli, "c1", &[step(1, 50, 200, 10, 500.0)]);
    write_conversation_db(&cli, "c1", &["cli-model"]);
    write_summaries(&ide, &[Row::new("i1", "Synthetic ide one", 600.0)]);
    write_conversation_db(&ide, "i1", &["ide-model"]);
    write_conversation_db(&ide, "orphan", &["orphan-model"]);

    // Negative control: the log sees a deliberately forbidden read of each denied item.
    sql_access_log::start();
    let conn = open_sqlite_readonly(&app, &app.join("conversation_summaries.db")).unwrap();
    for column in ["preview", "raw_summary", "battle_id", "group_id"] {
        let _: i64 = conn
            .query_row(
                &format!("SELECT COUNT({column}) FROM conversation_summaries"),
                [],
                |r| r.get(0),
            )
            .unwrap();
    }
    let _: i64 = conn
        .query_row("SELECT COUNT(user_body) FROM conversations_fts", [], |r| {
            r.get(0)
        })
        .unwrap();
    drop(conn);
    let convs = app.join("conversations");
    let conn = open_sqlite_readonly(&convs, &convs.join("x1.db")).unwrap();
    for table in DENIED_CONVERSATION_TABLES {
        let column = match *table {
            "steps" => "step_payload",
            "trajectory_meta" => "cascade_id",
            _ => "data",
        };
        let _: i64 = conn
            .query_row(&format!("SELECT COUNT({column}) FROM {table}"), [], |r| {
                r.get(0)
            })
            .unwrap();
    }
    drop(conn);
    let control = sql_access_log::stop();
    for (db, table, column) in [
        (
            "conversation_summaries.db",
            "conversation_summaries",
            "preview",
        ),
        (
            "conversation_summaries.db",
            "conversation_summaries",
            "raw_summary",
        ),
        (
            "conversation_summaries.db",
            "conversation_summaries",
            "battle_id",
        ),
        (
            "conversation_summaries.db",
            "conversation_summaries",
            "group_id",
        ),
        (
            "conversation_summaries.db",
            "conversations_fts",
            "user_body",
        ),
        ("x1.db", "steps", "step_payload"),
        ("x1.db", "trajectory_meta", "cascade_id"),
        ("x1.db", "executor_metadata", "data"),
        ("x1.db", "trajectory_metadata_blob", "data"),
        ("x1.db", "parent_references", "data"),
        ("x1.db", "battle_mode_infos", "data"),
    ] {
        assert!(
            control
                .iter()
                .any(|r| r.db_file == db && r.table == table && r.column == column)
                && denied(db, table, column),
            "access log must record the forbidden control read of {db}.{table}.{column}: {control:?}"
        );
    }

    // Real run: cold scan without cache, so every reader runs.
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(AntigravityAdapter));
    sql_access_log::start();
    let snap = registry.collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), None);
    let reads = sql_access_log::stop();

    // Positive controls: the sessions exist and every allowlisted column was read.
    let mut ids: Vec<&str> = snap.sessions.iter().map(|s| s.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        [
            "antigravity:cli:c1",
            "antigravity:default:x1",
            "antigravity:default:x2",
            "antigravity:ide:i1",
        ],
        "{:?}",
        snap.warnings
    );
    for column in SUMMARY_ALLOWED {
        assert!(
            reads
                .iter()
                .any(|r| r.db_file == "conversation_summaries.db"
                    && r.table == "conversation_summaries"
                    && r.column == column),
            "positive control: conversation_summaries.{column} not read: {reads:#?}"
        );
    }
    for db in ["x1.db", "c1.db", "i1.db"] {
        assert!(
            reads
                .iter()
                .any(|r| r.db_file == db && r.table == "gen_metadata" && r.column == "data"),
            "positive control: {db} gen_metadata.data not read: {reads:#?}"
        );
    }

    // Non-access: nothing outside the allowlists, no database without a session.
    let violations: Vec<_> = reads
        .iter()
        .filter(|r| denied(&r.db_file, &r.table, &r.column))
        .collect();
    assert!(
        violations.is_empty(),
        "denied SQLite reads: {violations:#?}"
    );
    assert!(
        !reads.iter().any(|r| r.db_file == "orphan.db"),
        "a conversation DB without a session must not be opened: {reads:#?}"
    );
}
