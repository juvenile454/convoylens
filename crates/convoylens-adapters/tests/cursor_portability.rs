//! Cursor ≥ 3 (experimental): candidates per OS, the three composer-index generations,
//! the decision matrix of the global database, limits, deduplication, store status (cold =
//! warm), WAL handling and privacy canaries. All fixtures are SYNTHETIC (see `cursor_support`).

mod common;
#[path = "cursor_support/mod.rs"]
mod cursor_support;

use common::kit::{
    WAL_STATES, WalState, assert_absent, collect_channels, dir_inventory, set_wal_state,
};
use common::{extended_set, layout};
use convoylens_adapters::convoylens_core::model::{CollectionSnapshot, Session, Status};
use convoylens_adapters::convoylens_core::sources::StoreStatus;
use convoylens_adapters::cursor::CursorAdapter;
use convoylens_adapters::locations::{CustomLocation, HostOs};
use convoylens_adapters::{Adapter, MetadataCache, Origin, Presence, Role, ScanEnv};
use cursor_support::*;
use serde_json::json;
use std::path::{Path, PathBuf};

fn session<'a>(snap: &'a CollectionSnapshot, composer_id: &str) -> &'a Session {
    let id = format!("cursor:default:{composer_id}");
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("session {id} missing: {:?}", ids(snap)))
}

fn ids(snap: &CollectionSnapshot) -> Vec<String> {
    let mut v: Vec<String> = snap.sessions.iter().map(|s| s.id.clone()).collect();
    v.sort();
    v
}

fn home_env(dir: &tempfile::TempDir) -> (PathBuf, ScanEnv) {
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let env = layout::host_env(&home);
    (home, env)
}

fn unknown_format_warnings(snap: &CollectionSnapshot) -> usize {
    snap.warnings
        .iter()
        .filter(|w| w.starts_with("Cursor: store found at") && w.contains("not recognized"))
        .count()
}

fn assert_no_counters(s: &Session) {
    assert_eq!(s.input_tokens, None, "{}", s.id);
    assert_eq!(s.output_tokens, None, "{}", s.id);
    assert_eq!(s.cache_read_tokens, None, "{}", s.id);
    assert_eq!(s.cache_write_tokens, None, "{}", s.id);
    assert_eq!(s.cost_usd, None, "{}", s.id);
    assert_eq!(s.model, None, "{}", s.id);
    assert_eq!(s.model_usage, None, "{}", s.id);
    assert_eq!(s.parent_id, None, "{}", s.id);
}

/// A global database with a full Gen-3 table, the conversation table and credential keys.
fn gen3_global(user: &Path, rows: &[Gen3Row<'_>]) -> PathBuf {
    let db = global_db(user);
    let conn = open_db(&db);
    create_item_table(&conn);
    add_secret_items(&conn);
    create_header_table(&conn);
    for row in rows {
        insert_gen3(&conn, row);
    }
    add_conversation_table(&conn, rows.first().map_or("none", |r| r.id));
    db
}

fn gen3_row<'a>(
    id: &'a str,
    name: Option<&str>,
    secs_ago: f64,
    ws: serde_json::Value,
) -> Gen3Row<'a> {
    Gen3Row {
        id,
        workspace_id: None,
        created_ms: Some(ms_ago(secs_ago + 600.0)),
        updated_ms: Some(ms_ago(secs_ago)),
        archived: false,
        subagent: false,
        value: header_value(id, name, ms_ago(secs_ago), ws),
    }
}

// ---------------------------------------------------------------------------------------------
// Candidates (pure, every OS)
// ---------------------------------------------------------------------------------------------

