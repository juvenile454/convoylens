//! Custom locations for the core-set adapters Claude Code, Codex, Grok,
//! Copilot CLI, Aider and T3 Code: a custom location is read **exactly like** the candidate of
//! the adapter's environment variable (same role, layout, admission and deduplication); only
//! the origin is `Custom`.
//!
//! Every fixture is SYNTHETIC (`common::core_set`/`common::extended_set` homes in temporary directories,
//! invented IDs and canaries). Platform rules: end-to-end tests are `#[cfg(unix)]`
//! (symlinks, exact path comparison between runs), the liveness probes are Linux-only, the
//! candidate and network-syntax tests are pure with an explicit `HostOs` and run everywhere.
//! No test touches a network path.
// End-to-end helpers are Unix-only; keep other targets free of dead-code errors (cross-target clippy).
#![cfg_attr(not(unix), allow(unused_imports, dead_code))]

mod common;

use common::kit::{assert_absent, collect_channels_with};
use convoylens_adapters::aider::AiderAdapter;
use convoylens_adapters::claude::ClaudeAdapter;
use convoylens_adapters::codex::CodexAdapter;
use convoylens_adapters::copilot::CopilotCliAdapter;
use convoylens_adapters::grok::GrokAdapter;
use convoylens_adapters::locations::{CustomLocation, EnvValueIssue, HostOs};
use convoylens_adapters::t3::T3Adapter;
use convoylens_adapters::{Adapter, AdapterRegistry, MetadataCache, Origin, Role, ScanEnv};
use convoylens_core::model::CollectionSnapshot;
use convoylens_core::sources::{LocationReport, StoreReport, StoreStatus};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

const NOW: f64 = 1_780_000_000.0;

/// One custom-location role of a core-set adapter and the variable whose candidate it mirrors.
struct Case {
    id: &'static str,
    var: &'static str,
    role: Role,
    /// The location relative to a SYNTHETIC fixture home (directory, or file for file roles).
    rel: &'static str,
    /// Entry inside the location that becomes a link into a `secrets` folder (a refused
    /// store); empty for single-file roles, where the location itself is the link.
    attack: &'static str,
}

const CASES: [Case; 7] = [
    Case {
        id: "claude-code",
        var: "CLAUDE_CONFIG_DIR",
        role: Role::AgentRoot,
        rel: ".claude",
        attack: "projects",
    },
    Case {
        id: "codex",
        var: "CODEX_HOME",
        role: Role::AgentRoot,
        rel: ".codex",
        attack: "sessions",
    },
    Case {
        id: "codex",
        var: "CODEX_SQLITE_HOME",
        role: Role::SqliteDir,
        rel: ".codex",
        attack: "state_5.sqlite",
    },
    Case {
        id: "grok",
        var: "GROK_HOME",
        role: Role::AgentRoot,
        rel: ".grok",
        attack: "sessions",
    },
    Case {
        id: "copilot-cli",
        var: "COPILOT_HOME",
        role: Role::AgentRoot,
        rel: ".copilot",
        attack: "session-state",
    },
    Case {
        id: "aider",
        var: "AIDER_ANALYTICS_LOG",
        role: Role::AnalyticsFile,
        rel: ".aider/analytics.jsonl",
        attack: "",
    },
    Case {
        id: "t3-code",
        var: "T3CODE_HOME",
        role: Role::DataRoot,
        rel: ".t3",
        attack: "userdata/state.sqlite",
    },
];

fn adapter(id: &str) -> Box<dyn Adapter> {
    match id {
        "claude-code" => Box::new(ClaudeAdapter),
        "codex" => Box::new(CodexAdapter),
        "grok" => Box::new(GrokAdapter),
        "copilot-cli" => Box::new(CopilotCliAdapter),
        "aider" => Box::new(AiderAdapter),
        "t3-code" => Box::new(T3Adapter),
        other => panic!("not a core-set case: {other}"),
    }
}

fn registry_for(id: &str) -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(adapter(id));
    registry
}

fn custom(id: &str, path: impl Into<PathBuf>, role: Role) -> CustomLocation {
    CustomLocation {
        adapter_id: id.to_string(),
        path: path.into(),
        role,
    }
}

