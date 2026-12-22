//! Cline v4, Roo Code and editor variants. All fixtures are SYNTHETIC.
//!
//! - Candidates per `HostOs` as pure tables (Linux with `XDG_CONFIG_HOME` and Flatpak, macOS,
//!   Windows; the Cline variables).
//! - One task fixture per editor variant, server folder and Flatpak ID (Unix: exact Linux
//!   layout).
//! - Cline v4: `messages.json` (field order, subagent file, unknown version, oversized file),
//!   `sessions.db` (active WAL, minimal schema, unknown schema), legacy `~/.cline/data/tasks`
//!   and the duplicate between the editor `globalStorage` and `~/.cline/data`.
//! - Accounting (Roo Code, Cline classic unchanged, Cline v4 `inputTokens`), cold/warm store
//!   status, canaries in every forbidden source.

mod common;

use common::cline_v4::*;
use common::kit::{
    WalState, apply_checkpointed, assert_absent, collect_channels_with, dir_inventory, pin_mtimes,
    sessions_json, set_wal_state,
};
use common::layout;
use convoylens_adapters::cline::{
    ClineAdapter, EDITOR_FLATPAKS, EDITOR_PRODUCTS, EDITOR_SERVER_DIRS, MAX_MESSAGES_FILE_BYTES,
    RooCodeAdapter,
};
use convoylens_adapters::locations::{CustomLocation, HostOs, LocationCandidate, Origin, Role};
use convoylens_adapters::{Adapter, AdapterRegistry, MetadataCache, ScanEnv};
use convoylens_core::model::{CollectionSnapshot, Relation, Session, Status};
use convoylens_core::sources::{StoreReport, StoreStatus};
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

const NOW: f64 = 1_796_918_400.0;

// The SYNTHETIC Cline v4 fixture (canaries, `ui_messages`/`messages.json`/`sessions.db`
// builders, `create_synthetic_cline_v4_home`) lives in `common::cline_v4`.

// ------------------------------------------------------------------------------------------
// Helpers
// ------------------------------------------------------------------------------------------

fn registry() -> AdapterRegistry {
    let mut r = AdapterRegistry::empty();
    r.register(Box::new(ClineAdapter));
    r.register(Box::new(RooCodeAdapter));
    r
}

fn scan(env: &ScanEnv) -> CollectionSnapshot {
    registry().collect_snapshot_with_env(env, Some(NOW), None)
}

fn find<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| {
            panic!(
                "session {id} missing: {:?}",
                snap.sessions.iter().map(|s| &s.id).collect::<Vec<_>>()
            )
        })
}

fn stores<'a>(snap: &'a CollectionSnapshot, adapter: &str) -> &'a [StoreReport] {
    &snap
        .adapters
        .iter()
        .find(|a| a.id == adapter)
        .unwrap_or_else(|| panic!("adapter {adapter} missing"))
        .stores
}

fn store_for<'a>(snap: &'a CollectionSnapshot, adapter: &str, suffix: &str) -> &'a StoreReport {
    stores(snap, adapter)
        .iter()
        .find(|s| s.path.display_local().ends_with(suffix))
        .unwrap_or_else(|| {
            panic!(
                "{adapter}: no store ending in {suffix}: {:?}",
                stores(snap, adapter)
            )
        })
}

fn is_unknown(s: &StoreReport) -> bool {
    matches!(s.status, StoreStatus::UnknownFormat { .. })
}

/// Editor-side forbidden files next to the classic tasks of both extensions.
fn create_editor_neighbours(env: &ScanEnv) {
    for ext in [layout::CLINE_EXTENSION_ID, layout::ROO_EXTENSION_ID] {
        let storage = layout::editor_user_dir(env, layout::VSCODE)
            .join("globalStorage")
            .join(ext);
        let tasks = storage.join("tasks");
        let task = write_task(&tasks, "editor-1", NOW - 900.0, std_payload());
        let task_dir = task.parent().unwrap();
        fs::write(
            task_dir.join("history_item.json"),
            json!({"id": "editor-1", "task": CANARY_HISTORY_ITEM,
                   "completionResultSummary": CANARY_COMPLETION})
            .to_string(),
        )
        .unwrap();
        fs::write(
            task_dir.join("api_conversation_history.json"),
            CANARY_API_HISTORY,
        )
        .unwrap();
        fs::write(
            tasks.join("_index.json"),
            json!({"version": 1, "entries": [{"task": CANARY_ROO_INDEX}]}).to_string(),
        )
        .unwrap();
        fs::create_dir_all(storage.join("state")).unwrap();
        fs::write(
            storage.join("state").join("taskHistory.json"),
            json!([{"task": CANARY_TASK_HISTORY}]).to_string(),
        )
        .unwrap();
        fs::create_dir_all(storage.join("settings")).unwrap();
        fs::write(
            storage.join("settings").join("mcp_settings.json"),
            CANARY_ROO_SETTINGS,
        )
        .unwrap();
        fs::write(storage.join("secrets.json"), CANARY_SECRETS).unwrap();
    }
}

// ------------------------------------------------------------------------------------------
// Candidates (pure tables)
// ------------------------------------------------------------------------------------------

