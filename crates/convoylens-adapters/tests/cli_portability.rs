//! Grok, Copilot CLI and Aider: environment-variable locations and store status.
//! Every fixture below is SYNTHETIC; no real agent store is read.
//!
//! Variables are set with `ScanEnv::isolated(home).with_var(..)` (never through the process
//! environment). Tests with exact path strings, links or process handling are `cfg(unix)` /
//! `cfg(target_os = "linux")`; the Windows and macOS conventions are pure unit tests
//! with an explicit `HostOs`.

mod common;

use common::kit::{assert_absent, collect_channels_with};
use convoylens_adapters::aider::AiderAdapter;
use convoylens_adapters::copilot::CopilotCliAdapter;
use convoylens_adapters::grok::GrokAdapter;
use convoylens_adapters::locations::HostOs;
use convoylens_adapters::{Adapter, AdapterRegistry, MetadataCache, Origin, Role, ScanEnv};
use convoylens_core::model::{CollectionSnapshot, Session};
use convoylens_core::sources::{PathRef, StoreStatus};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::{TempDir, tempdir};

const NOW: f64 = 1_796_918_400.0;

// --- Canaries: none of these may reach any output channel. ----------------------------------
const CANARY_GROK_CHAT: &str = "CANARY_PORT_CLI_FORBIDDEN_GROK_CHAT_01";
const CANARY_GROK_SYSPROMPT: &str = "CANARY_PORT_CLI_FORBIDDEN_GROK_SYSPROMPT_02";
const CANARY_GROK_PROMPTCTX: &str = "CANARY_PORT_CLI_FORBIDDEN_GROK_PROMPTCTX_03";
const CANARY_GROK_SUMMARY: &str = "CANARY_PORT_CLI_FORBIDDEN_GROK_SUMMARY_04";
const CANARY_GROK_RECAP: &str = "CANARY_PORT_CLI_FORBIDDEN_GROK_RECAP_05";
const CANARY_GROK_TURNSUM: &str = "CANARY_PORT_CLI_FORBIDDEN_GROK_TURNSUM_06";
const CANARY_GROK_AUTH: &str = "CANARY_PORT_CLI_FORBIDDEN_GROK_AUTH_07";
const CANARY_COP_MSG: &str = "CANARY_PORT_CLI_FORBIDDEN_COPILOT_MSG_11";
const CANARY_COP_CONFIG: &str = "CANARY_PORT_CLI_FORBIDDEN_COPILOT_CONFIG_12";
const CANARY_COP_WORKSPACE: &str = "CANARY_PORT_CLI_FORBIDDEN_COPILOT_WORKSPACE_13";
const CANARY_COP_STORE: &str = "CANARY_PORT_CLI_FORBIDDEN_COPILOT_STOREDB_14";
const CANARY_COP_XDG: &str = "CANARY_PORT_CLI_FORBIDDEN_COPILOT_XDG_15";
const CANARY_COP_LEGACY: &str = "CANARY_PORT_CLI_FORBIDDEN_COPILOT_LEGACY_16";
const CANARY_COP_METRIC: &str = "CANARY_PORT_CLI_FORBIDDEN_COPILOT_METRIC_17";
const CANARY_AIDER_CHAT: &str = "CANARY_PORT_CLI_FORBIDDEN_AIDER_CHAT_21";
const CANARY_AIDER_INPUT: &str = "CANARY_PORT_CLI_FORBIDDEN_AIDER_INPUT_22";
const CANARY_AIDER_ENV: &str = "CANARY_PORT_CLI_FORBIDDEN_AIDER_ENV_23";
const CANARY_AIDER_CONF: &str = "CANARY_PORT_CLI_FORBIDDEN_AIDER_CONF_24";
const CANARY_AIDER_UUID: &str = "CANARY_PORT_CLI_FORBIDDEN_AIDER_UUID_25";
const CANARY_AIDER_REASON: &str = "CANARY_PORT_CLI_FORBIDDEN_AIDER_REASON_26";
const CANARY_AIDER_PROMPT: &str = "CANARY_PORT_CLI_FORBIDDEN_AIDER_PROMPT_27";

// --- Helpers --------------------------------------------------------------------------------

/// A synthetic home (`<tmp>/home`) with sibling directories for variable locations.
struct Fx {
    dir: TempDir,
    home: PathBuf,
}

fn fx() -> Fx {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    Fx { dir, home }
}

impl Fx {
    /// A not-yet-created location outside the home (a variable target).
    fn outside(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn env(&self) -> ScanEnv {
        ScanEnv::isolated(&self.home)
    }

    fn cache(&self) -> MetadataCache {
        MetadataCache::open(Some(&self.dir.path().join("cache.db")))
    }
}

fn registry_of(adapter: Box<dyn Adapter>) -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(adapter);
    registry
}

fn all_three() -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(GrokAdapter));
    registry.register(Box::new(CopilotCliAdapter));
    registry.register(Box::new(AiderAdapter));
    registry
}

/// Cold and warm run over one persistent cache (the warm run is served from the cache, where
/// `malformed` is 0 — store statuses must not depend on it).
fn cold_warm(
    registry: &AdapterRegistry,
    fx: &Fx,
    env: &ScanEnv,
) -> (CollectionSnapshot, CollectionSnapshot) {
    let cache = fx.cache();
    let cold = registry.collect_snapshot_with_env(env, Some(NOW), Some(&cache));
    let warm = registry.collect_snapshot_with_env(env, Some(NOW), Some(&cache));
    (cold, warm)
}

fn session<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("session {id} missing: {:?}", ids(snap)))
}

fn ids(snap: &CollectionSnapshot) -> Vec<&str> {
    snap.sessions.iter().map(|s| s.id.as_str()).collect()
}

/// `(origin, status)` of every store of the (single) adapter, in reported order.
fn stores(snap: &CollectionSnapshot) -> Vec<(Origin, StoreStatus)> {
    snap.adapters[0]
        .stores
        .iter()
        .map(|s| (s.origin.clone(), s.status.clone()))
        .collect()
}

fn recognized(format: &str) -> StoreStatus {
    StoreStatus::Recognized {
        format: format.to_string(),
    }
}

fn recognized_empty(format: &str) -> StoreStatus {
    StoreStatus::RecognizedEmpty {
        format: format.to_string(),
    }
}

fn unknown_format_warnings(snap: &CollectionSnapshot) -> Vec<&String> {
    snap.warnings
        .iter()
        .filter(|w| w.contains("format is not recognized"))
        .collect()
}

fn write(path: &Path, text: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

// --- Grok fixtures --------------------------------------------------------------------------

const GROK_FORMAT: &str = "Grok Build sessions (updates.jsonl)";

/// One `turn_completed` line (Grok reports input including cache, reasoning inside output).
fn grok_line(sid: &str, at: f64, input: u64, output: u64) -> String {
    format!(
        "{}\n",
        json!({
            "timestamp": at,
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "turn_completed",
                    "_meta": {"modelId": "synthetic-grok"},
                    "usage": {
                        "inputTokens": input,
                        "outputTokens": output,
                        "cachedReadTokens": input / 2,
                        "totalTokens": input + output
                    }
                }
            }
        })
    )
}

/// `<root>/sessions/<encoded cwd>/<sid>/updates.jsonl` with one completed turn.
fn grok_session(root: &Path, sid: &str, at: f64, input: u64, output: u64) -> PathBuf {
    let dir = root
        .join("sessions")
        .join("%2Fsynthetic%2Fproject")
        .join(sid);
    write(
        &dir.join("updates.jsonl"),
        grok_line(sid, at, input, output),
    );
    dir
}

// --- Grok tests -----------------------------------------------------------------------------