#[test]
fn candidates_follow_the_scan_os_only() {
    let home = Path::new("/h");
    let cands = |env: &ScanEnv| {
        CursorAdapter
            .location_candidates(env)
            .into_iter()
            .map(|c| (c.path, c.origin, c.role))
            .collect::<Vec<_>>()
    };
    let user = |base: PathBuf| base.join("Cursor").join("User");
    let linux_default = (
        user(home.join(".config")),
        Origin::Default,
        Role::EditorUserRoot,
    );

    let linux = ScanEnv::isolated(home).with_os(HostOs::Linux);
    assert_eq!(cands(&linux), vec![linux_default.clone()]);

    let xdg = ScanEnv::isolated(home)
        .with_os(HostOs::Linux)
        .with_var("XDG_CONFIG_HOME", "/xdg");
    assert_eq!(
        cands(&xdg),
        vec![
            linux_default.clone(),
            (
                user(PathBuf::from("/xdg")),
                Origin::env("XDG_CONFIG_HOME"),
                Role::EditorUserRoot
            ),
        ]
    );
    // An invalid value is dropped before any file system access (reported by `ScanEnv`).
    let bad = ScanEnv::isolated(home)
        .with_os(HostOs::Linux)
        .with_var("XDG_CONFIG_HOME", "relative/xdg");
    assert_eq!(cands(&bad), vec![linux_default.clone()]);

    let mac = ScanEnv::isolated(home)
        .with_os(HostOs::Macos)
        .with_var("XDG_CONFIG_HOME", "/xdg");
    assert_eq!(
        cands(&mac),
        vec![(
            user(home.join("Library").join("Application Support")),
            Origin::PlatformDefault,
            Role::EditorUserRoot
        )]
    );

    let win = ScanEnv::isolated(home).with_os(HostOs::Windows);
    assert_eq!(
        cands(&win),
        vec![(
            user(home.join("AppData").join("Roaming")),
            Origin::PlatformDefault,
            Role::EditorUserRoot
        )]
    );

    // No path of another OS, no remote/server or dot-dir locations.
    for (env, foreign) in [
        (
            &linux,
            &["Library", "AppData", ".cursor-server", ".cursor"][..],
        ),
        (&xdg, &["Library", "AppData"][..]),
        (&mac, &[".config", "AppData", "xdg"][..]),
        (&win, &[".config", "Library"][..]),
    ] {
        for (path, _, _) in cands(env) {
            for f in foreign {
                assert!(
                    !path.components().any(|c| c.as_os_str() == *f),
                    "{path:?} contains {f}"
                );
            }
        }
    }

    // Custom locations: only the `EditorUserRoot` role is a Cursor user directory.
    let custom = ScanEnv::isolated(home)
        .with_os(HostOs::Linux)
        .with_custom(CustomLocation {
            adapter_id: "cursor".into(),
            path: PathBuf::from("/custom/Cursor/User"),
            role: Role::EditorUserRoot,
        })
        .with_custom(CustomLocation {
            adapter_id: "cursor".into(),
            path: PathBuf::from("/custom/state.vscdb"),
            role: Role::SqliteFile,
        });
    assert_eq!(
        cands(&custom),
        vec![
            linux_default,
            (
                PathBuf::from("/custom/Cursor/User"),
                Origin::Custom,
                Role::EditorUserRoot
            ),
        ]
    );
}

// ---------------------------------------------------------------------------------------------
// Generations
// ---------------------------------------------------------------------------------------------

#[test]
fn existing_gen0_fixture_is_read_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (home, env) = home_env(&dir);
    extended_set::create_synthetic_extended_set_home(&home, NOW);
    let snap = scan(&env, None);

    assert_eq!(ids(&snap), vec!["cursor:default:cur-1"]);
    let s = session(&snap, "cur-1");
    assert_eq!(s.title.as_deref(), Some("Synthetic: Cursor Composer"));
    assert_eq!(s.cwd.as_deref(), Some("/synthetic/convoylens"));
    assert_eq!(s.channel.as_deref(), Some("agent"));
    assert_eq!(
        (s.lines_added, s.lines_removed, s.files_touched),
        (Some(52), Some(8), Some(3))
    );
    assert_eq!(s.started_at, Some(NOW - 1000.0));
    assert_eq!(s.updated_at, Some(NOW - 200.0));
    assert_no_counters(s);
    let ws_db = layout::cursor_user_dir(&env)
        .join("workspaceStorage")
        .join("ws-1")
        .join("state.vscdb");
    assert_eq!(Path::new(&s.path), ws_db);

    let all = stores(&snap);
    assert_eq!(all.len(), 1, "{all:#?}");
    let ws = store_ending(&snap, "workspaceStorage");
    assert!(
        matches!(&ws.status, StoreStatus::Recognized { format } if format.contains("composer.composerData")),
        "{ws:?}"
    );
    assert_eq!(ws.note.as_deref(), Some("1 workspace database(s)"));
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
}