fn h() -> &'static Path {
    Path::new("/synthetic-home")
}

fn paths_of(cands: &[LocationCandidate]) -> Vec<PathBuf> {
    cands.iter().map(|c| c.path.clone()).collect()
}

fn editor_table(base: &Path) -> Vec<PathBuf> {
    EDITOR_PRODUCTS
        .iter()
        .map(|p| base.join(p).join("User"))
        .collect()
}

fn server_table() -> Vec<PathBuf> {
    EDITOR_SERVER_DIRS
        .iter()
        .map(|d| h().join(d).join("data").join("User"))
        .collect()
}

#[test]
fn product_and_variant_tables_follow_the_sources() {
    assert_eq!(
        EDITOR_PRODUCTS,
        [
            "Code",
            "Cursor",
            "Windsurf",
            "VSCodium",
            "Code - Insiders",
            "Code - OSS",
            "VSCodium - Insiders"
        ]
    );
    assert_eq!(
        EDITOR_SERVER_DIRS,
        [
            ".vscode-server",
            ".vscode-server-insiders",
            ".vscode-server-oss",
            ".vscodium-server",
            ".vscodium-server-insiders",
            ".vscode-remote",
            ".cursor-server"
        ]
    );
    assert_eq!(
        EDITOR_FLATPAKS,
        [
            ("com.visualstudio.code", "Code"),
            ("com.visualstudio.code.insiders", "Code - Insiders"),
            ("com.visualstudio.code.oss", "Code - OSS"),
            ("com.vscodium.codium", "VSCodium"),
            ("com.vscodium.codium-insiders", "VSCodium - Insiders")
        ]
    );
    // Not scanned: no Snap, `Windsurf - Next`, `Devin` or `.windsurf-server`.
    for missing in ["Windsurf - Next", "Devin"] {
        assert!(!EDITOR_PRODUCTS.contains(&missing));
    }
    assert!(!EDITOR_SERVER_DIRS.contains(&".windsurf-server"));
}

#[test]
fn linux_candidates_with_xdg_config_home_and_flatpak() {
    let env = ScanEnv::isolated(h())
        .with_os(HostOs::Linux)
        .with_var("XDG_CONFIG_HOME", "/xdg-synthetic/cfg");
    let mut expected = editor_table(&h().join(".config"));
    expected.extend(editor_table(Path::new("/xdg-synthetic/cfg")));
    expected.extend(EDITOR_FLATPAKS.iter().map(|(id, p)| {
        h().join(".var/app")
            .join(id)
            .join("config")
            .join(p)
            .join("User")
    }));
    expected.extend(server_table());
    let roo = RooCodeAdapter.location_candidates(&env);
    assert_eq!(paths_of(&roo), expected);
    assert!(roo.iter().all(|c| c.role == Role::EditorUserRoot));
    for c in &roo {
        let want = if c.path.starts_with("/xdg-synthetic") {
            Origin::env("XDG_CONFIG_HOME")
        } else {
            Origin::Default
        };
        assert_eq!(c.origin, want, "{}", c.path.display());
    }
    let mut cline_expected = expected.clone();
    cline_expected.push(h().join(".cline").join("data"));
    let cline = ClineAdapter.location_candidates(&env);
    assert_eq!(paths_of(&cline), cline_expected);
    assert_eq!(cline.last().unwrap().role, Role::DataRoot);

    // Without the variable the XDG block is absent (additive, never replacing ~/.config).
    let plain = RooCodeAdapter.location_candidates(&ScanEnv::isolated(h()).with_os(HostOs::Linux));
    assert_eq!(plain.len(), 7 + 5 + 7);
    assert_eq!(plain[0].path, h().join(".config/Code/User"));
}

#[test]
fn macos_and_windows_candidates_use_only_their_own_layout() {
    for (os, base, foreign) in [
        (
            HostOs::Macos,
            h().join("Library").join("Application Support"),
            [".config", ".var", "AppData"],
        ),
        (
            HostOs::Windows,
            h().join("AppData").join("Roaming"),
            [".config", ".var", "Library"],
        ),
    ] {
        // `XDG_CONFIG_HOME` is Linux-only: set, it must not add candidates here.
        let xdg = if os == HostOs::Windows {
            r"D:\xdg-synthetic"
        } else {
            "/xdg-synthetic"
        };
        let env = ScanEnv::isolated(h())
            .with_os(os)
            .with_var("XDG_CONFIG_HOME", xdg);
        let mut expected = editor_table(&base);
        expected.extend(server_table());
        let roo = RooCodeAdapter.location_candidates(&env);
        assert_eq!(paths_of(&roo), expected, "{os:?}");
        for c in &roo[..7] {
            assert_eq!(c.origin, Origin::PlatformDefault, "{os:?}");
        }
        for c in &roo[7..] {
            assert_eq!(c.origin, Origin::Default, "{os:?}");
        }
        for c in ClineAdapter.location_candidates(&env) {
            let rel = c.path.strip_prefix(h()).expect("home-relative");
            let first = rel.components().next().unwrap().as_os_str();
            assert!(
                !foreign.iter().any(|f| first == *f),
                "{os:?}: foreign path {}",
                c.path.display()
            );
            assert!(!c.path.starts_with(xdg));
        }
        let cline = ClineAdapter.location_candidates(&env);
        assert_eq!(cline.len(), 7 + 7 + 1, "{os:?}");
        assert_eq!(cline.last().unwrap().path, h().join(".cline").join("data"));
    }
}

