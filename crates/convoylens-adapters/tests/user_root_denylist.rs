//! Root rule for user-supplied locations: a root from an environment variable
//! (`Origin::Env`) or a custom location (`Origin::Custom`) whose lexical **or** resolved path
//! contains a denylisted directory (`secrets`, `.ssh`, `credentials`, …) is `Rejected` with a
//! fixed reason (no path); nothing below it is read, watched or reported as a store. Default
//! roots keep the root policy (a default root may still be a link, wherever it points).
//!
//! Every fixture is SYNTHETIC (`common::core_set`, `extended_set`, `extended_set_extra`, `cline_v4` homes in
//! temporary directories). End-to-end cases use symlinks and are `#[cfg(unix)]`; the
//! lexical rule is tested as a pure function with an explicit `HostOs` on every OS. No test
//! touches a network path.
#![cfg_attr(not(unix), allow(unused_imports, dead_code))]

mod common;

use common::layout;
use convoylens_adapters::admit::{Rejection, admit_user_root};
use convoylens_adapters::locations::{CUSTOM_LOCATION_ROLES, CustomLocation, HostOs};
use convoylens_adapters::{AdapterRegistry, Origin, Role, ScanEnv};
use convoylens_core::model::{AdapterDiscovery, CollectionSnapshot};
use convoylens_core::sources::LocationStatus;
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

/// The place in the fixture home a user would choose for `role` (as in
/// `custom_location_roles_read.rs`).
fn location_for(adapter_id: &str, role: Role, src: &ScanEnv) -> PathBuf {
    let h = src.home();
    match (adapter_id, role) {
        ("claude-code", Role::AgentRoot) => h.join(".claude"),
        ("codex", Role::AgentRoot) | ("codex", Role::SqliteDir) => h.join(".codex"),
        ("grok", Role::AgentRoot) => h.join(".grok"),
        ("copilot-cli", Role::AgentRoot) => h.join(".copilot"),
        ("aider", Role::AnalyticsFile) => h.join(".aider").join("analytics.jsonl"),
        ("hermes", Role::AgentRoot) => h.join(".hermes"),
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
        ("roo-code", Role::DataRoot) => layout::roo_tasks_dir(src).parent().unwrap().to_path_buf(),
        ("roo-code", Role::EditorUserRoot) => layout::editor_user_dir(src, layout::VSCODE),
        (id, role) => panic!("no SYNTHETIC fixture for the custom role {role:?} of {id}"),
    }
}

/// The variable whose value names exactly such a location (the role's environment twin).
fn var_for(adapter_id: &str, role: Role) -> Option<&'static str> {
    Some(match (adapter_id, role) {
        ("claude-code", Role::AgentRoot) => "CLAUDE_CONFIG_DIR",
        ("codex", Role::AgentRoot) => "CODEX_HOME",
        ("codex", Role::SqliteDir) => "CODEX_SQLITE_HOME",
        ("grok", Role::AgentRoot) => "GROK_HOME",
        ("copilot-cli", Role::AgentRoot) => "COPILOT_HOME",
        ("aider", Role::AnalyticsFile) => "AIDER_ANALYTICS_LOG",
        ("hermes", Role::AgentRoot) => "HERMES_HOME",
        ("t3-code", Role::DataRoot) => "T3CODE_HOME",
        ("opencode", Role::SqliteFile) => "OPENCODE_DB",
        ("cline", Role::AgentRoot) => "CLINE_DIR",
        ("cline", Role::DataRoot) => "CLINE_DATA_DIR",
        ("cline", Role::SqliteDir) => "CLINE_DB_DATA_DIR",
        _ => return None,
    })
}

fn discovery<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a AdapterDiscovery {
    snap.adapters
        .iter()
        .find(|a| a.id == id)
        .unwrap_or_else(|| panic!("discovery {id}"))
}

/// The user-supplied path for a fixture `target`: a link to the target itself (folder roles),
/// or the file below a linked parent folder (file roles: the final component of an explicit
/// file is never a link, so the link sits one level up).
#[cfg(unix)]
fn linked(target: &Path, role: Role, links: &Path, name: &str) -> PathBuf {
    std::fs::create_dir_all(links).unwrap();
    if role.is_file() {
        let link = links.join(name);
        std::os::unix::fs::symlink(target.parent().unwrap(), &link).unwrap();
        link.join(target.file_name().unwrap())
    } else {
        let link = links.join(name);
        std::os::unix::fs::symlink(target, &link).unwrap();
        link
    }
}