#[test]
fn gen3_table_is_read_with_allowlisted_fields_only() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    let mut a = gen3_row(
        "g3-a",
        Some("Synthetic: Gen 3 A"),
        100.0,
        ws_with_path("ws-a", "/synthetic/g3-project"),
    );
    // Column values take precedence over the copy in `value`.
    a.created_ms = Some(ms_ago(5000.0));
    let mut by_id = gen3_row(
        "g3-id",
        Some("Synthetic: by id"),
        200.0,
        ws_with_id("ws-g3"),
    );
    by_id.workspace_id = Some("ws-g3");
    let mut sub = gen3_row("g3-sub", Some("Synthetic: subagent"), 300.0, json!(null));
    sub.subagent = true;
    // A deleted conversation: archived header without `name`.
    let mut del = gen3_row("g3-del", None, 9000.0, json!({}));
    del.archived = true;
    let unsafe_id = gen3_row(
        "g3-unsafe",
        Some("Synthetic: unsafe"),
        500.0,
        ws_with_id("../escape"),
    );
    let db = gen3_global(&user, &[a, by_id, sub, del, unsafe_id]);
    // `workspace.json` of the id-only header; no workspace database in it.
    let ws = workspace_dir(&user, "ws-g3");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        ws.join("workspace.json"),
        json!({"folder": "file:///synthetic/from%20id"}).to_string(),
    )
    .unwrap();

    let snap = scan(&env, None);
    assert_eq!(
        ids(&snap),
        vec![
            "cursor:default:g3-a",
            "cursor:default:g3-del",
            "cursor:default:g3-id",
            "cursor:default:g3-sub",
            "cursor:default:g3-unsafe",
        ]
    );
    for s in &snap.sessions {
        assert_eq!(Path::new(&s.path), db, "{}", s.id);
        assert_no_counters(s);
    }
    let a = session(&snap, "g3-a");
    assert_eq!(a.title.as_deref(), Some("Synthetic: Gen 3 A"));
    assert_eq!(a.cwd.as_deref(), Some("/synthetic/g3-project"));
    assert_eq!(a.started_at, Some(NOW - 5000.0));
    assert_eq!(a.updated_at, Some(NOW - 100.0));
    assert_eq!(a.channel.as_deref(), Some("agent"));
    assert_eq!((a.lines_added, a.lines_removed), (Some(40), Some(4)));
    assert_eq!(a.files_touched, None);
    assert_eq!(a.status, Status::Recent);
    assert!(a.evidence.contains("no token breakdown"), "{}", a.evidence);
    assert_eq!(
        session(&snap, "g3-id").cwd.as_deref(),
        Some("/synthetic/from id")
    );
    let sub = session(&snap, "g3-sub");
    assert_eq!(sub.agent_type.as_deref(), Some("subagent"));
    assert_eq!(sub.parent_id, None);
    assert_eq!(sub.cwd, None);
    let del = session(&snap, "g3-del");
    assert_eq!(del.title, None);
    assert_eq!(del.status, Status::Idle);
    assert!(del.evidence.starts_with("archived Cursor composer"));
    assert_eq!(session(&snap, "g3-unsafe").cwd, None);

    let global = store_ending(&snap, "globalStorage/state.vscdb");
    assert!(
        matches!(&global.status, StoreStatus::Recognized { format } if format.contains("composerHeaders table")),
        "{global:?}"
    );
    assert_eq!(global.note, None);
    let ws_store = store_ending(&snap, "workspaceStorage");
    assert!(matches!(
        ws_store.status,
        StoreStatus::RecognizedEmpty { .. }
    ));
    assert_eq!(ws_store.note.as_deref(), Some("0 workspace database(s)"));
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert!(snap.adapters.iter().any(|a| a.id == "cursor" && a.detected));
}