/// SYNTHETIC core-set and extended-set fixture home (every core-set store lives at its default place).
fn build_home(home: &Path) {
    fs::create_dir_all(home).unwrap();
    common::core_set::create_synthetic_core_set_home(home, NOW);
    common::extended_set::create_synthetic_extended_set_home(home, NOW);
}

fn stores(snap: &CollectionSnapshot) -> Vec<StoreReport> {
    snap.adapters[0].stores.clone()
}

fn locations(snap: &CollectionSnapshot) -> Vec<LocationReport> {
    snap.adapters[0].locations.clone()
}

/// Stores with the origin label cleared (to compare what was read, not who reached it first).
fn without_origin(stores: Vec<StoreReport>) -> Vec<StoreReport> {
    stores
        .into_iter()
        .map(|mut s| {
            s.origin = Origin::Default;
            s
        })
        .collect()
}

/// Items serialized and sorted: compares what was reported independent of the candidate order.
/// Grok, Copilot CLI, Aider and T3 Code list their variable **before** the default and custom
/// locations last, so only the order of reports can differ from the variable's run.
fn sorted<T: serde::Serialize>(items: &[T]) -> Vec<String> {
    let mut out: Vec<String> = items
        .iter()
        .map(|i| serde_json::to_string(i).unwrap())
        .collect();
    out.sort();
    out
}

fn sessions_text(snap: &CollectionSnapshot) -> String {
    serde_json::to_string(&snap.sessions).unwrap()
}

/// `Env(var)` origins of `stores` renamed to `Custom` (the only expected difference).
fn as_custom_stores(stores: Vec<StoreReport>, var: &str) -> Vec<StoreReport> {
    stores
        .into_iter()
        .map(|mut s| {
            if s.origin == Origin::Env(var.to_string().into()) {
                s.origin = Origin::Custom;
            }
            s
        })
        .collect()
}

fn as_custom_locations(locations: Vec<LocationReport>, var: &str) -> Vec<LocationReport> {
    locations
        .into_iter()
        .map(|mut l| {
            if l.origin == Origin::Env(var.to_string().into()) {
                l.origin = Origin::Custom;
            }
            l
        })
        .collect()
}

/// Warnings with the variable's outside-home label renamed to the custom label (shareable output
/// redacts external roots with the origin label).
fn as_custom_warnings(warnings: &[String], var: &str) -> Vec<String> {
    let from = Origin::Env(var.to_string().into()).outside_home_label();
    let to = Origin::Custom.outside_home_label();
    warnings.iter().map(|w| w.replace(&from, &to)).collect()
}

/// Cold and warm run with one persistent cache in `data_dir`.
fn cold_warm(
    registry: &AdapterRegistry,
    env: &ScanEnv,
    data_dir: &Path,
) -> (CollectionSnapshot, CollectionSnapshot) {
    fs::create_dir_all(data_dir).unwrap();
    let path = data_dir.join("cache.db");
    let cold = {
        let cache = MetadataCache::open(Some(&path));
        registry.collect_snapshot_with_env(env, Some(NOW), Some(&cache))
    };
    let cache = MetadataCache::open(Some(&path));
    let warm = registry.collect_snapshot_with_env(env, Some(NOW), Some(&cache));
    (cold, warm)
}

fn assert_same_run(a: &CollectionSnapshot, b: &CollectionSnapshot, label: &str) {
    assert_eq!(sessions_text(a), sessions_text(b), "{label}: sessions");
    assert_eq!(stores(a), stores(b), "{label}: stores");
    assert_eq!(a.warnings, b.warnings, "{label}: warnings");
    assert_eq!(locations(a), locations(b), "{label}: locations");
}

/// Watch targets (recursive and non-recursive) the registry admits for `env`.
fn watch_targets(registry: &AdapterRegistry, env: &ScanEnv) -> (Vec<PathBuf>, Vec<PathBuf>) {
    (
        registry.watch_roots(env),
        registry.watch_dirs_non_recursive(env),
    )
}

// ---------------------------------------------------------------------------------------------
// Pure: candidates (explicit HostOs, every OS)
// ---------------------------------------------------------------------------------------------

