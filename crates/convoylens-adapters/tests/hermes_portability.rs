//! Hermes portability: search locations (`HERMES_HOME`, Windows platform folder,
//! `~/.hermes`), profiles, deduplication, store status and WAL handling for profile databases.
//! All fixtures are SYNTHETIC (see `hermes_support`).

mod common;
#[path = "hermes_support/mod.rs"]
mod hermes_support;

use common::kit::{
    Channels, WAL_STATES, WalState, apply_checkpointed, assert_absent, collect_channels_with,
    dir_inventory, pin_mtimes, sessions_json, set_wal_state,
};
use convoylens_adapters::convoylens_core::model::{CollectionSnapshot, Session};
use convoylens_adapters::convoylens_core::sources::{PathRef, StoreReport, StoreStatus};
use convoylens_adapters::hermes::HermesAdapter;
use convoylens_adapters::locations::{CustomLocation, HostOs};
use convoylens_adapters::{Adapter, AdapterRegistry, Origin, Role, ScanEnv};
use hermes_support::{
    NOW, Sess, all_canaries, create_db_without_id_column, create_empty_state_db, create_foreign_db,
    create_state_db,
};
use std::path::{Path, PathBuf};

const FORMAT: &str = "Hermes state.db (sessions table)";

fn registry() -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(HermesAdapter));
    registry
}

fn scan(env: &ScanEnv) -> CollectionSnapshot {
    registry().collect_snapshot_with_env(env, Some(NOW), None)
}

fn ids(snap: &CollectionSnapshot) -> Vec<String> {
    let mut ids: Vec<String> = snap.sessions.iter().map(|s| s.id.clone()).collect();
    ids.sort();
    ids
}

fn stores(snap: &CollectionSnapshot) -> &[StoreReport] {
    &snap.adapters[0].stores
}

/// Home-relative path (`/` separators) of a store inside the scanned home.
fn rel(store: &StoreReport) -> &str {
    match &store.path {
        PathRef::Home { rel } => rel,
        PathRef::External { .. } => panic!("store is outside the home"),
    }
}

fn session<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("session {id} missing in {:?}", ids(snap)))
}

fn recognized() -> StoreStatus {
    StoreStatus::Recognized {
        format: FORMAT.to_string(),
    }
}

fn candidates(env: &ScanEnv) -> Vec<(PathBuf, Origin, Role)> {
    HermesAdapter
        .location_candidates(env)
        .into_iter()
        .map(|c| (c.path, c.origin, c.role))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Search locations (pure; explicit `HostOs`)
// ---------------------------------------------------------------------------------------------

#[test]
fn candidates_follow_priority_order_and_platform_conventions() {
    let home = Path::new("/h");
    let default = (home.join(".hermes"), Origin::Default, Role::AgentRoot);
    let platform = (
        home.join("AppData").join("Local").join("hermes"),
        Origin::PlatformDefault,
        Role::AgentRoot,
    );

    // Windows: HERMES_HOME → %LOCALAPPDATA%\hermes (platform default) → ~/.hermes.
    let win = ScanEnv::isolated(home).with_os(HostOs::Windows);
    assert_eq!(candidates(&win), vec![platform.clone(), default.clone()]);
    let win_env = win.with_var("HERMES_HOME", r"C:\data\hermes");
    assert_eq!(
        candidates(&win_env),
        vec![
            (
                PathBuf::from(r"C:\data\hermes"),
                Origin::env("HERMES_HOME"),
                Role::AgentRoot
            ),
            platform,
            default.clone(),
        ]
    );

    // Linux and macOS have no platform folder for Hermes (`~/.hermes` is the platform default).
    for os in [HostOs::Linux, HostOs::Macos] {
        let env = ScanEnv::isolated(home).with_os(os);
        assert_eq!(candidates(&env), vec![default.clone()], "{os:?}");
    }
    let linux = ScanEnv::isolated(home)
        .with_os(HostOs::Linux)
        .with_var("HERMES_HOME", "/srv/hermes");
    assert_eq!(
        candidates(&linux),
        vec![
            (
                PathBuf::from("/srv/hermes"),
                Origin::env("HERMES_HOME"),
                Role::AgentRoot
            ),
            default,
        ]
    );
}

#[test]
fn invalid_hermes_home_values_never_become_candidates() {
    let home = Path::new("/h");
    let default = (home.join(".hermes"), Origin::Default, Role::AgentRoot);
    // Relative, `..`-containing and network values are discarded by `ScanEnv`.
    for (os, raw) in [
        (HostOs::Linux, "relative/hermes"),
        (HostOs::Linux, "/srv/../hermes"),
        (HostOs::Windows, r"\\srv-synthetic.invalid\share\hermes"),
        (HostOs::Windows, r"hermes"),
        (HostOs::Windows, r"\hermes"),
    ] {
        let env = ScanEnv::isolated(home)
            .with_os(os)
            .with_var("HERMES_HOME", raw);
        let found = candidates(&env);
        assert!(
            found
                .iter()
                .all(|(_, origin, _)| *origin != Origin::env("HERMES_HOME")),
            "{raw}: {found:?}"
        );
        assert!(found.contains(&default), "{raw}: default location stays");
    }
}

#[test]
fn custom_locations_come_last_and_only_as_directories() {
    let home = Path::new("/h");
    let env = ScanEnv::isolated(home)
        .with_os(HostOs::Linux)
        .with_custom(CustomLocation {
            adapter_id: "hermes".into(),
            path: PathBuf::from("/srv/custom-hermes"),
            role: Role::AgentRoot,
        })
        .with_custom(CustomLocation {
            adapter_id: "hermes".into(),
            path: PathBuf::from("/srv/state.db"),
            role: Role::SqliteFile,
        })
        .with_custom(CustomLocation {
            adapter_id: "codex".into(),
            path: PathBuf::from("/srv/other"),
            role: Role::AgentRoot,
        });
    let found = candidates(&env);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0].1, Origin::Default);
    assert_eq!(
        found[1],
        (
            PathBuf::from("/srv/custom-hermes"),
            Origin::Custom,
            Role::AgentRoot
        )
    );
}