#[test]
fn cline_variables_are_additive_candidates_with_their_roles() {
    for (os, base) in [
        (HostOs::Linux, "/cline-synthetic"),
        (HostOs::Macos, "/Volumes/cline-synthetic"),
        (HostOs::Windows, r"D:\cline-synthetic"),
    ] {
        let v = |name: &str| format!("{base}-{name}");
        let env = ScanEnv::isolated(h())
            .with_os(os)
            .with_var("CLINE_DIR", v("dir"))
            .with_var("CLINE_DATA_DIR", v("data"))
            .with_var("CLINE_SESSION_DATA_DIR", v("sessions"))
            .with_var("CLINE_DB_DATA_DIR", v("db"));
        let cline = ClineAdapter.location_candidates(&env);
        let tail: Vec<(PathBuf, Origin, Role)> = cline[cline.len() - 5..]
            .iter()
            .map(|c| (c.path.clone(), c.origin.clone(), c.role))
            .collect();
        assert_eq!(
            tail,
            vec![
                (
                    h().join(".cline").join("data"),
                    Origin::Default,
                    Role::DataRoot
                ),
                (
                    PathBuf::from(v("dir")),
                    Origin::env("CLINE_DIR"),
                    Role::AgentRoot
                ),
                (
                    PathBuf::from(v("data")),
                    Origin::env("CLINE_DATA_DIR"),
                    Role::DataRoot
                ),
                (
                    PathBuf::from(v("sessions")),
                    Origin::env("CLINE_SESSION_DATA_DIR"),
                    Role::DataRoot
                ),
                (
                    PathBuf::from(v("db")),
                    Origin::env("CLINE_DB_DATA_DIR"),
                    Role::SqliteDir
                ),
            ],
            "{os:?}"
        );
        // Roo Code never uses the Cline variables.
        assert!(
            RooCodeAdapter
                .location_candidates(&env)
                .iter()
                .all(|c| c.role == Role::EditorUserRoot && !c.path.starts_with(base)),
            "{os:?}"
        );
    }
    // Custom locations: editor roots for both, data roots for Cline only.
    let env = ScanEnv::isolated(h())
        .with_os(HostOs::Linux)
        .with_custom(CustomLocation {
            adapter_id: "roo-code".into(),
            path: PathBuf::from("/custom-synthetic/User"),
            role: Role::EditorUserRoot,
        })
        .with_custom(CustomLocation {
            adapter_id: "cline".into(),
            path: PathBuf::from("/custom-synthetic/cline-data"),
            role: Role::DataRoot,
        });
    assert!(
        RooCodeAdapter
            .location_candidates(&env)
            .iter()
            .any(|c| c.path == Path::new("/custom-synthetic/User") && c.origin == Origin::Custom)
    );
    assert!(
        ClineAdapter.location_candidates(&env).iter().any(|c| c.path
            == Path::new("/custom-synthetic/cline-data")
            && c.role == Role::DataRoot)
    );
}

// ------------------------------------------------------------------------------------------
// Editor variants end to end (exact Linux layout → Unix only)
// ------------------------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn every_editor_variant_server_folder_and_flatpak_is_scanned() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let xdg = dir.path().join("xdg-config");
    let env = ScanEnv::isolated(&home)
        .with_os(HostOs::Linux)
        .with_var("XDG_CONFIG_HOME", xdg.as_os_str());

    let mut roots: Vec<(String, PathBuf)> = Vec::new();
    for (i, p) in EDITOR_PRODUCTS.iter().enumerate() {
        roots.push((
            format!("cfg-{i}"),
            home.join(".config").join(p).join("User"),
        ));
        roots.push((format!("xdg-{i}"), xdg.join(p).join("User")));
    }
    for (i, d) in EDITOR_SERVER_DIRS.iter().enumerate() {
        roots.push((format!("srv-{i}"), home.join(d).join("data").join("User")));
    }
    for (i, (id, p)) in EDITOR_FLATPAKS.iter().enumerate() {
        roots.push((
            format!("fp-{i}"),
            home.join(".var/app")
                .join(id)
                .join("config")
                .join(p)
                .join("User"),
        ));
    }
    for (task, user_root) in &roots {
        for ext in [layout::CLINE_EXTENSION_ID, layout::ROO_EXTENSION_ID] {
            let tasks = user_root.join("globalStorage").join(ext).join("tasks");
            write_task(&tasks, task, NOW - 300.0, std_payload());
        }
    }
    pin_mtimes(&home, NOW);
    pin_mtimes(&xdg, NOW);

    let snap = scan(&env);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    for (task, user_root) in &roots {
        for (adapter, ext) in [
            ("cline", layout::CLINE_EXTENSION_ID),
            ("roo-code", layout::ROO_EXTENSION_ID),
        ] {
            let s = find(&snap, &format!("{adapter}:default:{task}"));
            assert!(
                Path::new(&s.path).starts_with(user_root.join("globalStorage").join(ext)),
                "{}",
                s.path
            );
            let tasks = user_root.join("globalStorage").join(ext).join("tasks");
            let store = stores(&snap, adapter)
                .iter()
                .find(|st| {
                    st.path.display_local()
                        == convoylens_core::sources::PathRef::new(&tasks, &home).display_local()
                })
                .unwrap_or_else(|| panic!("{adapter}: store for {}", tasks.display()));
            assert!(
                matches!(store.status, StoreStatus::Recognized { .. }),
                "{store:?}"
            );
            if task.starts_with("fp-") {
                assert!(
                    store.note.as_deref().is_some_and(|n| n.contains("derived")),
                    "{store:?}"
                );
            } else {
                assert_eq!(store.note, None, "{store:?}");
            }
            if task.starts_with("xdg-") {
                assert_eq!(store.origin, Origin::env("XDG_CONFIG_HOME"));
            }
        }
    }
    let n = roots.len();
    assert_eq!(snap.sessions.len(), 2 * n);
    // Exactly one report per store.
    for adapter in ["cline", "roo-code"] {
        assert_eq!(stores(&snap, adapter).len(), n, "{adapter}");
    }
    // Watch roots are the existing task folders of the scanned OS.
    let watch = registry().watch_roots(&env);
    assert_eq!(watch.len(), 2 * n, "{watch:?}");
}