/// Each core-set adapter lists a custom location as a `Custom` candidate with the role of its
/// variable, after the default and the variable, with the same derived layout (T3:
/// `<base>/userdata`). Roles the adapter does not give meaning to are not listed.
#[test]
fn custom_candidates_mirror_the_variable_candidates() {
    let home = Path::new("/synthetic/home");
    for case in &CASES {
        let a = adapter(case.id);
        let var_env = ScanEnv::isolated(home)
            .with_os(HostOs::Linux)
            .with_var(case.var, "/srv/al-synthetic/loc");
        let custom_env = ScanEnv::isolated(home)
            .with_os(HostOs::Linux)
            .with_custom(custom(case.id, "/srv/al-synthetic/loc", case.role));
        let from_var: Vec<_> = a
            .location_candidates(&var_env)
            .into_iter()
            .filter(|c| matches!(c.origin, Origin::Env(_)))
            .collect();
        let from_custom: Vec<_> = a
            .location_candidates(&custom_env)
            .into_iter()
            .filter(|c| c.origin == Origin::Custom)
            .collect();
        assert_eq!(from_var.len(), 1, "{} {}", case.id, case.var);
        assert_eq!(from_custom.len(), 1, "{} {:?}", case.id, case.role);
        assert_eq!(from_custom[0].path, from_var[0].path, "{}", case.id);
        assert_eq!(from_custom[0].role, from_var[0].role, "{}", case.id);

        // Both together: default(s) and variable keep their places, the custom one comes last.
        let both = ScanEnv::isolated(home)
            .with_os(HostOs::Linux)
            .with_var(case.var, "/srv/al-synthetic/var")
            .with_custom(custom(case.id, "/srv/al-synthetic/custom", case.role));
        let all = a.location_candidates(&both);
        let plain = a.location_candidates(&ScanEnv::isolated(home).with_os(HostOs::Linux));
        assert_eq!(all.last().unwrap().origin, Origin::Custom, "{}", case.id);
        assert_eq!(
            &all[..all.len() - 1],
            a.location_candidates(&var_env.clone().with_var(case.var, "/srv/al-synthetic/var"))
                .as_slice(),
            "{}: default and variable candidates unchanged",
            case.id
        );
        assert!(plain.iter().all(|c| all.contains(c)), "{}", case.id);
    }
}

/// Network syntax in a custom location never becomes a candidate on any
/// core-set adapter; it is reported by adapter id only. Pure: Windows conventions on any host.
#[test]
fn network_custom_locations_are_refused_by_name_only() {
    for case in &CASES {
        let env = ScanEnv::isolated(Path::new("/synthetic/home"))
            .with_os(HostOs::Windows)
            .with_custom(custom(
                case.id,
                r"\\srv-synthetic.invalid\share\CANARY_CUSTOMLOC_NET",
                case.role,
            ))
            .with_custom(custom(case.id, r"D:\x\..\CANARY_CUSTOMLOC_DOT", case.role));
        assert!(
            adapter(case.id)
                .location_candidates(&env)
                .iter()
                .all(|c| c.origin != Origin::Custom),
            "{}",
            case.id
        );
        assert_eq!(
            env.ignored_custom(),
            vec![
                (case.id, EnvValueIssue::NetworkPath),
                (case.id, EnvValueIssue::NotNormalized)
            ]
        );
        // A valid drive path of the same adapter is a candidate (positive control).
        let ok = ScanEnv::isolated(Path::new("/synthetic/home"))
            .with_os(HostOs::Windows)
            .with_custom(custom(case.id, r"D:\al-synthetic\loc", case.role));
        assert!(
            adapter(case.id)
                .location_candidates(&ok)
                .iter()
                .any(|c| c.origin == Origin::Custom),
            "{}",
            case.id
        );
    }
}

// ---------------------------------------------------------------------------------------------
// End to end (Unix): only the custom location, equal to the default, refused
// ---------------------------------------------------------------------------------------------