// ---------------------------------------------------------------------------------------------
// Windows platform folder (simulated conventions; paths are native, so this runs everywhere)
// ---------------------------------------------------------------------------------------------

#[test]
fn windows_platform_folder_is_scanned_next_to_dot_hermes() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let local = home.join("AppData").join("Local").join("hermes");
    create_state_db(&local.join("state.db"), &[Sess::new("w1", "m-win")]);
    create_state_db(
        &local.join("profiles").join("dev").join("state.db"),
        &[Sess::new("w2", "m-dev")],
    );
    create_state_db(
        &home.join(".hermes").join("state.db"),
        &[Sess::new("d1", "m-default")],
    );

    let env = ScanEnv::isolated(&home).with_os(HostOs::Windows);
    let snap = scan(&env);
    assert_eq!(
        ids(&snap),
        vec!["hermes:default:d1", "hermes:default:w1", "hermes:dev:w2"]
    );
    let found: Vec<(&str, &Origin)> = stores(&snap).iter().map(|s| (rel(s), &s.origin)).collect();
    assert_eq!(
        found,
        vec![
            ("AppData/Local/hermes/state.db", &Origin::PlatformDefault),
            (
                "AppData/Local/hermes/profiles/dev/state.db",
                &Origin::PlatformDefault
            ),
            (".hermes/state.db", &Origin::Default),
        ]
    );
    assert!(stores(&snap).iter().all(|s| s.status == recognized()));
    assert!(snap.adapters[0].detected);
    assert_eq!(
        snap.adapters[0].detail.as_deref(),
        Some("3 profile store(s)")
    );
    // Both locations are listed as search places (Sources view).
    let origins: Vec<&Origin> = snap.adapters[0]
        .locations
        .iter()
        .map(|l| &l.origin)
        .collect();
    assert_eq!(origins, vec![&Origin::PlatformDefault, &Origin::Default]);

    // The same home scanned with Linux conventions never looks into `AppData`.
    let linux = scan(&ScanEnv::isolated(&home).with_os(HostOs::Linux));
    assert_eq!(ids(&linux), vec!["hermes:default:d1"]);
}

// ---------------------------------------------------------------------------------------------
// HERMES_HOME
// ---------------------------------------------------------------------------------------------

