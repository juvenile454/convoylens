//! A store sub-folder an adapter derives from its configured location is
//! admitted **below** that location (`admit_dir(location, sub)`), never as a root of its own.
//! T3 Code is the adapter that lists `<base>/userdata`: for the default (`~/.t3`), the variable
//! (`T3CODE_HOME`) and a custom base, a `userdata` that is a link is refused for reading,
//! watching and detection and reported as a `Rejected` store; the base itself may still be a
//! link (root policy). Every fixture is SYNTHETIC.
#![cfg(unix)]

use convoylens_adapters::admit::Rejection;
use convoylens_adapters::common::{Adapter, Presence};
use convoylens_adapters::locations::{CustomLocation, ScanEnv, admission_root};
use convoylens_adapters::t3::T3Adapter;
use convoylens_adapters::{AdapterRegistry, Role};
use convoylens_core::sources::{PathRef, StoreStatus};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

/// A minimal SYNTHETIC T3 V1 database with one thread.
fn t3_db(path: &Path, thread_id: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TABLE projection_threads(thread_id TEXT, title TEXT);
             INSERT INTO projection_threads VALUES('{thread_id}', 'SYNTHETIC title');"
        ))
        .unwrap();
}

fn custom(base: &Path) -> CustomLocation {
    CustomLocation {
        adapter_id: "t3-code".into(),
        path: base.to_path_buf(),
        role: Role::DataRoot,
    }
}

struct Outcome {
    session_ids: Vec<String>,
    stores: Vec<(String, StoreStatus)>,
    watched: Vec<PathBuf>,
}

fn scan(env: &ScanEnv) -> Outcome {
    let registry = AdapterRegistry::all();
    let snap = registry.collect_snapshot_with_env(env, None, None);
    let t3 = snap.adapters.iter().find(|a| a.id == "t3-code").unwrap();
    let mut watched = registry.watch_dirs_non_recursive(env);
    watched.extend(registry.watch_roots(env));
    Outcome {
        session_ids: snap.sessions.iter().map(|s| s.id.clone()).collect(),
        stores: t3
            .stores
            .iter()
            .map(|s| (s.path.display_local(), s.status.clone()))
            .collect(),
        watched,
    }
}

#[test]
fn admission_root_of_t3_is_the_base_folder() {
    let base = Path::new("/srv/synthetic/t3-base");
    assert_eq!(admission_root("t3-code", &base.join("userdata")), base);
    // Anything else keeps the candidate itself as its root.
    assert_eq!(admission_root("t3-code", base), base);
    let claude = Path::new("/srv/synthetic/claude");
    assert_eq!(admission_root("claude-code", claude), claude);
    assert_eq!(
        admission_root("codex", &claude.join("userdata")),
        claude.join("userdata")
    );
}

#[test]
fn linked_userdata_is_refused_for_every_origin() {
    for origin in ["default", "env", "custom"] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outside = tmp.path().join("outside");
        t3_db(&outside.join("state.sqlite"), "SYNTHETIC_OUTSIDE");
        let base = match origin {
            "default" => home.join(".t3"),
            "env" => tmp.path().join("env-base"),
            _ => tmp.path().join("custom-base"),
        };
        std::fs::create_dir_all(&base).unwrap();
        let userdata = base.join("userdata");
        symlink(&outside, &userdata).unwrap();
        let env = match origin {
            "default" => ScanEnv::isolated(&home),
            "env" => ScanEnv::isolated(&home).with_var("T3CODE_HOME", &base),
            _ => ScanEnv::isolated(&home).with_custom(custom(&base)),
        };

        let out = scan(&env);
        // Reading: nothing from `outside`.
        assert!(
            !out.session_ids
                .iter()
                .any(|id| id.contains("SYNTHETIC_OUTSIDE")),
            "{origin}: {:?}",
            out.session_ids
        );
        // The location is reported: `userdata` refused as a link below the location.
        let shown = PathRef::new(&userdata, &home).display_local();
        assert!(
            out.stores.iter().any(|(path, status)| path == &shown
                && *status
                    == StoreStatus::Rejected {
                        reason: Rejection::SymlinkBelowRoot.reason().to_string()
                    }),
            "{origin}: {:?}",
            out.stores
        );
        // Nothing below the link is probed or reported.
        assert!(
            !out.stores
                .iter()
                .any(|(path, _)| path.starts_with(&format!("{shown}/"))),
            "{origin}: {:?}",
            out.stores
        );
        // Watching: never through the link.
        assert!(
            !out.watched
                .iter()
                .any(|w| w.starts_with(&userdata) || w.starts_with(&outside)),
            "{origin}: {:?}",
            out.watched
        );
        // Detection: an indicator for the refused folder itself (so it is reported), never a
        // database seen through it.
        match T3Adapter.detect(&env) {
            Presence::Indicators { detail } => {
                let detail = detail.unwrap_or_default();
                assert!(!detail.contains("state.sqlite"), "{origin}: {detail}");
            }
            Presence::Absent => panic!("{origin}: refused userdata must be reported"),
        }
    }
}

/// Control (root policy): the configured base itself may be a link; a real `userdata` below it
/// is read and watched, for a custom base and for the default.
#[test]
fn a_linked_base_with_a_real_userdata_is_read() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let real = tmp.path().join("real-base");
    t3_db(
        &real.join("userdata").join("state.sqlite"),
        "SYNTHETIC_REAL",
    );
    let alias = tmp.path().join("alias-base");
    symlink(&real, &alias).unwrap();
    let out = scan(&ScanEnv::isolated(&home).with_custom(custom(&alias)));
    assert!(
        out.session_ids
            .iter()
            .any(|id| id.contains("SYNTHETIC_REAL")),
        "{:?}",
        out.session_ids
    );
    assert!(
        out.watched.contains(&alias.join("userdata")),
        "{:?}",
        out.watched
    );

    let default_real = tmp.path().join("default-real");
    t3_db(
        &default_real.join("userdata").join("state.sqlite"),
        "SYNTHETIC_DEFAULT",
    );
    let home2 = tmp.path().join("home2");
    std::fs::create_dir_all(&home2).unwrap();
    symlink(&default_real, home2.join(".t3")).unwrap();
    let out = scan(&ScanEnv::isolated(&home2));
    assert!(
        out.session_ids
            .iter()
            .any(|id| id.contains("SYNTHETIC_DEFAULT")),
        "{:?}",
        out.session_ids
    );
}

/// Admission before deduplication: a refused `userdata` alias of the default store never
/// displaces the default (both reach the same folder).
#[test]
fn a_refused_userdata_alias_never_displaces_the_admitted_store() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let default_userdata = home.join(".t3").join("userdata");
    t3_db(&default_userdata.join("state.sqlite"), "SYNTHETIC_KEPT");
    let base = tmp.path().join("env-base");
    std::fs::create_dir_all(&base).unwrap();
    symlink(&default_userdata, base.join("userdata")).unwrap();
    // The variable comes first in T3's priority order.
    let out = scan(&ScanEnv::isolated(&home).with_var("T3CODE_HOME", &base));
    assert!(
        out.session_ids
            .iter()
            .any(|id| id.contains("SYNTHETIC_KEPT")),
        "{:?}",
        out.session_ids
    );
    assert!(out.watched.contains(&default_userdata), "{:?}", out.watched);
}