/// Only the custom location exists (no default store): it yields the same sessions, stores,
/// warnings, search locations and watch targets as the variable naming the same place; only
/// the origin is `Custom`. Cold and warm runs (persistent cache) are identical, and no
/// forbidden canary reaches any channel.
#[cfg(unix)]
#[test]
fn a_custom_location_alone_is_read_like_its_variable() {
    for case in &CASES {
        let label = format!("{} {:?}", case.id, case.role);
        let dir = tempdir().unwrap();
        let src = dir.path().join("src");
        build_home(&src);
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let loc = src.join(case.rel);
        let registry = registry_for(case.id);

        let var_env = ScanEnv::isolated(&home).with_var(case.var, loc.as_os_str());
        let custom_env = ScanEnv::isolated(&home).with_custom(custom(case.id, &loc, case.role));
        let (var_cold, var_warm) = cold_warm(&registry, &var_env, &dir.path().join("d-var"));
        let (cold, warm) = cold_warm(&registry, &custom_env, &dir.path().join("d-custom"));
        assert_same_run(&var_cold, &var_warm, &format!("{label} variable cold/warm"));
        assert_same_run(&cold, &warm, &format!("{label} custom cold/warm"));

        assert!(!warm.sessions.is_empty(), "{label}: no sessions read");
        assert!(warm.adapters[0].detected, "{label}");
        let custom_stores = stores(&warm);
        assert!(!custom_stores.is_empty(), "{label}");
        assert!(
            custom_stores.iter().all(|s| s.origin == Origin::Custom),
            "{label}: {custom_stores:?}"
        );
        assert!(
            custom_stores.iter().any(|s| s.status.is_recognized()),
            "{label}: {custom_stores:?}"
        );

        assert_eq!(
            sessions_text(&warm),
            sessions_text(&var_warm),
            "{label}: sessions"
        );
        assert_eq!(
            sorted(&custom_stores),
            sorted(&as_custom_stores(stores(&var_warm), case.var)),
            "{label}: stores"
        );
        assert_eq!(
            warm.warnings,
            as_custom_warnings(&var_warm.warnings, case.var),
            "{label}: warnings"
        );
        assert_eq!(
            sorted(&locations(&warm)),
            sorted(&as_custom_locations(locations(&var_warm), case.var)),
            "{label}: locations"
        );
        assert_eq!(
            warm.adapters[0].detail.as_deref().map(|d| d.replace(
                &Origin::Custom.outside_home_label(),
                &Origin::Env(case.var.to_string().into()).outside_home_label()
            )),
            var_warm.adapters[0].detail.clone(),
            "{label}: detail"
        );
        let watched = watch_targets(&registry, &custom_env);
        assert_eq!(watched, watch_targets(&registry, &var_env), "{label}");
        assert!(
            watched
                .0
                .iter()
                .chain(&watched.1)
                .any(|p| p.starts_with(&loc)),
            "{label}: the custom location is watched: {watched:?}"
        );

        // Privacy: no forbidden canary in any channel (cold + warm, cache file + WAL).
        let (_, channels) =
            collect_channels_with(&registry, &custom_env, NOW, &dir.path().join("d-kit"));
        assert_absent(
            &channels.named(),
            &[
                common::core_set::CANARY_PREFIX,
                common::extended_set::CANARY_PREFIX,
            ],
        );
        // The external location never appears in shareable output.
        let text = src.to_string_lossy().into_owned();
        assert_absent(&channels.shareable(), &[text.as_str()]);
    }
}