#[test]
fn gen3_minimal_schema_works_with_required_columns_only() {
    for (variant, ddl) in [
        (
            "minimal",
            "CREATE TABLE composerHeaders(composerId TEXT PRIMARY KEY, value TEXT);",
        ),
        (
            "by-updated",
            "CREATE TABLE composerHeaders(composerId TEXT PRIMARY KEY, lastUpdatedAt INTEGER, value TEXT);",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (_home, env) = home_env(&dir);
        let user = user_dir(&env);
        let db = global_db(&user);
        let conn = open_db(&db);
        conn.execute_batch(ddl).unwrap();
        let value = header_value("min-1", Some("Synthetic: minimal"), ms_ago(60.0), json!({}));
        conn.execute(
            "INSERT INTO composerHeaders (composerId, value) VALUES ('min-1', ?1)",
            [value.to_string()],
        )
        .unwrap();
        drop(conn);
        let snap = scan(&env, None);
        assert_eq!(ids(&snap), vec!["cursor:default:min-1"], "{variant}");
        let s = session(&snap, "min-1");
        assert_eq!(s.updated_at, Some(NOW - 60.0), "{variant}");
        assert_eq!(s.started_at, Some(NOW - 660.0), "{variant}");
        let global = store_ending(&snap, "globalStorage/state.vscdb");
        assert!(global.status.is_recognized(), "{variant}: {global:?}");
        assert_eq!(
            global.note.as_deref(),
            Some("reduced composerHeaders schema (optional columns missing)"),
            "{variant}"
        );
    }
}

#[test]
fn gen2_index_is_read_and_odd_entries_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    let db = global_db(&user);
    let conn = open_db(&db);
    create_item_table(&conn);
    add_secret_items(&conn);
    put_item(
        &conn,
        "composer.composerHeaders",
        &gen2_index(vec![
            header_value(
                "g2-a",
                Some("Synthetic: Gen 2 A"),
                ms_ago(120.0),
                ws_with_path("ws-a", "/synthetic/g2-project"),
            ),
            header_value(
                "g2-b",
                Some("Synthetic: Gen 2 B"),
                ms_ago(7200.0),
                ws_with_id("ws-b"),
            ),
            json!(42),
            json!({"name": "Synthetic: no id"}),
        ]),
    );
    add_conversation_table(&conn, "g2-a");
    drop(conn);
    write_workspace(&user, "ws-b", Some("file:///synthetic/g2-b"), None);

    let snap = scan(&env, None);
    assert_eq!(
        ids(&snap),
        vec!["cursor:default:g2-a", "cursor:default:g2-b"]
    );
    let a = session(&snap, "g2-a");
    assert_eq!(a.title.as_deref(), Some("Synthetic: Gen 2 A"));
    assert_eq!(a.cwd.as_deref(), Some("/synthetic/g2-project"));
    assert_eq!(Path::new(&a.path), db);
    assert_no_counters(a);
    let b = session(&snap, "g2-b");
    assert_eq!(b.cwd.as_deref(), Some("/synthetic/g2-b"));
    assert_eq!(b.status, Status::Idle);

    let global = store_ending(&snap, "globalStorage/state.vscdb");
    assert!(
        matches!(&global.status, StoreStatus::Recognized { format } if format.contains("composer.composerHeaders index")),
        "{global:?}"
    );
    assert_eq!(global.note, None);
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
    assert!(snap.warnings[0].contains("2 composer index entr(ies)"));
}

#[test]
fn mixed_generations_keep_gen3_values_and_fall_back_to_gen0_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    // Gen 3 header without workspace information, older than the Gen 2 and Gen 0 copies.
    let mut g3 = gen3_row("mix-1", Some("Synthetic: Gen 3 title"), 50.0, json!(null));
    g3.value["totalLinesAdded"] = json!(40);
    let db = gen3_global(&user, &[g3]);
    let conn = open_db(&db);
    put_item(
        &conn,
        "composer.composerHeaders",
        &gen2_index(vec![header_value(
            "mix-1",
            Some("Synthetic: Gen 2 title"),
            ms_ago(10.0),
            ws_with_path("ws-x", "/synthetic/gen2-cwd"),
        )]),
    );
    drop(conn);
    write_workspace(
        &user,
        "ws-mix",
        Some("file:///synthetic/gen0-cwd"),
        Some(json!({"allComposers": [gen0_entry("mix-1", "Synthetic: Gen 0 title", ms_ago(5.0))]})),
    );

    let snap = scan(&env, None);
    assert_eq!(ids(&snap), vec!["cursor:default:mix-1"]);
    let s = session(&snap, "mix-1");
    assert_eq!(s.title.as_deref(), Some("Synthetic: Gen 3 title"));
    assert_eq!(s.updated_at, Some(NOW - 50.0));
    assert_eq!(s.lines_added, Some(40));
    assert_eq!(s.channel.as_deref(), Some("agent"));
    assert_eq!(Path::new(&s.path), db);
    // The only cross-generation field: cwd of the Gen-0 workspace (`workspace.json`).
    assert_eq!(s.cwd.as_deref(), Some("/synthetic/gen0-cwd"));
    assert!(
        store_ending(&snap, "workspaceStorage")
            .status
            .is_recognized()
    );

    // Gen 2 beats Gen 0 (newer Gen-0 copy notwithstanding); cwd again from Gen 0.
    let dir2 = tempfile::tempdir().unwrap();
    let (_home2, env2) = home_env(&dir2);
    let user2 = user_dir(&env2);
    let db2 = global_db(&user2);
    let conn = open_db(&db2);
    create_item_table(&conn);
    put_item(
        &conn,
        "composer.composerHeaders",
        &gen2_index(vec![header_value(
            "mix-2",
            Some("Synthetic: Gen 2 only"),
            ms_ago(900.0),
            json!({}),
        )]),
    );
    drop(conn);
    write_workspace(
        &user2,
        "ws-2",
        Some("file:///synthetic/gen0-two"),
        Some(json!({"allComposers": [gen0_entry("mix-2", "Synthetic: Gen 0 two", ms_ago(1.0))]})),
    );
    let snap = scan(&env2, None);
    let s = session(&snap, "mix-2");
    assert_eq!(s.title.as_deref(), Some("Synthetic: Gen 2 only"));
    assert_eq!(s.updated_at, Some(NOW - 900.0));
    assert_eq!(Path::new(&s.path), db2);
    assert_eq!(s.cwd.as_deref(), Some("/synthetic/gen0-two"));
}

