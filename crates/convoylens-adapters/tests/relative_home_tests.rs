//! A relative scan home. All fixtures are SYNTHETIC.
//!
//! This file is its own test binary with a single test because it changes the process-wide
//! current directory (no other test may run concurrently in this process). Unix only (the
//! end-to-end comparison uses exact paths); on every OS the pure unit tests
//! `locations::tests::relative_home_is_made_absolute` and
//! `admit::tests::immutable_uri_refuses_relative_paths` cover the same rule.
#![cfg(unix)]

mod common;

use common::kit::{WalState, pin_mtimes, sessions_json, set_wal_state};
use convoylens_adapters::hermes::HermesAdapter;
use convoylens_adapters::{AdapterRegistry, ScanEnv};
use std::path::Path;

const NOW: f64 = 1_796_918_400.0;

/// Two synthetic homes with differently filled Hermes databases (each with a different session
/// deleted), fully checkpointed WAL databases without sidecars, so they are read through the
/// immutable `file:` URI — the path that used to turn `home-a/.hermes/state.db` into
/// `/home-a/.hermes/state.db`. Scanned via a **relative** home, each home yields exactly its own
/// content (equal to a scan via the absolute path), and the two homes differ.
#[test]
fn relative_home_reads_its_own_databases() {
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    let mutations = [
        (
            "home-a",
            "DELETE FROM sessions WHERE rowid = (SELECT MIN(rowid) FROM sessions)",
        ),
        (
            "home-b",
            "DELETE FROM sessions WHERE rowid = (SELECT MAX(rowid) FROM sessions)",
        ),
    ];
    for (name, mutation) in mutations {
        let home = base.join(name);
        common::core_set::create_synthetic_core_set_home(&home, NOW);
        set_wal_state(
            &home.join(".hermes").join("state.db"),
            WalState::NoSidecars,
            mutation,
        );
        pin_mtimes(&home, NOW);
    }
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(HermesAdapter));

    let previous = std::env::current_dir().unwrap();
    std::env::set_current_dir(&base).unwrap();
    let mut relative_results = Vec::new();
    for (name, _) in mutations {
        let env = ScanEnv::isolated(Path::new(name));
        assert!(env.home().is_absolute(), "home made absolute: {name}");
        assert_eq!(env.home(), base.join(name).as_path());
        let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
        relative_results.push((name, snap));
    }
    std::env::set_current_dir(previous).unwrap();

    let mut contents = Vec::new();
    for (name, snap) in relative_results {
        let home = base.join(name);
        let db = home.join(".hermes").join("state.db");
        assert!(
            snap.sessions.iter().any(|s| Path::new(&s.path) == db),
            "{name}: its own database was read: {:?}",
            snap.warnings
        );
        let absolute =
            registry.collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), None);
        let content = sessions_json(&snap, &home);
        assert_eq!(content, sessions_json(&absolute, &home), "{name}");
        contents.push(content);
    }
    assert_ne!(
        contents[0], contents[1],
        "positive control: the two homes are filled differently"
    );
}
