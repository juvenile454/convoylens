//! The roles offered for custom locations per adapter
//! (`locations::CUSTOM_LOCATION_ROLES`) are exactly backed by what each adapter evaluates.
//! The core-set adapters (Claude Code, Codex, Grok, Copilot CLI, Aider, T3 Code) evaluate
//! custom locations like their variables; `tests/custom_location_roles_read.rs` proves that a
//! SYNTHETIC custom location is really read for every role of the table.
//!
//! All paths are SYNTHETIC; candidate generation is pure (no file system access) except the
//! Codex control, which uses a temporary SYNTHETIC directory.

use convoylens_adapters::locations::{
    CUSTOM_LOCATION_ROLES, CustomLocation, HostOs, custom_location_roles,
};
use convoylens_adapters::{AdapterRegistry, Origin, Role, ScanEnv};
use std::path::{Path, PathBuf};

const ALL_ROLES: [Role; 6] = [
    Role::AgentRoot,
    Role::DataRoot,
    Role::SqliteDir,
    Role::SqliteFile,
    Role::AnalyticsFile,
    Role::EditorUserRoot,
];

/// (adapter, role) pairs an adapter passes through `location_candidates` although the role is
/// not offered: it treats every directory role alike and only the documented one is offered
/// (Hermes, Antigravity, Gemini).
const PASSED_THROUGH_BUT_NOT_OFFERED: &[(&str, &[Role])] = &[
    (
        "hermes",
        &[Role::DataRoot, Role::SqliteDir, Role::EditorUserRoot],
    ),
    (
        "antigravity",
        &[Role::AgentRoot, Role::SqliteDir, Role::EditorUserRoot],
    ),
    (
        "gemini-cli",
        &[
            Role::AgentRoot,
            Role::SqliteDir,
            Role::SqliteFile,
            Role::AnalyticsFile,
            Role::EditorUserRoot,
        ],
    ),
];

/// Adapters whose candidate is a fixed folder below the chosen location, exactly like the
/// candidate of their variable (T3 Code: `T3CODE_HOME/userdata`).
const DERIVED_SUBFOLDER: &[(&str, &str)] = &[("t3-code", "userdata")];

fn custom_path(role: Role) -> PathBuf {
    let name = if role.is_file() {
        "custom-synthetic.db"
    } else {
        "custom-synthetic"
    };
    PathBuf::from("/srv/al-synthetic").join(name)
}

/// The candidate path an adapter derives from the custom location `custom_path(role)`.
fn candidate_path(adapter_id: &str, role: Role) -> PathBuf {
    match DERIVED_SUBFOLDER.iter().find(|(id, _)| *id == adapter_id) {
        Some((_, sub)) => custom_path(role).join(sub),
        None => custom_path(role),
    }
}

fn env_with(adapter_id: &str, role: Role) -> ScanEnv {
    ScanEnv::isolated(Path::new("/home/synthetic"))
        .with_os(HostOs::Linux)
        .with_custom(CustomLocation {
            adapter_id: adapter_id.to_string(),
            path: custom_path(role),
            role,
        })
}

fn has_custom(adapter_id: &str, role: Role) -> bool {
    let registry = AdapterRegistry::all();
    let adapter = registry
        .adapters()
        .iter()
        .find(|a| a.id() == adapter_id)
        .unwrap_or_else(|| panic!("adapter {adapter_id}"));
    adapter
        .location_candidates(&env_with(adapter_id, role))
        .iter()
        .any(|c| {
            c.origin == Origin::Custom
                && c.path == candidate_path(adapter_id, role)
                && c.role == role
        })
}

/// Every registered adapter has an entry (a new adapter forces a decision) and no entry names
/// an adapter that does not exist.
#[test]
fn role_table_covers_exactly_the_registered_adapters() {
    let registry = AdapterRegistry::all();
    let mut registered: Vec<&str> = registry.adapters().iter().map(|a| a.id()).collect();
    let mut listed: Vec<&str> = CUSTOM_LOCATION_ROLES.iter().map(|(id, _)| *id).collect();
    registered.sort_unstable();
    listed.sort_unstable();
    assert_eq!(registered, listed);
    assert!(custom_location_roles("unknown-synthetic").is_empty());
}

