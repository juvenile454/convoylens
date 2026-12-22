//! Claude Code portability: `CLAUDE_CONFIG_DIR` locations, physical deduplication,
//! store status, start-time liveness and privacy canaries.
//!
//! Every fixture in this file is SYNTHETIC (temporary homes, invented session IDs and canary
//! strings). Platform rules: end-to-end tests comparing exact paths are `#[cfg(unix)]`,
//! Windows conventions are covered by pure tests with an explicit `HostOs`, the macOS `ps`
//! probe is `#[cfg(target_os = "macos")]`, and no test touches a network path.
// Most end-to-end tests are Unix/Linux-only (exact paths); their helpers are unused elsewhere.
#![cfg_attr(not(target_os = "linux"), allow(unused_imports, dead_code))]

mod common;

use common::kit::{assert_absent, collect_channels_with};
use convoylens_adapters::claude::ClaudeAdapter;
use convoylens_adapters::common::Adapter;
use convoylens_adapters::locations::{HostOs, LocationCandidate, Origin, Role, ScanEnv};
use convoylens_adapters::{AdapterRegistry, MetadataCache};
use convoylens_core::model::CollectionSnapshot;
use convoylens_core::sources::{StoreReport, StoreStatus};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

const VAR: &str = "CLAUDE_CONFIG_DIR";
const NOW: f64 = 1_750_000_000.0;

const CANARY_PEER: &str = "CANARY_PORT_CLAUDE_FORBIDDEN_PEER_TOKEN";
const CANARY_SOCK: &str = "CANARY_PORT_CLAUDE_FORBIDDEN_MESSAGING_SOCKET";
const CANARY_KEY: &str = "CANARY_PORT_CLAUDE_FORBIDDEN_SESSION_KEY";
const CANARY_PROMPT: &str = "CANARY_PORT_CLAUDE_FORBIDDEN_LAST_PROMPT";
const CANARY_CONTENT: &str = "CANARY_PORT_CLAUDE_FORBIDDEN_MESSAGE_CONTENT";
const CANARIES: [&str; 5] = [
    CANARY_PEER,
    CANARY_SOCK,
    CANARY_KEY,
    CANARY_PROMPT,
    CANARY_CONTENT,
];

fn claude_only() -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(ClaudeAdapter));
    registry
}

/// SYNTHETIC transcript: a `last-prompt` record and message content carrying canaries, plus
/// one assistant turn with usage counters.
fn transcript(session_id: &str, ts: f64) -> String {
    [
        serde_json::json!({
            "timestamp": ts - 20.0,
            "type": "last-prompt",
            "sessionId": session_id,
            "lastPrompt": CANARY_PROMPT
        }),
        serde_json::json!({
            "timestamp": ts - 10.0,
            "type": "user",
            "sessionId": session_id,
            "cwd": "/synthetic/project",
            "message": {"role": "user", "content": CANARY_CONTENT}
        }),
        serde_json::json!({
            "timestamp": ts,
            "type": "assistant",
            "sessionId": session_id,
            "requestId": format!("req-{session_id}"),
            "message": {
                "id": format!("msg-{session_id}"),
                "model": "claude-synthetic-1",
                "stop_reason": "end_turn",
                "content": [{"type": "text", "text": CANARY_CONTENT}],
                "usage": {
                    "input_tokens": 10,
                    "output_tokens": 5,
                    "cache_read_input_tokens": 100,
                    "cache_creation_input_tokens": 20
                }
            }
        }),
    ]
    .iter()
    .map(|v| format!("{v}\n"))
    .collect()
}

/// Write a SYNTHETIC transcript `<root>/projects/<project>/<session_id>.jsonl`.
fn write_transcript(root: &Path, project: &str, session_id: &str, ts: f64) -> PathBuf {
    let dir = root.join("projects").join(project);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{session_id}.jsonl"));
    fs::write(&path, transcript(session_id, ts)).unwrap();
    path
}