/// A custom location equal to the default (same spelling, or a symlink alias) reads the store
/// exactly once: sessions and stores equal the default-only scan. Only a single-file alias is
/// itself a link and therefore reported as refused, like the variable naming that alias.
#[cfg(unix)]
#[test]
fn a_custom_location_equal_to_the_default_is_read_once() {
    for case in &CASES {
        let label = format!("{} {:?}", case.id, case.role);
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        build_home(&home);
        let registry = registry_for(case.id);
        let base = registry.collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), None);
        assert!(!base.sessions.is_empty(), "{label}: fixture");
        let default = home.join(case.rel);
        let alias = dir.path().join(if case.role.is_file() {
            "alias.jsonl"
        } else {
            "alias"
        });
        std::os::unix::fs::symlink(&default, &alias).unwrap();

        for (how, loc) in [("lexical", default.clone()), ("symlink", alias.clone())] {
            let env = ScanEnv::isolated(&home).with_custom(custom(case.id, &loc, case.role));
            let (cold, snap) = cold_warm(&registry, &env, &dir.path().join(format!("d-{how}")));
            assert_same_run(&cold, &snap, &format!("{label} {how} cold/warm"));
            assert_eq!(
                sessions_text(&snap),
                sessions_text(&base),
                "{label} {how}: sessions"
            );
            let (refused, kept): (Vec<_>, Vec<_>) = stores(&snap).into_iter().partition(|s| {
                s.origin == Origin::Custom && matches!(s.status, StoreStatus::Rejected { .. })
            });
            // Read exactly once: the same stores (path, status, note) as the default-only scan.
            // The origin label names the location that reached a store first: Codex lists a
            // state database directory before its home, exactly as for `CODEX_SQLITE_HOME`.
            assert_eq!(
                without_origin(kept),
                without_origin(stores(&base)),
                "{label} {how}: stores"
            );
            if case.role.is_file() && how == "symlink" {
                assert_eq!(refused.len(), 1, "{label}: {refused:?}");
                assert_eq!(
                    refused[0].status,
                    StoreStatus::Rejected {
                        reason: "symbolic link or reparse point below the agent location".into()
                    }
                );
            } else {
                assert!(refused.is_empty(), "{label} {how}: {refused:?}");
            }
            // Exactly like the variable naming the same place where the variable ranks after
            // the default as well (Claude Code, Codex). Grok, Copilot CLI, Aider and T3 Code
            // rank their variable *before* the default, so there the variable may relabel the
            // store or, for Aider, end the summing of default logs; a custom location ranks
            // last and changes nothing — the default-only comparison above.
            if matches!(case.id, "claude-code" | "codex") {
                let var_env = ScanEnv::isolated(&home).with_var(case.var, loc.as_os_str());
                let var = registry.collect_snapshot_with_env(&var_env, Some(NOW), None);
                assert_eq!(sessions_text(&var), sessions_text(&snap), "{label} {how}");
                assert_eq!(
                    as_custom_stores(stores(&var), case.var),
                    stores(&snap),
                    "{label} {how}"
                );
            }
        }
    }
}