#[test]
fn hermes_home_on_a_root_adds_its_profiles_and_keeps_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let extra = dir.path().join("elsewhere").join("hermes-data");
    create_state_db(&extra.join("state.db"), &[Sess::new("x1", "m-env")]);
    create_state_db(
        &extra.join("profiles").join("ops").join("state.db"),
        &[Sess::new("x2", "m-ops")],
    );
    create_state_db(
        &home.join(".hermes").join("state.db"),
        &[Sess::new("d1", "m-default")],
    );

    let env = ScanEnv::isolated(&home).with_var("HERMES_HOME", &extra);
    let snap = scan(&env);
    assert_eq!(
        ids(&snap),
        vec!["hermes:default:d1", "hermes:default:x1", "hermes:ops:x2"]
    );
    let origins: Vec<(&Origin, bool)> = stores(&snap)
        .iter()
        .map(|s| (&s.origin, s.path.is_external()))
        .collect();
    assert_eq!(
        origins,
        vec![
            (&Origin::env("HERMES_HOME"), true),
            (&Origin::env("HERMES_HOME"), true),
            (&Origin::Default, false),
        ]
    );
    // Shareable output never carries the external root.
    let external = extra.to_string_lossy().into_owned();
    assert!(
        snap.warnings.iter().all(|w| !w.contains(&external)),
        "{:?}",
        snap.warnings
    );
}

#[test]
fn hermes_home_on_a_profile_names_the_profile() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let profile_root = dir.path().join("docker-root").join("profiles").join("work");
    create_state_db(&profile_root.join("state.db"), &[Sess::new("p1", "m-work")]);
    let env = ScanEnv::isolated(&home).with_var("HERMES_HOME", &profile_root);
    let snap = scan(&env);
    assert_eq!(ids(&snap), vec!["hermes:work:p1"]);
    assert_eq!(stores(&snap).len(), 1);
    assert_eq!(stores(&snap)[0].origin, Origin::env("HERMES_HOME"));
    assert_eq!(stores(&snap)[0].status, recognized());

    // A custom root named like a profile folder behaves the same.
    let custom_root = dir.path().join("custom").join("profiles").join("lab");
    create_state_db(&custom_root.join("state.db"), &[Sess::new("c1", "m-lab")]);
    let env = ScanEnv::isolated(&home).with_custom(CustomLocation {
        adapter_id: "hermes".into(),
        path: custom_root,
        role: Role::AgentRoot,
    });
    let snap = scan(&env);
    assert_eq!(ids(&snap), vec!["hermes:lab:c1"]);
    assert_eq!(stores(&snap)[0].origin, Origin::Custom);
}

/// `~/.hermes` with a default store (two sessions) and the profile `ops` (one session).
fn default_home(base: &Path) -> PathBuf {
    let home = base.join("home");
    create_state_db(
        &home.join(".hermes").join("state.db"),
        &[Sess::new("d1", "m-default"), Sess::new("d2", "m-default")],
    );
    create_state_db(
        &home
            .join(".hermes")
            .join("profiles")
            .join("ops")
            .join("state.db"),
        &[Sess::new("o1", "m-ops")],
    );
    pin_mtimes(&home, NOW);
    home
}

#[test]
fn hermes_home_pointing_into_the_default_location_never_counts_twice() {
    let dir = tempfile::tempdir().unwrap();
    let home = default_home(dir.path());
    let baseline = scan(&ScanEnv::isolated(&home));
    assert_eq!(
        ids(&baseline),
        vec!["hermes:default:d1", "hermes:default:d2", "hermes:ops:o1"]
    );
    assert_eq!(stores(&baseline).len(), 2);
    let expected = sessions_json(&baseline, &home);

    let root = home.join(".hermes");
    let profile = root.join("profiles").join("ops");
    for (case, value) in [("root", &root), ("profile", &profile)] {
        let snap = scan(&ScanEnv::isolated(&home).with_var("HERMES_HOME", value));
        assert_eq!(
            sessions_json(&snap, &home),
            expected,
            "{case}: sessions differ from the plain scan"
        );
        assert_eq!(stores(&snap).len(), 2, "{case}: one report per database");
        assert_eq!(snap.adapters[0].session_count, 3, "{case}");
        assert_eq!(
            snap.warnings, baseline.warnings,
            "{case}: no extra warnings"
        );
        assert_eq!(
            snap.adapters[0].detail.as_deref(),
            Some("2 profile store(s)"),
            "{case}: a store reached through two locations is detected once"
        );
        // The first location wins the origin label.
        assert_eq!(
            stores(&snap)[0].origin,
            Origin::env("HERMES_HOME"),
            "{case}"
        );
    }
}