/// SYNTHETIC registry folder with forbidden fields and a forbidden `.key` file. The entry names
/// a PID that is not alive, so it never produces a live session.
fn write_dead_registry(root: &Path) {
    let dir = root.join("sessions");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("4000000.key"), CANARY_KEY).unwrap();
    fs::write(
        dir.join("4000000.json"),
        serde_json::json!({
            "pid": 4_000_000u64,
            "sessionId": "synthetic-dead",
            "status": "idle",
            "procStart": "123",
            "peerToken": CANARY_PEER,
            "messagingSocketPath": CANARY_SOCK
        })
        .to_string(),
    )
    .unwrap();
}

fn claude_stores(snap: &CollectionSnapshot) -> &[StoreReport] {
    &snap
        .adapters
        .iter()
        .find(|a| a.id == "claude-code")
        .expect("claude-code discovery")
        .stores
}

fn session_ids(snap: &CollectionSnapshot) -> Vec<String> {
    let mut ids: Vec<String> = snap.sessions.iter().map(|s| s.id.clone()).collect();
    ids.sort();
    ids
}

fn store_path_ends_with(store: &StoreReport, tail: &str) -> bool {
    store
        .path
        .display_local()
        .replace('\\', "/")
        .ends_with(tail)
}

// ---------------------------------------------------------------------------------------------
// Locations (pure, explicit HostOs)
// ---------------------------------------------------------------------------------------------

#[test]
fn claude_config_dir_is_an_additional_location_after_the_default() {
    let home = Path::new("/synthetic/home");
    let env = ScanEnv::isolated(home)
        .with_os(HostOs::Linux)
        .with_var(VAR, "/synthetic/tenant-a");
    assert_eq!(
        ClaudeAdapter.location_candidates(&env),
        vec![
            LocationCandidate::at_default(home.join(".claude"), Role::AgentRoot),
            LocationCandidate::new(
                PathBuf::from("/synthetic/tenant-a"),
                Origin::env(VAR),
                Role::AgentRoot
            ),
        ]
    );
    // Unset: only the default.
    let plain = ScanEnv::isolated(home).with_os(HostOs::Linux);
    assert_eq!(ClaudeAdapter.location_candidates(&plain).len(), 1);
    // Lexically equal to the default: no second candidate.
    let same = ScanEnv::isolated(home)
        .with_os(HostOs::Linux)
        .with_var(VAR, home.join(".claude").into_os_string());
    assert_eq!(
        ClaudeAdapter.location_candidates(&same),
        vec![LocationCandidate::at_default(
            home.join(".claude"),
            Role::AgentRoot
        )]
    );
}

#[test]
fn claude_config_dir_follows_windows_conventions() {
    let home = Path::new("/synthetic/home");
    let win = ScanEnv::isolated(home).with_os(HostOs::Windows);
    // `%USERPROFILE%\.claude` is the home-derived default; no platform folder.
    assert_eq!(
        ClaudeAdapter.location_candidates(&win),
        vec![LocationCandidate::at_default(
            home.join(".claude"),
            Role::AgentRoot
        )]
    );
    let with_drive = win.clone().with_var(VAR, r"D:\synthetic\claude");
    let candidates = ClaudeAdapter.location_candidates(&with_drive);
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[1].origin, Origin::env(VAR));
    assert_eq!(candidates[1].path, PathBuf::from(r"D:\synthetic\claude"));
    // Relative, network and non-normalized values are refused by `ScanEnv`, by name.
    for bad in [
        r"synthetic\claude",
        r"\\srv-synthetic.invalid\share",
        r"D:\x\..\claude",
    ] {
        let env = win.clone().with_var(VAR, bad);
        assert_eq!(ClaudeAdapter.location_candidates(&env).len(), 1, "{bad}");
        assert_eq!(env.ignored_vars().len(), 1, "{bad}");
        assert_eq!(env.ignored_vars()[0].0, VAR);
    }
}

