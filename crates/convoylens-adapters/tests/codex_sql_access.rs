//! Codex non-access proof: an SQLite authorizer (test feature
//! `sql-access-log`) records every table/column read through `open_sqlite_readonly`.
//!
//! A single test in its own binary, because the access log is process-global. All fixtures are
//! SYNTHETIC.

use convoylens_adapters::admit::{open_sqlite_readonly, sql_access_log};
use convoylens_adapters::codex::CodexAdapter;
use convoylens_adapters::{AdapterRegistry, ScanEnv};
use rusqlite::Connection;
use std::path::Path;

const NOW: f64 = 1_796_918_400.0;

/// Prompt-derived `threads` columns (AGENTS.md: Codex), in any `state_<N>.sqlite` version.
const DENIED_COLUMNS: [&str; 3] = ["title", "first_user_message", "preview"];

/// Databases Codex keeps next to the state database; none of them may be opened at all (no
/// metadata need that the state database and the rollouts do not cover).
const NEVER_OPENED: [&str; 7] = [
    "thread_history_1.sqlite",
    "turn_metadata_1.sqlite",
    "goals_1.sqlite",
    "memories_1.sqlite",
    "memories_v2_1.sqlite",
    "queue_1.sqlite",
    "logs_2.sqlite",
];

fn state_db(path: &Path, id: &str) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE threads (
            id TEXT PRIMARY KEY, rollout_path TEXT, created_at INTEGER, updated_at INTEGER,
            model TEXT, tokens_used INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0,
            name TEXT, cwd TEXT, title TEXT, first_user_message TEXT, preview TEXT
        );
        CREATE TABLE thread_spawn_edges (parent_thread_id TEXT, child_thread_id TEXT PRIMARY KEY, status TEXT);",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO threads (id, updated_at, model, tokens_used, title, first_user_message, preview)
         VALUES (?1, ?2, 'gpt-5', 10, 'CANARY_PORT_CODEX_FORBIDDEN_TITLE_03',
                 'CANARY_PORT_CODEX_FORBIDDEN_FIRSTMSG_04', 'CANARY_PORT_CODEX_FORBIDDEN_PREVIEW_05')",
        rusqlite::params![id, (NOW - 100.0) as i64],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO thread_spawn_edges VALUES (?1, ?2, 'closed')",
        rusqlite::params![id, format!("{id}-child")],
    )
    .unwrap();
}

fn other_db(path: &Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE items (item_json TEXT); INSERT INTO items VALUES ('CANARY_PORT_CODEX_FORBIDDEN_OTHERDB_08');",
    )
    .unwrap();
}

#[test]
fn codex_never_reads_prompt_columns_and_never_opens_the_other_codex_databases() {
    let dir = tempfile::tempdir().unwrap();

    // Home 1: state_5 only. Home 2: versions 5, 10 (compatible) and 11 (unknown format), so the
    // selection logic runs against several files.
    let home1 = dir.path().join("home1");
    let home2 = dir.path().join("home2");
    for home in [&home1, &home2] {
        let codex = home.join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        for name in NEVER_OPENED {
            other_db(&codex.join(name));
        }
        std::fs::write(
            codex.join("history.jsonl"),
            "CANARY_PORT_CODEX_FORBIDDEN_CONTENT_06\n",
        )
        .unwrap();
        std::fs::write(
            codex.join("auth.json"),
            "CANARY_PORT_CODEX_FORBIDDEN_AUTH_07",
        )
        .unwrap();
    }
    state_db(&home1.join(".codex/state_5.sqlite"), "h1-thread");
    state_db(&home2.join(".codex/state_5.sqlite"), "h2-old");
    state_db(&home2.join(".codex/state_10.sqlite"), "h2-new");
    let unknown = Connection::open(home2.join(".codex/state_11.sqlite")).unwrap();
    unknown
        .execute_batch("CREATE TABLE threads (thread_ref TEXT, title TEXT);")
        .unwrap();
    drop(unknown);

    // Negative control: the log sees a deliberately forbidden read of each denied column.
    sql_access_log::start();
    let codex1 = home1.join(".codex");
    let conn = open_sqlite_readonly(&codex1, &codex1.join("state_5.sqlite")).unwrap();
    for column in DENIED_COLUMNS {
        let _: i64 = conn
            .query_row(&format!("SELECT COUNT({column}) FROM threads"), [], |r| {
                r.get(0)
            })
            .unwrap();
    }
    drop(conn);
    let control = sql_access_log::stop();
    for column in DENIED_COLUMNS {
        assert!(
            control.iter().any(|r| r.db_file == "state_5.sqlite"
                && r.table == "threads"
                && r.column == column),
            "access log must record the forbidden control read of {column}: {control:?}"
        );
    }

    // Real run: cold scan without cache over both homes.
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(CodexAdapter));
    sql_access_log::start();
    let snaps: Vec<_> = [&home1, &home2]
        .into_iter()
        .map(|home| registry.collect_snapshot_with_env(&ScanEnv::isolated(home), Some(NOW), None))
        .collect();
    let reads = sql_access_log::stop();

    // Positive controls: the selected state databases were read, the shadowed ones were not.
    let ids: Vec<&str> = snaps
        .iter()
        .flat_map(|s| s.sessions.iter().map(|s| s.id.as_str()))
        .collect();
    assert!(ids.contains(&"codex:default:h1-thread"), "{ids:?}");
    assert!(ids.contains(&"codex:default:h2-new"), "{ids:?}");
    assert!(!ids.contains(&"codex:default:h2-old"), "{ids:?}");
    for (db, column) in [
        ("state_5.sqlite", "id"),
        ("state_10.sqlite", "id"),
        ("state_5.sqlite", "tokens_used"),
    ] {
        assert!(
            reads
                .iter()
                .any(|r| r.db_file == db && r.table == "threads" && r.column == column),
            "positive control: {db}.threads.{column} not read: {reads:?}"
        );
    }
    assert!(
        reads
            .iter()
            .any(|r| r.db_file == "state_5.sqlite" && r.table == "thread_spawn_edges"),
        "positive control: spawn edges read"
    );

    // Non-access: no denied column of any state database, no other Codex database at all.
    let denied: Vec<_> = reads
        .iter()
        .filter(|r| {
            r.db_file.starts_with("state_")
                && r.table == "threads"
                && DENIED_COLUMNS.contains(&r.column.as_str())
        })
        .collect();
    assert!(denied.is_empty(), "denied prompt columns read: {denied:#?}");
    let opened: Vec<_> = reads
        .iter()
        .filter(|r| NEVER_OPENED.contains(&r.db_file.as_str()))
        .collect();
    assert!(
        opened.is_empty(),
        "other Codex databases opened: {opened:#?}"
    );
    // The unknown-format file is recognized from the schema alone (no table content).
    assert!(
        !reads
            .iter()
            .any(|r| r.db_file == "state_11.sqlite" && r.table == "threads"),
        "state_11 content must not be read: {reads:?}"
    );
}