// ------------------------------------------------------------------------------------------
// Cline v4
// ------------------------------------------------------------------------------------------

#[test]
fn cline_v4_messages_index_and_legacy_are_merged_honestly() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let env = layout::host_env(&home);
    create_synthetic_cline_v4_home(&env, NOW);
    pin_mtimes(&home, NOW);
    let snap = scan(&env);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);

    // Root: `msg-a2` counted once (last copy), turn metrics summed.
    let root = find(&snap, "cline:default:v4-root");
    // `inputTokens` includes the cache (gateway, `ai-sdk.ts` Z. 1096–1099): 1000 + 2000.
    assert_eq!(root.input_tokens, Some(3_000));
    // `outputTokens` excludes reasoning (`ai-sdk.ts` Z. 1278–1290): 200 + 300 + 50.
    assert_eq!(root.output_tokens, Some(550));
    assert_eq!(root.reasoning_tokens, Some(50));
    assert_eq!(root.cache_read_tokens, Some(2_100));
    assert_eq!(root.cache_write_tokens, Some(100));
    assert!((root.cost_usd.unwrap() - 0.05).abs() < 1e-9);
    assert_eq!(root.cost_kind.as_deref(), Some("recorded"));
    assert_eq!(root.message_count, Some(5));
    assert_eq!(root.model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(root.channel.as_deref(), Some("cli"));
    assert_eq!(root.cwd.as_deref(), Some("/synthetic/convoylens"));
    // Times from the index; `completed` is a terminal status (records.ts Z. 13–21).
    assert_eq!(
        root.started_at,
        convoylens_adapters::common::parse_epoch_str("2026-12-16T11:40:00.000Z")
    );
    assert!(root.ended_at.is_some());
    assert_eq!(root.parent_id, None);
    assert!(Path::new(&root.path).ends_with("v4-root/v4-root.messages.json"));
    assert!(
        root.cache_read_tokens.unwrap() + root.cache_write_tokens.unwrap()
            <= root.input_tokens.unwrap()
    );

    // Subagent: own session, linked to the root, never summed into it.
    let sub = find(&snap, "cline:default:v4-root__agent7");
    assert_eq!(sub.parent_id.as_deref(), Some("cline:default:v4-root"));
    assert_eq!(sub.relation, Some(Relation::Subagent));
    assert_eq!(sub.input_tokens, Some(400));
    assert_eq!(sub.model.as_deref(), Some("claude-haiku-4-5"));

    // Index-only session: metadata, no counters (None, never 0).
    let db_only = find(&snap, "cline:default:v4-db-only");
    assert_eq!(db_only.input_tokens, None);
    assert_eq!(db_only.output_tokens, None);
    assert_eq!(db_only.model.as_deref(), Some("gpt-5"));
    assert_eq!(db_only.ended_at, None);
    assert!(db_only.path.ends_with("sessions.db"));

    // Legacy task from `~/.cline/data/tasks`: classic Cline accounting (tokensIn + cache).
    let legacy = find(&snap, "cline:default:legacy-1");
    assert_eq!(legacy.input_tokens, Some(2_700));

    // One report per store, each recognized.
    let cline_stores = stores(&snap, "cline");
    assert_eq!(cline_stores.len(), 3, "{cline_stores:?}");
    for suffix in ["sessions", "sessions.db", "tasks"] {
        let s = store_for(&snap, "cline", suffix);
        assert!(matches!(s.status, StoreStatus::Recognized { .. }), "{s:?}");
    }
    assert!(
        store_for(&snap, "cline", "tasks")
            .note
            .as_deref()
            .is_some_and(|n| n.contains("legacy"))
    );
    assert_eq!(snap.sessions.len(), 4);
    // Watch: `sessions` and `tasks` recursive, `db` non-recursive.
    let data = layout::cline_data_dir(&env);
    let reg = registry();
    let watch = reg.watch_roots(&env);
    assert!(watch.contains(&data.join("sessions")) && watch.contains(&data.join("tasks")));
    assert_eq!(reg.watch_dirs_non_recursive(&env), vec![data.join("db")]);
}