// ---------------------------------------------------------------------------------------------
// End-to-end: locations, deduplication, store status (Unix: exact paths, symlinks)
// ---------------------------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn sessions_from_default_and_claude_config_dir_are_both_collected() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let tenant = dir.path().join("tenant-a");
    write_transcript(
        &home.join(".claude"),
        "-synthetic-project",
        "s-default",
        NOW - 100.0,
    );
    // `CLAUDE_CODE_PROJECT_DIR_NAME` renames the project folder: any subfolder is scanned.
    let tenant_file = write_transcript(&tenant, "work", "s-tenant", NOW - 50.0);
    write_dead_registry(&home.join(".claude"));
    write_dead_registry(&tenant);

    let env = ScanEnv::isolated(&home).with_var(VAR, tenant.as_os_str());
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let (snap, channels) = collect_channels_with(&claude_only(), &env, NOW, &data);

    assert_eq!(
        session_ids(&snap),
        vec![
            "claude-code:default:s-default",
            "claude-code:default:s-tenant"
        ],
        "public IDs keep the default form for both locations"
    );
    let tenant_row = snap
        .sessions
        .iter()
        .find(|s| s.id == "claude-code:default:s-tenant")
        .unwrap();
    assert_eq!(Path::new(&tenant_row.path), tenant_file);
    assert_eq!(
        tenant_row.input_tokens,
        Some(130),
        "input includes cache tokens"
    );
    assert_eq!(tenant_row.output_tokens, Some(5));

    let stores = claude_stores(&snap);
    let recognized = StoreStatus::Recognized {
        format: "claude-code jsonl".into(),
    };
    let registry = StoreStatus::Recognized {
        format: "claude-code session registry".into(),
    };
    let summary: Vec<(Origin, StoreStatus, bool)> = stores
        .iter()
        .map(|s| (s.origin.clone(), s.status.clone(), s.note.is_some()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (Origin::Default, recognized.clone(), false),
            (Origin::Default, registry.clone(), false),
            (Origin::env(VAR), recognized, false),
            (Origin::env(VAR), registry, false),
        ]
    );
    assert!(store_path_ends_with(&stores[0], ".claude/projects"));
    assert!(store_path_ends_with(&stores[3], "tenant-a/sessions"));
    assert!(snap.adapters[0].detected);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);

    // The external location never appears in shareable output.
    let tenant_text = tenant.to_string_lossy().into_owned();
    assert_absent(&channels.shareable(), &[tenant_text.as_str()]);
    assert_absent(&channels.named(), &CANARIES);
}

#[cfg(unix)]
#[test]
fn claude_config_dir_pointing_at_the_default_is_read_once() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    write_transcript(&home.join(".claude"), "p", "s-one", NOW - 100.0);
    write_dead_registry(&home.join(".claude"));
    let alias = dir.path().join("claude-alias");
    std::os::unix::fs::symlink(home.join(".claude"), &alias).unwrap();

    for value in [home.join(".claude"), alias] {
        let env = ScanEnv::isolated(&home).with_var(VAR, value.as_os_str());
        let snap = claude_only().collect_snapshot_with_env(&env, Some(NOW), None);
        assert_eq!(session_ids(&snap), vec!["claude-code:default:s-one"]);
        let stores = claude_stores(&snap);
        assert_eq!(stores.len(), 2, "{value:?}: {stores:?}");
        assert!(stores.iter().all(|s| s.origin == Origin::Default));
        assert_eq!(
            Path::new(&snap.sessions[0].path),
            home.join(".claude/projects/p/s-one.jsonl"),
            "the default location keeps its paths"
        );
    }
}

#[cfg(unix)]
#[test]
fn the_same_session_in_two_locations_is_shown_once() {
    // Both arrangements (newer copy in the location parsed first / second): recency decides,
    // not scan order.
    for newer_in_default in [true, false] {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let tenant = dir.path().join("tenant-b");
        let (new_ts, old_ts) = (NOW - 10.0, NOW - 500.0);
        let (default_ts, tenant_ts) = if newer_in_default {
            (new_ts, old_ts)
        } else {
            (old_ts, new_ts)
        };
        let in_default = write_transcript(&home.join(".claude"), "p", "s-shared", default_ts);
        let in_tenant = write_transcript(&tenant, "p", "s-shared", tenant_ts);
        // Pin both mtimes below the recorded timestamps, so only the content dates count.
        let pinned = std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64(NOW - 1000.0);
        for path in [&in_default, &in_tenant] {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(pinned)
                .unwrap();
        }
        let env = ScanEnv::isolated(&home).with_var(VAR, tenant.as_os_str());
        let snap = claude_only().collect_snapshot_with_env(&env, Some(NOW), None);
        assert_eq!(session_ids(&snap), vec!["claude-code:default:s-shared"]);
        let newer = if newer_in_default {
            &in_default
        } else {
            &in_tenant
        };
        assert_eq!(Path::new(&snap.sessions[0].path), newer, "newest copy wins");
    }
}