/// Gen 3 in `$XDG_CONFIG_HOME/Cursor/User` beats a newer Gen-2 copy in `~/.config`; both
/// databases are reported (exact path strings: Unix only).
#[cfg(unix)]
#[test]
fn generation_priority_holds_across_locations() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let xdg = dir.path().join("xdg");
    let env = ScanEnv::isolated(&home)
        .with_os(HostOs::Linux)
        .with_var("XDG_CONFIG_HOME", xdg.as_os_str());
    let default_user = home.join(".config").join("Cursor").join("User");
    let xdg_user = xdg.join("Cursor").join("User");

    let conn = open_db(&global_db(&default_user));
    create_item_table(&conn);
    put_item(
        &conn,
        "composer.composerHeaders",
        &gen2_index(vec![header_value(
            "x-1",
            Some("Synthetic: Gen 2 newer"),
            ms_ago(5.0),
            json!({}),
        )]),
    );
    drop(conn);
    let xdg_db = gen3_global(
        &xdg_user,
        &[gen3_row(
            "x-1",
            Some("Synthetic: Gen 3 older"),
            5000.0,
            json!({}),
        )],
    );

    let snap = scan(&env, None);
    assert_eq!(ids(&snap), vec!["cursor:default:x-1"]);
    let s = session(&snap, "x-1");
    assert_eq!(s.title.as_deref(), Some("Synthetic: Gen 3 older"));
    assert_eq!(Path::new(&s.path), xdg_db);
    let all = stores(&snap);
    assert_eq!(all.len(), 2, "{all:#?}");
    assert!(all.iter().all(|s| s.status.is_recognized()));
    assert!(
        all.iter()
            .any(|s| s.origin == Origin::env("XDG_CONFIG_HOME") && s.path.is_external())
    );
}

// ---------------------------------------------------------------------------------------------
// Decision matrix of the global database
// ---------------------------------------------------------------------------------------------

#[test]
fn incomplete_table_with_gen2_key_uses_the_stale_index_with_note_and_warning() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    let conn = open_db(&global_db(&user));
    create_item_table(&conn);
    conn.execute_batch("CREATE TABLE composerHeaders(composerId TEXT PRIMARY KEY, other TEXT);")
        .unwrap();
    put_item(
        &conn,
        "composer.composerHeaders",
        &gen2_index(vec![header_value(
            "st-1",
            Some("Synthetic: stale"),
            ms_ago(30.0),
            json!({}),
        )]),
    );
    drop(conn);

    let snap = scan(&env, None);
    assert_eq!(ids(&snap), vec!["cursor:default:st-1"]);
    let global = store_ending(&snap, "globalStorage/state.vscdb");
    assert!(
        matches!(&global.status, StoreStatus::Recognized { format } if format.contains("composer.composerHeaders")),
        "{global:?}"
    );
    assert_eq!(global.note.as_deref(), Some("stale (pre-migration index)"));
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
    assert!(snap.warnings[0].contains("lacks the required columns"));
    assert_eq!(unknown_format_warnings(&snap), 0);
}