/// Builds the scan environment that names a location (as a custom location or a variable).
#[cfg(unix)]
type EnvFor<'a> = Box<dyn Fn(&Path) -> ScanEnv + 'a>;

/// How a scan treats the user-supplied location `loc` with `origin`.
#[cfg(unix)]
struct Outcome {
    sessions: usize,
    status: Option<LocationStatus>,
    recognized_stores: usize,
    watched_below: bool,
}

#[cfg(unix)]
fn scan(
    registry: &AdapterRegistry,
    env: &ScanEnv,
    adapter_id: &str,
    origin: &Origin,
    role: Role,
    forbidden: &[&Path],
) -> Outcome {
    let snap = registry.collect_snapshot_with_env(env, Some(NOW), None);
    let d = discovery(&snap, adapter_id);
    let status = d
        .locations
        .iter()
        .find(|l| &l.origin == origin && l.role == role)
        .map(|l| l.status.clone());
    let mut targets = registry.watch_roots(env);
    targets.extend(registry.watch_dirs_non_recursive(env));
    let watched_below = targets.iter().any(|t| {
        let resolved = std::fs::canonicalize(t).unwrap_or_else(|_| t.clone());
        forbidden
            .iter()
            .any(|f| t.starts_with(f) || resolved.starts_with(f))
    });
    Outcome {
        sessions: snap.adapters.iter().map(|a| a.session_count).sum(),
        status,
        recognized_stores: d
            .stores
            .iter()
            .filter(|s| &s.origin == origin && s.status.is_recognized())
            .count(),
        watched_below,
    }
}

#[cfg(unix)]
fn assert_refused(out: &Outcome, label: &str) {
    assert_eq!(
        out.sessions, 0,
        "{label}: sessions read below a denylisted root"
    );
    assert_eq!(out.recognized_stores, 0, "{label}: store recognized");
    assert!(
        !out.watched_below,
        "{label}: watch target below a denylisted root"
    );
    match &out.status {
        Some(LocationStatus::Rejected { reason }) => {
            assert_eq!(reason, Rejection::DenylistedRoot.reason(), "{label}");
            assert!(!reason.contains('/'), "{label}: reason carries a path");
        }
        other => panic!("{label}: expected a rejected location, got {other:?}"),
    }
}

/// For every (adapter, role) of the custom-location table, as a custom location and — where a
/// variable names the same place — as an environment variable:
/// * a link to a store copy inside `…/secrets/…` (resolved path) and
/// * a direct path with a `credentials` component (lexical path)
///
/// are rejected with the fixed reason; nothing is read, recognized or watched. A link to the
/// same store copy in an ordinary folder is read (positive control: the root may still be a
/// link).
#[cfg(unix)]
#[test]
fn env_and_custom_roots_in_denylisted_folders_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let secret_src = build_source(&dir.path().join("secrets").join("copy"));
    let cred_src = build_source(&dir.path().join("credentials").join("copy"));
    let plain_src = build_source(&dir.path().join("plain").join("copy"));
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let links = dir.path().join("links");
    let registry = AdapterRegistry::all();
    let secrets_dir = std::fs::canonicalize(dir.path().join("secrets")).unwrap();
    let cred_dir = dir.path().join("credentials");

    let empty = registry.collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), None);
    assert!(empty.sessions.is_empty(), "{:?}", empty.sessions);

    let mut checked = 0usize;
    for (adapter_id, roles) in CUSTOM_LOCATION_ROLES {
        for (i, &role) in roles.iter().enumerate() {
            let name = format!("{adapter_id}-{i}");
            let via_secrets = linked(
                &location_for(adapter_id, role, &secret_src),
                role,
                &links,
                &format!("{name}-secret"),
            );
            let via_plain = linked(
                &location_for(adapter_id, role, &plain_src),
                role,
                &links,
                &format!("{name}-plain"),
            );
            let direct = location_for(adapter_id, role, &cred_src);
            let custom = |path: &Path| {
                ScanEnv::isolated(&home).with_custom(CustomLocation {
                    adapter_id: adapter_id.to_string(),
                    path: path.to_path_buf(),
                    role,
                })
            };
            let mut variants: Vec<(String, Origin, EnvFor<'_>)> =
                vec![("custom".into(), Origin::Custom, Box::new(custom))];
            if let Some(var) = var_for(adapter_id, role) {
                let home = home.clone();
                variants.push((
                    format!("env {var}"),
                    Origin::env(var),
                    Box::new(move |path: &Path| {
                        ScanEnv::isolated(&home).with_var(var, path.as_os_str())
                    }),
                ));
            }
            for (kind, origin, make_env) in &variants {
                let label = format!("{adapter_id} {role:?} {kind}");
                let forbidden = [secrets_dir.as_path(), cred_dir.as_path()];
                let out = scan(
                    &registry,
                    &make_env(&via_secrets),
                    adapter_id,
                    origin,
                    role,
                    &forbidden,
                );
                assert_refused(&out, &format!("{label} link into secrets"));
                let out = scan(
                    &registry,
                    &make_env(&direct),
                    adapter_id,
                    origin,
                    role,
                    &forbidden,
                );
                assert_refused(&out, &format!("{label} credentials component"));

                let out = scan(
                    &registry,
                    &make_env(&via_plain),
                    adapter_id,
                    origin,
                    role,
                    &[],
                );
                assert!(out.sessions > 0, "{label}: control link not read");
                assert!(
                    matches!(out.status, Some(LocationStatus::Exists)),
                    "{label}: control {:?}",
                    out.status
                );
                checked += 1;
            }
        }
    }
    assert!(checked >= 19 + 12, "{checked}");
}

