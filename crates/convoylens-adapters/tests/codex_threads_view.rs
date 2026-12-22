//! Codex resolves its expected `threads` table through `admit::schema_object`
//! like every other SQLite adapter: a view (or virtual table) under that name makes the store
//! an unknown format — one warning, no query through it — instead of an unreadable store.
//!
//! All fixtures are SYNTHETIC.

mod common;

use common::kit::{assert_absent, collect_channels};
use convoylens_adapters::{AdapterRegistry, ScanEnv};
use convoylens_core::model::CollectionSnapshot;
use convoylens_core::sources::StoreStatus;
use rusqlite::Connection;
use std::fs;
use std::path::Path;

const NOW: f64 = 1_796_918_400.0;
/// Text behind the `threads` view (SYNTHETIC): it must never reach any channel.
const CANARY: &str = "CANARY_GRC_FORBIDDEN_CODEX_THREADS_VIEW";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Threads {
    /// A real table spelled `THREADS` (names resolve case-insensitively).
    UpperCaseTable,
    /// A view named `threads` over another table.
    View,
}

/// SYNTHETIC Codex home: one rollout plus `state_5.sqlite` with `threads` as `kind`.
fn codex_home(home: &Path, kind: Threads) {
    let codex = home.join(".codex");
    let sessions = codex.join("sessions").join("2026").join("12").join("10");
    fs::create_dir_all(&sessions).unwrap();
    let rollout = format!(
        "{}\n{}\n",
        serde_json::json!({
            "timestamp": "2026-12-10T10:00:00Z",
            "type": "session_meta",
            "payload": {"id": "grc-view-thread", "cwd": "/synthetic/grc", "cli_version": "0.50.0"}
        }),
        serde_json::json!({
            "timestamp": "2026-12-10T10:01:00Z",
            "type": "turn_context",
            "payload": {"turn_id": "t1", "model": "gpt-5"}
        }),
    );
    fs::write(
        sessions.join("rollout-2026-12-10T10-00-00-grc-view-thread.jsonl"),
        rollout,
    )
    .unwrap();

    let conn = Connection::open(codex.join("state_5.sqlite")).unwrap();
    let base = match kind {
        Threads::UpperCaseTable => "THREADS",
        Threads::View => "saved_threads",
    };
    conn.execute_batch(&format!(
        "CREATE TABLE {base} (
            id TEXT PRIMARY KEY, rollout_path TEXT, created_at INTEGER, updated_at INTEGER,
            model TEXT, tokens_used INTEGER, archived INTEGER, cwd TEXT, name TEXT
        );"
    ))
    .unwrap();
    if kind == Threads::View {
        conn.execute_batch(
            "CREATE VIEW threads AS SELECT id, rollout_path, created_at, updated_at, model,
                tokens_used, archived, cwd, name FROM saved_threads;",
        )
        .unwrap();
    }
    let name = match kind {
        Threads::UpperCaseTable => "Synthetic control thread name",
        Threads::View => CANARY,
    };
    conn.execute(
        &format!(
            "INSERT INTO {base} VALUES ('grc-view-thread', NULL, ?1, ?1, 'gpt-5', 10, 0,
                '/synthetic/grc', ?2)"
        ),
        rusqlite::params![(NOW - 600.0) as i64, name],
    )
    .unwrap();
}

fn state_db_status(snap: &CollectionSnapshot) -> StoreStatus {
    snap.adapters
        .iter()
        .find(|a| a.id == "codex")
        .expect("codex adapter")
        .stores
        .iter()
        .find(|s| format!("{:?}", s.path).contains("state_5.sqlite"))
        .expect("state_5.sqlite reported")
        .status
        .clone()
}

#[test]
fn codex_threads_view_is_an_unknown_format() {
    // Control: a real table (spelled in upper case) is recognized and read.
    let home = tempfile::tempdir().unwrap();
    codex_home(home.path(), Threads::UpperCaseTable);
    let snap = AdapterRegistry::all().collect_snapshot_with_env(
        &ScanEnv::isolated(home.path()),
        Some(NOW),
        None,
    );
    assert!(
        matches!(state_db_status(&snap), StoreStatus::Recognized { .. }),
        "control: {:?}",
        state_db_status(&snap)
    );
    assert!(
        snap.sessions
            .iter()
            .any(|s| s.title.as_deref() == Some("Synthetic control thread name")),
        "control: thread name read from the real table"
    );

    // A view under the expected name: unknown format, exactly one warning, never queried.
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    codex_home(home.path(), Threads::View);
    let (snap, channels) = collect_channels(&ScanEnv::isolated(home.path()), NOW, data.path());
    assert!(
        matches!(state_db_status(&snap), StoreStatus::UnknownFormat { .. }),
        "a view as threads is an unknown format: {:?}",
        state_db_status(&snap)
    );
    let unknown: Vec<&String> = snap
        .warnings
        .iter()
        .filter(|w| w.contains("state_5.sqlite"))
        .collect();
    assert_eq!(unknown.len(), 1, "{:?}", snap.warnings);
    assert!(
        unknown[0].contains("format is not recognized"),
        "{:?}",
        unknown[0]
    );
    assert!(
        !snap.warnings.iter().any(|w| w.contains("read refused")),
        "the view was queried: {:?}",
        snap.warnings
    );
    assert_absent(&channels.named(), &[CANARY]);
    // The rollout still yields the session (the store is unknown, not the adapter).
    assert!(
        snap.sessions
            .iter()
            .any(|s| s.id.ends_with("grc-view-thread")),
        "session from the rollout"
    );
}