#[cfg(unix)]
#[test]
fn an_alias_of_the_default_location_never_counts_twice() {
    let dir = tempfile::tempdir().unwrap();
    let home = default_home(dir.path());
    let baseline = scan(&ScanEnv::isolated(&home));
    let alias = dir.path().join("alias-to-hermes");
    std::os::unix::fs::symlink(home.join(".hermes"), &alias).unwrap();
    let snap = scan(&ScanEnv::isolated(&home).with_var("HERMES_HOME", &alias));
    assert_eq!(ids(&snap), ids(&baseline));
    assert_eq!(snap.adapters[0].session_count, 3);
    assert_eq!(stores(&snap).len(), 2);
}

// ---------------------------------------------------------------------------------------------
// ID collisions
// ---------------------------------------------------------------------------------------------

fn collision_warnings(snap: &CollectionSnapshot) -> Vec<&String> {
    snap.warnings
        .iter()
        .filter(|w| w.contains("session ID(s)"))
        .collect()
}

#[test]
fn colliding_ids_prefer_env_over_the_default_location() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let extra = dir.path().join("elsewhere");
    let mut env_row = Sess::new("dup", "model-from-env");
    env_row.input = Some(7);
    create_state_db(
        &extra.join("state.db"),
        &[env_row, Sess::new("only-env", "m")],
    );
    create_state_db(
        &home.join(".hermes").join("state.db"),
        &[
            Sess::new("dup", "model-from-default"),
            Sess::new("only-default", "m"),
        ],
    );

    let snap = scan(&ScanEnv::isolated(&home).with_var("HERMES_HOME", &extra));
    assert_eq!(
        ids(&snap),
        vec![
            "hermes:default:dup",
            "hermes:default:only-default",
            "hermes:default:only-env"
        ]
    );
    let winner = session(&snap, "hermes:default:dup");
    assert_eq!(winner.model.as_deref(), Some("model-from-env"));
    assert_eq!(winner.input_tokens, Some(7));
    let warnings = collision_warnings(&snap);
    assert_eq!(warnings.len(), 1, "{:?}", snap.warnings);
    // No path outside the home: the origin label stands in for the external root.
    let external = extra.to_string_lossy().into_owned();
    assert!(!warnings[0].contains(&external), "{}", warnings[0]);
    assert!(
        warnings[0].contains("<outside home: HERMES_HOME>"),
        "{}",
        warnings[0]
    );
    assert!(
        warnings[0].contains("~/.hermes/state.db"),
        "{}",
        warnings[0]
    );
    assert_eq!(stores(&snap).len(), 2, "both stores stay reported");
}

#[test]
fn colliding_ids_prefer_the_platform_folder_over_dot_hermes() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    create_state_db(
        &home
            .join("AppData")
            .join("Local")
            .join("hermes")
            .join("state.db"),
        &[Sess::new("dup", "model-from-platform")],
    );
    create_state_db(
        &home.join(".hermes").join("state.db"),
        &[Sess::new("dup", "model-from-default")],
    );
    let env = ScanEnv::isolated(&home).with_os(HostOs::Windows);
    let snap = scan(&env);
    assert_eq!(ids(&snap), vec!["hermes:default:dup"]);
    assert_eq!(
        session(&snap, "hermes:default:dup").model.as_deref(),
        Some("model-from-platform")
    );
    assert_eq!(collision_warnings(&snap).len(), 1, "{:?}", snap.warnings);

    // The same home with Linux conventions only has `~/.hermes`, so there is no collision.
    let linux = scan(&ScanEnv::isolated(&home).with_os(HostOs::Linux));
    assert_eq!(
        session(&linux, "hermes:default:dup").model.as_deref(),
        Some("model-from-default")
    );
    assert!(collision_warnings(&linux).is_empty());
}

#[test]
fn the_same_raw_id_in_different_profiles_is_not_a_collision() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    create_state_db(
        &home.join(".hermes").join("state.db"),
        &[Sess::new("same", "a")],
    );
    create_state_db(
        &home
            .join(".hermes")
            .join("profiles")
            .join("ops")
            .join("state.db"),
        &[Sess::new("same", "b")],
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(ids(&snap), vec!["hermes:default:same", "hermes:ops:same"]);
    assert!(collision_warnings(&snap).is_empty());
}