/// Default roots are unchanged: a default root that is itself a link into a `secrets` folder is
/// still read (root policy), and its location is reported as existing.
#[cfg(unix)]
#[test]
fn default_roots_keep_the_root_policy() {
    let dir = tempfile::tempdir().unwrap();
    let secret_src = dir.path().join("secrets").join("copy");
    std::fs::create_dir_all(&secret_src).unwrap();
    common::core_set::create_synthetic_core_set_home(&secret_src, NOW);
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::os::unix::fs::symlink(secret_src.join(".claude"), home.join(".claude")).unwrap();

    let registry = AdapterRegistry::all();
    let snap = registry.collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), None);
    let d = discovery(&snap, "claude-code");
    assert!(
        d.session_count > 0,
        "default root behind a link is still read"
    );
    assert!(
        d.locations
            .iter()
            .any(|l| l.origin == Origin::Default && l.status == LocationStatus::Exists),
        "{:?}",
        d.locations
    );
}

/// The lexical half of the rule as a pure function: every OS's separators, case-insensitive,
/// only whole components; no file system access for a foreign `HostOs`.
#[test]
fn lexical_denylist_components_are_refused_per_host_os() {
    let refused = [
        (r"C:\Users\al\Credentials\claude", HostOs::Windows),
        (r"D:\data\.ssh\x", HostOs::Windows),
        ("C:/al/secrets/x", HostOs::Windows),
        (r"\\?\C:\al\SECRETS\x", HostOs::Windows),
    ];
    for (raw, os) in refused {
        assert_eq!(
            admit_user_root(Path::new(raw), os),
            Err(Rejection::DenylistedRoot),
            "{raw}"
        );
    }
    let admitted = [
        (r"C:\Users\al\credentials-free\claude", HostOs::Windows),
        (r"C:\Users\al\my secrets\x", HostOs::Windows),
        (r"D:\agents\claude", HostOs::Windows),
    ];
    for (raw, os) in admitted {
        if os == HostOs::current() {
            // On a Windows host this would resolve invented drive paths; the native resolved
            // case is covered by `resolved_denylist_components_are_refused` (Unix).
            continue;
        }
        assert_eq!(admit_user_root(Path::new(raw), os), Ok(()), "{raw}");
    }
    if HostOs::current() != HostOs::Windows {
        // Foreign conventions are lexical only; the native case below also resolves.
        assert_eq!(
            admit_user_root(Path::new("/srv/al-synthetic/mcp-secrets/x"), HostOs::Macos),
            Err(Rejection::DenylistedRoot)
        );
    }
}

/// The resolved half: a path whose existing prefix is a link into a denylisted folder is
/// refused even though the path itself names no such folder; a missing rest is fine.
#[cfg(unix)]
#[test]
fn resolved_denylist_components_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join(".ssh").join("x");
    std::fs::create_dir_all(&target).unwrap();
    let link = dir.path().join("innocent");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let os = HostOs::current();
    assert_eq!(admit_user_root(&link, os), Err(Rejection::DenylistedRoot));
    assert_eq!(
        admit_user_root(&link.join("not-yet-created"), os),
        Err(Rejection::DenylistedRoot)
    );
    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert_eq!(admit_user_root(&plain, os), Ok(()));
    assert_eq!(admit_user_root(&plain.join("missing"), os), Ok(()));
}