#[test]
fn unknown_layouts_report_unknown_format_once_and_no_sessions() {
    for (label, ddl) in [
        (
            "incomplete table, no index key",
            "CREATE TABLE ItemTable (key TEXT UNIQUE, value BLOB); \
             CREATE TABLE composerHeaders(composerId TEXT PRIMARY KEY, other TEXT); \
             INSERT INTO composerHeaders VALUES ('u-1', 'x');",
        ),
        (
            "neither ItemTable nor composerHeaders",
            "CREATE TABLE cursorDiskKV (key TEXT UNIQUE, value BLOB); \
             INSERT INTO cursorDiskKV VALUES ('bubbleId:u-1:b', 'x');",
        ),
        (
            "composerHeaders is a view",
            "CREATE TABLE hidden(composerId TEXT, value TEXT); \
             INSERT INTO hidden VALUES ('u-1', '{}'); \
             CREATE VIEW composerHeaders AS SELECT composerId, value FROM hidden;",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (_home, env) = home_env(&dir);
        let user = user_dir(&env);
        open_db(&global_db(&user)).execute_batch(ddl).unwrap();
        let snap = scan(&env, None);
        assert!(snap.sessions.is_empty(), "{label}: {:?}", ids(&snap));
        let global = store_ending(&snap, "globalStorage/state.vscdb");
        assert!(
            matches!(global.status, StoreStatus::UnknownFormat { .. }),
            "{label}: {global:?}"
        );
        assert_eq!(
            unknown_format_warnings(&snap),
            1,
            "{label}: {:?}",
            snap.warnings
        );
        assert_eq!(snap.warnings.len(), 1, "{label}: {:?}", snap.warnings);
        assert!(
            !snap.adapters.iter().any(|a| a.id == "cursor" && a.detected),
            "{label}: an unknown store alone is not a detection"
        );
    }
}

#[test]
fn item_table_without_index_key_is_a_pre3_layout() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    let conn = open_db(&global_db(&user));
    create_item_table(&conn);
    add_secret_items(&conn);
    drop(conn);
    let snap = scan(&env, None);
    assert!(snap.sessions.is_empty());
    let global = store_ending(&snap, "globalStorage/state.vscdb");
    assert!(
        matches!(global.status, StoreStatus::RecognizedEmpty { .. }),
        "{global:?}"
    );
    assert_eq!(
        global.note.as_deref(),
        Some("no composer index (pre-3.0 layout)")
    );
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
}

#[test]
fn unreadable_global_and_workspace_databases_get_a_category() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    std::fs::create_dir_all(global_dir(&user)).unwrap();
    std::fs::write(global_db(&user), b"not a database at all, SYNTHETIC").unwrap();
    let ws = workspace_dir(&user, "ws-bad");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("state.vscdb"), b"also not a database, SYNTHETIC").unwrap();

    let snap = scan(&env, None);
    assert!(snap.sessions.is_empty());
    let global = store_ending(&snap, "globalStorage/state.vscdb");
    assert_eq!(
        global.status,
        StoreStatus::Unreadable {
            detail: "not a SQLite database".into()
        }
    );
    let ws_store = store_ending(&snap, "workspaceStorage");
    assert_eq!(
        ws_store.status,
        StoreStatus::Unreadable {
            detail: "no workspace database could be read".into()
        }
    );
    assert_eq!(
        ws_store.note.as_deref(),
        Some("1 workspace database(s), 1 unreadable")
    );
    assert_eq!(snap.warnings.len(), 2, "{:?}", snap.warnings);
    for w in &snap.warnings {
        assert!(w.ends_with("not a SQLite database"), "{w}");
    }
}

#[cfg(unix)]
#[test]
fn linked_global_database_is_rejected_and_never_opened() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    let elsewhere = dir.path().join("elsewhere.vscdb");
    let conn = open_db(&elsewhere);
    create_header_table(&conn);
    insert_gen3(
        &conn,
        &gen3_row("link-1", Some(CANARY_BACKUP), 10.0, json!({})),
    );
    drop(conn);
    std::fs::create_dir_all(global_dir(&user)).unwrap();
    std::os::unix::fs::symlink(&elsewhere, global_db(&user)).unwrap();

    let snap = scan(&env, None);
    assert!(snap.sessions.is_empty());
    let global = store_ending(&snap, "globalStorage/state.vscdb");
    assert!(
        matches!(global.status, StoreStatus::Rejected { .. }),
        "{global:?}"
    );
    assert!(
        !serde_json::to_string(&snap)
            .unwrap()
            .contains(CANARY_BACKUP)
    );
    // detect still reports the indicator, so the rejection is visible.
    assert!(CursorAdapter.detect(&env).is_present());
}