#[test]
fn detect_finds_each_v4_store_alone() {
    for (label, make) in [("sessions", 0usize), ("db", 1), ("legacy tasks", 2)] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let env = layout::host_env(&home);
        let data = layout::cline_data_dir(&env);
        match make {
            0 => fs::create_dir_all(data.join("sessions")).unwrap(),
            1 => write_sessions_db(&data.join("db").join("sessions.db"), &[]),
            _ => fs::create_dir_all(data.join("tasks")).unwrap(),
        }
        assert!(ClineAdapter.detect(&env).is_present(), "{label}");
        assert!(!RooCodeAdapter.detect(&env).is_present(), "{label}");
        let snap = scan(&env);
        let s = &stores(&snap, "cline")[0];
        assert!(
            matches!(s.status, StoreStatus::RecognizedEmpty { .. }),
            "{label}: {s:?}"
        );
        assert!(snap.warnings.is_empty(), "{label}: {:?}", snap.warnings);
    }
    let dir = tempfile::tempdir().unwrap();
    assert!(
        !ClineAdapter
            .detect(&layout::host_env(dir.path()))
            .is_present()
    );
}

#[test]
fn unknown_version_and_missing_fields_are_unknown_format_without_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let env = layout::host_env(&home);
    let sessions = layout::cline_data_dir(&env).join("sessions");
    let msgs = [assistant(
        "m1",
        NOW - 100.0,
        "m",
        Some(
            json!({"inputTokens": 1, "outputTokens": 1, "cacheReadTokens": 0, "cacheWriteTokens": 0, "cost": 0}),
        ),
    )];
    write_messages(
        &sessions,
        "v2-session",
        "v2-session",
        &messages_file("v2-session", "lead", 2, &msgs)
            .replace(CANARY_V4_SYSTEM, CANARY_UNKNOWN_VERSION),
    );
    // Missing `sessionId`.
    write_messages(
        &sessions,
        "no-id",
        "no-id",
        &json!({"version": 1, "messages": []}).to_string(),
    );
    pin_mtimes(&home, NOW);
    let snap = scan(&env);
    assert!(snap.sessions.is_empty(), "{:?}", snap.sessions);
    let store = store_for(&snap, "cline", "sessions");
    assert!(is_unknown(store), "{store:?}");
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
    assert!(snap.warnings[0].contains("format is not recognized"));
    assert!(!snap.warnings[0].contains(CANARY_PREFIX));

    // Mixed store: one valid file → Recognized; the v2 file is skipped with its own warning.
    write_messages(
        &sessions,
        "ok-session",
        "ok-session",
        &messages_file("ok-session", "lead", 1, &msgs),
    );
    let snap = scan(&env);
    let ids: Vec<&str> = snap.sessions.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["cline:default:ok-session"]);
    let store = store_for(&snap, "cline", "sessions");
    assert!(
        matches!(store.status, StoreStatus::Recognized { .. }),
        "{store:?}"
    );
    assert_eq!(snap.warnings.len(), 2, "{:?}", snap.warnings);
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("unsupported format version"))
    );
    assert!(snap.warnings.iter().all(|w| !w.contains(CANARY_PREFIX)));
}

#[test]
fn oversized_messages_file_is_skipped_with_a_content_free_warning() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let env = layout::host_env(&home);
    let sessions = layout::cline_data_dir(&env).join("sessions");
    let path = write_messages(
        &sessions,
        "big",
        "big",
        &format!(
            "{{\"version\":1,\"sessionId\":\"big\",\"system_prompt\":\"{CANARY_OVERSIZED}\",\"messages\":["
        ),
    );
    // Sparse file just above the limit (no real disk usage).
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(MAX_MESSAGES_FILE_BYTES + 1)
        .unwrap();
    let snap = scan(&env);
    assert!(snap.sessions.is_empty());
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
    assert!(
        snap.warnings[0].contains("larger than 256 MiB"),
        "{}",
        snap.warnings[0]
    );
    assert!(!snap.warnings[0].contains(CANARY_PREFIX));
    let store = store_for(&snap, "cline", "sessions");
    assert!(
        matches!(&store.status, StoreStatus::Unreadable { detail } if detail.contains("size limit")),
        "{store:?}"
    );
}