/// Candidates are `GROK_HOME` first, then `~/.grok`; the variable never replaces the default.
#[test]
fn grok_candidates_follow_the_variable_convention_of_every_os() {
    let adapter = GrokAdapter;
    let cases = [
        (HostOs::Linux, "/data/grok", "/h/.grok"),
        (HostOs::Macos, "/Volumes/data/grok", "/h/.grok"),
        // Windows: `%USERPROFILE%\.grok` = `<home>/.grok`, no platform folder (source GK-2).
        (HostOs::Windows, r"D:\data\grok", "/h/.grok"),
    ];
    for (os, value, default) in cases {
        let env = ScanEnv::isolated(Path::new("/h"))
            .with_os(os)
            .with_var("GROK_HOME", value);
        let got: Vec<_> = adapter
            .location_candidates(&env)
            .into_iter()
            .map(|c| (c.path, c.origin, c.role))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    PathBuf::from(value),
                    Origin::env("GROK_HOME"),
                    Role::AgentRoot
                ),
                (PathBuf::from(default), Origin::Default, Role::AgentRoot),
            ],
            "{os:?}"
        );
        // Without the variable only the default remains.
        let plain = ScanEnv::isolated(Path::new("/h")).with_os(os);
        assert_eq!(adapter.location_candidates(&plain).len(), 1, "{os:?}");
    }
}

#[test]
fn grok_home_variable_is_a_second_location_next_to_the_default() {
    let fx = fx();
    let var_root = fx.outside("grok-home");
    let default_sessions =
        grok_session(&fx.home.join(".grok"), "g-default", NOW - 500.0, 4000, 400);
    let _ = default_sessions;
    grok_session(&var_root, "g-env", NOW - 300.0, 9000, 900);
    let env = fx.env().with_var("GROK_HOME", &var_root);
    let registry = registry_of(Box::new(GrokAdapter));

    let (cold, warm) = cold_warm(&registry, &fx, &env);
    for snap in [&cold, &warm] {
        assert_eq!(session(snap, "grok:default:g-env").input_tokens, Some(9000));
        assert_eq!(
            session(snap, "grok:default:g-default").input_tokens,
            Some(4000)
        );
        assert_eq!(snap.sessions.len(), 2, "{:?}", ids(snap));
        assert_eq!(
            stores(snap),
            vec![
                (Origin::env("GROK_HOME"), recognized(GROK_FORMAT)),
                (Origin::Default, recognized(GROK_FORMAT)),
            ]
        );
        assert!(snap.adapters[0].detected);
        assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    }
    #[cfg(unix)]
    {
        let sessions = var_root.join("sessions");
        assert_eq!(
            cold.adapters[0].stores[0].path,
            PathRef::External {
                path: sessions.to_string_lossy().into_owned()
            }
        );
        assert_eq!(
            cold.adapters[0].stores[1].path,
            PathRef::Home {
                rel: ".grok/sessions".into()
            }
        );
        // Both sessions folders are watched.
        let roots = registry.watch_roots(&env);
        assert!(roots.contains(&sessions), "{roots:?}");
        assert!(roots.contains(&fx.home.join(".grok").join("sessions")));
    }
}

#[test]
fn grok_home_equal_to_the_default_is_scanned_once() {
    let fx = fx();
    let default_root = fx.home.join(".grok");
    grok_session(&default_root, "g-1", NOW - 300.0, 5000, 500);
    let registry = registry_of(Box::new(GrokAdapter));

    let env = fx.env().with_var("GROK_HOME", &default_root);
    let (cold, warm) = cold_warm(&registry, &fx, &env);
    for snap in [&cold, &warm] {
        assert_eq!(snap.sessions.len(), 1, "{:?}", ids(snap));
        assert_eq!(stores(snap).len(), 1, "one store, not two");
        assert_eq!(session(snap, "grok:default:g-1").input_tokens, Some(5000));
    }

    // An alias of the default (symbolic link as the root, allowed by the root policy) is the
    // same place: still one store and one session.
    #[cfg(unix)]
    {
        let alias = fx.outside("grok-alias");
        std::os::unix::fs::symlink(&default_root, &alias).unwrap();
        let env = fx.env().with_var("GROK_HOME", &alias);
        let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
        assert_eq!(snap.sessions.len(), 1, "{:?}", ids(&snap));
        assert_eq!(stores(&snap).len(), 1, "{:?}", stores(&snap));
    }
}

/// Pin the modification time of `path` (the Grok adapter also uses file mtimes for the
/// "last update", so ties need equal mtimes).
fn pin_mtime(path: &Path, epoch_secs: f64) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64(epoch_secs))
        .unwrap();
}

/// The same session id in two homes is never summed: the newer record wins, on a tie the
/// higher-priority location (the variable) stays.
#[test]
fn grok_same_session_id_in_two_homes_is_not_summed() {
    let fx = fx();
    let var_root = fx.outside("grok-home");
    let default_root = fx.home.join(".grok");
    let registry = registry_of(Box::new(GrokAdapter));
    let env = fx.env().with_var("GROK_HOME", &var_root);
    let updates = |root: &Path| {
        root.join("sessions")
            .join("%2Fsynthetic%2Fproject")
            .join("g-same")
            .join("updates.jsonl")
    };

    // Tie (same timestamp and mtime, different tokens): the variable's file stays.
    grok_session(&var_root, "g-same", NOW - 400.0, 1000, 100);
    grok_session(&default_root, "g-same", NOW - 400.0, 7000, 700);
    pin_mtime(&updates(&var_root), NOW - 400.0);
    pin_mtime(&updates(&default_root), NOW - 400.0);
    let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
    assert_eq!(snap.sessions.len(), 1);
    let s = session(&snap, "grok:default:g-same");
    assert_eq!((s.input_tokens, s.output_tokens), (Some(1000), Some(100)));

    // The default's record is newer: it wins; still no sum.
    grok_session(&default_root, "g-same", NOW - 100.0, 7000, 700);
    pin_mtime(&updates(&default_root), NOW - 100.0);
    let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
    let s = session(&snap, "grok:default:g-same");
    assert_eq!((s.input_tokens, s.output_tokens), (Some(7000), Some(700)));
    assert_eq!(snap.sessions.len(), 1);
}

#[test]
fn grok_invalid_variable_is_reported_by_name_and_the_default_is_still_read() {
    let fx = fx();
    grok_session(&fx.home.join(".grok"), "g-1", NOW - 300.0, 5000, 500);
    let env = fx
        .env()
        .with_var("GROK_HOME", "relative/CANARY_PORT_CLI_GROK_VALUE");
    let snap = registry_of(Box::new(GrokAdapter)).collect_snapshot_with_env(&env, Some(NOW), None);
    assert_eq!(snap.sessions.len(), 1);
    assert!(
        snap.warnings
            .iter()
            .any(|w| w == "Environment variable GROK_HOME ignored: not an absolute path"),
        "{:?}",
        snap.warnings
    );
    assert_absent(
        &[("warnings", &snap.warnings.join("\n"))],
        &["CANARY_PORT_CLI_GROK_VALUE"],
    );
    assert_eq!(stores(&snap).len(), 1);
}