// ---------------------------------------------------------------------------------------------
// Profiles
// ---------------------------------------------------------------------------------------------

#[test]
fn tombstone_profiles_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let profiles = home.join(".hermes").join("profiles");
    create_state_db(
        &profiles.join("ops").join("state.db"),
        &[Sess::new("o1", "m")],
    );
    create_state_db(
        &profiles.join(".deleted").join("state.db"),
        &[Sess::new("gone", "m")],
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(ids(&snap), vec!["hermes:ops:o1"]);
    assert_eq!(stores(&snap).len(), 1);
}

// ---------------------------------------------------------------------------------------------
// Store status
// ---------------------------------------------------------------------------------------------

fn status_by_rel<'a>(snap: &'a CollectionSnapshot, path: &str) -> &'a StoreStatus {
    &stores(snap)
        .iter()
        .find(|s| rel(s) == path)
        .unwrap_or_else(|| panic!("no store {path}: {:?}", stores(snap)))
        .status
}

#[test]
fn every_state_db_gets_exactly_one_honest_status() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let root = home.join(".hermes");
    let profiles = root.join("profiles");
    create_state_db(&root.join("state.db"), &[Sess::new("d1", "m")]);
    create_empty_state_db(&profiles.join("empty").join("state.db"));
    create_foreign_db(&profiles.join("foreign").join("state.db"));
    create_db_without_id_column(&profiles.join("noid").join("state.db"));
    std::fs::create_dir_all(profiles.join("junk")).unwrap();
    std::fs::write(
        profiles.join("junk").join("state.db"),
        b"SYNTHETIC bytes that are not a SQLite database, padded: ".repeat(8),
    )
    .unwrap();
    // A directory named like the store: rejected, never opened.
    std::fs::create_dir_all(profiles.join("dir").join("state.db")).unwrap();

    let unknown = |expected: &str| StoreStatus::UnknownFormat {
        expected: expected.to_string(),
    };
    let expected = "a SQLite database with a sessions table that has an id column";

    // Cold, then warm (the recognized databases come from the in-process cache).
    let cold = scan(&ScanEnv::isolated(&home));
    let warm = scan(&ScanEnv::isolated(&home));
    for snap in [&cold, &warm] {
        assert_eq!(stores(snap).len(), 6, "{:?}", stores(snap));
        assert_eq!(status_by_rel(snap, ".hermes/state.db"), &recognized());
        assert_eq!(
            status_by_rel(snap, ".hermes/profiles/empty/state.db"),
            &StoreStatus::RecognizedEmpty {
                format: FORMAT.to_string()
            }
        );
        assert_eq!(
            status_by_rel(snap, ".hermes/profiles/foreign/state.db"),
            &unknown(expected)
        );
        assert_eq!(
            status_by_rel(snap, ".hermes/profiles/noid/state.db"),
            &unknown(expected)
        );
        assert_eq!(
            status_by_rel(snap, ".hermes/profiles/junk/state.db"),
            &unknown(expected)
        );
        assert!(
            matches!(
                status_by_rel(snap, ".hermes/profiles/dir/state.db"),
                StoreStatus::Rejected { .. }
            ),
            "{:?}",
            status_by_rel(snap, ".hermes/profiles/dir/state.db")
        );
        // One unknown-format warning per store and run.
        let unknown_warnings: Vec<&String> = snap
            .warnings
            .iter()
            .filter(|w| w.contains("format is not recognized"))
            .collect();
        assert_eq!(unknown_warnings.len(), 3, "{:?}", snap.warnings);
        for name in ["foreign", "noid", "junk"] {
            assert_eq!(
                unknown_warnings
                    .iter()
                    .filter(|w| w.contains(&format!("~/.hermes/profiles/{name}/state.db")))
                    .count(),
                1,
                "{name}: {unknown_warnings:?}"
            );
        }
        assert_eq!(ids(snap), vec!["hermes:default:d1"]);
    }
    assert_eq!(
        stores(&cold),
        stores(&warm),
        "a cache hit reports the same status"
    );
    assert_eq!(cold.warnings, warm.warnings);
}