/// Every offered role is really evaluated: the custom location appears as a `Custom` candidate
/// with that role. Every role that is not offered is either dropped by the adapter or listed in
/// [`PASSED_THROUGH_BUT_NOT_OFFERED`] with its reason.
#[test]
fn offered_roles_are_exactly_the_evaluated_ones() {
    for (adapter_id, offered) in CUSTOM_LOCATION_ROLES {
        for role in ALL_ROLES {
            let evaluated = has_custom(adapter_id, role);
            if offered.contains(&role) {
                assert!(
                    evaluated,
                    "{adapter_id}: offered role {role:?} is not evaluated"
                );
            } else {
                let documented = PASSED_THROUGH_BUT_NOT_OFFERED
                    .iter()
                    .any(|(id, roles)| id == adapter_id && roles.contains(&role));
                assert_eq!(
                    evaluated, documented,
                    "{adapter_id}: role {role:?} not offered, evaluated = {evaluated}"
                );
            }
        }
    }
}

/// Spot checks against the plan's examples, as derived from the adapters.
#[test]
fn role_examples() {
    assert_eq!(
        custom_location_roles("opencode"),
        &[Role::DataRoot, Role::SqliteFile]
    );
    assert_eq!(custom_location_roles("cursor"), &[Role::EditorUserRoot]);
    // The core-set adapters, each with the role of its variable's candidate.
    assert_eq!(
        custom_location_roles("aider"),
        &[Role::AnalyticsFile],
        "like AIDER_ANALYTICS_LOG"
    );
    assert_eq!(
        custom_location_roles("codex"),
        &[Role::AgentRoot, Role::SqliteDir],
        "like CODEX_HOME and CODEX_SQLITE_HOME"
    );
    assert_eq!(custom_location_roles("claude-code"), &[Role::AgentRoot]);
    assert_eq!(custom_location_roles("grok"), &[Role::AgentRoot]);
    assert_eq!(custom_location_roles("copilot-cli"), &[Role::AgentRoot]);
    assert_eq!(custom_location_roles("t3-code"), &[Role::DataRoot]);
    // Every registered adapter now offers at least one role.
    assert!(
        CUSTOM_LOCATION_ROLES
            .iter()
            .all(|(_, roles)| !roles.is_empty())
    );
}

/// A custom Codex home is listed, watched like `CODEX_HOME` (its `sessions/`) and part of the layout;
/// a custom `SqliteDir` is watched non-recursively like `CODEX_SQLITE_HOME` (SYNTHETIC temp
/// directories). `tests/custom_core_set_locations.rs` proves that both are read.
#[test]
fn codex_custom_location_is_watched_like_its_variable() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let custom = dir.path().join("codex-custom-synthetic");
    let sqlite = dir.path().join("codex-sqlite-synthetic");
    std::fs::create_dir_all(custom.join("sessions")).unwrap();
    std::fs::create_dir_all(&sqlite).unwrap();
    std::fs::create_dir_all(home.join(".codex").join("sessions")).unwrap();
    let env = ScanEnv::isolated(&home)
        .with_custom(CustomLocation {
            adapter_id: "codex".into(),
            path: custom.clone(),
            role: Role::AgentRoot,
        })
        .with_custom(CustomLocation {
            adapter_id: "codex".into(),
            path: sqlite.clone(),
            role: Role::SqliteDir,
        });
    let registry = AdapterRegistry::all();
    let codex = registry
        .adapters()
        .iter()
        .find(|a| a.id() == "codex")
        .unwrap();
    let candidates = codex.location_candidates(&env);
    assert!(
        candidates
            .iter()
            .any(|c| c.path == custom && c.origin == Origin::Custom && c.role == Role::AgentRoot)
    );
    assert!(
        candidates
            .iter()
            .any(|c| c.path == sqlite && c.origin == Origin::Custom && c.role == Role::SqliteDir)
    );
    let recursive = codex.watch_roots(&env);
    let flat = codex.watch_dirs_non_recursive(&env);
    assert!(
        recursive.contains(&home.join(".codex").join("sessions")),
        "control: the default home is watched"
    );
    assert!(
        recursive.contains(&custom.join("sessions")),
        "{recursive:?}"
    );
    assert!(flat.contains(&custom), "{flat:?}");
    assert!(flat.contains(&sqlite), "{flat:?}");
    // The registry admits them as watch targets of their own candidates.
    assert!(
        registry
            .watch_roots(&env)
            .contains(&custom.join("sessions"))
    );
    assert!(registry.watch_dirs_non_recursive(&env).contains(&sqlite));
    // The same layout as the variables naming the same places.
    let by_var = ScanEnv::isolated(&home)
        .with_var("CODEX_HOME", custom.as_os_str())
        .with_var("CODEX_SQLITE_HOME", sqlite.as_os_str());
    assert_eq!(codex.watch_roots(&by_var), recursive);
    assert_eq!(codex.watch_dirs_non_recursive(&by_var), flat);
}