/// Store status per sessions folder: empty, unknown layout and unknown content, identical on
/// the cold and the (cached) warm run; exactly one warning per unknown store and run.
#[test]
fn grok_store_status_is_honest_cold_and_warm() {
    let fx = fx();
    let registry = registry_of(Box::new(GrokAdapter));

    // (a) `sessions/` exists but holds nothing: recognized, empty, no warning.
    fs::create_dir_all(fx.home.join(".grok").join("sessions")).unwrap();
    let (cold, warm) = cold_warm(&registry, &fx, &fx.env());
    for snap in [&cold, &warm] {
        assert_eq!(
            stores(snap),
            vec![(Origin::Default, recognized_empty(GROK_FORMAT))]
        );
        assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
        assert!(
            snap.adapters[0].detected,
            "a recognized store counts as detected"
        );
        assert!(snap.sessions.is_empty());
    }

    // (b) another layout (no `updates.jsonl` anywhere): unknown format, one warning.
    let other = fx.outside("grok-other");
    write(
        &other
            .join("sessions")
            .join("group")
            .join("s-1")
            .join("events.bin"),
        "CANARY_PORT_CLI_FORBIDDEN_GROK_NEWLAYOUT_08",
    );
    // (c) `updates.jsonl` whose lines are not ACP updates: unknown format, one warning.
    let weird = fx.outside("grok-weird");
    write(
        &weird
            .join("sessions")
            .join("group")
            .join("s-2")
            .join("updates.jsonl"),
        "{\"hello\": \"CANARY_PORT_CLI_FORBIDDEN_GROK_WEIRD_09\", \"sessionUpdate\": 7}\n",
    );
    for (var_root, label) in [(&other, "layout"), (&weird, "content")] {
        let env = fx.env().with_var("GROK_HOME", var_root);
        let (cold, warm) = cold_warm(&registry, &fx, &env);
        for (pass, snap) in [("cold", &cold), ("warm", &warm)] {
            let statuses = stores(snap);
            assert!(
                matches!(statuses[0], (_, StoreStatus::UnknownFormat { .. })),
                "{label} {pass}: {statuses:?}"
            );
            assert_eq!(statuses[1].1, recognized_empty(GROK_FORMAT));
            assert_eq!(
                unknown_format_warnings(snap).len(),
                1,
                "{label} {pass}: {:?}",
                snap.warnings
            );
            assert!(snap.sessions.is_empty());
            // The shareable warning names the origin, not the outside path.
            assert!(
                snap.warnings
                    .iter()
                    .any(|w| w.contains("<outside home: GROK_HOME>")),
                "{label} {pass}: {:?}",
                snap.warnings
            );
            assert_absent(
                &[("warnings", &snap.warnings.join("\n"))],
                &[
                    "CANARY_PORT_CLI_FORBIDDEN_GROK_NEWLAYOUT_08",
                    "CANARY_PORT_CLI_FORBIDDEN_GROK_WEIRD_09",
                ],
            );
        }
    }

    // (d) an empty `updates.jsonl` (session just started) is not an unknown format.
    let fresh = fx.outside("grok-fresh");
    write(
        &fresh
            .join("sessions")
            .join("group")
            .join("s-3")
            .join("updates.jsonl"),
        "",
    );
    let env = fx.env().with_var("GROK_HOME", &fresh);
    let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
    assert_eq!(stores(&snap)[0].1, recognized_empty(GROK_FORMAT));
    assert!(unknown_format_warnings(&snap).is_empty());
}

/// A `sessions` entry that is a link is refused (not entered), and reported as `Rejected`.
#[cfg(unix)]
#[test]
fn grok_sessions_link_below_the_root_is_rejected_not_entered() {
    let fx = fx();
    let real = fx.outside("grok-real-sessions");
    write(
        &real.join("group").join("g-linked").join("updates.jsonl"),
        grok_line("g-linked", NOW - 100.0, 100, 10),
    );
    let root = fx.home.join(".grok");
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&real, root.join("sessions")).unwrap();
    let snap =
        registry_of(Box::new(GrokAdapter)).collect_snapshot_with_env(&fx.env(), Some(NOW), None);
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
    assert!(matches!(
        stores(&snap)[0],
        (Origin::Default, StoreStatus::Rejected { .. })
    ));
    assert!(!snap.adapters[0].detected);
}

/// `active_sessions.json` below `GROK_HOME` is read: a live process named `grok` registered
/// there makes the session live. Linux only (a script named `grok`; SYNTHETIC).
#[cfg(target_os = "linux")]
#[test]
fn grok_active_sessions_registry_of_the_variable_home_is_used() {
    let fx = fx();
    let child = common::process::FakeProcess::spawn(&fx.outside("bin"), "grok", None);

    let var_root = fx.outside("grok-home");
    grok_session(&var_root, "g-live", NOW - 20.0, 100, 10);
    write(
        &var_root.join("active_sessions.json"),
        json!([{"session_id": "g-live", "pid": child.pid(), "cwd": "/synthetic", "opened_at": "2026-12-16T00:00:00Z"}])
            .to_string(),
    );
    let env = fx.env().with_var("GROK_HOME", &var_root);
    let snap = registry_of(Box::new(GrokAdapter)).collect_snapshot_with_env(&env, Some(NOW), None);
    let s = session(&snap, "grok:default:g-live");
    assert_eq!(s.live, Some(true), "{}", s.evidence);
    // Control: without the registry the same session has no live evidence.
    fs::remove_file(var_root.join("active_sessions.json")).unwrap();
    let snap = registry_of(Box::new(GrokAdapter)).collect_snapshot_with_env(&env, Some(NOW), None);
    assert_ne!(session(&snap, "grok:default:g-live").live, Some(true));
}

/// Forbidden Grok files and fields never reach any channel (snapshot, warnings, doctor, CLI
/// JSON, cache file + WAL), in either location.
#[test]
fn grok_canaries_never_reach_any_channel() {
    let fx = fx();
    let var_root = fx.outside("grok-home");
    for (root, sid) in [(&var_root, "g-env"), (&fx.home.join(".grok"), "g-default")] {
        let dir = grok_session(root, sid, NOW - 300.0, 5000, 500);
        write(&dir.join("chat_history.jsonl"), CANARY_GROK_CHAT);
        write(&dir.join("system_prompt.txt"), CANARY_GROK_SYSPROMPT);
        write(&dir.join("prompt_context.json"), CANARY_GROK_PROMPTCTX);
        write(
            &dir.join("summary.json"),
            json!({
                "current_model_id": "synthetic-grok",
                "num_messages": 3,
                "session_summary": CANARY_GROK_SUMMARY,
                "last_recap": CANARY_GROK_RECAP,
                "last_turn_summary": CANARY_GROK_TURNSUM,
            })
            .to_string(),
        );
    }
    write(&var_root.join("auth.json"), CANARY_GROK_AUTH);
    write(&fx.home.join(".grok").join("auth.json"), CANARY_GROK_AUTH);
    let env = fx.env().with_var("GROK_HOME", &var_root);
    let data = tempdir().unwrap();
    let (snap, channels) = collect_channels_with(&all_three(), &env, NOW, data.path());
    assert_eq!(snap.sessions.len(), 2, "positive control: {:?}", ids(&snap));
    assert_absent(
        &channels.named(),
        &[
            CANARY_GROK_CHAT,
            CANARY_GROK_SYSPROMPT,
            CANARY_GROK_PROMPTCTX,
            CANARY_GROK_SUMMARY,
            CANARY_GROK_RECAP,
            CANARY_GROK_TURNSUM,
            CANARY_GROK_AUTH,
        ],
    );
}

// --- Copilot CLI fixtures -------------------------------------------------------------------

const COP_FORMAT: &str = "Copilot CLI session-state (events.jsonl)";

fn cop_start(sid: &str, at: f64) -> serde_json::Value {
    json!({"type": "session.start", "timestamp": at, "data": {
        "sessionId": sid, "copilotVersion": "1.0.0", "selectedModel": "synthetic-model",
        "context": {"cwd": "/synthetic/project", "branch": "main"}}})
}

fn cop_usage(at: f64, input: u64, output: u64) -> serde_json::Value {
    json!({"type": "assistant.usage", "timestamp": at, "data": {
        "model": "synthetic-model", "inputTokens": input, "outputTokens": output}})
}

