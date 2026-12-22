//! Non-access proof for OpenCode: an SQLite authorizer records every
//! table/column the OpenCode adapter reads from v1, v2 and mixed databases. The JSON column
//! `data` may only be read from `session_message` (v2) and `message` (v1), `model` only from
//! `session_v2`; content, credential and other forbidden tables and columns are never read.
//!
//! Exactly one `#[test]` in its own binary, because the access log is process-global. All
//! fixtures are SYNTHETIC.

use convoylens_adapters::AdapterRegistry;
use convoylens_adapters::admit::{open_sqlite_readonly, sql_access_log};
use convoylens_adapters::locations::ScanEnv;
use convoylens_adapters::opencode::OpenCodeAdapter;
use rusqlite::Connection;
use std::path::Path;

const NOW: f64 = 1_796_918_400.0;

/// Database files of this fixture.
const DB_FILES: [&str; 3] = ["opencode.db", "opencode-local.db", "work.db"];

/// Tables that must never be read (prefix match for names ending in `*`).
const DENIED_TABLES: [&str; 17] = [
    "session_part",
    "part",
    "session_inbox",
    "session_asset",
    "instruction_*",
    "blob*",
    "codemode_repl_*",
    "event",
    "kv",
    "artifact",
    "automation",
    "todo",
    "project",
    "account",
    "credential",
    "env_secret",
    "control_account",
];

/// Columns that must never be read in any table.
const DENIED_COLUMNS: [&str; 8] = [
    "summary_diffs",
    "metadata",
    "revert",
    "permission",
    "share_url",
    "fork_boundary",
    "slug",
    "path",
];

const V2_TABLES: &str = "
CREATE TABLE project (id text PRIMARY KEY, worktree text NOT NULL);
CREATE TABLE session_v2 (id text PRIMARY KEY, project_id text NOT NULL, workspace_id text,
  parent_id text, fork_session_id text, fork_boundary text, slug text NOT NULL,
  directory text NOT NULL, path text, title text, version text NOT NULL, share_url text,
  summary_additions integer, summary_deletions integer, summary_files integer,
  summary_diffs text, metadata text, cost real DEFAULT 0 NOT NULL,
  tokens_input integer DEFAULT 0 NOT NULL, tokens_output integer DEFAULT 0 NOT NULL,
  tokens_reasoning integer DEFAULT 0 NOT NULL, tokens_cache_read integer DEFAULT 0 NOT NULL,
  tokens_cache_write integer DEFAULT 0 NOT NULL, revert text, permission text, agent text,
  model text, time_created integer NOT NULL, time_updated integer NOT NULL, time_busy integer,
  time_idle integer, idle_outcome text, time_archived integer);
CREATE TABLE session_message (id text PRIMARY KEY, session_id text NOT NULL, type text NOT NULL,
  seq integer NOT NULL, time_created integer NOT NULL, time_updated integer NOT NULL,
  data text NOT NULL);
CREATE TABLE session_part (message_id text NOT NULL, session_id text NOT NULL,
  ordinal integer NOT NULL, type text NOT NULL, time_created integer NOT NULL,
  time_updated integer NOT NULL, data text NOT NULL, PRIMARY KEY(message_id, ordinal));
CREATE TABLE session_inbox (id text PRIMARY KEY, session_id text, payload text);
CREATE TABLE session_asset (id text PRIMARY KEY, session_id text, name text, path text, text text);
CREATE TABLE account (id text PRIMARY KEY, access_token text);
CREATE TABLE credential (id text PRIMARY KEY, value text);
CREATE TABLE env_secret (id text PRIMARY KEY, value text);
CREATE TABLE control_account (id text PRIMARY KEY, token text);
CREATE TABLE kv (key text PRIMARY KEY, value text);
CREATE TABLE event (id text PRIMARY KEY, data text);
CREATE TABLE instruction_file (id text PRIMARY KEY, data text);
CREATE TABLE blob_store (id text PRIMARY KEY, data blob);
";