/// A refused custom location is reported and displaces nothing: its store entry is a link
/// into a `secrets` folder (holding a SYNTHETIC copy of the store), or its path is not
/// normalized. The default sessions and stores stay exactly as in the default-only scan.
#[cfg(unix)]
#[test]
fn a_refused_custom_location_is_reported_and_displaces_nothing() {
    for case in &CASES {
        let label = format!("{} {:?}", case.id, case.role);
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        build_home(&home);
        let registry = registry_for(case.id);
        let base = registry.collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), None);

        // A complete SYNTHETIC store copy inside a denylisted `secrets` folder.
        let secret_home = dir.path().join("secrets").join("copy");
        build_home(&secret_home);
        let target = secret_home.join(case.rel);
        let loc = if case.attack.is_empty() {
            let link = dir.path().join("custom-synthetic.jsonl");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            link
        } else {
            let loc = dir.path().join("custom-synthetic");
            let link = loc.join(case.attack);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(target.join(case.attack), &link).unwrap();
            loc
        };
        let env = ScanEnv::isolated(&home).with_custom(custom(case.id, &loc, case.role));
        let (cold, snap) = cold_warm(&registry, &env, &dir.path().join("d-link"));
        assert_same_run(&cold, &snap, &format!("{label} cold/warm"));
        assert_eq!(sessions_text(&snap), sessions_text(&base), "{label}");
        let (custom_stores, others): (Vec<_>, Vec<_>) = stores(&snap)
            .into_iter()
            .partition(|s| s.origin == Origin::Custom);
        assert_eq!(others, stores(&base), "{label}: default stores");
        if case.attack.is_empty() {
            // Root rule: the single-file location itself resolves into `secrets`, so the
            // location is refused before any access and no store is inspected.
            assert!(custom_stores.is_empty(), "{label}: {custom_stores:?}");
            assert!(
                locations(&snap).iter().any(|l| l.origin == Origin::Custom
                    && l.status
                        == convoylens_core::sources::LocationStatus::Rejected {
                            reason: convoylens_adapters::admit::Rejection::DenylistedRoot
                                .reason()
                                .to_string()
                        }),
                "{label}: refusal reported: {:?}",
                locations(&snap)
            );
        } else {
            assert!(!custom_stores.is_empty(), "{label}: refusal reported");
        }
        assert!(
            custom_stores
                .iter()
                .all(|s| matches!(s.status, StoreStatus::Rejected { .. })),
            "{label}: {custom_stores:?}"
        );
        assert!(
            snap.sessions.iter().all(|s| !s.path.contains("secrets")),
            "{label}"
        );
        // Exactly like the variable naming the same place (report order follows candidate priority).
        let var_env = ScanEnv::isolated(&home).with_var(case.var, loc.as_os_str());
        let var = registry.collect_snapshot_with_env(&var_env, Some(NOW), None);
        assert_eq!(sessions_text(&var), sessions_text(&snap), "{label}");
        assert_eq!(
            sorted(&as_custom_stores(stores(&var), case.var)),
            sorted(&stores(&snap)),
            "{label}"
        );

        // Not normalized: refused before any access, reported by adapter id only.
        let raw = dir
            .path()
            .join("CANARY_CUSTOMLOC_DOT")
            .join("..")
            .join("custom-synthetic");
        let env = ScanEnv::isolated(&home).with_custom(custom(case.id, &raw, case.role));
        let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
        assert_eq!(sessions_text(&snap), sessions_text(&base), "{label}");
        assert_eq!(stores(&snap), stores(&base), "{label}");
        assert!(
            locations(&snap).iter().all(|l| l.origin != Origin::Custom),
            "{label}"
        );
        assert!(
            snap.warnings.contains(&format!(
                "Custom location for {} ignored: {}",
                case.id,
                EnvValueIssue::NotNormalized.reason()
            )),
            "{label}: {:?}",
            snap.warnings
        );
        let text = serde_json::to_string(&snap).unwrap();
        assert!(!text.contains("CANARY_CUSTOMLOC_DOT"), "{label}");
    }
}