/// `session.shutdown` with per-model metrics `(model, input, output, cache read, cache write)`.
fn cop_shutdown(at: f64, metrics: &[(&str, u64, u64, u64, u64)]) -> serde_json::Value {
    let map: serde_json::Map<String, serde_json::Value> = metrics
        .iter()
        .map(|(model, i, o, cr, cw)| {
            (
                model.to_string(),
                json!({
                    "requests": {"count": 3, "cost": 1},
                    "usage": {"inputTokens": i, "outputTokens": o,
                              "cacheReadTokens": cr, "cacheWriteTokens": cw,
                              "reasoningTokens": 5}
                }),
            )
        })
        .collect();
    json!({"type": "session.shutdown", "timestamp": at, "data": {
        "shutdownType": "routine", "currentModel": "synthetic-model", "modelMetrics": map}})
}

fn cop_session(root: &Path, sid: &str, events: &[serde_json::Value]) {
    let text: String = events.iter().map(|e| format!("{e}\n")).collect();
    write(
        &root.join("session-state").join(sid).join("events.jsonl"),
        text,
    );
}

// --- Copilot CLI tests ----------------------------------------------------------------------

#[test]
fn copilot_candidates_have_no_xdg_locations_on_any_os() {
    let adapter = CopilotCliAdapter;
    for (os, value) in [
        (HostOs::Linux, "/data/copilot"),
        (HostOs::Macos, "/Volumes/data/copilot"),
        (HostOs::Windows, r"D:\data\copilot"),
    ] {
        // XDG variables are set on purpose: they must not create candidates (the old
        // `.copilot` folders are migrated by the CLI and not evidenced as session
        // stores).
        let env = ScanEnv::isolated(Path::new("/h"))
            .with_os(os)
            .with_var("COPILOT_HOME", value)
            .with_var(
                "XDG_STATE_HOME",
                if os == HostOs::Windows {
                    r"D:\state"
                } else {
                    "/state"
                },
            )
            .with_var(
                "XDG_CONFIG_HOME",
                if os == HostOs::Windows {
                    r"D:\cfg"
                } else {
                    "/cfg"
                },
            );
        let got: Vec<_> = adapter
            .location_candidates(&env)
            .into_iter()
            .map(|c| (c.path, c.origin, c.role))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    PathBuf::from(value),
                    Origin::env("COPILOT_HOME"),
                    Role::AgentRoot
                ),
                (
                    PathBuf::from("/h/.copilot"),
                    Origin::Default,
                    Role::AgentRoot
                ),
            ],
            "{os:?}"
        );
    }
}

#[test]
fn copilot_home_variable_is_a_second_location_and_xdg_folders_are_ignored() {
    let fx = fx();
    let var_root = fx.outside("copilot-home");
    let xdg_state = fx.outside("xdg-state");
    let xdg_config = fx.outside("xdg-config");
    cop_session(
        &fx.home.join(".copilot"),
        "c-default",
        &[
            cop_start("c-default", NOW - 900.0),
            cop_usage(NOW - 800.0, 400, 40),
        ],
    );
    cop_session(
        &var_root,
        "c-env",
        &[
            cop_start("c-env", NOW - 700.0),
            cop_usage(NOW - 600.0, 900, 90),
        ],
    );
    // Old XDG `.copilot` folders (migrated by the CLI): never a source.
    for xdg in [&xdg_state, &xdg_config] {
        cop_session(
            &xdg.join(".copilot"),
            "c-xdg",
            &[
                cop_start("c-xdg", NOW - 500.0),
                cop_usage(NOW - 400.0, 1, 1),
                json!({"type": "user.message", "timestamp": NOW, "data": {"content": CANARY_COP_XDG}}),
            ],
        );
    }
    let env = fx
        .env()
        .with_var("COPILOT_HOME", &var_root)
        .with_var("XDG_STATE_HOME", &xdg_state)
        .with_var("XDG_CONFIG_HOME", &xdg_config);
    let registry = registry_of(Box::new(CopilotCliAdapter));
    let (cold, warm) = cold_warm(&registry, &fx, &env);
    for snap in [&cold, &warm] {
        assert_eq!(snap.sessions.len(), 2, "{:?}", ids(snap));
        assert_eq!(
            session(snap, "copilot-cli:default:c-env").input_tokens,
            Some(900)
        );
        assert_eq!(
            session(snap, "copilot-cli:default:c-default").input_tokens,
            Some(400)
        );
        assert_eq!(
            stores(snap),
            vec![
                (Origin::env("COPILOT_HOME"), recognized(COP_FORMAT)),
                (Origin::Default, recognized(COP_FORMAT)),
            ]
        );
        assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    }
    let data = tempdir().unwrap();
    let (_, channels) = collect_channels_with(&registry, &env, NOW, data.path());
    assert_absent(&channels.named(), &[CANARY_COP_XDG]);
    #[cfg(unix)]
    {
        let roots = registry.watch_roots(&env);
        assert!(roots.contains(&var_root.join("session-state")), "{roots:?}");
        assert!(roots.contains(&fx.home.join(".copilot").join("session-state")));
        assert_eq!(roots.len(), 2, "XDG folders are not watched: {roots:?}");
    }
}

#[test]
fn copilot_home_equal_to_the_default_is_scanned_once() {
    let fx = fx();
    let default_root = fx.home.join(".copilot");
    cop_session(
        &default_root,
        "c-1",
        &[
            cop_start("c-1", NOW - 900.0),
            cop_usage(NOW - 800.0, 400, 40),
        ],
    );
    let registry = registry_of(Box::new(CopilotCliAdapter));
    let env = fx.env().with_var("COPILOT_HOME", &default_root);
    let (cold, warm) = cold_warm(&registry, &fx, &env);
    for snap in [&cold, &warm] {
        assert_eq!(snap.sessions.len(), 1);
        assert_eq!(stores(snap).len(), 1, "{:?}", stores(snap));
        assert_eq!(
            session(snap, "copilot-cli:default:c-1").input_tokens,
            Some(400)
        );
    }
    #[cfg(unix)]
    {
        let alias = fx.outside("copilot-alias");
        std::os::unix::fs::symlink(&default_root, &alias).unwrap();
        let env = fx.env().with_var("COPILOT_HOME", &alias);
        let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
        assert_eq!(snap.sessions.len(), 1, "{:?}", ids(&snap));
        assert_eq!(stores(&snap).len(), 1);
    }
}

