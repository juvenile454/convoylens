//! Every role of `locations::CUSTOM_LOCATION_ROLES` is really read: for each (adapter,
//! role) pair of the table a SYNTHETIC custom location — a store folder or file of a separate
//! SYNTHETIC fixture home — is the only place the scan can find the adapter's data, and the
//! adapter reports sessions and a recognized store with origin `Custom` from it. A role added to
//! the table without a fixture here fails the test, so table and adapters cannot drift apart.
//!
//! Every fixture is SYNTHETIC (`common::core_set`, `extended_set`, `extended_set_extra`, `cline_v4`). Unix only
//! (exact path strings): the fixture layout of the editor adapters follows the host OS and is
//! exercised on Linux/macOS here; nothing touches a network path.
#![cfg_attr(not(unix), allow(unused_imports, dead_code))]

mod common;

use common::layout;
use convoylens_adapters::locations::{CUSTOM_LOCATION_ROLES, CustomLocation};
use convoylens_adapters::{AdapterRegistry, Origin, Role, ScanEnv};
use convoylens_core::model::AdapterDiscovery;
use std::path::{Path, PathBuf};

const NOW: f64 = 1_780_000_000.0;

/// A complete SYNTHETIC fixture home holding a store of every adapter.
fn build_source(src: &Path) -> ScanEnv {
    std::fs::create_dir_all(src).unwrap();
    let env = layout::host_env(src);
    common::core_set::create_synthetic_core_set_home(src, NOW);
    common::extended_set::create_synthetic_extended_set_home_for(&env, NOW);
    common::extended_set_extra::create_opencode_v2_store(&env, NOW);
    common::extended_set_extra::create_cursor_global_db(&env, NOW);
    common::cline_v4::create_synthetic_cline_v4_home(&env, NOW);
    env
}

/// The place in the fixture home that a user would choose as a custom location of `role`.
fn location_for(adapter_id: &str, role: Role, src: &ScanEnv) -> PathBuf {
    let h = src.home();
    match (adapter_id, role) {
        ("claude-code", Role::AgentRoot) => h.join(".claude"),
        ("codex", Role::AgentRoot) => h.join(".codex"),
        // The state database folder alone (no rollouts): threads come from `state_5.sqlite`.
        ("codex", Role::SqliteDir) => h.join(".codex"),
        ("grok", Role::AgentRoot) => h.join(".grok"),
        ("copilot-cli", Role::AgentRoot) => h.join(".copilot"),
        ("aider", Role::AnalyticsFile) => h.join(".aider").join("analytics.jsonl"),
        ("hermes", Role::AgentRoot) => h.join(".hermes"),
        // The base folder, like `T3CODE_HOME` (the adapter reads `<base>/userdata`).
        ("t3-code", Role::DataRoot) => h.join(".t3"),
        ("opencode", Role::DataRoot) => layout::opencode_data_dir(src),
        ("opencode", Role::SqliteFile) => common::extended_set_extra::opencode_v2_db(src),
        ("gemini-cli", Role::DataRoot) => layout::gemini_tmp_dir(src),
        ("antigravity", Role::DataRoot) => layout::antigravity_dir(src),
        ("cursor", Role::EditorUserRoot) => layout::cursor_user_dir(src),
        ("cline", Role::AgentRoot) => h.join(".cline"),
        ("cline", Role::DataRoot) => layout::cline_data_dir(src),
        ("cline", Role::SqliteDir) => layout::cline_data_dir(src).join("db"),
        ("cline", Role::EditorUserRoot) => layout::editor_user_dir(src, layout::VSCODE),
        // Roo Code's custom storage folder holds `tasks/<id>/`.
        ("roo-code", Role::DataRoot) => layout::roo_tasks_dir(src).parent().unwrap().to_path_buf(),
        ("roo-code", Role::EditorUserRoot) => layout::editor_user_dir(src, layout::VSCODE),
        (id, role) => panic!(
            "no SYNTHETIC fixture for the custom role {role:?} of {id}: add one when the role \
             table grows"
        ),
    }
}

fn discovery<'a>(
    snap: &'a convoylens_core::model::CollectionSnapshot,
    id: &str,
) -> &'a AdapterDiscovery {
    snap.adapters
        .iter()
        .find(|a| a.id == id)
        .unwrap_or_else(|| panic!("discovery {id}"))
}

#[cfg(unix)]
#[test]
fn every_offered_custom_role_is_really_read() {
    let dir = tempfile::tempdir().unwrap();
    let src = build_source(&dir.path().join("src"));
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let registry = AdapterRegistry::all();

    // Control: the empty scanned home finds nothing for any adapter.
    let empty = registry.collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), None);
    assert!(empty.sessions.is_empty(), "{:?}", empty.sessions);

    let mut checked = 0usize;
    for (adapter_id, roles) in CUSTOM_LOCATION_ROLES {
        for &role in *roles {
            let label = format!("{adapter_id} {role:?}");
            let loc = location_for(adapter_id, role, &src);
            assert!(loc.exists(), "{label}: fixture {}", loc.display());
            let env = ScanEnv::isolated(&home).with_custom(CustomLocation {
                adapter_id: adapter_id.to_string(),
                path: loc.clone(),
                role,
            });
            let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
            let d = discovery(&snap, adapter_id);
            assert!(d.session_count > 0, "{label}: no session read");
            assert!(d.detected, "{label}");
            assert!(
                d.stores
                    .iter()
                    .any(|s| s.origin == Origin::Custom && s.status.is_recognized()),
                "{label}: {:?}",
                d.stores
            );
            assert!(
                d.locations
                    .iter()
                    .any(|l| l.origin == Origin::Custom && l.role == role),
                "{label}: {:?}",
                d.locations
            );
            // Nothing is attributed to a location other than the custom one.
            assert!(
                d.stores.iter().all(|s| s.origin == Origin::Custom),
                "{label}: {:?}",
                d.stores
            );
            // No other adapter picks the location up.
            for other in snap.adapters.iter().filter(|a| a.id != *adapter_id) {
                assert_eq!(other.session_count, 0, "{label}: {} read it", other.id);
            }
            checked += 1;
        }
    }
    let offered: usize = CUSTOM_LOCATION_ROLES.iter().map(|(_, r)| r.len()).sum();
    assert_eq!(checked, offered);
    assert!(offered >= 19, "every adapter offers at least one role");
}
