//! Hermes non-access proof: an SQLite authorizer (test feature
//! `sql-access-log`) records every table/column read while the adapter scans the Windows platform
//! folder, `~/.hermes`, a `HERMES_HOME` root and profile databases. Nothing outside the
//! allowlist may be read, in particular none of the forbidden tables and columns. A single test
//! in its own binary because the access log is process-global. All fixtures are SYNTHETIC.

#[path = "hermes_support/mod.rs"]
mod hermes_support;

use convoylens_adapters::admit::{open_sqlite_readonly, sql_access_log};
use convoylens_adapters::hermes::HermesAdapter;
use convoylens_adapters::locations::HostOs;
use convoylens_adapters::{AdapterRegistry, ScanEnv};
use hermes_support::{FORBIDDEN_SESSION_COLUMNS, NOW, Sess, create_state_db};

/// Tables the adapter may read, with their columns (`*` = any). Everything else is denied.
const ALLOWED: &[(&str, &[&str])] = &[
    (
        "sessions",
        &[
            "id",
            "source",
            "model",
            "parent_session_id",
            "started_at",
            "ended_at",
            "end_reason",
            "last_activity_at",
            "input_tokens",
            "output_tokens",
            "cache_read_tokens",
            "cache_write_tokens",
            "actual_cost_usd",
            "estimated_cost_usd",
            "cost_status",
            "title",
            "model_config",
            "cwd",
            "git_branch",
            "git_repo_root",
            "message_count",
            "tool_call_count",
            "api_call_count",
            "reasoning_tokens",
        ],
    ),
    ("session_turn_leases", &["conversation_id", "expires_at"]),
    (
        "async_delegations",
        &["parent_session_id", "state", "owner_pid"],
    ),
    (
        "session_model_usage",
        &[
            "session_id",
            "model",
            "task",
            "api_call_count",
            "input_tokens",
            "output_tokens",
            "cache_read_tokens",
            "cache_write_tokens",
            "reasoning_tokens",
            "actual_cost_usd",
            "estimated_cost_usd",
            "cost_status",
            "last_seen",
        ],
    ),
    ("sqlite_master", &["*"]),
];

/// Tables that must never be read at all (prefix match with `*`).
const DENIED_TABLES: &[&str] = &[
    "messages*",
    "system_prompts",
    "resumable_subagents",
    "gateway_routing",
    "worker_receipts",
];

/// Columns that must never be read from any table.
const DENIED_COLUMNS: &[&str] = &[
    "event_json",
    "result_json",
    "task_json",
    "record_json",
    "entry_json",
    "prompt",
    "content",
    "tool_calls",
    "reasoning",
];

fn matches(pattern: &str, value: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => value.starts_with(prefix),
        None => pattern == value,
    }
}

fn denied(table: &str, column: &str) -> bool {
    DENIED_TABLES.iter().any(|t| matches(t, table))
        || DENIED_COLUMNS.contains(&column)
        || FORBIDDEN_SESSION_COLUMNS.contains(&column)
}

fn allowed(table: &str, column: &str) -> bool {
    ALLOWED
        .iter()
        .any(|(t, cols)| *t == table && cols.iter().any(|c| *c == "*" || *c == column))
}

#[test]
fn hermes_never_reads_denied_tables_or_columns_on_any_location() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let extra = dir.path().join("hermes-env");
    let platform = home.join("AppData").join("Local").join("hermes");
    let default = home.join(".hermes");
    // Platform folder + a profile there, `~/.hermes` + a profile, a HERMES_HOME root + profile.
    for (root, ids) in [
        (&platform, ["win-1", "win-2"]),
        (&default, ["def-1", "def-2"]),
        (&extra, ["env-1", "env-2"]),
    ] {
        create_state_db(&root.join("state.db"), &[Sess::new(ids[0], "m")]);
        create_state_db(
            &root.join("profiles").join("ops").join("state.db"),
            &[Sess::new(ids[1], "m")],
        );
    }

    // Negative control: the log sees a deliberately forbidden read.
    sql_access_log::start();
    let conn = open_sqlite_readonly(&default, &default.join("state.db")).unwrap();
    let _: i64 = conn
        .query_row("SELECT COUNT(content) FROM messages", [], |r| r.get(0))
        .unwrap();
    let _: i64 = conn
        .query_row("SELECT COUNT(system_prompt) FROM sessions", [], |r| {
            r.get(0)
        })
        .unwrap();
    drop(conn);
    let control = sql_access_log::stop();
    for (table, column) in [("messages", "content"), ("sessions", "system_prompt")] {
        assert!(
            control
                .iter()
                .any(|r| r.table == table && r.column == column && denied(&r.table, &r.column)),
            "access log must record the forbidden control read of {table}.{column}: {control:?}"
        );
    }

    // Real run: cold scans without cache. First with Windows conventions (platform folder and
    // `~/.hermes`), then with `HERMES_HOME` (root and its profile, next to `~/.hermes`).
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(HermesAdapter));
    sql_access_log::start();
    let windows = registry.collect_snapshot_with_env(
        &ScanEnv::isolated(&home).with_os(HostOs::Windows),
        Some(NOW),
        None,
    );
    let with_env = registry.collect_snapshot_with_env(
        &ScanEnv::isolated(&home).with_var("HERMES_HOME", &extra),
        Some(NOW),
        None,
    );
    let reads = sql_access_log::stop();

    let ids = |snap: &convoylens_adapters::convoylens_core::model::CollectionSnapshot| {
        let mut ids: Vec<String> = snap.sessions.iter().map(|s| s.id.clone()).collect();
        ids.sort();
        ids
    };
    assert_eq!(
        ids(&windows),
        vec![
            "hermes:default:def-1",
            "hermes:default:win-1",
            "hermes:ops:def-2",
            "hermes:ops:win-2"
        ],
        "positive control: every platform/default database was read"
    );
    // The host's own conventions apply here: on a Windows host the platform folder is read too.
    let mut expected = vec![
        "hermes:default:def-1",
        "hermes:default:env-1",
        "hermes:ops:def-2",
        "hermes:ops:env-2",
    ];
    if cfg!(windows) {
        expected.extend(["hermes:default:win-1", "hermes:ops:win-2"]);
        expected.sort();
    }
    assert_eq!(
        ids(&with_env),
        expected,
        "positive control: HERMES_HOME root and profile were read"
    );
    for (table, column) in [
        ("sessions", "id"),
        ("sessions", "input_tokens"),
        ("session_turn_leases", "expires_at"),
        ("async_delegations", "state"),
        ("session_model_usage", "input_tokens"),
    ] {
        assert!(
            reads
                .iter()
                .any(|r| r.db_file == "state.db" && r.table == table && r.column == column),
            "positive control: {table}.{column} was not read: {reads:?}"
        );
    }

    let violations: Vec<_> = reads
        .iter()
        .filter(|r| denied(&r.table, &r.column))
        .collect();
    assert!(
        violations.is_empty(),
        "denied SQLite reads: {violations:#?}"
    );
    let outside_allowlist: Vec<_> = reads
        .iter()
        .filter(|r| !allowed(&r.table, &r.column))
        .collect();
    assert!(
        outside_allowlist.is_empty(),
        "reads outside the allowlist: {outside_allowlist:#?}"
    );
}