/// Tokens come from `session.shutdown`; sessions without one stay `None`, never 0; usage
/// events are replaced by the shutdown total of their run (never counted twice) and counted
/// again after a resume.
#[test]
fn copilot_tokens_come_from_shutdown_metrics_and_stay_none_without_them() {
    let fx = fx();
    let root = fx.home.join(".copilot");
    // Finished: a live usage event plus the shutdown total of the same run.
    cop_session(
        &root,
        "done",
        &[
            cop_start("done", NOW - 900.0),
            cop_usage(NOW - 850.0, 100, 10),
            cop_shutdown(NOW - 800.0, &[("synthetic-model", 1000, 200, 600, 100)]),
        ],
    );
    // Crashed: no shutdown, no usage event.
    cop_session(
        &root,
        "crashed",
        &[
            cop_start("crashed", NOW - 700.0),
            json!({"type": "user.message", "timestamp": NOW - 650.0, "data": {"content": CANARY_COP_MSG}}),
        ],
    );
    // Resumed: first run's shutdown total, then a live usage event of the second run.
    cop_session(
        &root,
        "resumed",
        &[
            cop_start("resumed", NOW - 600.0),
            cop_shutdown(NOW - 550.0, &[("synthetic-model", 500, 50, 0, 0)]),
            json!({"type": "session.resume", "timestamp": NOW - 100.0, "data": {"sessionId": "resumed"}}),
            cop_usage(NOW - 50.0, 40, 4),
        ],
    );
    // Two models in one shutdown.
    cop_session(
        &root,
        "two-models",
        &[
            cop_start("two-models", NOW - 500.0),
            cop_shutdown(
                NOW - 450.0,
                &[("model-a", 300, 30, 100, 0), ("model-b", 700, 70, 0, 200)],
            ),
        ],
    );
    // Shutdown without metrics (older CLI): ended, tokens unknown.
    cop_session(
        &root,
        "bare-shutdown",
        &[
            cop_start("bare-shutdown", NOW - 400.0),
            json!({"type": "session.shutdown", "timestamp": NOW - 350.0, "data": {"shutdownType": "error"}}),
        ],
    );
    // Unexpected shapes must neither fail the line nor produce numbers.
    cop_session(
        &root,
        "odd-shape",
        &[
            cop_start("odd-shape", NOW - 300.0),
            json!({"type": "session.shutdown", "timestamp": NOW - 250.0, "data": {
                "modelMetrics": {"m": {"usage": {"inputTokens": "many", "outputTokens": -3}}, "n": 7}}}),
            json!({"type": "session.shutdown", "timestamp": NOW - 240.0, "data": {"modelMetrics": "none"}}),
        ],
    );

    let registry = registry_of(Box::new(CopilotCliAdapter));
    let (cold, warm) = cold_warm(&registry, &fx, &fx.env());
    for (pass, snap) in [("cold", &cold), ("warm", &warm)] {
        let done = session(snap, "copilot-cli:default:done");
        assert_eq!(
            (done.input_tokens, done.output_tokens),
            (Some(1000), Some(200)),
            "{pass}: usage event replaced by the shutdown total, not added"
        );
        assert_eq!(
            (done.cache_read_tokens, done.cache_write_tokens),
            (Some(600), Some(100)),
            "{pass}"
        );
        assert_eq!(done.status, convoylens_core::model::Status::Ended);
        let crashed = session(snap, "copilot-cli:default:crashed");
        assert_eq!(
            (
                crashed.input_tokens,
                crashed.output_tokens,
                crashed.cache_read_tokens,
                crashed.cache_write_tokens
            ),
            (None, None, None, None),
            "{pass}: unknown, not 0"
        );
        assert_ne!(crashed.status, convoylens_core::model::Status::Ended);
        let resumed = session(snap, "copilot-cli:default:resumed");
        assert_eq!(
            (resumed.input_tokens, resumed.output_tokens),
            (Some(540), Some(54)),
            "{pass}"
        );
        assert_eq!(resumed.ended_at, None);
        let two = session(snap, "copilot-cli:default:two-models");
        assert_eq!(
            (two.input_tokens, two.output_tokens),
            (Some(1000), Some(100))
        );
        // 300 >= cache 100; 700 >= cache 200: no normalization needed here.
        assert!(two.mixed_model, "{pass}");
        assert_eq!(two.model_usage.as_ref().map(Vec::len), Some(2));
        let bare = session(snap, "copilot-cli:default:bare-shutdown");
        assert_eq!((bare.input_tokens, bare.output_tokens), (None, None));
        assert_eq!(bare.status, convoylens_core::model::Status::Ended);
        let odd = session(snap, "copilot-cli:default:odd-shape");
        assert_eq!(
            (odd.input_tokens, odd.output_tokens),
            (None, None),
            "{pass}"
        );
        assert!(
            !snap.warnings.iter().any(|w| w.contains("malformed")),
            "{pass}: {:?}",
            snap.warnings
        );
        assert_eq!(
            stores(snap),
            vec![(Origin::Default, recognized(COP_FORMAT))]
        );
    }
}