const V2_ROWS: &str = "
INSERT INTO project VALUES ('p1', '/synthetic');
INSERT INTO session_v2 (id, project_id, fork_boundary, slug, directory, path, title, version,
  share_url, summary_diffs, metadata, cost, tokens_input, tokens_output, revert, permission,
  agent, model, time_created, time_updated)
  VALUES ('ses-v2', 'p1', 'SYNTHETIC', 'SYNTHETIC', '/synthetic', '/x', 'Synthetic', '2.5.1',
  'SYNTHETIC', 'SYNTHETIC', 'SYNTHETIC', 0.5, 10, 5, 'SYNTHETIC', 'SYNTHETIC', 'build',
  '{\"id\":\"m\",\"providerID\":\"p\",\"variant\":\"SYNTHETIC\"}', 1796918000000, 1796918300000);
INSERT INTO session_message VALUES ('a1', 'ses-v2', 'assistant', 1, 1796918100000, 1796918100000,
  '{\"content\":[{\"text\":\"SYNTHETIC\"}],\"tokens\":{\"input\":3,\"output\":2,\"reasoning\":0,\"cache\":{\"read\":0,\"write\":0}},\"cost\":0.1}');
INSERT INTO session_message VALUES ('u1', 'ses-v2', 'user', 0, 1796918000000, 1796918000000,
  '{\"content\":[{\"text\":\"SYNTHETIC\"}]}');
INSERT INTO session_part VALUES ('a1', 'ses-v2', 0, 'text', 1, 1, '{\"text\":\"SYNTHETIC\"}');
INSERT INTO session_inbox VALUES ('i', 'ses-v2', 'SYNTHETIC');
INSERT INTO session_asset VALUES ('s', 'ses-v2', 'n', '/x', 'SYNTHETIC');
INSERT INTO account VALUES ('a', 'SYNTHETIC');
INSERT INTO credential VALUES ('c', 'SYNTHETIC');
INSERT INTO env_secret VALUES ('e', 'SYNTHETIC');
INSERT INTO control_account VALUES ('c', 'SYNTHETIC');
INSERT INTO kv VALUES ('k', 'SYNTHETIC');
INSERT INTO event VALUES ('e', '{}');
INSERT INTO instruction_file VALUES ('i', 'SYNTHETIC');
INSERT INTO blob_store VALUES ('b', x'00');
";

const V1_TABLES: &str = "
CREATE TABLE session (id text PRIMARY KEY, project_id text NOT NULL, parent_id text,
  slug text NOT NULL, directory text NOT NULL, title text NOT NULL, version text NOT NULL,
  share_url text, summary_additions integer, summary_diffs text, revert text, permission text,
  time_created integer NOT NULL, time_updated integer NOT NULL, path text, model text,
  metadata text);
CREATE TABLE message (id text PRIMARY KEY, session_id text NOT NULL,
  time_created integer NOT NULL, time_updated integer NOT NULL, data text NOT NULL);
CREATE TABLE part (id text PRIMARY KEY, message_id text NOT NULL, session_id text NOT NULL,
  time_created integer NOT NULL, time_updated integer NOT NULL, data text NOT NULL);
CREATE TABLE todo (session_id text, content text);
";

const V1_ROWS: &str = "
INSERT INTO session VALUES ('ses-v1', 'p1', NULL, 'SYNTHETIC', '/synthetic', 'Synthetic v1',
  '1.2.0', 'SYNTHETIC', 3, 'SYNTHETIC', 'SYNTHETIC', 'SYNTHETIC', 1796918000000, 1796918200000,
  '/x', '{\"id\":\"SYNTHETIC\"}', 'SYNTHETIC');
INSERT INTO message VALUES ('m1', 'ses-v1', 1796918100000, 1796918100000,
  '{\"role\":\"assistant\",\"modelID\":\"m\",\"providerID\":\"p\",\"cost\":0.1,\"tokens\":{\"input\":4,\"output\":1}}');