// ---------------------------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------------------------

#[test]
fn oversized_header_value_is_skipped_with_a_content_free_warning() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    let mut big = gen3_row("big-1", Some(CANARY_OVERSIZED), 20.0, json!({}));
    big.value["padding"] = json!(CANARY_OVERSIZED.repeat(40_000)); // > 1 MiB
    assert!(big.value.to_string().len() > 1024 * 1024);
    gen3_global(
        &user,
        &[
            gen3_row("small-1", Some("Synthetic: small"), 30.0, json!({})),
            big,
        ],
    );

    let snap = scan(&env, None);
    assert_eq!(ids(&snap), vec!["cursor:default:small-1"]);
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
    assert!(
        snap.warnings[0].contains("skipped 1 composer header(s)")
            && snap.warnings[0].contains("larger than 1 MiB"),
        "{}",
        snap.warnings[0]
    );
    assert!(
        !serde_json::to_string(&snap)
            .unwrap()
            .contains(CANARY_OVERSIZED)
    );
}

#[test]
fn more_than_ten_thousand_headers_are_limited_with_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    let mut conn = open_db(&global_db(&user));
    create_item_table(&conn);
    create_header_table(&conn);
    let tx = conn.transaction().unwrap();
    for i in 0..=10_000usize {
        let id = format!("row-{i:05}");
        // row-00000 is the oldest and must be the one dropped.
        let updated = ms_ago(20_000.0 - i as f64);
        tx.execute(
            "INSERT INTO composerHeaders (composerId, createdAt, lastUpdatedAt, isArchived, \
             isSubagent, value) VALUES (?1, ?2, ?2, 0, 0, ?3)",
            rusqlite::params![id, updated, json!({"composerId": id}).to_string()],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    drop(conn);

    let snap = scan(&env, None);
    assert_eq!(snap.sessions.len(), 10_000);
    assert!(
        !snap
            .sessions
            .iter()
            .any(|s| s.id == "cursor:default:row-00000")
    );
    assert!(
        snap.sessions
            .iter()
            .any(|s| s.id == "cursor:default:row-10000")
    );
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
    assert!(snap.warnings[0].contains("more than 10000 composer headers"));
}

#[test]
fn gen2_index_over_32_mib_is_unreadable_with_note() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    let conn = open_db(&global_db(&user));
    create_item_table(&conn);
    conn.execute(
        "INSERT INTO ItemTable (key, value) VALUES ('composer.composerHeaders', zeroblob(?1))",
        [33 * 1024 * 1024],
    )
    .unwrap();
    drop(conn);
    let snap = scan(&env, None);
    assert!(snap.sessions.is_empty());
    let global = store_ending(&snap, "globalStorage/state.vscdb");
    assert!(
        matches!(&global.status, StoreStatus::Unreadable { detail } if detail.contains("32 MiB")),
        "{global:?}"
    );
    assert_eq!(global.note.as_deref(), Some("composer index too large"));
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
}

// ---------------------------------------------------------------------------------------------
// Cold = warm, WAL, detect/watch
// ---------------------------------------------------------------------------------------------

#[test]
fn cold_and_warm_runs_report_identical_status() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    open_db(&global_db(&user))
        .execute_batch(
            "CREATE TABLE ItemTable (key TEXT UNIQUE, value BLOB); \
             CREATE TABLE composerHeaders(composerId TEXT PRIMARY KEY, other TEXT);",
        )
        .unwrap();
    write_workspace(
        &user,
        "ws-1",
        Some("file:///synthetic/cw"),
        Some(json!({"allComposers": [gen0_entry("cw-1", "Synthetic: cold warm", ms_ago(100.0))]})),
    );
    let data = tempfile::tempdir().unwrap();
    let cache = MetadataCache::open(Some(&data.path().join("cache.db")));
    let cold = scan(&env, Some(&cache));
    let warm = scan(&env, Some(&cache));
    assert_eq!(stores(&cold), stores(&warm));
    assert_eq!(cold.warnings, warm.warnings);
    assert_eq!(ids(&cold), vec!["cursor:default:cw-1"]);
    assert_eq!(ids(&cold), ids(&warm));
    for snap in [&cold, &warm] {
        assert_eq!(unknown_format_warnings(snap), 1, "{:?}", snap.warnings);
        assert!(matches!(
            store_ending(snap, "globalStorage/state.vscdb").status,
            StoreStatus::UnknownFormat { .. }
        ));
        assert!(snap.adapters.iter().any(|a| a.id == "cursor" && a.detected));
    }
}