#[test]
fn copilot_store_status_is_honest_cold_and_warm() {
    let fx = fx();
    let registry = registry_of(Box::new(CopilotCliAdapter));

    // (a) `session-state/` exists, no session yet.
    fs::create_dir_all(fx.home.join(".copilot").join("session-state")).unwrap();
    let (cold, warm) = cold_warm(&registry, &fx, &fx.env());
    for snap in [&cold, &warm] {
        assert_eq!(
            stores(snap),
            vec![(Origin::Default, recognized_empty(COP_FORMAT))]
        );
        assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
        assert!(snap.adapters[0].detected);
    }

    // (b) session folders without `events.jsonl` (other layout) and (c) an `events.jsonl`
    // with unknown content: unknown format, one warning per run.
    let other = fx.outside("copilot-other");
    write(
        &other.join("session-state").join("s-1").join("log.ndjson"),
        "CANARY_PORT_CLI_FORBIDDEN_COPILOT_NEWLAYOUT_18",
    );
    let weird = fx.outside("copilot-weird");
    write(
        &weird.join("session-state").join("s-2").join("events.jsonl"),
        "{\"kind\": \"CANARY_PORT_CLI_FORBIDDEN_COPILOT_WEIRD_19\"}\n",
    );
    for (var_root, label) in [(&other, "layout"), (&weird, "content")] {
        let env = fx.env().with_var("COPILOT_HOME", var_root);
        let (cold, warm) = cold_warm(&registry, &fx, &env);
        for (pass, snap) in [("cold", &cold), ("warm", &warm)] {
            let statuses = stores(snap);
            assert!(
                matches!(statuses[0], (_, StoreStatus::UnknownFormat { .. })),
                "{label} {pass}: {statuses:?}"
            );
            assert_eq!(statuses[1].1, recognized_empty(COP_FORMAT));
            assert_eq!(unknown_format_warnings(snap).len(), 1, "{label} {pass}");
            assert!(snap.sessions.is_empty());
            assert_absent(
                &[("warnings", &snap.warnings.join("\n"))],
                &[
                    "CANARY_PORT_CLI_FORBIDDEN_COPILOT_NEWLAYOUT_18",
                    "CANARY_PORT_CLI_FORBIDDEN_COPILOT_WEIRD_19",
                ],
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn copilot_session_state_link_is_rejected_not_entered() {
    let fx = fx();
    let real = fx.outside("copilot-real-state");
    write(
        &real.join("c-linked").join("events.jsonl"),
        format!("{}\n", cop_start("c-linked", NOW - 100.0)),
    );
    let root = fx.home.join(".copilot");
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&real, root.join("session-state")).unwrap();
    let snap = registry_of(Box::new(CopilotCliAdapter)).collect_snapshot_with_env(
        &fx.env(),
        Some(NOW),
        None,
    );
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
    assert!(matches!(
        stores(&snap)[0],
        (Origin::Default, StoreStatus::Rejected { .. })
    ));
}

#[test]
fn copilot_canaries_and_forbidden_files_never_reach_any_channel() {
    let fx = fx();
    let var_root = fx.outside("copilot-home");
    for (root, sid) in [
        (&var_root, "c-env"),
        (&fx.home.join(".copilot"), "c-default"),
    ] {
        cop_session(
            root,
            sid,
            &[
                cop_start(sid, NOW - 900.0),
                json!({"type": "user.message", "timestamp": NOW - 880.0, "data": {"content": CANARY_COP_MSG}}),
                cop_usage(NOW - 870.0, 100, 10),
                // Unknown extra fields inside allowlisted events are never retained.
                json!({"type": "session.shutdown", "timestamp": NOW - 860.0, "data": {
                    "codeChanges": {"note": CANARY_COP_METRIC},
                    "modelMetrics": {"synthetic-model": {
                        "requests": {"count": 1, "cost": 1},
                        "usage": {"inputTokens": 300, "outputTokens": 30,
                                  "cacheReadTokens": 0, "cacheWriteTokens": 0},
                        "tokenDetails": {"x": CANARY_COP_METRIC}}}}}),
            ],
        );
        write(
            &root.join("config.json"),
            format!("{{\"oauth_token\":\"{CANARY_COP_CONFIG}\"}}"),
        );
        write(
            &root.join("session-state").join(sid).join("workspace.yaml"),
            CANARY_COP_WORKSPACE,
        );
        write(
            &root.join("session-state").join(sid).join("plan.md"),
            CANARY_COP_WORKSPACE,
        );
        write(&root.join("session-store.db"), CANARY_COP_STORE);
        write(
            &root.join("command-history-state").join("history.json"),
            CANARY_COP_STORE,
        );
    }
    // Legacy `history-session-state` (CLI before 0.0.342) is not supported.
    cop_session(
        &fx.home.join(".copilot").join("history-session-state"),
        "c-legacy",
        &[
            cop_start("c-legacy", NOW - 900.0),
            json!({"type": "user.message", "timestamp": NOW, "data": {"content": CANARY_COP_LEGACY}}),
        ],
    );
    let env = fx.env().with_var("COPILOT_HOME", &var_root);
    let data = tempdir().unwrap();
    let (snap, channels) = collect_channels_with(&all_three(), &env, NOW, data.path());
    assert_eq!(snap.sessions.len(), 2, "positive control: {:?}", ids(&snap));
    assert_eq!(
        session(&snap, "copilot-cli:default:c-env").input_tokens,
        Some(300)
    );
    assert!(!ids(&snap).iter().any(|i| i.contains("legacy")));
    assert_absent(
        &channels.named(),
        &[
            CANARY_COP_MSG,
            CANARY_COP_CONFIG,
            CANARY_COP_WORKSPACE,
            CANARY_COP_STORE,
            CANARY_COP_LEGACY,
            CANARY_COP_METRIC,
        ],
    );
}

// --- Aider fixtures -------------------------------------------------------------------------

const AIDER_FORMAT: &str = "Aider analytics log (JSONL)";

/// A line in the shape this adapter attributes to a session (`session_id` at the top level).
fn aider_line(sid: &str, at: f64, prompt: u64, completion: u64) -> String {
    format!(
        "{}\n",
        json!({
            "event": "message_send",
            "time": at,
            "session_id": sid,
            "properties": {"model": "synthetic-model", "prompt_tokens": prompt,
                           "completion_tokens": completion, "cost": 0.01}
        })
    )
}

// --- Aider tests ----------------------------------------------------------------------------

#[test]
fn aider_candidates_have_the_variable_first_on_every_os() {
    let adapter = AiderAdapter;
    for (os, value) in [
        (HostOs::Linux, "/data/logs/aider.jsonl"),
        (HostOs::Macos, "/Volumes/data/aider.jsonl"),
        (HostOs::Windows, r"D:\logs\aider.jsonl"),
    ] {
        let env = ScanEnv::isolated(Path::new("/h"))
            .with_os(os)
            .with_var("AIDER_ANALYTICS_LOG", value);
        let got: Vec<_> = adapter
            .location_candidates(&env)
            .into_iter()
            .map(|c| (c.path, c.origin, c.role))
            .collect();
        assert_eq!(got.len(), 4, "{os:?}");
        assert_eq!(
            got[0],
            (
                PathBuf::from(value),
                Origin::env("AIDER_ANALYTICS_LOG"),
                Role::AnalyticsFile
            ),
            "{os:?}"
        );
        assert!(
            got[1..]
                .iter()
                .all(|c| c.1 == Origin::Default && c.2 == Role::AnalyticsFile)
        );
        // A relative or non-normalized value yields no candidate (and a name-only warning).
        for bad in ["relative/aider.jsonl", "/x/../aider.jsonl"] {
            let env = ScanEnv::isolated(Path::new("/h"))
                .with_os(HostOs::Linux)
                .with_var("AIDER_ANALYTICS_LOG", bad);
            assert_eq!(adapter.location_candidates(&env).len(), 3, "{bad}");
        }
    }
}

#[test]
fn aider_log_variable_is_a_recognized_single_file_location() {
    let fx = fx();
    let log = fx.outside("logs").join("aider.jsonl");
    write(&log, aider_line("a-env", NOW - 300.0, 3000, 400));
    let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &log);
    let registry = registry_of(Box::new(AiderAdapter));
    let (cold, warm) = cold_warm(&registry, &fx, &env);
    for snap in [&cold, &warm] {
        assert_eq!(
            stores(snap),
            vec![(Origin::env("AIDER_ANALYTICS_LOG"), recognized(AIDER_FORMAT))]
        );
        assert_eq!(
            session(snap, "aider:default:a-env").input_tokens,
            Some(3000)
        );
        assert!(snap.adapters[0].detected);
        assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    }
    #[cfg(unix)]
    {
        assert_eq!(
            cold.adapters[0].stores[0].path,
            PathRef::External {
                path: log.to_string_lossy().into_owned()
            }
        );
        // The file itself is watched (never its parent directory).
        let watched = registry.watch_dirs_non_recursive(&env);
        assert_eq!(watched, vec![log.clone()], "{watched:?}");
        // The location report says the file exists and is admitted.
        let locations = &cold.adapters[0].locations;
        assert_eq!(locations[0].role, Role::AnalyticsFile);
        assert_eq!(
            locations[0].status,
            convoylens_core::sources::LocationStatus::Exists
        );
    }
}

/// The variable points at a default location (same path, or the same file under another name):
/// the log is read once, so nothing is counted twice.
#[test]
fn aider_variable_equal_to_a_default_location_does_not_double_count() {
    let fx = fx();
    let default_log = fx.home.join(".aider").join("analytics.jsonl");
    write(&default_log, aider_line("a-1", NOW - 300.0, 3000, 400));
    let registry = registry_of(Box::new(AiderAdapter));

    let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &default_log);
    let (cold, warm) = cold_warm(&registry, &fx, &env);
    for snap in [&cold, &warm] {
        let s = session(snap, "aider:default:a-1");
        assert_eq!((s.input_tokens, s.output_tokens), (Some(3000), Some(400)));
        assert_eq!(s.api_call_count, Some(1));
        assert_eq!(stores(snap).len(), 1, "{:?}", stores(snap));
        assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    }

    // The same file reached through a hard link elsewhere is the same physical file.
    #[cfg(unix)]
    {
        let link = fx.outside("logs").join("same.jsonl");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::hard_link(&default_log, &link).unwrap();
        let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &link);
        let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
        let s = session(&snap, "aider:default:a-1");
        assert_eq!(
            (s.input_tokens, s.output_tokens, s.api_call_count),
            (Some(3000), Some(400), Some(1)),
            "counted once"
        );
        assert_eq!(stores(&snap).len(), 1, "{:?}", stores(&snap));
    }
}

/// The same session id in the variable's log and in a default log is not summed; the variable
/// (higher priority) wins and the default's store carries a note.
#[test]
fn aider_same_session_id_in_variable_and_default_log_is_not_summed() {
    let fx = fx();
    let log = fx.outside("logs").join("aider.jsonl");
    write(&log, aider_line("a-same", NOW - 300.0, 3000, 400));
    write(
        &fx.home.join(".aider").join("analytics.jsonl"),
        aider_line("a-same", NOW - 250.0, 2000, 300),
    );
    write(
        &fx.home
            .join(".config")
            .join("aider")
            .join("analytics.jsonl"),
        aider_line("a-other", NOW - 200.0, 10, 1),
    );
    let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &log);
    let registry = registry_of(Box::new(AiderAdapter));
    let (cold, warm) = cold_warm(&registry, &fx, &env);
    for snap in [&cold, &warm] {
        let s = session(snap, "aider:default:a-same");
        assert_eq!(
            (s.input_tokens, s.output_tokens),
            (Some(3000), Some(400)),
            "no sum with the default file: {s:?}"
        );
        assert_eq!(snap.sessions.len(), 2, "{:?}", ids(snap));
        let stores = &snap.adapters[0].stores;
        assert_eq!(stores.len(), 3);
        assert!(stores.iter().all(|s| s.status == recognized(AIDER_FORMAT)));
        assert!(stores[0].note.is_none());
        assert!(
            stores[1]
                .note
                .as_deref()
                .is_some_and(|n| n.contains("not summed")),
            "{:?}",
            stores[1]
        );
        assert!(stores[2].note.is_none());
    }
}

