//! Cursor and Antigravity decode workspace URIs through the central
//! `common::decode_file_uri_for` with the scan's `HostOs` (SYNTHETIC fixtures only).
//!
//! The URIs are stored strings only: no test touches a network path. The same home is
//! scanned with Linux and then Windows conventions, so a value decoded for one OS must never
//! come back from an in-memory cache for the other.

#[path = "antigravity_support/mod.rs"]
mod antigravity_support;
mod common;
mod cursor_support;

use convoylens_adapters::antigravity::AntigravityAdapter;
use convoylens_adapters::convoylens_core::model::CollectionSnapshot;
use convoylens_adapters::locations::HostOs;
use convoylens_adapters::{AdapterRegistry, ScanEnv};
use cursor_support::{
    create_item_table, gen2_index, global_db, header_value, ms_ago, open_db, put_item, user_dir,
    write_workspace,
};
use rusqlite::Connection;
use serde_json::json;

fn cwd_of(snap: &CollectionSnapshot, id: &str) -> Option<String> {
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("session {id} missing"))
        .cwd
        .clone()
}

fn env_for(home: &std::path::Path, os: HostOs) -> ScanEnv {
    ScanEnv::isolated(home).with_os(os)
}

#[test]
fn cursor_workspace_uris_follow_the_scan_os_and_refuse_remote_and_unc() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    for os in [HostOs::Linux, HostOs::Windows] {
        let env = env_for(&home, os);
        let user = user_dir(&env);
        let conn = open_db(&global_db(&user));
        create_item_table(&conn);
        put_item(
            &conn,
            "composer.composerHeaders",
            &gen2_index(vec![
                // Remote workspace: `fsPath` is a path on another machine.
                header_value(
                    "remote",
                    Some("Synthetic: remote"),
                    ms_ago(60.0),
                    json!({"id": "ws-r", "uri": {"fsPath": "/remote/proj", "scheme": "vscode-remote"}}),
                ),
                header_value(
                    "verbatim",
                    Some("Synthetic: verbatim"),
                    ms_ago(70.0),
                    json!({"id": "ws-v", "uri": {"fsPath": r"\\?\C:\Users\alice\v proj", "scheme": "FILE"}}),
                ),
                header_value(
                    "unc",
                    Some("Synthetic: unc"),
                    ms_ago(80.0),
                    json!({"id": "ws-u"}),
                ),
                header_value(
                    "encoded",
                    Some("Synthetic: encoded"),
                    ms_ago(90.0),
                    json!({"id": "ws-e"}),
                ),
            ]),
        );
        drop(conn);
        write_workspace(
            &user,
            "ws-r",
            Some("vscode-remote://ssh-remote+box/remote/proj"),
            None,
        );
        write_workspace(&user, "ws-u", Some("file://server/share/proj"), None);
        write_workspace(
            &user,
            "ws-e",
            Some("file:///c%3A/Users/alice/%C3%A4%20proj%5Csub"),
            None,
        );

        let mut registry = AdapterRegistry::empty();
        registry.register(Box::new(convoylens_adapters::cursor::CursorAdapter));
        let snap = registry.collect_snapshot_with_env(&env, Some(cursor_support::NOW), None);

        assert_eq!(cwd_of(&snap, "cursor:default:remote"), None, "{os:?}");
        assert_eq!(cwd_of(&snap, "cursor:default:unc"), None, "{os:?}");
        let (verbatim, encoded) = match os {
            HostOs::Windows => ("C:/Users/alice/v proj", "c:/Users/alice/ä proj/sub"),
            _ => (r"C:\Users\alice\v proj", r"c:/Users/alice/ä proj\sub"),
        };
        assert_eq!(
            cwd_of(&snap, "cursor:default:verbatim").as_deref(),
            Some(verbatim),
            "{os:?}"
        );
        assert_eq!(
            cwd_of(&snap, "cursor:default:encoded").as_deref(),
            Some(encoded),
            "{os:?}"
        );
    }
}

#[test]
fn antigravity_workspace_uris_follow_the_scan_os_and_refuse_remote_and_unc() {
    use antigravity_support::{Row, app_base, write_summaries};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let db = write_summaries(
        &app_base(&home),
        &[
            Row::new("a-remote", "Synthetic: remote", 60.0),
            Row::new("a-unc", "Synthetic: unc", 70.0),
            Row::new("a-win", "Synthetic: win", 80.0),
        ],
    );
    let conn = Connection::open(&db).unwrap();
    for (id, uris) in [
        (
            "a-remote",
            r#"["vscode-remote://ssh-remote+box/x", "file:///synthetic/%C3%A4%20b"]"#,
        ),
        ("a-unc", r#"["file://server/share/x", "file:////server/y"]"#),
        ("a-win", r#"["file:///C:%5CUsers%5Cbob%5Cp"]"#),
    ] {
        conn.execute(
            "UPDATE conversation_summaries SET workspace_uris = ?1 WHERE conversation_id = ?2",
            [uris, id],
        )
        .unwrap();
    }
    drop(conn);

    for os in [HostOs::Linux, HostOs::Windows] {
        let mut registry = AdapterRegistry::empty();
        registry.register(Box::new(AntigravityAdapter));
        let snap = registry.collect_snapshot_with_env(
            &env_for(&home, os),
            Some(antigravity_support::NOW),
            None,
        );
        assert_eq!(
            cwd_of(&snap, "antigravity:default:a-remote").as_deref(),
            Some("/synthetic/ä b"),
            "{os:?}"
        );
        assert_eq!(cwd_of(&snap, "antigravity:default:a-unc"), None, "{os:?}");
        let win = match os {
            HostOs::Windows => "C:/Users/bob/p",
            _ => r"C:\Users\bob\p",
        };
        assert_eq!(
            cwd_of(&snap, "antigravity:default:a-win").as_deref(),
            Some(win),
            "{os:?}"
        );
    }
}
