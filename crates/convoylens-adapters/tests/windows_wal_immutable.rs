//! Windows only: a checkpointed WAL database without sidecars below a verbatim
//! (`\\?\C:\…`) root must be opened through the `mode=ro&immutable=1` path (SYNTHETIC data).
//!
//! Runs natively on Windows only (`cfg(windows)`); elsewhere it is compiled by the
//! cross-target probe at most. The temp directory is a local drive path, never a network path:
//! the test refuses to run on anything but a verbatim *disk* prefix.
#![cfg(windows)]

mod common;

use common::kit::{WalState, dir_inventory, set_wal_state, sidecar};
use convoylens_adapters::admit::open_sqlite_readonly;
use rusqlite::Connection;

#[test]
fn checkpointed_wal_db_under_verbatim_root_opens_immutable_without_sidecars() {
    let tmp = tempfile::tempdir().unwrap();
    // `canonicalize` yields the verbatim form `\\?\C:\…` on Windows.
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let text = root.to_string_lossy().into_owned();
    let drive = text.strip_prefix(r"\\?\").expect("verbatim root");
    let b = drive.as_bytes();
    assert!(
        b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\',
        "temp dir must be a verbatim local disk path"
    );

    let db = root.join("synthetic_wal.db");
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE t(id INTEGER PRIMARY KEY, label TEXT); \
             INSERT INTO t VALUES (1, 'SYNTHETIC-1'), (2, 'SYNTHETIC-2'), (3, 'SYNTHETIC-3');",
        )
        .unwrap();
    }
    set_wal_state(&db, WalState::NoSidecars, "DELETE FROM t WHERE id = 3");
    assert!(!sidecar(&db, "-wal").exists());
    assert!(!sidecar(&db, "-shm").exists());
    let before = dir_inventory(&root);

    let conn = open_sqlite_readonly(&root, &db).expect("immutable open must succeed");
    let labels: Vec<String> = conn
        .prepare("SELECT label FROM t ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(labels, ["SYNTHETIC-1", "SYNTHETIC-2"]);
    let query_only: i64 = conn
        .query_row("PRAGMA query_only", [], |r| r.get(0))
        .unwrap();
    assert_eq!(query_only, 1);
    assert!(conn.execute("DELETE FROM t", []).is_err());
    drop(conn);

    // No `-wal`/`-shm` created, the database unchanged: only the immutable path does that
    // for a WAL database (a normal read-only open would create `-shm`).
    assert_eq!(dir_inventory(&root), before);
    assert!(!sidecar(&db, "-wal").exists());
    assert!(!sidecar(&db, "-shm").exists());
}