#[test]
fn sessions_db_minimal_and_unknown_schemas() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let env = layout::host_env(&home);
    let db = layout::cline_data_dir(&env).join("db").join("sessions.db");
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    // Minimal schema: only the required column.
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE sessions (session_id TEXT PRIMARY KEY);
         INSERT INTO sessions VALUES ('min-1');",
    )
    .unwrap();
    drop(conn);
    let snap = scan(&env);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    let s = find(&snap, "cline:default:min-1");
    assert_eq!(s.input_tokens, None);
    assert_eq!(s.status, Status::Unknown);
    assert!(matches!(
        store_for(&snap, "cline", "sessions.db").status,
        StoreStatus::Recognized { .. }
    ));

    // Table without the required column → UnknownFormat, one warning, no session.
    fs::remove_file(&db).unwrap();
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE sessions (id TEXT); INSERT INTO sessions VALUES ('x');")
        .unwrap();
    drop(conn);
    let snap = scan(&env);
    assert!(snap.sessions.is_empty());
    assert!(is_unknown(store_for(&snap, "cline", "sessions.db")));
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);

    // No `sessions` table at all → UnknownFormat as well; a view named `sessions` is no table.
    fs::remove_file(&db).unwrap();
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE other (session_id TEXT, prompt TEXT);
         INSERT INTO other VALUES ('v-1', 'CANARY_PORT_CLINE_FORBIDDEN_VIEW_29');
         CREATE VIEW sessions AS SELECT prompt AS session_id FROM other;",
    )
    .unwrap();
    drop(conn);
    let snap = scan(&env);
    assert!(snap.sessions.is_empty(), "{:?}", snap.sessions);
    assert!(is_unknown(store_for(&snap, "cline", "sessions.db")));
    assert!(snap.warnings.iter().all(|w| !w.contains(CANARY_PREFIX)));

    // Not a database at all → UnknownFormat.
    fs::write(&db, b"not a database, synthetic").unwrap();
    let snap = scan(&env);
    assert!(is_unknown(store_for(&snap, "cline", "sessions.db")));
}

/// WAL probe for `sessions.db`: active WAL is read as committed, no sidecar is
/// created and the directory inventory stays unchanged; a missing `-shm` is refused.
#[test]
fn sessions_db_wal_states_are_read_without_touching_the_directory() {
    let mutation = "DELETE FROM sessions WHERE session_id = 'v4-db-only'";
    let build = |home: &Path| {
        let env = layout::host_env(home);
        create_synthetic_cline_v4_home(&env, NOW);
        pin_mtimes(home, NOW);
        layout::cline_data_dir(&env).join("db").join("sessions.db")
    };
    let base = tempfile::tempdir().unwrap();
    let pristine = base.path().join("pristine");
    build(&pristine);
    let baseline = sessions_json(&scan(&layout::host_env(&pristine)), &pristine);

    let exp_home = base.path().join("expected");
    let exp_db = build(&exp_home);
    apply_checkpointed(&exp_db, mutation);
    pin_mtimes(&exp_home, NOW);
    let expectation = sessions_json(&scan(&layout::host_env(&exp_home)), &exp_home);
    assert_ne!(expectation, baseline, "positive control");

    for state in [
        WalState::NoSidecars,
        WalState::ActiveWal,
        WalState::MissingShm,
    ] {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().join("home");
        let db = build(&home);
        set_wal_state(&db, state, mutation);
        pin_mtimes(&home, NOW);
        let dir = db.parent().unwrap();
        let before = dir_inventory(dir);
        let snap = scan(&layout::host_env(&home));
        assert_eq!(dir_inventory(dir), before, "{state:?}: inventory changed");
        let result = sessions_json(&snap, &home);
        match state {
            WalState::NoSidecars | WalState::ActiveWal => {
                assert_eq!(result, expectation, "{state:?}");
                assert!(snap.warnings.is_empty(), "{state:?}: {:?}", snap.warnings);
            }
            WalState::MissingShm => {
                assert!(
                    snap.warnings.iter().any(|w| w.contains("no -shm index")),
                    "{:?}",
                    snap.warnings
                );
                assert!(matches!(
                    store_for(&snap, "cline", "sessions.db").status,
                    StoreStatus::Unreadable { .. }
                ));
                assert_ne!(result, baseline, "stale main file must not be read");
            }
        }
    }
}

// ------------------------------------------------------------------------------------------
// Legacy and duplicates
// ------------------------------------------------------------------------------------------

#[test]
fn same_task_in_global_storage_and_cline_data_is_one_session() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let env = layout::host_env(&home);
    let editor = layout::cline_tasks_dir(&env);
    let legacy = layout::cline_data_dir(&env).join("tasks");
    write_task(&editor, "dup-1", NOW - 900.0, std_payload());
    let newer = write_task(&legacy, "dup-1", NOW - 300.0, std_payload());
    // Equal times: the smaller path key wins (deterministic).
    let a = write_task(&editor, "dup-2", NOW - 500.0, std_payload());
    let b = write_task(&legacy, "dup-2", NOW - 500.0, std_payload());
    pin_mtimes(&home, NOW);
    let snap = scan(&env);
    assert_eq!(snap.sessions.len(), 2, "{:?}", snap.sessions);
    let s = find(&snap, "cline:default:dup-1");
    assert_eq!(s.path, newer.to_string_lossy());
    assert_eq!(s.input_tokens, Some(2_700), "never summed");
    let s2 = find(&snap, "cline:default:dup-2");
    let smaller = a.to_string_lossy().min(b.to_string_lossy());
    assert_eq!(s2.path, smaller);
    assert_eq!(stores(&snap, "cline").len(), 2);
}