#[test]
fn only_unrecognized_stores_mean_not_detected_and_an_empty_store_means_detected() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("only-foreign");
    create_foreign_db(&home.join(".hermes").join("state.db"));
    let snap = scan(&ScanEnv::isolated(&home));
    assert!(snap.sessions.is_empty());
    assert!(!snap.adapters[0].detected);
    assert_eq!(stores(&snap).len(), 1);
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);

    let home = dir.path().join("only-empty");
    create_empty_state_db(&home.join(".hermes").join("state.db"));
    let snap = scan(&ScanEnv::isolated(&home));
    assert!(snap.sessions.is_empty());
    assert!(snap.adapters[0].detected);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
}

#[cfg(unix)]
#[test]
fn a_linked_state_db_is_rejected_and_never_deduplicated_away() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let real = dir.path().join("elsewhere").join("real.db");
    create_state_db(&real, &[Sess::new("x1", "m")]);
    std::fs::create_dir_all(home.join(".hermes")).unwrap();
    std::os::unix::fs::symlink(&real, home.join(".hermes").join("state.db")).unwrap();
    // The real file is also a legitimate store of the platform folder.
    let extra = dir.path().join("hermes-env");
    std::fs::create_dir_all(&extra).unwrap();
    std::fs::copy(&real, extra.join("state.db")).unwrap();

    let snap = scan(&ScanEnv::isolated(&home).with_var("HERMES_HOME", &extra));
    assert_eq!(ids(&snap), vec!["hermes:default:x1"], "{:?}", snap.warnings);
    assert_eq!(stores(&snap).len(), 2);
    assert_eq!(stores(&snap)[0].status, recognized());
    assert!(
        matches!(stores(&snap)[1].status, StoreStatus::Rejected { .. }),
        "{:?}",
        stores(&snap)[1]
    );
    for store in stores(&snap) {
        if let StoreStatus::Rejected { reason } = &store.status {
            assert!(!reason.contains(&*home.to_string_lossy()), "{reason}");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Honest accounting (checked against the contract; no change to the accounting)
// ---------------------------------------------------------------------------------------------

#[test]
fn token_accounting_follows_the_convoylens_rules() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let mut cached = Sess::new("cached", "m");
    cached.input = Some(100);
    cached.output = Some(10);
    cached.cache_read = Some(20);
    cached.cache_write = Some(5);
    cached.reasoning = Some(7);
    let mut missing = Sess::new("missing", "m");
    missing.input = None;
    missing.cache_read = Some(20);
    missing.output = None;
    missing.cache_write = None;
    missing.reasoning = None;
    create_state_db(&home.join(".hermes").join("state.db"), &[cached, missing]);
    let snap = scan(&ScanEnv::isolated(&home));

    let s = session(&snap, "hermes:default:cached");
    // Hermes stores `input_tokens` without cache; ConvoyLens' input includes both cache kinds.
    assert_eq!(s.input_tokens, Some(125));
    assert_eq!(s.cache_read_tokens, Some(20));
    assert_eq!(s.cache_write_tokens, Some(5));
    assert_eq!(s.output_tokens, Some(10));
    // Reasoning is reported separately and never added to the total again.
    assert_eq!(s.reasoning_tokens, Some(7));
    assert_eq!(s.own_total(), Some(135));
    // Per-model usage uses the same rule (100 + 10 + 5).
    assert_eq!(s.model_usage.as_ref().unwrap()[0].input_tokens, Some(115));

    // A missing value is `None`, never 0, even when cache counters exist.
    let m = session(&snap, "hermes:default:missing");
    assert_eq!(m.input_tokens, None);
    assert_eq!(m.output_tokens, None);
    assert_eq!(m.own_total(), None);
}

// ---------------------------------------------------------------------------------------------
// Privacy
// ---------------------------------------------------------------------------------------------

#[test]
fn forbidden_content_reaches_no_output_channel_on_any_location() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let extra = dir.path().join("elsewhere");
    create_state_db(&extra.join("state.db"), &[Sess::new("x1", "m")]);
    create_state_db(
        &extra.join("profiles").join("ops").join("state.db"),
        &[Sess::new("x2", "m")],
    );
    create_state_db(
        &home
            .join("AppData")
            .join("Local")
            .join("hermes")
            .join("state.db"),
        &[Sess::new("w1", "m")],
    );
    create_state_db(
        &home.join(".hermes").join("state.db"),
        &[Sess::new("d1", "m")],
    );
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();

    let canaries = all_canaries();
    let needles: Vec<&str> = canaries.iter().map(String::as_str).collect();
    for env in [
        // Windows conventions: the platform folder and `~/.hermes` (a Unix-style variable value
        // is not a valid Windows path, so none is set here).
        ScanEnv::isolated(&home).with_os(HostOs::Windows),
        ScanEnv::isolated(&home).with_var("HERMES_HOME", &extra),
    ] {
        let (snap, channels): (CollectionSnapshot, Channels) =
            collect_channels_with(&registry(), &env, NOW, &data);
        assert!(
            snap.sessions.len() >= 2,
            "positive control: {:?}",
            ids(&snap)
        );
        assert_absent(&channels.named(), &needles);
    }
}