INSERT INTO part VALUES ('p1', 'm1', 'ses-v1', 1, 1, '{\"text\":\"SYNTHETIC\"}');
INSERT INTO todo VALUES ('ses-v1', 'SYNTHETIC');
";

fn create(db: &Path, sql: &[&str]) {
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = Connection::open(db).unwrap();
    for s in sql {
        conn.execute_batch(s).unwrap();
    }
}

fn table_denied(table: &str) -> bool {
    DENIED_TABLES.iter().any(|p| match p.strip_suffix('*') {
        Some(prefix) => table.starts_with(prefix),
        None => table == *p,
    })
}

fn violation(db: &str, table: &str, column: &str) -> Option<String> {
    if !DB_FILES.contains(&db) {
        return None;
    }
    let reason = if table_denied(table) {
        "denied table"
    } else if DENIED_COLUMNS.contains(&column) {
        "denied column"
    } else if column == "data" && table != "session_message" && table != "message" {
        "data column outside session_message/message"
    } else if column == "model" && table != "session_v2" {
        "model column outside session_v2"
    } else {
        return None;
    };
    Some(format!("{reason}: {db} {table}.{column}"))
}

#[test]
fn opencode_reads_json_only_from_message_tables_and_never_forbidden_tables_or_columns() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let data = home.join(".local").join("share").join("opencode");
    // Mixed v1+v2 main database, a v1-only channel database, an external v2 OPENCODE_DB.
    let main = data.join("opencode.db");
    create(&main, &[V2_TABLES, V2_ROWS, V1_TABLES, V1_ROWS]);
    create(&data.join("opencode-local.db"), &[V1_TABLES, V1_ROWS]);
    let ext = dir.path().join("ext").join("work.db");
    create(&ext, &[V2_TABLES, V2_ROWS]);

    // Negative control: the log records deliberately forbidden reads, and the rule flags them.
    sql_access_log::start();
    let conn = open_sqlite_readonly(&data, &main).unwrap();
    for sql in [
        "SELECT COUNT(data) FROM session_part",
        "SELECT COUNT(access_token) FROM account",
        "SELECT COUNT(summary_diffs) FROM session_v2",
        "SELECT COUNT(data) FROM event",
        "SELECT COUNT(model) FROM session",
    ] {
        let _: i64 = conn.query_row(sql, [], |r| r.get(0)).unwrap();
    }
    drop(conn);
    let control = sql_access_log::stop();
    for (table, column) in [
        ("session_part", "data"),
        ("account", "access_token"),
        ("session_v2", "summary_diffs"),
        ("event", "data"),
        ("session", "model"),
    ] {
        assert!(
            control.iter().any(|r| r.table == table
                && r.column == column
                && violation(&r.db_file, &r.table, &r.column).is_some()),
            "control read of {table}.{column} must be recorded and flagged: {control:?}"
        );
    }

    // Real run: cold, no cache, OpenCode adapter only.
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(OpenCodeAdapter));
    let env = ScanEnv::isolated(&home).with_var("OPENCODE_DB", ext.as_os_str());
    sql_access_log::start();
    let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
    let reads = sql_access_log::stop();

    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert!(snap.sessions.len() >= 2, "positive control: stores read");
    for (db, table, column) in [
        ("opencode.db", "session_v2", "model"),
        ("opencode.db", "session_v2", "tokens_input"),
        ("opencode.db", "session_message", "data"),
        ("opencode.db", "session", "title"),
        ("opencode-local.db", "message", "data"),
        ("work.db", "session_message", "data"),
    ] {
        assert!(
            reads
                .iter()
                .any(|r| r.db_file == db && r.table == table && r.column == column),
            "positive control: no read of {db} {table}.{column} recorded: {reads:#?}"
        );
    }
    let violations: Vec<String> = reads
        .iter()
        .filter_map(|r| violation(&r.db_file, &r.table, &r.column))
        .collect();
    assert!(violations.is_empty(), "{violations:#?}");
    assert!(
        sql_access_log::denied().is_empty(),
        "no read went through a view or trigger"
    );
}
