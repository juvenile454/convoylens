//! Cursor non-access proof: an SQLite authorizer (test feature
//! `sql-access-log`) records every table/column read while the adapter scans every layout
//! generation. The conversation table is never read, `composerHeaders` only through the
//! allowlisted columns, `ItemTable` only through `key`/`value` (which keys are queried is checked
//! statically by `admission_tests::cursor_queries_only_allowlisted_item_table_keys`), and no
//! other database file is opened. A single test in its own binary because the access log is
//! process-global. All fixtures are SYNTHETIC.

#[path = "cursor_support/mod.rs"]
mod cursor_support;

use convoylens_adapters::admit::{open_sqlite_readonly, sql_access_log};
use convoylens_adapters::locations::ScanEnv;
use cursor_support::*;
use serde_json::json;
use std::path::Path;

/// Tables the adapter may read, with their columns (`*` = any). Everything else is denied.
const ALLOWED: &[(&str, &[&str])] = &[
    ("sqlite_master", &["*"]),
    ("ItemTable", &["key", "value"]),
    (
        "composerHeaders",
        &[
            "composerId",
            "createdAt",
            "lastUpdatedAt",
            "isArchived",
            "isSubagent",
            "workspaceId",
            "value",
        ],
    ),
];

fn allowed(db_file: &str, table: &str, column: &str) -> bool {
    db_file == "state.vscdb"
        && ALLOWED
            .iter()
            .any(|(t, cols)| *t == table && cols.iter().any(|c| *c == "*" || *c == column))
}

fn build_full(home: &Path) -> ScanEnv {
    let env = ScanEnv::isolated(home);
    let user = user_dir(&env);
    let db = global_db(&user);
    let conn = open_db(&db);
    create_item_table(&conn);
    add_secret_items(&conn);
    create_header_table(&conn);
    let mut sub = Gen3Row {
        id: "acc-sub",
        workspace_id: Some("ws-acc"),
        created_ms: Some(ms_ago(900.0)),
        updated_ms: Some(ms_ago(300.0)),
        archived: false,
        subagent: true,
        value: header_value("acc-sub", Some("Synthetic: sub"), ms_ago(300.0), json!({})),
    };
    insert_gen3(&conn, &sub);
    sub.id = "acc-1";
    sub.subagent = false;
    sub.value = header_value(
        "acc-1",
        Some("Synthetic: access"),
        ms_ago(200.0),
        ws_with_id("ws-acc"),
    );
    insert_gen3(&conn, &sub);
    put_item(
        &conn,
        "composer.composerHeaders",
        &gen2_index(vec![header_value(
            "acc-1",
            Some("Synthetic: gen2"),
            ms_ago(1.0),
            json!({}),
        )]),
    );
    add_conversation_table(&conn, "acc-1");
    drop(conn);
    write_workspace(
        &user,
        "ws-acc",
        Some("file:///synthetic/access"),
        Some(json!({"allComposers": [gen0_entry("acc-0", "Synthetic: gen0", ms_ago(50.0))]})),
    );
    add_never_opened_files(&user);
    env
}

fn build_stale(home: &Path) -> ScanEnv {
    let env = ScanEnv::isolated(home);
    let conn = open_db(&global_db(&user_dir(&env)));
    create_item_table(&conn);
    add_secret_items(&conn);
    conn.execute_batch(
        "CREATE TABLE composerHeaders(composerId TEXT PRIMARY KEY, recency INTEGER, \
         subagentTypeName TEXT);",
    )
    .unwrap();
    put_item(
        &conn,
        "composer.composerHeaders",
        &gen2_index(vec![header_value(
            "acc-st",
            Some("Synthetic: stale"),
            ms_ago(10.0),
            json!({}),
        )]),
    );
    add_conversation_table(&conn, "acc-st");
    env
}

fn build_minimal(home: &Path) -> ScanEnv {
    let env = ScanEnv::isolated(home);
    let conn = open_db(&global_db(&user_dir(&env)));
    conn.execute_batch(
        "CREATE TABLE composerHeaders(composerId TEXT PRIMARY KEY, recency INTEGER, value TEXT);",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO composerHeaders (composerId, recency, value) VALUES ('acc-min', 1, ?1)",
        [header_value("acc-min", Some("Synthetic: min"), ms_ago(10.0), json!({})).to_string()],
    )
    .unwrap();
    add_conversation_table(&conn, "acc-min");
    env
}

#[test]
fn cursor_never_reads_the_conversation_table_or_unlisted_columns() {
    let dir = tempfile::tempdir().unwrap();
    let full = build_full(&dir.path().join("full"));

    // Negative control: the log sees deliberately forbidden reads, and the check flags them.
    sql_access_log::start();
    let user = user_dir(&full);
    let global = global_db(&user);
    let conn = open_sqlite_readonly(&user, &global).unwrap();
    let _: i64 = conn
        .query_row("SELECT COUNT(value) FROM cursorDiskKV", [], |r| r.get(0))
        .unwrap();
    let _: i64 = conn
        .query_row("SELECT COUNT(recency) FROM composerHeaders", [], |r| {
            r.get(0)
        })
        .unwrap();
    drop(conn);
    let control = sql_access_log::stop();
    for (table, column) in [("cursorDiskKV", "value"), ("composerHeaders", "recency")] {
        assert!(
            control.iter().any(|r| r.table == table
                && r.column == column
                && !allowed(&r.db_file, &r.table, &r.column)),
            "access log must record and flag the control read of {table}.{column}: {control:?}"
        );
    }

    // Real runs: every layout, cold (fresh paths, so no in-process cache hit).
    let envs = [
        full,
        build_stale(&dir.path().join("stale")),
        build_minimal(&dir.path().join("minimal")),
    ];
    sql_access_log::start();
    let mut session_ids = Vec::new();
    for env in &envs {
        let snap = scan(env, None);
        session_ids.extend(snap.sessions.iter().map(|s| s.id.clone()));
    }
    let reads = sql_access_log::stop();

    // Positive controls: every generation was read.
    for id in ["acc-1", "acc-sub", "acc-0", "acc-st", "acc-min"] {
        let id = format!("cursor:default:{id}");
        assert!(session_ids.contains(&id), "{id} missing: {session_ids:?}");
    }
    for (table, column) in [
        ("composerHeaders", "value"),
        ("composerHeaders", "isSubagent"),
        ("ItemTable", "value"),
        ("ItemTable", "key"),
    ] {
        assert!(
            reads.iter().any(|r| r.table == table && r.column == column),
            "positive control: no read of {table}.{column}: {reads:#?}"
        );
    }

    let violations: Vec<_> = reads
        .iter()
        .filter(|r| !allowed(&r.db_file, &r.table, &r.column))
        .collect();
    assert!(
        violations.is_empty(),
        "reads outside the Cursor allowlist: {violations:#?}"
    );
    assert!(!reads.iter().any(|r| r.table == "cursorDiskKV"));
    assert!(sql_access_log::denied().is_empty());
}