/// A variable pointing at a file the admission rules refuse is never opened: credentials,
/// configuration and conversation files by name, a wrong file type, a directory, a link.
#[test]
fn aider_variable_pointing_at_a_refused_file_is_rejected_and_never_opened() {
    let cases: [(&str, &str, &str, &str); 6] = [
        (
            "oauth-keys.env",
            CANARY_AIDER_ENV,
            "file holds credentials, configuration or conversation text",
            "denylisted credentials file",
        ),
        (
            "chat_history.jsonl",
            CANARY_AIDER_CHAT,
            "file holds credentials, configuration or conversation text",
            "denylisted chat history",
        ),
        (
            ".aider.conf.yml",
            CANARY_AIDER_CONF,
            "file holds credentials, configuration or conversation text",
            "denylisted configuration",
        ),
        (
            ".aider.input.history",
            CANARY_AIDER_INPUT,
            "file holds credentials, configuration or conversation text",
            "denylisted input history",
        ),
        (
            "notes.txt",
            CANARY_AIDER_PROMPT,
            "unexpected file type",
            "wrong extension",
        ),
        (
            "analytics.json",
            // A valid-looking log hidden behind a denied directory name.
            CANARY_AIDER_UUID,
            "file holds credentials, configuration or conversation text",
            "file inside a `secrets` directory",
        ),
    ];
    for (name, canary, reason, label) in cases {
        let fx = fx();
        let dir = if label.contains("secrets") {
            fx.outside("secrets")
        } else {
            fx.outside("logs")
        };
        let file = dir.join(name);
        // Content that would produce a session if it were parsed, plus the canary.
        write(
            &file,
            format!(
                "{}{{\"note\": \"{canary}\"}}\n",
                aider_line("a-refused", NOW - 100.0, 5, 5)
            ),
        );
        let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &file);
        let registry = registry_of(Box::new(AiderAdapter));
        let (cold, warm) = cold_warm(&registry, &fx, &env);
        // Root rule: a variable whose path lies in a denylisted folder is refused as a
        // location before any access, so no store is inspected at all (previously the
        // explicit-file admission refused the store; nothing was read either way).
        let root_refused = label.contains("secrets");
        let (want_stores, location_reason) = if root_refused {
            (
                Vec::new(),
                convoylens_adapters::admit::Rejection::DenylistedRoot
                    .reason()
                    .to_string(),
            )
        } else {
            (
                vec![(
                    Origin::env("AIDER_ANALYTICS_LOG"),
                    StoreStatus::Rejected {
                        reason: reason.to_string(),
                    },
                )],
                reason.to_string(),
            )
        };
        for (pass, snap) in [("cold", &cold), ("warm", &warm)] {
            assert_eq!(stores(snap), want_stores, "{label} {pass}");
            assert!(
                snap.sessions.is_empty(),
                "{label} {pass}: parsed: {:?}",
                ids(snap)
            );
            assert!(!snap.adapters[0].detected, "{label} {pass}");
            assert_eq!(
                snap.adapters[0].locations[0].status,
                convoylens_core::sources::LocationStatus::Rejected {
                    reason: location_reason.clone()
                },
                "{label} {pass}"
            );
        }
        let data = tempdir().unwrap();
        let (_, channels) = collect_channels_with(&registry, &env, NOW, data.path());
        assert_absent(&channels.named(), &[canary, "a-refused"]);
    }

    // A directory (not a regular file).
    let fx = fx();
    let dir = fx.outside("logs").join("a-dir.jsonl");
    fs::create_dir_all(&dir).unwrap();
    let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &dir);
    let snap = registry_of(Box::new(AiderAdapter)).collect_snapshot_with_env(&env, Some(NOW), None);
    assert_eq!(
        stores(&snap),
        vec![(
            Origin::env("AIDER_ANALYTICS_LOG"),
            StoreStatus::Rejected {
                reason: "not a regular file".into()
            }
        )]
    );
}

/// A variable that is a symbolic link is refused (never followed), even when its target is a
/// perfectly valid log; the target is not read through the link.
#[cfg(unix)]
#[test]
fn aider_variable_symlink_is_rejected_and_the_target_is_not_read() {
    let fx = fx();
    let target = fx.outside("real").join("aider.jsonl");
    write(&target, aider_line("a-linked", NOW - 100.0, 7, 7));
    let link = fx.outside("logs").join("link.jsonl");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &link);
    let registry = registry_of(Box::new(AiderAdapter));
    let (cold, warm) = cold_warm(&registry, &fx, &env);
    for snap in [&cold, &warm] {
        assert_eq!(
            stores(snap),
            vec![(
                Origin::env("AIDER_ANALYTICS_LOG"),
                StoreStatus::Rejected {
                    reason: "symbolic link or reparse point below the agent location".into()
                }
            )]
        );
        assert!(snap.sessions.is_empty(), "{:?}", ids(snap));
    }
    // Only the (unreadable-by-policy) link was named: nothing was cached for the target.
    let cache = fx.cache();
    assert!(
        cache
            .get::<serde_json::Value>("aider", &target.to_string_lossy())
            .is_none()
    );
    assert!(
        cache
            .get::<serde_json::Value>("aider", &link.to_string_lossy())
            .is_none()
    );
    // It is not watched either.
    assert!(registry.watch_dirs_non_recursive(&env).is_empty());
}

/// `~/.aider/` exists (Aider ran) but no log is configured: a recognized, empty store with the
/// README hint — no warning, no session, adapter detected. The directory's other files are
/// never read.
#[test]
fn aider_dot_directory_without_a_log_is_recognized_empty_without_a_warning() {
    let fx = fx();
    write(
        &fx.home.join(".aider").join("oauth-keys.env"),
        format!("OPENAI_API_KEY={CANARY_AIDER_ENV}\n"),
    );
    write(
        &fx.home.join(".aider").join("analytics.json"),
        format!("{{\"uuid\": \"{CANARY_AIDER_UUID}\", \"asked_opt_in\": true}}"),
    );
    write(&fx.home.join(".aider.chat.history.md"), CANARY_AIDER_CHAT);
    write(&fx.home.join(".aider.input.history"), CANARY_AIDER_INPUT);
    write(&fx.home.join(".aider.conf.yml"), CANARY_AIDER_CONF);
    let registry = registry_of(Box::new(AiderAdapter));
    let (cold, warm) = cold_warm(&registry, &fx, &fx.env());
    for snap in [&cold, &warm] {
        assert_eq!(
            stores(snap),
            vec![(Origin::Default, recognized_empty(AIDER_FORMAT))]
        );
        assert_eq!(
            snap.adapters[0].stores[0].note.as_deref(),
            Some("analytics log not configured (see README)")
        );
        assert_eq!(
            snap.adapters[0].stores[0].path,
            PathRef::Home {
                rel: ".aider".into()
            }
        );
        assert!(snap.warnings.is_empty(), "no warning: {:?}", snap.warnings);
        assert!(snap.sessions.is_empty());
        assert!(
            snap.adapters[0].detected,
            "Presence::Indicators + recognized store"
        );
    }
    // A variable naming a log that does not exist yet does not change that.
    let env = fx.env().with_var(
        "AIDER_ANALYTICS_LOG",
        fx.outside("logs").join("later.jsonl"),
    );
    let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
    assert_eq!(
        stores(&snap),
        vec![(Origin::Default, recognized_empty(AIDER_FORMAT))]
    );
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);

    let data = tempdir().unwrap();
    let (_, channels) = collect_channels_with(&all_three(), &fx.env(), NOW, data.path());
    assert_absent(
        &channels.named(),
        &[
            CANARY_AIDER_ENV,
            CANARY_AIDER_UUID,
            CANARY_AIDER_CHAT,
            CANARY_AIDER_INPUT,
            CANARY_AIDER_CONF,
        ],
    );
    // Without `~/.aider/` the adapter is simply absent.
    let empty = fx_empty_adapter_snapshot();
    assert!(!empty.adapters[0].detected);
    assert!(empty.adapters[0].stores.is_empty());
}