#[cfg(unix)]
#[test]
fn empty_and_missing_folders_are_not_errors() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(home.join(".claude/projects")).unwrap();
    // Variable set, location without `projects/` and `sessions/`: nothing to report.
    let tenant = dir.path().join("tenant-empty");
    fs::create_dir_all(&tenant).unwrap();
    let env = ScanEnv::isolated(&home).with_var(VAR, tenant.as_os_str());
    let snap = claude_only().collect_snapshot_with_env(&env, Some(NOW), None);
    assert!(snap.sessions.is_empty());
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    let stores = claude_stores(&snap);
    assert_eq!(stores.len(), 1, "{stores:?}");
    assert_eq!(
        stores[0].status,
        StoreStatus::RecognizedEmpty {
            format: "claude-code jsonl".into()
        }
    );
    assert!(snap.adapters[0].detected);
}

#[cfg(unix)]
#[test]
fn transcripts_without_any_recognizable_line_are_an_unknown_format() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let project = home.join(".claude/projects/p");
    fs::create_dir_all(&project).unwrap();
    // SYNTHETIC future format: JSON lines without `type`/`sessionId`, plus a non-JSON line.
    fs::write(
        project.join("s-future.jsonl"),
        format!(
            "{}\n{}\nnot json {CANARY_CONTENT}\n",
            serde_json::json!({"v": 9, "body": CANARY_CONTENT}),
            serde_json::json!({"v": 9, "event": "turn"})
        ),
    )
    .unwrap();
    let env = ScanEnv::isolated(&home);
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let registry = claude_only();
    let (warm, channels) = collect_channels_with(&registry, &env, NOW, &data);
    assert!(channels.cache_rows > 0, "the file state was cached");

    // Warm run (cache hit, no malformed count) reports the same status as the cold run.
    let cold = registry.collect_snapshot_with_env(&env, Some(NOW), None);
    for snap in [&cold, &warm] {
        assert!(snap.sessions.is_empty(), "no rows from an unknown store");
        let stores = claude_stores(snap);
        assert_eq!(stores.len(), 1);
        assert!(matches!(
            stores[0].status,
            StoreStatus::UnknownFormat { .. }
        ));
        assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
        assert!(snap.warnings[0].contains("format is not recognized"));
        assert!(snap.warnings[0].contains("~/.claude/projects"));
        assert!(!snap.adapters[0].detected);
    }
    assert_absent(&channels.named(), &[CANARY_CONTENT]);

    // One recognizable file makes the store recognized again.
    write_transcript(&home.join(".claude"), "p", "s-known", NOW - 100.0);
    let snap = registry.collect_snapshot_with_env(&env, Some(NOW), None);
    assert!(claude_stores(&snap)[0].status.is_recognized());
    assert!(
        snap.sessions
            .iter()
            .any(|s| s.id == "claude-code:default:s-known")
    );
}