/// The same physical file through two locations (a hard link) is read once and both stores
/// report the shared result (admission first, then physical dedup).
#[cfg(unix)]
#[test]
fn hard_linked_task_file_is_read_once() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let env = layout::host_env(&home);
    let editor = layout::cline_tasks_dir(&env);
    let legacy = layout::cline_data_dir(&env).join("tasks");
    let original = write_task(&editor, "link-1", NOW - 300.0, std_payload());
    fs::create_dir_all(legacy.join("link-1")).unwrap();
    fs::hard_link(&original, legacy.join("link-1").join("ui_messages.json")).unwrap();
    let snap = scan(&env);
    assert_eq!(snap.sessions.len(), 1);
    for s in stores(&snap, "cline") {
        assert!(matches!(s.status, StoreStatus::Recognized { .. }), "{s:?}");
    }
}

/// Roo Code `roo-cline.customStoragePath` is never read; the folder is added as a custom
/// `DataRoot` location and scanned as `<folder>/tasks/<id>/ui_messages.json`.
#[test]
fn roo_custom_storage_folder_via_custom_location() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let storage = dir.path().join("roo-storage");
    write_task(
        &storage.join("tasks"),
        "custom-1",
        NOW - 100.0,
        std_payload(),
    );
    let env = layout::host_env(&home).with_custom(CustomLocation {
        adapter_id: "roo-code".into(),
        path: storage.clone(),
        role: Role::DataRoot,
    });
    assert!(env.ignored_custom().is_empty());
    {
        let snap = scan(&env);
        let s = find(&snap, "roo-code:default:custom-1");
        assert_eq!(s.input_tokens, Some(1_500));
        let store = &stores(&snap, "roo-code")[0];
        assert_eq!(store.origin, Origin::Custom);
        assert!(
            store
                .note
                .as_deref()
                .is_some_and(|n| n.contains("custom storage"))
        );
        assert!(matches!(store.status, StoreStatus::Recognized { .. }));
        // Cline never picks up a Roo Code custom location.
        assert!(!snap.sessions.iter().any(|s| s.source == "Cline"));
    }
}

// ------------------------------------------------------------------------------------------
// Accounting
// ------------------------------------------------------------------------------------------

#[test]
fn roo_tokens_in_includes_the_cache_and_cline_classic_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let env = layout::host_env(&home);
    write_task(
        &layout::cline_tasks_dir(&env),
        "c-1",
        NOW - 100.0,
        std_payload(),
    );
    write_task(
        &layout::roo_tasks_dir(&env),
        "r-1",
        NOW - 100.0,
        std_payload(),
    );
    // Older Roo semantics (cache larger than tokensIn): the cache is added (fallback).
    write_task(
        &layout::roo_tasks_dir(&env),
        "r-old",
        NOW - 100.0,
        json!({"tokensIn": 100, "tokensOut": 10, "cacheReads": 1000, "cacheWrites": 50}),
    );
    let snap = scan(&env);
    let cline = find(&snap, "cline:default:c-1");
    assert_eq!(cline.input_tokens, Some(2_700));
    assert_eq!(cline.context_tokens, Some(3_050));
    let roo = find(&snap, "roo-code:default:r-1");
    assert_eq!(roo.input_tokens, Some(1_500));
    assert_eq!(roo.cache_read_tokens, Some(1_000));
    assert_eq!(roo.cache_write_tokens, Some(200));
    assert_eq!(roo.context_tokens, Some(1_850));
    let old = find(&snap, "roo-code:default:r-old");
    assert_eq!(old.input_tokens, Some(1_150));
    for s in [cline, roo, old] {
        assert!(
            s.cache_read_tokens.unwrap() + s.cache_write_tokens.unwrap() <= s.input_tokens.unwrap(),
            "{}",
            s.id
        );
    }
}

#[test]
fn cline_v4_metrics_edge_cases() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let env = layout::host_env(&home);
    let sessions = layout::cline_data_dir(&env).join("sessions");
    // Cache above inputTokens (a provider reporting fresh input only): cache added.
    // Missing counters stay None; string counters are ignored, never 0.
    let msgs = [
        assistant(
            "m1",
            NOW - 100.0,
            "m-a",
            Some(
                json!({"inputTokens": 10, "outputTokens": 5, "cacheReadTokens": 90, "cacheWriteTokens": 0}),
            ),
        ),
        assistant(
            "m2",
            NOW - 90.0,
            "m-b",
            Some(json!({"inputTokens": "100", "outputTokens": 7})),
        ),
    ];
    write_messages(
        &sessions,
        "edge",
        "edge",
        &messages_file("edge", "lead", 1, &msgs),
    );
    let no_metrics = [user("u"), assistant("a", NOW - 50.0, "m-a", None)];
    write_messages(
        &sessions,
        "empty-metrics",
        "empty-metrics",
        &messages_file("empty-metrics", "lead", 1, &no_metrics),
    );
    let snap = scan(&env);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    let s = find(&snap, "cline:default:edge");
    assert_eq!(s.input_tokens, Some(100));
    assert_eq!(s.output_tokens, Some(12));
    assert_eq!(s.cache_read_tokens, Some(90));
    assert_eq!(s.cache_write_tokens, Some(0));
    assert_eq!(s.cost_usd, None);
    assert!(s.mixed_model);
    let usage = s.model_usage.as_ref().unwrap();
    assert_eq!(usage.len(), 2);
    assert_eq!(
        usage
            .iter()
            .find(|u| u.model == "m-b")
            .unwrap()
            .input_tokens,
        None
    );
    let e = find(&snap, "cline:default:empty-metrics");
    assert_eq!((e.input_tokens, e.output_tokens), (None, None));
    assert_eq!(e.model_usage, None);
    assert_eq!(e.message_count, Some(2));
}