// ---------------------------------------------------------------------------------------------
// Liveness (Linux): the same live evidence as for the variable's location
// ---------------------------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod liveness {
    use super::*;

    use crate::common::process::FakeProcess;

    fn now_secs() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
    }

    /// Live flag and evidence of session `id` scanned through the custom location and through
    /// the variable naming the same place (both must agree).
    fn live_both(case_id: &str, var: &str, home: &Path, loc: &Path, id: &str) -> Option<bool> {
        let registry = registry_for(case_id);
        let role = CASES.iter().find(|c| c.var == var).unwrap().role;
        let run = |env: ScanEnv| {
            let snap = registry.collect_snapshot_with_env(&env, Some(now_secs()), None);
            snap.sessions
                .iter()
                .find(|s| s.id == id)
                .map(|s| (s.live, s.evidence.clone()))
        };
        let custom = run(ScanEnv::isolated(home).with_custom(custom(case_id, loc, role)));
        let by_var = run(ScanEnv::isolated(home).with_var(var, loc.as_os_str()));
        assert_eq!(
            custom.as_ref().map(|(l, _)| *l),
            by_var.as_ref().map(|(l, _)| *l),
            "{case_id}: custom {custom:?} vs variable {by_var:?}"
        );
        custom.and_then(|(live, _)| live)
    }

    /// Claude Code: the process registry `sessions/<pid>.json` of a custom location is
    /// evaluated with the same start-time rule as the default and `CLAUDE_CONFIG_DIR`.
    #[test]
    fn claude_registry_of_a_custom_location_is_live() {
        let _serial = crate::common::process::serial();
        use convoylens_adapters::liveness::proc_start_time;
        let dir = tempdir().unwrap();
        let fake = FakeProcess::spawn(&dir.path().join("bin"), "claude", None);
        let ticks: u64 = proc_start_time(fake.pid())
            .expect("start ticks")
            .parse()
            .unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        for (name, start) in [("match", ticks), ("mismatch", ticks + 1)] {
            let loc = dir.path().join(format!("claude-{name}"));
            let sessions = loc.join("sessions");
            fs::create_dir_all(&sessions).unwrap();
            fs::write(
                sessions.join(format!("{}.json", fake.pid())),
                serde_json::json!({
                    "pid": fake.pid(),
                    "sessionId": format!("live-{name}"),
                    "status": "busy",
                    "procStart": start.to_string(),
                    "startedAt": now_secs() * 1000.0
                })
                .to_string(),
            )
            .unwrap();
            let live = live_both(
                "claude-code",
                "CLAUDE_CONFIG_DIR",
                &home,
                &loc,
                &format!("claude-code:default:live-{name}"),
            );
            if name == "match" {
                assert_eq!(live, Some(true));
            } else {
                assert_eq!(live, None, "a start-time mismatch drops the entry");
            }
        }
    }

    /// Codex: a rollout held open by a `codex` process below a custom home is live, because
    /// the custom home's `sessions/` is a watch target and part of the open-file index.
    #[test]
    fn codex_rollout_open_below_a_custom_home_is_live() {
        let _serial = crate::common::process::serial();
        let dir = tempdir().unwrap();
        let src = dir.path().join("src");
        build_home(&src);
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let loc = src.join(".codex");
        let rollout =
            find_file(&loc.join("sessions"), "rollout-cx-1.jsonl").expect("fixture rollout");
        let _codex = FakeProcess::spawn(&dir.path().join("bin"), "codex", Some(&rollout));
        let live = live_both("codex", "CODEX_HOME", &home, &loc, "codex:default:cx-1");
        assert_eq!(live, Some(true));
    }

    /// Grok: `active_sessions.json` of a custom Grok home names a live `grok` process.
    #[test]
    fn grok_registry_of_a_custom_home_is_live() {
        let _serial = crate::common::process::serial();
        let dir = tempdir().unwrap();
        let src = dir.path().join("src");
        build_home(&src);
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let loc = src.join(".grok");
        let fake = FakeProcess::spawn(&dir.path().join("bin"), "grok", None);
        fs::write(
            loc.join("active_sessions.json"),
            serde_json::json!([{"session_id": "g-1", "pid": fake.pid()}]).to_string(),
        )
        .unwrap();
        let live = live_both("grok", "GROK_HOME", &home, &loc, "grok:default:g-1");
        assert_eq!(live, Some(true));
    }

    /// T3 Code: `server-runtime.json` of a custom base (`<base>/userdata`) names a live `t3`
    /// server.
    #[test]
    fn t3_server_of_a_custom_base_is_live() {
        let _serial = crate::common::process::serial();
        let dir = tempdir().unwrap();
        let src = dir.path().join("src");
        build_home(&src);
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let loc = src.join(".t3");
        let fake = FakeProcess::spawn(&dir.path().join("bin"), "t3code", None);
        let userdata = loc.join("userdata");
        // SYNTHETIC: the fixture thread's session is starting (T3's live condition).
        rusqlite::Connection::open(userdata.join("state.sqlite"))
            .unwrap()
            .execute(
                "UPDATE projection_thread_sessions SET status = 'starting'",
                [],
            )
            .unwrap();
        let registry = registry_for("t3-code");
        let env = ScanEnv::isolated(&home).with_custom(custom("t3-code", &loc, Role::DataRoot));
        // Control: the fixture's runtime file names a PID that is not a T3 server.
        let snap = registry.collect_snapshot_with_env(&env, Some(now_secs()), None);
        assert!(!snap.sessions.is_empty());
        assert!(snap.sessions.iter().all(|s| s.live != Some(true)));
        let first = snap.sessions[0].id.clone();
        fs::write(
            userdata.join("server-runtime.json"),
            serde_json::json!({"pid": fake.pid()}).to_string(),
        )
        .unwrap();
        let live = live_both("t3-code", "T3CODE_HOME", &home, &loc, &first);
        assert_eq!(live, Some(true));
    }

    fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
        for entry in fs::read_dir(dir).ok()? {
            let path = entry.ok()?.path();
            if path.is_dir() {
                if let Some(found) = find_file(&path, name) {
                    return Some(found);
                }
            } else if path.file_name().is_some_and(|n| n == name) {
                return Some(path);
            }
        }
        None
    }
}