#[cfg(unix)]
#[test]
fn unknown_or_refused_registry_keeps_transcripts_visible() {
    let dir = tempdir().unwrap();

    // Unknown registry format: `<pid>.json` without `pid`/`sessionId`.
    let home = dir.path().join("home-unknown");
    write_transcript(&home.join(".claude"), "p", "s-visible", NOW - 100.0);
    let sessions = home.join(".claude/sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(
        sessions.join("4000001.json"),
        serde_json::json!({"processId": 4_000_001u64, "peerToken": CANARY_PEER}).to_string(),
    )
    .unwrap();
    fs::write(sessions.join("4000002.json"), "not json").unwrap();
    let snap = claude_only().collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), None);
    assert_eq!(session_ids(&snap), vec!["claude-code:default:s-visible"]);
    let stores = claude_stores(&snap);
    assert_eq!(stores.len(), 2);
    assert!(stores[0].status.is_recognized());
    assert!(matches!(
        stores[1].status,
        StoreStatus::UnknownFormat { .. }
    ));
    assert_eq!(stores[1].note.as_deref(), Some("live status unavailable"));
    assert!(store_path_ends_with(&stores[1], ".claude/sessions"));
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
    assert!(snap.adapters[0].detected);
    assert!(!serde_json::to_string(&snap).unwrap().contains(CANARY_PEER));

    // Refused registry: `sessions` is a symbolic link below the location.
    let home = dir.path().join("home-link");
    write_transcript(&home.join(".claude"), "p", "s-visible", NOW - 100.0);
    let elsewhere = dir.path().join("elsewhere-sessions");
    fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.join(".claude/sessions")).unwrap();
    let snap = claude_only().collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), None);
    assert_eq!(session_ids(&snap), vec!["claude-code:default:s-visible"]);
    let stores = claude_stores(&snap);
    assert!(matches!(stores[1].status, StoreStatus::Rejected { .. }));
    assert_eq!(stores[1].note.as_deref(), Some("live status unavailable"));

    // Refused transcripts folder: `projects` is a regular file.
    let home = dir.path().join("home-file");
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::write(home.join(".claude/projects"), "x").unwrap();
    let snap = claude_only().collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), None);
    let stores = claude_stores(&snap);
    assert_eq!(stores.len(), 1);
    assert_eq!(
        stores[0].status,
        StoreStatus::Rejected {
            reason: "not a directory".into()
        }
    );
}

/// Canary contract: `peerToken`, `messagingSocketPath`, `sessions/*.key`, `last-prompt` and
/// message content never reach any channel, for the default location and `CLAUDE_CONFIG_DIR`.
#[cfg(unix)]
#[test]
fn privacy_canaries_never_leak_from_either_location() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let tenant = dir.path().join("tenant-c");
    for (root, sid) in [(home.join(".claude"), "s-a"), (tenant.clone(), "s-b")] {
        write_transcript(&root, "p", sid, NOW - 100.0);
        write_dead_registry(&root);
        let sub = root.join("projects/p").join(sid).join("subagents");
        fs::create_dir_all(&sub).unwrap();
        fs::write(
            sub.join(format!("agent-{sid}.meta.json")),
            serde_json::json!({
                "agentType": "Explore",
                "description": "Synthetic subagent",
                "peerToken": CANARY_PEER,
                "messagingSocketPath": CANARY_SOCK
            })
            .to_string(),
        )
        .unwrap();
    }
    let env = ScanEnv::isolated(&home).with_var(VAR, tenant.as_os_str());
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let (snap, channels) = collect_channels_with(&AdapterRegistry::all(), &env, NOW, &data);
    assert_eq!(snap.sessions.len(), 4, "{:?}", session_ids(&snap));
    assert_absent(&channels.named(), &CANARIES);
}

// ---------------------------------------------------------------------------------------------
// Liveness end-to-end (Linux: a child process named `claude`)
// ---------------------------------------------------------------------------------------------

/// A SYNTHETIC long-running child whose process name is `claude`. Killed and reaped on drop.
#[cfg(target_os = "linux")]
use common::process::FakeProcess as FakeClaude;

#[cfg(target_os = "linux")]
fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