#[test]
fn global_database_wal_probe_reads_frames_or_refuses_without_touching_the_directory() {
    for state in WAL_STATES {
        let dir = tempfile::tempdir().unwrap();
        let (_home, env) = home_env(&dir);
        let user = user_dir(&env);
        let db = gen3_global(
            &user,
            &[
                gen3_row("keep-1", Some("Synthetic: keep"), 10.0, json!({})),
                gen3_row("del-1", Some("Synthetic: delete"), 20.0, json!({})),
            ],
        );
        set_wal_state(
            &db,
            state,
            "DELETE FROM composerHeaders WHERE composerId = 'del-1'",
        );
        let before = dir_inventory(&global_dir(&user));
        let snap = scan(&env, None);
        let after = dir_inventory(&global_dir(&user));
        assert_eq!(before, after, "{state:?}: directory changed");
        let global = store_ending(&snap, "globalStorage/state.vscdb");
        match state {
            WalState::NoSidecars | WalState::ActiveWal => {
                assert_eq!(ids(&snap), vec!["cursor:default:keep-1"], "{state:?}");
                assert!(global.status.is_recognized(), "{state:?}: {global:?}");
            }
            WalState::MissingShm => {
                assert!(snap.sessions.is_empty(), "{state:?}");
                assert!(
                    matches!(global.status, StoreStatus::Unreadable { .. }),
                    "{state:?}: {global:?}"
                );
            }
        }
    }
}

#[test]
fn detect_and_watch_targets() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    assert_eq!(CursorAdapter.detect(&env), Presence::Absent);
    let user = user_dir(&env);
    gen3_global(
        &user,
        &[gen3_row("w-1", Some("Synthetic: watch"), 10.0, json!({}))],
    );
    assert!(CursorAdapter.detect(&env).is_present());
    let registry = cursor_registry();
    assert_eq!(
        registry.watch_dirs_non_recursive(&env),
        vec![global_dir(&user)]
    );
    assert!(registry.watch_roots(&env).is_empty());
    write_workspace(&user, "ws-1", None, None);
    assert_eq!(
        registry.watch_roots(&env),
        vec![user.join("workspaceStorage")]
    );
}

// ---------------------------------------------------------------------------------------------
// Privacy canaries in every channel
// ---------------------------------------------------------------------------------------------

#[test]
fn canaries_never_reach_any_channel() {
    let dir = tempfile::tempdir().unwrap();
    let (_home, env) = home_env(&dir);
    let user = user_dir(&env);
    let mut sub = gen3_row(
        "can-sub",
        Some("Synthetic: canary subagent"),
        40.0,
        json!({}),
    );
    sub.subagent = true;
    let db = gen3_global(
        &user,
        &[
            gen3_row(
                "can-1",
                Some("Synthetic: canary home"),
                30.0,
                ws_with_path("ws-c", "/synthetic/canary"),
            ),
            sub,
        ],
    );
    let conn = open_db(&db);
    put_item(
        &conn,
        "composer.composerHeaders",
        &gen2_index(vec![header_value(
            "can-1",
            Some("Synthetic: gen2 copy"),
            ms_ago(1.0),
            json!({}),
        )]),
    );
    drop(conn);
    write_workspace(
        &user,
        "ws-c",
        Some("file:///synthetic/canary"),
        Some(
            json!({"allComposers": [gen0_entry("can-0", "Synthetic: canary gen0", ms_ago(50.0))],
                    "selectedComposerIds": ["can-0"]}),
        ),
    );
    add_never_opened_files(&user);

    let data = tempfile::tempdir().unwrap();
    let (warm, channels) = collect_channels(&env, NOW, data.path());
    // Positive control: the allowlisted data arrived.
    assert_eq!(
        session(&warm, "can-1").title.as_deref(),
        Some("Synthetic: canary home")
    );
    assert!(warm.sessions.iter().any(|s| s.id == "cursor:default:can-0"));
    assert!(
        warm.sessions
            .iter()
            .any(|s| s.id == "cursor:default:can-sub")
    );
    assert!(
        !warm
            .sessions
            .iter()
            .any(|s| s.id == "cursor:default:backup-only")
    );
    assert!(!warm.sessions.iter().any(|s| s.path.ends_with(".backup")));
    assert_absent(&channels.named(), &all_canaries());
}