// ---------------------------------------------------------------------------------------------
// WAL probe for profile databases
// ---------------------------------------------------------------------------------------------

const PROFILE_WAL_MUTATION: &str =
    "DELETE FROM sessions WHERE rowid = (SELECT MIN(rowid) FROM sessions)";

/// `~/.hermes/state.db` (d1) and `~/.hermes/profiles/ops/state.db` (o1, o2).
fn profile_home(base: &Path, name: &str) -> PathBuf {
    let home = base.join(name);
    create_state_db(
        &home.join(".hermes").join("state.db"),
        &[Sess::new("d1", "m-default")],
    );
    create_state_db(
        &home
            .join(".hermes")
            .join("profiles")
            .join("ops")
            .join("state.db"),
        &[Sess::new("o1", "m-ops"), Sess::new("o2", "m-ops")],
    );
    home
}

#[test]
fn profile_databases_read_committed_wal_frames_or_refuse_without_touching_the_directory() {
    let base = tempfile::tempdir().unwrap();
    let profile_db = |home: &Path| {
        home.join(".hermes")
            .join("profiles")
            .join("ops")
            .join("state.db")
    };

    let pristine = profile_home(base.path(), "pristine");
    let baseline = scan(&ScanEnv::isolated(&pristine));
    assert_eq!(
        ids(&baseline),
        vec!["hermes:default:d1", "hermes:ops:o1", "hermes:ops:o2"]
    );

    // Expectation: the mutation applied directly (checkpointed) to a twin.
    let expected_home = profile_home(base.path(), "expected");
    apply_checkpointed(&profile_db(&expected_home), PROFILE_WAL_MUTATION);
    let expected = scan(&ScanEnv::isolated(&expected_home));
    assert_eq!(
        ids(&expected),
        vec!["hermes:default:d1", "hermes:ops:o2"],
        "positive control: the mutation changes the adapter output"
    );

    for state in WAL_STATES {
        let home = profile_home(base.path(), &format!("{state:?}"));
        let db = profile_db(&home);
        set_wal_state(&db, state, PROFILE_WAL_MUTATION);
        let dir = db.parent().unwrap();
        let before = dir_inventory(dir);
        let snap = scan(&ScanEnv::isolated(&home));
        assert_eq!(
            dir_inventory(dir),
            before,
            "{state:?}: the profile directory changed"
        );
        match state {
            WalState::NoSidecars | WalState::ActiveWal => {
                assert_eq!(
                    sessions_json(&snap, &home),
                    sessions_json(&expected, &expected_home),
                    "{state:?}: WAL content not read as committed"
                );
                assert_eq!(snap.warnings, expected.warnings, "{state:?}");
                assert!(
                    stores(&snap).iter().all(|s| s.status == recognized()),
                    "{state:?}: {:?}",
                    stores(&snap)
                );
            }
            WalState::MissingShm => {
                // The profile store is refused (not read, not guessed); the default store stays.
                assert_eq!(ids(&snap), vec!["hermes:default:d1"], "{:?}", snap.warnings);
                assert!(
                    snap.warnings.iter().any(|w| w.contains("no -shm index")),
                    "{:?}",
                    snap.warnings
                );
                assert_eq!(
                    status_by_rel(&snap, ".hermes/profiles/ops/state.db"),
                    &StoreStatus::Unreadable {
                        detail: "state.db could not be opened read-only".to_string()
                    }
                );
                assert_eq!(status_by_rel(&snap, ".hermes/state.db"), &recognized());
            }
        }
    }
}
