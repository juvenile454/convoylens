//! OS-aware fixture layout (`common::layout`) and the extended-set allowlist changes.
//!
//! Proves, with pure tests over explicit `HostOs` values, that the fixture helpers put
//! every extended-set store where the adapters look on Linux, macOS and Windows, that the Linux layout
//! is byte-identical to the historical fixture paths, and that the full extended-set fixture home
//! scans to the same sessions under every simulated OS. All data is SYNTHETIC.

mod common;

use common::kit::{pin_mtimes, sessions_json};
use common::{extended_set, layout};
use convoylens_adapters::antigravity::AntigravityAdapter;
use convoylens_adapters::cline::{ClineAdapter, RooCodeAdapter};
use convoylens_adapters::common::Adapter;
use convoylens_adapters::cursor::CursorAdapter;
use convoylens_adapters::gemini::GeminiCliAdapter;
use convoylens_adapters::locations::{HostOs, LocationCandidate, Role, ScanEnv};
use convoylens_adapters::opencode::OpenCodeAdapter;
use convoylens_adapters::{AdapterRegistry, MetadataCache};
use serde_json::Value;
use std::path::{Path, PathBuf};

const NOW: f64 = 1_796_918_400.0;
const OSES: [HostOs; 3] = [HostOs::Linux, HostOs::Macos, HostOs::Windows];

/// Linux: the helpers return exactly the paths the fixtures always used (byte-identical).
#[test]
fn linux_layout_is_the_historical_fixture_layout() {
    let home = Path::new("/h");
    let env = ScanEnv::isolated(home).with_os(HostOs::Linux);
    let h = |rel: &str| home.join(rel);
    assert_eq!(
        layout::editor_user_dir(&env, "Code"),
        h(".config/Code/User")
    );
    assert_eq!(layout::cursor_user_dir(&env), h(".config/Cursor/User"));
    assert_eq!(
        layout::cline_tasks_dir(&env),
        h(".config/Code/User/globalStorage/saoudrizwan.claude-dev/tasks")
    );
    assert_eq!(
        layout::roo_tasks_dir(&env),
        h(".config/Code/User/globalStorage/rooveterinaryinc.roo-cline/tasks")
    );
    assert_eq!(layout::opencode_data_dir(&env), h(".local/share/opencode"));
    assert_eq!(layout::gemini_dir(&env), h(".gemini"));
    assert_eq!(layout::gemini_tmp_dir(&env), h(".gemini/tmp"));
    assert_eq!(layout::antigravity_dir(&env), h(".gemini/antigravity"));
    assert_eq!(layout::cline_data_dir(&env), h(".cline/data"));
    assert_eq!(
        layout::home_relative(&env, &layout::cursor_user_dir(&env)),
        PathBuf::from(".config/Cursor/User")
    );
}

/// The host environment (`layout::host_env`) is `ScanEnv::isolated` for the host OS; on Linux
/// it equals the explicit Linux layout.
#[test]
fn host_env_follows_the_host_os() {
    let home = Path::new("/h");
    let host = layout::host_env(home);
    assert_eq!(host.os(), HostOs::current());
    let explicit = ScanEnv::isolated(home).with_os(HostOs::current());
    assert_eq!(
        layout::cursor_user_dir(&host),
        layout::cursor_user_dir(&explicit)
    );
    #[cfg(target_os = "linux")]
    assert_eq!(
        layout::cursor_user_dir(&host),
        home.join(".config").join("Cursor").join("User")
    );
}

/// Editor user roots follow `config_dir()` of the simulated OS; OpenCode, Gemini CLI,
/// Antigravity and Cline v4 stay home-relative on every OS.
#[test]
fn layout_follows_the_scan_env_per_os() {
    let home = Path::new("/h");
    for os in OSES {
        let env = ScanEnv::isolated(home).with_os(os);
        let config = match os {
            HostOs::Linux => home.join(".config"),
            HostOs::Macos => home.join("Library").join("Application Support"),
            HostOs::Windows => home.join("AppData").join("Roaming"),
        };
        assert_eq!(env.config_dir(), config, "{os:?}");
        for product in ["Code", "Cursor", "Windsurf", "VSCodium"] {
            assert_eq!(
                layout::editor_user_dir(&env, product),
                config.join(product).join("User"),
                "{os:?}"
            );
        }
        assert_eq!(
            layout::opencode_data_dir(&env),
            home.join(".local").join("share").join("opencode")
        );
        assert_eq!(
            layout::gemini_tmp_dir(&env),
            home.join(".gemini").join("tmp")
        );
        assert_eq!(
            layout::antigravity_dir(&env),
            home.join(".gemini").join("antigravity")
        );
        assert_eq!(
            layout::cline_data_dir(&env),
            home.join(".cline").join("data")
        );
    }
}

/// Assert that `adapter` lists `path` with `role` as a candidate under `env`.
fn assert_candidate(adapter: &dyn Adapter, env: &ScanEnv, path: &Path, role: Role) {
    let candidates: Vec<LocationCandidate> = adapter.location_candidates(env);
    let found = candidates
        .iter()
        .find(|c| c.path == path)
        .unwrap_or_else(|| {
            panic!(
                "{:?} {}: fixture location {} is not a candidate: {candidates:?}",
                env.os(),
                adapter.id(),
                path.display()
            )
        });
    assert_eq!(found.role, role, "{:?} {}", env.os(), adapter.id());
}