/// Collect a home whose registry holds one entry for `pid` (SYNTHETIC fields + canaries) and
/// return the live flag and evidence of the registry-only session, if it was kept.
#[cfg(target_os = "linux")]
fn live_case(
    dir: &Path,
    name: &str,
    pid: u32,
    fields: serde_json::Value,
) -> Option<(bool, String)> {
    let home = dir.join(name);
    let sessions = home.join(".claude/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let mut entry = serde_json::json!({
        "pid": pid,
        "sessionId": format!("live-{name}"),
        "status": "busy",
        "peerToken": CANARY_PEER,
        "messagingSocketPath": CANARY_SOCK
    });
    entry
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    fs::write(sessions.join(format!("{pid}.json")), entry.to_string()).unwrap();
    fs::write(sessions.join(format!("{pid}.key")), CANARY_KEY).unwrap();
    let snap = claude_only().collect_snapshot_with_env(
        &ScanEnv::isolated(&home),
        Some(now_secs()),
        Some(&MetadataCache::in_memory()),
    );
    let text = serde_json::to_string(&snap).unwrap();
    for canary in [CANARY_PEER, CANARY_SOCK, CANARY_KEY] {
        assert!(!text.contains(canary), "{canary} leaked");
    }
    assert!(claude_stores(&snap)[0].status.is_recognized());
    snap.sessions
        .iter()
        .find(|s| s.id == format!("claude-code:default:live-{name}"))
        .map(|s| (s.live == Some(true), s.evidence.clone()))
}

#[cfg(target_os = "linux")]
#[test]
fn registry_liveness_uses_start_time_and_rejects_pid_reuse() {
    use convoylens_adapters::liveness::proc_start_time;
    let dir = tempdir().unwrap();
    let fake = FakeClaude::spawn(dir.path(), "claude", None);
    let pid = fake.pid();
    let ticks: u64 = proc_start_time(pid).expect("start ticks").parse().unwrap();
    let now_ms = now_secs() * 1000.0;
    let hour_ago_ms = now_ms - 3_600_000.0;

    // Exact ticks: verified live session.
    let (live, evidence) = live_case(
        dir.path(),
        "match",
        pid,
        serde_json::json!({"procStart": ticks.to_string(), "startedAt": now_ms}),
    )
    .expect("matching start time keeps the entry");
    assert!(live);
    assert!(!evidence.contains("not verifiable"), "{evidence}");
    assert!(!evidence.contains("proof"), "{evidence}");

    // Different ticks: Mismatch, the entry is dropped.
    assert_eq!(
        live_case(
            dir.path(),
            "mismatch",
            pid,
            serde_json::json!({"procStart": (ticks + 1).to_string(), "startedAt": now_ms}),
        ),
        None
    );

    // No start time, timestamps after the process start: kept, marked unverified.
    let (live, evidence) = live_case(
        dir.path(),
        "unverified",
        pid,
        serde_json::json!({"startedAt": now_ms, "updatedAt": now_ms}),
    )
    .expect("unverifiable start keeps the entry");
    assert!(live);
    assert!(evidence.contains("not verifiable"), "{evidence}");

    // Unparsable start time is never a mismatch …
    let (live, _) = live_case(
        dir.path(),
        "garbage",
        pid,
        serde_json::json!({"procStart": "Wed Dec 16 20:45:03 2026", "startedAt": now_ms}),
    )
    .expect("parse failure is not a mismatch");
    assert!(live);

    // … but registry timestamps from before the process start prove PID reuse.
    assert_eq!(
        live_case(
            dir.path(),
            "reuse",
            pid,
            serde_json::json!({"startedAt": hour_ago_ms, "updatedAt": hour_ago_ms}),
        ),
        None
    );
    assert_eq!(
        live_case(
            dir.path(),
            "reuse-text",
            pid,
            serde_json::json!({"procStart": "CANARY garbage", "updatedAt": hour_ago_ms}),
        ),
        None
    );
    drop(fake);
}

// ---------------------------------------------------------------------------------------------
// macOS: real `ps -o lstart=` against `sysinfo` (not executable on Linux; reported unverified)
// ---------------------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
#[test]
fn macos_ps_lstart_matches_sysinfo_start_time() {
    use convoylens_adapters::liveness::{StartTimeMatch, inspect_pid, start_time_matches};
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .expect("spawn sleep");
    let pid = child.id();
    let output = std::process::Command::new("ps")
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .output()
        .expect("run ps");
    let lstart = String::from_utf8_lossy(&output.stdout).into_owned();
    let actual = inspect_pid(pid).and_then(|info| info.start_time);
    let verdict = start_time_matches(Some(&lstart), actual.as_deref(), HostOs::Macos);
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(verdict, StartTimeMatch::Match, "{lstart:?} vs {actual:?}");
}