// ------------------------------------------------------------------------------------------
// Store status cold/warm and canaries
// ------------------------------------------------------------------------------------------

fn statuses(snap: &CollectionSnapshot) -> Vec<(String, String, StoreStatus)> {
    let mut out: Vec<_> = snap
        .adapters
        .iter()
        .flat_map(|a| {
            a.stores
                .iter()
                .map(|s| (a.id.clone(), s.path.display_local(), s.status.clone()))
        })
        .collect();
    out.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    out
}

#[test]
fn unknown_stores_are_stable_cold_and_warm_with_exactly_one_warning() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let env = layout::host_env(&home);
    // Roo tasks: only a malformed file. Cline tasks: only a JSON array of foreign objects.
    let roo_task = layout::roo_tasks_dir(&env).join("bad");
    fs::create_dir_all(&roo_task).unwrap();
    fs::write(
        roo_task.join("ui_messages.json"),
        format!("[{{\"say\":\"text\",\"text\":\"{CANARY_UI_TEXT}\" BROKEN"),
    )
    .unwrap();
    let cline_task = layout::cline_tasks_dir(&env).join("foreign");
    fs::create_dir_all(&cline_task).unwrap();
    fs::write(
        cline_task.join("ui_messages.json"),
        json!([{"foo": CANARY_UI_TEXT}]).to_string(),
    )
    .unwrap();
    // v4: unknown version; db: no sessions table.
    let data = layout::cline_data_dir(&env);
    write_messages(
        &data.join("sessions"),
        "v9",
        "v9",
        &messages_file("v9", "lead", 9, &[]),
    );
    fs::create_dir_all(data.join("db")).unwrap();
    Connection::open(data.join("db").join("sessions.db"))
        .unwrap()
        .execute_batch("CREATE TABLE unrelated (x TEXT);")
        .unwrap();
    pin_mtimes(&home, NOW);

    let cache_dir = tempfile::tempdir().unwrap();
    let cache_path = cache_dir.path().join("cache.db");
    let reg = registry();
    let cold = {
        let cache = MetadataCache::open(Some(&cache_path));
        reg.collect_snapshot_with_env(&env, Some(NOW), Some(&cache))
    };
    let cache = MetadataCache::open(Some(&cache_path));
    let warm = reg.collect_snapshot_with_env(&env, Some(NOW), Some(&cache));
    assert_eq!(statuses(&cold), statuses(&warm));
    let mut cold_w = cold.warnings.clone();
    let mut warm_w = warm.warnings.clone();
    cold_w.sort();
    warm_w.sort();
    assert_eq!(cold_w, warm_w);
    for snap in [&cold, &warm] {
        assert!(snap.sessions.is_empty(), "{:?}", snap.sessions);
        let st = statuses(snap);
        assert_eq!(st.len(), 4, "{st:?}");
        assert!(
            st.iter()
                .all(|(_, _, s)| matches!(s, StoreStatus::UnknownFormat { .. }))
        );
        // Exactly one warning per unknown store, nothing else.
        assert_eq!(snap.warnings.len(), 4, "{:?}", snap.warnings);
        assert!(
            snap.warnings
                .iter()
                .all(|w| w.contains("format is not recognized") && !w.contains(CANARY_PREFIX))
        );
        for a in &snap.adapters {
            assert!(!a.detected, "{}: only unknown stores → not detected", a.id);
        }
    }
}

#[test]
fn canaries_never_reach_any_channel_cold_or_warm() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let data_dir = dir.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let env = layout::host_env(&home);
    create_synthetic_cline_v4_home(&env, NOW);
    create_editor_neighbours(&env);
    pin_mtimes(&home, NOW);
    let (snap, channels) = collect_channels_with(&registry(), &env, NOW, &data_dir);
    // Positive controls: every reader produced sessions and the cache was written.
    for id in [
        "cline:default:v4-root",
        "cline:default:v4-root__agent7",
        "cline:default:v4-db-only",
        "cline:default:legacy-1",
        "cline:default:editor-1",
        "roo-code:default:editor-1",
    ] {
        find(&snap, id);
    }
    assert!(channels.cache_rows > 0);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_absent(&channels.named(), &[CANARY_PREFIX]);
    for (name, text) in channels.named() {
        assert!(!text.contains("CANARY_"), "{name}");
    }
}