/// Pure (no file system access): on every simulated OS the current adapters list the location
/// the fixture helper uses. Extended-set adapters bound to `env.os()` must keep this true.
#[test]
fn adapter_candidates_contain_the_fixture_locations_on_every_os() {
    let home = Path::new("/synthetic-layout-home");
    for os in OSES {
        let env = ScanEnv::isolated(home).with_os(os);
        assert_candidate(
            &CursorAdapter,
            &env,
            &layout::cursor_user_dir(&env),
            Role::EditorUserRoot,
        );
        for adapter in [&ClineAdapter as &dyn Adapter, &RooCodeAdapter] {
            for product in ["Code", "Cursor", "Windsurf", "VSCodium"] {
                assert_candidate(
                    adapter,
                    &env,
                    &layout::editor_user_dir(&env, product),
                    Role::EditorUserRoot,
                );
            }
        }
        assert_candidate(
            &OpenCodeAdapter,
            &env,
            &layout::opencode_data_dir(&env),
            Role::DataRoot,
        );
        assert_candidate(
            &GeminiCliAdapter,
            &env,
            &layout::gemini_tmp_dir(&env),
            Role::DataRoot,
        );
        assert_candidate(
            &AntigravityAdapter,
            &env,
            &layout::antigravity_dir(&env),
            Role::DataRoot,
        );
    }
}

/// Sessions of a snapshot with the home redacted and the OS-specific `path` removed.
fn sessions_without_paths(
    snapshot: &convoylens_core::model::CollectionSnapshot,
    home: &Path,
) -> Value {
    let mut value: Value = serde_json::from_str(&sessions_json(snapshot, home)).unwrap();
    for session in value.as_array_mut().unwrap() {
        session.as_object_mut().unwrap().remove("path");
    }
    value
}

/// End-to-end over a real (temporary) directory: the full extended-set fixture home built for a
/// simulated OS (`create_synthetic_extended_set_home_for`) and scanned with the same environment yields
/// the same sessions as under Linux; the editor stores really live in the OS-specific place.
#[test]
fn extended_set_fixture_scans_identically_under_every_simulated_os() {
    let mut reference: Option<Value> = None;
    for os in OSES {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let env = ScanEnv::isolated(&home).with_os(os);
        extended_set::create_synthetic_extended_set_home_for(&env, NOW);
        pin_mtimes(&home, NOW);

        let cursor_db = layout::cursor_user_dir(&env)
            .join("workspaceStorage")
            .join("ws-1")
            .join("state.vscdb");
        assert!(cursor_db.is_file(), "{os:?}");
        assert!(
            layout::cline_tasks_dir(&env)
                .join("cline-1")
                .join("ui_messages.json")
                .is_file(),
            "{os:?}"
        );
        if os != HostOs::Linux {
            assert!(
                !home.join(".config").exists(),
                "{os:?}: no Linux editor layout"
            );
        }

        let cache = MetadataCache::in_memory();
        let snap = AdapterRegistry::all().collect_snapshot_with_env(&env, Some(NOW), Some(&cache));
        assert!(snap.warnings.is_empty(), "{os:?}: {:?}", snap.warnings);
        assert_eq!(snap.sessions.len(), 12, "{os:?}");
        let cursor = snap
            .sessions
            .iter()
            .find(|s| s.id == "cursor:default:cur-1")
            .expect("Cursor session");
        assert_eq!(Path::new(&cursor.path), cursor_db, "{os:?}");
        let cline = snap
            .sessions
            .iter()
            .find(|s| s.id == "cline:default:cline-1")
            .expect("Cline session");
        assert!(
            Path::new(&cline.path).starts_with(layout::cline_tasks_dir(&env)),
            "{os:?}: {}",
            cline.path
        );

        let sessions = sessions_without_paths(&snap, &home);
        match &reference {
            None => reference = Some(sessions),
            Some(linux) => assert_eq!(&sessions, linux, "{os:?} differs from Linux"),
        }
    }
}

/// Through the registry: an invalid `OPENCODE_DB` or Cline variable is reported by name
/// only (the value never reaches a warning). `with_var` works on an isolated environment.
#[test]
fn invalid_opencode_db_and_cline_values_are_reported_by_name_only() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "OPENCODE_DB",
        "CLINE_DIR",
        "CLINE_DATA_DIR",
        "CLINE_SESSION_DATA_DIR",
        "CLINE_DB_DATA_DIR",
    ] {
        let env = ScanEnv::isolated(dir.path()).with_var(name, "relative/CANARY_LAYOUT_ENV_VALUE");
        let snap = AdapterRegistry::all().collect_snapshot_with_env(&env, Some(NOW), None);
        let expected = format!("Environment variable {name} ignored: not an absolute path");
        assert!(
            snap.warnings.contains(&expected),
            "{name}: {:?}",
            snap.warnings
        );
        assert!(
            !snap
                .warnings
                .iter()
                .any(|w| w.contains("CANARY_LAYOUT_ENV_VALUE")),
            "{name}: {:?}",
            snap.warnings
        );
    }
}