fn fx_empty_adapter_snapshot() -> CollectionSnapshot {
    let fx = fx();
    registry_of(Box::new(AiderAdapter)).collect_snapshot_with_env(&fx.env(), Some(NOW), None)
}

/// Real Aider events (`{event, properties, user_id, time}`, source AI-2/AI-7) carry no session
/// id, so no session can be attributed: the store is reported as an unknown format with one
/// warning per run — not silently "fine" — and `user_id` is never read.
#[test]
fn aider_events_without_a_session_id_are_an_unknown_format_with_one_warning() {
    let fx = fx();
    let log = fx.outside("logs").join("aider.jsonl");
    let line = |event: &str, props: serde_json::Value| {
        format!(
            "{}\n",
            json!({"event": event, "properties": props, "user_id": CANARY_AIDER_UUID, "time": NOW as u64 - 300})
        )
    };
    let text = [
        line("launched", json!({})),
        line(
            "message_send",
            json!({"main_model": "None", "edit_format": "diff", "prompt_tokens": 10006,
                   "completion_tokens": 81, "total_tokens": 10087, "cost": 0.0133, "total_cost": 0.0133}),
        ),
        line("exit", json!({"reason": CANARY_AIDER_REASON})),
    ]
    .concat();
    write(&log, text);
    let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &log);
    let registry = registry_of(Box::new(AiderAdapter));
    let (cold, warm) = cold_warm(&registry, &fx, &env);
    for (pass, snap) in [("cold", &cold), ("warm", &warm)] {
        assert!(snap.sessions.is_empty(), "{pass}: {:?}", ids(snap));
        assert!(
            matches!(stores(snap)[0].1, StoreStatus::UnknownFormat { .. }),
            "{pass}: {:?}",
            stores(snap)
        );
        assert_eq!(
            unknown_format_warnings(snap).len(),
            1,
            "{pass}: {:?}",
            snap.warnings
        );
        assert!(
            snap.warnings
                .iter()
                .any(|w| w.contains("<outside home: AIDER_ANALYTICS_LOG>")),
            "{pass}: {:?}",
            snap.warnings
        );
        assert!(!snap.adapters[0].detected, "{pass}: nothing recognized");
    }
    let data = tempdir().unwrap();
    let (_, channels) = collect_channels_with(&registry, &env, NOW, data.path());
    assert_absent(&channels.named(), &[CANARY_AIDER_UUID, CANARY_AIDER_REASON]);
}

#[test]
fn aider_empty_log_and_malformed_lines_have_distinct_statuses() {
    let fx = fx();
    let registry = registry_of(Box::new(AiderAdapter));
    let empty = fx.outside("logs").join("empty.jsonl");
    write(&empty, "");
    let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &empty);
    let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
    assert_eq!(
        stores(&snap),
        vec![(
            Origin::env("AIDER_ANALYTICS_LOG"),
            recognized_empty(AIDER_FORMAT)
        )]
    );
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);

    // A log with good lines plus a broken one: recognized, one malformed-line warning.
    let mixed = fx.outside("logs").join("mixed.jsonl");
    write(
        &mixed,
        format!(
            "{}not json at all\n",
            aider_line("a-ok", NOW - 100.0, 11, 2)
        ),
    );
    let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &mixed);
    let (cold, warm) = cold_warm(&registry, &fx, &env);
    assert_eq!(
        stores(&cold),
        vec![(Origin::env("AIDER_ANALYTICS_LOG"), recognized(AIDER_FORMAT))]
    );
    // The warm run is served from the cache (malformed = 0) and must say the same.
    assert_eq!(stores(&warm), stores(&cold));
    assert_eq!(session(&warm, "aider:default:a-ok").input_tokens, Some(11));

    // Only garbage: unknown format.
    let junk = fx.outside("logs").join("junk.jsonl");
    write(
        &junk,
        "CANARY_PORT_CLI_FORBIDDEN_AIDER_JUNK_28\nnot json either\n",
    );
    let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &junk);
    let (cold, warm) = cold_warm(&registry, &fx, &env);
    for snap in [&cold, &warm] {
        assert!(matches!(
            stores(snap)[0].1,
            StoreStatus::UnknownFormat { .. }
        ));
        assert_eq!(
            unknown_format_warnings(snap).len(),
            1,
            "{:?}",
            snap.warnings
        );
        assert_absent(
            &[("warnings", &snap.warnings.join("\n"))],
            &["CANARY_PORT_CLI_FORBIDDEN_AIDER_JUNK_28"],
        );
    }
}

#[test]
fn aider_invalid_variable_is_reported_by_name_and_the_default_log_is_still_read() {
    let fx = fx();
    write(
        &fx.home.join(".aider.analytics.jsonl"),
        aider_line("a-default", NOW - 300.0, 50, 5),
    );
    let env = fx.env().with_var(
        "AIDER_ANALYTICS_LOG",
        "relative/CANARY_PORT_CLI_AIDER_VALUE.jsonl",
    );
    let snap = registry_of(Box::new(AiderAdapter)).collect_snapshot_with_env(&env, Some(NOW), None);
    assert_eq!(
        session(&snap, "aider:default:a-default").input_tokens,
        Some(50)
    );
    assert!(
        snap.warnings
            .iter()
            .any(|w| w == "Environment variable AIDER_ANALYTICS_LOG ignored: not an absolute path"),
        "{:?}",
        snap.warnings
    );
    assert_absent(
        &[("warnings", &snap.warnings.join("\n"))],
        &["CANARY_PORT_CLI_AIDER_VALUE"],
    );
}

/// Events of other kinds, their free-text properties and the installation id never reach any
/// channel; only the allowlisted counters of `message_send` are used.
#[test]
fn aider_free_text_and_user_id_never_reach_any_channel() {
    let fx = fx();
    let log = fx.outside("logs").join("aider.jsonl");
    let mut text = aider_line("a-1", NOW - 300.0, 100, 10);
    text.push_str(&format!(
        "{}\n",
        json!({"event": "message_send_exception", "session_id": "a-1", "time": NOW - 290.0,
               "user_id": CANARY_AIDER_UUID,
               "properties": {"exception": CANARY_AIDER_REASON, "user_prompt": CANARY_AIDER_PROMPT}})
    ));
    text.push_str(&format!(
        "{}\n",
        json!({"event": "message_send", "session_id": "a-1", "time": NOW - 280.0,
               "user_id": CANARY_AIDER_UUID,
               "properties": {"prompt_tokens": 50, "completion_tokens": 5,
                              "edit_format": CANARY_AIDER_PROMPT}})
    ));
    write(&log, text);
    let env = fx.env().with_var("AIDER_ANALYTICS_LOG", &log);
    let data = tempdir().unwrap();
    let (snap, channels) = collect_channels_with(&all_three(), &env, NOW, data.path());
    let s = session(&snap, "aider:default:a-1");
    assert_eq!((s.input_tokens, s.output_tokens), (Some(150), Some(15)));
    assert_eq!(
        s.api_call_count,
        Some(2),
        "only message_send counts as a call"
    );
    assert_eq!(
        s.cache_read_tokens, None,
        "cache hits are not in the event: None, not 0"
    );
    assert_eq!(s.cache_write_tokens, None);
    assert_absent(
        &channels.named(),
        &[CANARY_AIDER_UUID, CANARY_AIDER_REASON, CANARY_AIDER_PROMPT],
    );
}
