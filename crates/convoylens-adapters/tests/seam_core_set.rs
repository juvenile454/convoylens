//! Seam test for the core-set adapters.
//!
//! All core-set adapters (Claude Code, Codex, Grok, Copilot CLI, Aider, Hermes, T3 Code) with all
//! new formats and environment overrides in ONE shared SYNTHETIC home, collected through the
//! real `AdapterRegistry::all()` cold and warm with a persistent cache in a separate data
//! directory. Every fixture is SYNTHETIC (temporary directories, invented IDs, counters and
//! canaries); nothing here is live output.
//!
//! End-to-end tests comparing exact path strings are `#[cfg(unix)]`; Windows and macOS
//! conventions are pure candidate tests with an explicit `HostOs`; no test touches a network
//! path.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

mod common;
#[path = "hermes_support/mod.rs"]
mod hermes_support;
mod seam_core_set_support;

use common::kit::{assert_absent, collect_channels, sessions_json};
use convoylens_adapters::locations::HostOs;
use convoylens_adapters::{AdapterRegistry, MetadataCache, Origin, Role, ScanEnv};
use convoylens_core::links::{ResolvedLink, link_index};
use convoylens_core::model::{AdapterDiscovery, CollectionSnapshot, Session, Status};
use convoylens_core::sources::{LocationReport, LocationStatus, PathRef, StoreReport, StoreStatus};
use hermes_support::{Sess, create_foreign_db, create_state_db};
use seam_core_set_support::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Adapter IDs of the core set.
const CORE_SET: [&str; 7] = [
    "claude-code",
    "codex",
    "grok",
    "copilot-cli",
    "aider",
    "hermes",
    "t3-code",
];

/// Build the shared SYNTHETIC seam home.
fn build() -> SeamHome {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let seam = SeamHome {
        claude_cfg: dir.path().join("claude-cfg"),
        codex_home: dir.path().join("codex-home"),
        codex_sqlite: dir.path().join("codex-sqlite"),
        grok_home: dir.path().join("grok-home"),
        copilot_home: dir.path().join("copilot-home"),
        aider_log: dir.path().join("aider-logs").join("aider.jsonl"),
        t3_base: dir.path().join("t3-base"),
        home,
        dir,
    };
    let home = &seam.home;

    // Claude Code: default `~/.claude` (with a dead process registry) and `CLAUDE_CONFIG_DIR`.
    // `cl-shared` exists in both; the newer copy (CLAUDE_CONFIG_DIR) wins, nothing is summed.
    let claude = home.join(".claude");
    claude_session(
        &claude,
        "-synthetic-seam",
        "cl-default",
        NOW - 1000.0,
        (10, 5, 100, 20),
    );
    claude_session(
        &claude,
        "-synthetic-seam",
        "cl-shared",
        NOW - 2000.0,
        (1, 1, 0, 0),
    );
    claude_dead_registry(&claude);
    claude_session(
        &seam.claude_cfg,
        "work",
        "cl-env",
        NOW - 800.0,
        (10, 5, 100, 20),
    );
    claude_session(
        &seam.claude_cfg,
        "work",
        "cl-shared",
        NOW - 900.0,
        (20, 8, 200, 30),
    );
    claude_subagent(
        &seam.claude_cfg,
        "work",
        "cl-env",
        "agent-cl-sub",
        NOW - 850.0,
        (40, 6, 0, 0),
    );

    // Codex: default `~/.codex` (plain `.jsonl`, cold `.jsonl.zst`, `archived_sessions/`,
    // `state_5.sqlite`), `CODEX_HOME` and `CODEX_SQLITE_HOME` (paired with `CODEX_HOME`; a newer
    // unknown `state_6.sqlite` next to the readable `state_5.sqlite`).
    let codex = home.join(".codex");
    let u = |input, cached, output, reasoning| CodexUsage {
        input,
        cached,
        output,
        reasoning,
    };
    write(
        &codex.join("sessions/2026/12/09/rollout-2026-12-09T10-00-00-cx-default.jsonl"),
        codex_rollout(
            "cx-default",
            NOW - 1200.0,
            Some("gpt-seam"),
            u(1000, 400, 200, 50),
        ),
    );
    write(
        &codex.join("sessions/2026/12/01/rollout-2026-12-01T10-00-00-cx-cold.jsonl.zst"),
        zst(&codex_rollout(
            "cx-cold",
            NOW - 700_000.0,
            Some("gpt-seam"),
            u(600, 100, 60, 0),
        )),
    );
    write(
        &codex.join("archived_sessions/rollout-2026-12-02T10-00-00-cx-arch.jsonl"),
        codex_rollout(
            "cx-arch",
            NOW - 600_000.0,
            Some("gpt-seam"),
            u(300, 0, 30, 10),
        ),
    );
    write(
        &codex.join("sessions/2026/12/05/rollout-2026-12-05T10-00-00-cx-shared.jsonl"),
        codex_rollout("cx-shared", NOW - 5000.0, None, u(100, 0, 10, 0)),
    );
    write(
        &codex.join("auth.json"),
        format!("{{\"token\":\"{CANARY_CODEX_AUTH}\"}}"),
    );
    let mut cx_default_row = codex_thread("cx-default", 1_796_917_000);
    cx_default_row.model = Some("gpt-from-db");
    let mut cx_dbonly = codex_thread("cx-dbonly", 1_796_916_000);
    cx_dbonly.tokens = 777;
    codex_state_db(
        &codex.join("state_5.sqlite"),
        &[
            cx_default_row,
            cx_dbonly,
            codex_thread("cx-zero", 1_796_915_000),
        ],
    );
    write(
        &seam
            .codex_home
            .join("sessions/2026/12/09/rollout-2026-12-09T11-00-00-cx-env.jsonl"),
        codex_rollout("cx-env", NOW - 650.0, None, u(800, 300, 80, 20)),
    );
    write(
        &seam
            .codex_home
            .join("sessions/2026/12/09/rollout-2026-12-09T11-30-00-cx-shared.jsonl"),
        codex_rollout("cx-shared", NOW - 600.0, None, u(5000, 1000, 500, 0)),
    );
    let mut cx_env_row = codex_thread("cx-env", 1_796_917_500);
    cx_env_row.model = Some("gpt-from-sqlite-home");
    let mut cx_sqlite_only = codex_thread("cx-sqlite-only", 1_796_914_000);
    cx_sqlite_only.tokens = 55;
    codex_state_db(
        &seam.codex_sqlite.join("state_5.sqlite"),
        &[cx_env_row, cx_sqlite_only],
    );
    codex_incompatible_db(&seam.codex_sqlite.join("state_6.sqlite"));

    // Grok: default `~/.grok` and `GROK_HOME`; `gk-shared` is newer in the default home.
    let gk_default = grok_session(&home.join(".grok"), "gk-default", NOW - 500.0, 4000, 400);
    grok_forbidden_files(&gk_default);
    grok_session(&home.join(".grok"), "gk-shared", NOW - 100.0, 7000, 700);
    let gk_env = grok_session(&seam.grok_home, "gk-env", NOW - 300.0, 9000, 900);
    grok_forbidden_files(&gk_env);
    grok_session(&seam.grok_home, "gk-shared", NOW - 400.0, 3000, 300);

    // Copilot CLI: default `~/.copilot` and `COPILOT_HOME` (finished session with a
    // `session.shutdown` event; a crashed session without any counters).
    cop_session(
        &home.join(".copilot"),
        "cp-default",
        &[
            cop_start("cp-default", NOW - 900.0),
            cop_usage(NOW - 800.0, 400, 40),
        ],
    );
    cop_session(
        &seam.copilot_home,
        "cp-env",
        &[
            cop_start("cp-env", NOW - 700.0),
            cop_message(NOW - 690.0),
            cop_usage(NOW - 650.0, 100, 10),
            cop_shutdown(NOW - 600.0, (1000, 200, 600, 100)),
        ],
    );
    cop_session(
        &seam.copilot_home,
        "cp-crashed",
        &[
            cop_start("cp-crashed", NOW - 500.0),
            cop_message(NOW - 490.0),
        ],
    );

    // Aider: only `AIDER_ANALYTICS_LOG` (no default log, no `~/.aider/`).
    aider_log(
        &seam.aider_log,
        &[
            aider_line("ad-env", NOW - 300.0, 3000, 400),
            aider_line("ad-env", NOW - 200.0, 1000, 100),
        ],
    );

    // Hermes: `HERMES_HOME` = `~/.hermes` (deduplication), a root parent/child pair, a profile
    // and a profile whose database has an unknown layout.
    let hermes = seam.hermes_root();
    let mut he_root = Sess::new("he-root", "hermes-model");
    he_root.cache_read = Some(300);
    he_root.cache_write = Some(50);
    he_root.reasoning = Some(40);
    let mut he_child = Sess::new("he-child", "hermes-model");
    he_child.parent = Some("he-root");
    he_child.input = Some(500);
    he_child.output = Some(100);
    create_state_db(&hermes.join("state.db"), &[he_root, he_child]);
    create_state_db(
        &hermes.join("profiles/ops/state.db"),
        &[Sess::new("he-ops", "hermes-ops-model")],
    );
    create_foreign_db(&hermes.join("profiles/legacy/state.db"));

    // T3 Code: `T3CODE_HOME` with a complete `statev2.sqlite` and a stale V1 `state.sqlite`.
    t3_statev2(&seam.t3_userdata().join("statev2.sqlite"));
    t3_stale_v1(&seam.t3_userdata().join("state.sqlite"));

    // File mtimes 30 days back: only recorded timestamps decide recency.
    for root in [
        seam.home.clone(),
        seam.claude_cfg.clone(),
        seam.codex_home.clone(),
        seam.codex_sqlite.clone(),
        seam.grok_home.clone(),
        seam.copilot_home.clone(),
        seam.aider_log.parent().unwrap().to_path_buf(),
        seam.t3_base.clone(),
    ] {
        common::kit::pin_mtimes(&root, NOW);
    }
    seam
}

/// Cold run, cache closed and reopened, warm run (persistent cache in its own data directory).
fn cold_warm(seam: &SeamHome, env: &ScanEnv) -> (CollectionSnapshot, CollectionSnapshot) {
    let cache_path = seam.data_dir("data-cold-warm").join("cache.db");
    let registry = AdapterRegistry::all();
    let cold = {
        let cache = MetadataCache::open(Some(&cache_path));
        registry.collect_snapshot_with_env(env, Some(NOW), Some(&cache))
    };
    let cache = MetadataCache::open(Some(&cache_path));
    let warm = registry.collect_snapshot_with_env(env, Some(NOW), Some(&cache));
    (cold, warm)
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

fn discovery<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a AdapterDiscovery {
    snap.adapters
        .iter()
        .find(|a| a.id == id)
        .unwrap_or_else(|| panic!("no discovery for {id}"))
}

fn session<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("session {id} missing: {:?}", ids(snap)))
}

fn ids(snap: &CollectionSnapshot) -> Vec<&str> {
    let mut v: Vec<&str> = snap.sessions.iter().map(|s| s.id.as_str()).collect();
    v.sort_unstable();
    v
}

/// Adapter ID of a public session ID (`<adapter>:<profile>:<raw id>`).
fn adapter_of(id: &str) -> &str {
    id.split(':').next().unwrap()
}

fn ext(path: &Path) -> PathRef {
    PathRef::External {
        path: path.to_string_lossy().into_owned(),
    }
}

fn in_home(rel: &str) -> PathRef {
    PathRef::Home { rel: rel.into() }
}

fn recognized(format: &str) -> StoreStatus {
    StoreStatus::Recognized {
        format: format.into(),
    }
}

fn store(path: PathRef, origin: Origin, status: StoreStatus, note: Option<&str>) -> StoreReport {
    StoreReport {
        path,
        origin,
        status,
        note: note.map(str::to_string),
    }
}

fn location(path: PathRef, origin: Origin, role: Role, status: LocationStatus) -> LocationReport {
    LocationReport {
        path,
        origin,
        role,
        status,
    }
}

/// Stores of one adapter in a stable order (by path), for set-like comparison.
fn sorted_stores(snap: &CollectionSnapshot, id: &str) -> Vec<StoreReport> {
    let mut v = discovery(snap, id).stores.clone();
    v.sort_by_key(|s| s.path.display_local());
    v
}

/// Every discovery field except the timing.
type DiscoveryView = (
    String,
    bool,
    usize,
    Option<String>,
    Vec<LocationReport>,
    Vec<StoreReport>,
);

fn discovery_view(snap: &CollectionSnapshot) -> Vec<DiscoveryView> {
    snap.adapters
        .iter()
        .map(|a| {
            (
                a.id.clone(),
                a.detected,
                a.session_count,
                a.detail.clone(),
                a.locations.clone(),
                a.stores.clone(),
            )
        })
        .collect()
}

/// Expected session IDs per core-set adapter with every variable set.
fn expected_ids() -> BTreeMap<&'static str, Vec<&'static str>> {
    BTreeMap::from([
        ("aider", vec!["aider:default:ad-env"]),
        (
            "claude-code",
            vec![
                "claude-code:default:agent-cl-sub",
                "claude-code:default:cl-default",
                "claude-code:default:cl-env",
                "claude-code:default:cl-shared",
            ],
        ),
        (
            "codex",
            vec![
                "codex:default:cx-arch",
                "codex:default:cx-cold",
                "codex:default:cx-dbonly",
                "codex:default:cx-default",
                "codex:default:cx-env",
                "codex:default:cx-shared",
                "codex:default:cx-sqlite-only",
                "codex:default:cx-zero",
            ],
        ),
        (
            "copilot-cli",
            vec![
                "copilot-cli:default:cp-crashed",
                "copilot-cli:default:cp-default",
                "copilot-cli:default:cp-env",
            ],
        ),
        (
            "grok",
            vec![
                "grok:default:gk-default",
                "grok:default:gk-env",
                "grok:default:gk-shared",
            ],
        ),
        (
            "hermes",
            vec![
                "hermes:default:he-child",
                "hermes:default:he-root",
                "hermes:ops:he-ops",
            ],
        ),
        (
            "t3-code",
            vec![
                "t3-code:seam-project:t3-kid",
                "t3-code:seam-project:t3-wrap",
            ],
        ),
    ])
}

/// Session IDs found at default locations only (no variable set). These public IDs must stay
/// the same when variables add further locations.
const DEFAULT_IDS: [&str; 14] = [
    "claude-code:default:cl-default",
    "claude-code:default:cl-shared",
    "codex:default:cx-arch",
    "codex:default:cx-cold",
    "codex:default:cx-dbonly",
    "codex:default:cx-default",
    "codex:default:cx-shared",
    "codex:default:cx-zero",
    "copilot-cli:default:cp-default",
    "grok:default:gk-default",
    "grok:default:gk-shared",
    "hermes:default:he-child",
    "hermes:default:he-root",
    "hermes:ops:he-ops",
];

const T3_WRAP: &str = "t3-code:seam-project:t3-wrap";

const HERMES_UNKNOWN_WARNING: &str = "Hermes: store found at ~/.hermes/profiles/legacy/state.db \
     but its format is not recognized (a SQLite database with a sessions table that has an id \
     column). Sessions from it are not shown; ConvoyLens may need an update.";
const CODEX_UNKNOWN_WARNING: &str = "Codex: store found at <outside home: CODEX_SQLITE_HOME> \
     but its format is not recognized (Codex state database with a threads table (id, \
     updated_at)). Sessions from it are not shown; ConvoyLens may need an update.";

// ---------------------------------------------------------------------------------------------
// End-to-end over the shared home (Unix: exact path strings, symlinks)
// ---------------------------------------------------------------------------------------------

/// Every core-set adapter is detected with its exact session count; IDs are unique and nothing
/// found through two homes or aliases is counted twice.
#[cfg(unix)]
#[test]
fn seam_detects_every_core_set_adapter_with_exact_counts_and_unique_ids() {
    let seam = build();
    let (_, warm) = cold_warm(&seam, &seam.env());

    let mut by_adapter: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for id in ids(&warm) {
        by_adapter.entry(adapter_of(id)).or_default().push(id);
    }
    assert_eq!(by_adapter, expected_ids());

    for id in CORE_SET {
        let d = discovery(&warm, id);
        assert!(d.detected, "{id}: {d:?}");
        assert_eq!(
            d.session_count,
            expected_ids()[id].len(),
            "{id}: the adapter emitted exactly one row per session"
        );
    }
    for d in warm
        .adapters
        .iter()
        .filter(|a| !CORE_SET.contains(&a.id.as_str()))
    {
        assert!(!d.detected, "{}: nothing of it in the seam home", d.id);
        assert_eq!(d.session_count, 0, "{}", d.id);
        assert!(d.stores.is_empty(), "{}: {:?}", d.id, d.stores);
    }

    // Unique IDs, and no row was dropped by the registry's cross-adapter deduplication.
    let unique: BTreeSet<&str> = warm.sessions.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(unique.len(), warm.sessions.len());
    assert_eq!(warm.sessions.len(), 24);
    let reported: usize = warm.adapters.iter().map(|a| a.session_count).sum();
    assert_eq!(reported, warm.sessions.len());

    // The same session in two homes is shown once, from the newer copy, never summed.
    let cl = session(&warm, "claude-code:default:cl-shared");
    assert_eq!(
        Path::new(&cl.path),
        seam.claude_cfg.join("projects/work/cl-shared.jsonl")
    );
    assert_eq!((cl.input_tokens, cl.output_tokens), (Some(250), Some(8)));
    let cx = session(&warm, "codex:default:cx-shared");
    assert!(
        Path::new(&cx.path).starts_with(&seam.codex_home),
        "{}",
        cx.path
    );
    assert_eq!((cx.input_tokens, cx.output_tokens), (Some(5000), Some(500)));
    let gk = session(&warm, "grok:default:gk-shared");
    assert!(
        Path::new(&gk.path).starts_with(seam.home.join(".grok")),
        "{}",
        gk.path
    );
    assert_eq!((gk.input_tokens, gk.output_tokens), (Some(7000), Some(700)));

    // `HERMES_HOME` = `~/.hermes`: every Hermes database is read once.
    assert_eq!(discovery(&warm, "hermes").stores.len(), 3);
}

/// Token totals follow AGENTS.md: missing values are `None` (never 0), input includes cache
/// read/write, reasoning is not added again, parents never include their children.
#[cfg(unix)]
#[test]
fn seam_token_accounting_follows_agents_md() {
    let seam = build();
    let (_, warm) = cold_warm(&seam, &seam.env());
    type Row = (
        Option<u64>,
        Option<u64>,
        Option<u64>,
        Option<u64>,
        Option<u64>,
        Option<u64>,
    );
    // (input, output, cache read, cache write, reasoning, total reported)
    let n = None;
    let expected: BTreeMap<&str, Row> = BTreeMap::from([
        // Claude records input without cache: 10 + 100 + 20.
        (
            "claude-code:default:cl-default",
            (Some(130), Some(5), Some(100), Some(20), n, n),
        ),
        (
            "claude-code:default:cl-shared",
            (Some(250), Some(8), Some(200), Some(30), n, n),
        ),
        // Parent: its own turn only, the subagent (40/6) is not included.
        (
            "claude-code:default:cl-env",
            (Some(130), Some(5), Some(100), Some(20), n, n),
        ),
        (
            "claude-code:default:agent-cl-sub",
            (Some(40), Some(6), Some(0), Some(0), n, n),
        ),
        // Codex input already includes cached input; output includes reasoning.
        (
            "codex:default:cx-default",
            (Some(1000), Some(200), Some(400), n, Some(50), n),
        ),
        (
            "codex:default:cx-cold",
            (Some(600), Some(60), Some(100), n, Some(0), n),
        ),
        (
            "codex:default:cx-arch",
            (Some(300), Some(30), Some(0), n, Some(10), n),
        ),
        (
            "codex:default:cx-shared",
            (Some(5000), Some(500), Some(1000), n, Some(0), n),
        ),
        (
            "codex:default:cx-env",
            (Some(800), Some(80), Some(300), n, Some(20), n),
        ),
        // Database-only threads: no breakdown; `tokens_used = 0` means "not recorded".
        ("codex:default:cx-dbonly", (n, n, n, n, n, Some(777))),
        ("codex:default:cx-zero", (n, n, n, n, n, n)),
        ("codex:default:cx-sqlite-only", (n, n, n, n, n, Some(55))),
        // Grok input includes cache.
        (
            "grok:default:gk-default",
            (Some(4000), Some(400), Some(2000), n, n, n),
        ),
        (
            "grok:default:gk-env",
            (Some(9000), Some(900), Some(4500), n, n, n),
        ),
        (
            "grok:default:gk-shared",
            (Some(7000), Some(700), Some(3500), n, n, n),
        ),
        // Copilot: the `session.shutdown` total replaces the live usage event of the run.
        (
            "copilot-cli:default:cp-default",
            (Some(400), Some(40), n, n, n, n),
        ),
        (
            "copilot-cli:default:cp-env",
            (Some(1000), Some(200), Some(600), Some(100), n, n),
        ),
        ("copilot-cli:default:cp-crashed", (n, n, n, n, n, n)),
        ("aider:default:ad-env", (Some(4000), Some(500), n, n, n, n)),
        // Hermes input = input + cache read + cache write (1000 + 300 + 50); the child
        // (500/100) is not included in the parent.
        (
            "hermes:default:he-root",
            (Some(1350), Some(200), Some(300), Some(50), Some(40), n),
        ),
        (
            "hermes:default:he-child",
            (Some(500), Some(100), Some(0), Some(0), Some(0), n),
        ),
        (
            "hermes:ops:he-ops",
            (Some(1000), Some(200), Some(0), Some(0), Some(0), n),
        ),
        // T3 V2 turn usage: input includes cache, output includes reasoning; the lineage child
        // (300/30) is not included in the parent.
        (
            T3_WRAP,
            (Some(2000), Some(400), Some(800), Some(100), Some(60), n),
        ),
        (
            "t3-code:seam-project:t3-kid",
            (Some(300), Some(30), n, n, n, n),
        ),
    ]);
    let actual: BTreeMap<&str, Row> = warm
        .sessions
        .iter()
        .map(|s| {
            (
                s.id.as_str(),
                (
                    s.input_tokens,
                    s.output_tokens,
                    s.cache_read_tokens,
                    s.cache_write_tokens,
                    s.reasoning_tokens,
                    s.total_tokens_reported,
                ),
            )
        })
        .collect();
    assert_eq!(actual, expected);

    for s in &warm.sessions {
        // Input includes cache read and cache write.
        if let Some(input) = s.input_tokens {
            let cached = s.cache_read_tokens.unwrap_or(0) + s.cache_write_tokens.unwrap_or(0);
            assert!(input >= cached, "{}: input {input} < cache {cached}", s.id);
        }
        // The session total is input + output; reasoning is never added on top.
        if let (Some(i), Some(o)) = (s.input_tokens, s.output_tokens) {
            assert_eq!(s.own_total(), Some(i + o), "{}", s.id);
        } else {
            assert_eq!(s.own_total(), None, "{}: missing stays None", s.id);
        }
    }
    assert_eq!(session(&warm, T3_WRAP).own_total(), Some(2400));
    assert_eq!(
        session(&warm, "codex:default:cx-default").own_total(),
        Some(1200)
    );
    assert_eq!(
        session(&warm, "hermes:default:he-root").own_total(),
        Some(1550)
    );

    // Children point at their parents (and the parents above exclude them).
    for (child, parent) in [
        (
            "claude-code:default:agent-cl-sub",
            "claude-code:default:cl-env",
        ),
        ("hermes:default:he-child", "hermes:default:he-root"),
        ("t3-code:seam-project:t3-kid", T3_WRAP),
    ] {
        assert_eq!(session(&warm, child).parent_id.as_deref(), Some(parent));
    }

    // Archived Codex rollouts are finished; a Copilot run with `session.shutdown` has ended.
    assert_eq!(
        session(&warm, "codex:default:cx-arch").status,
        Status::Ended
    );
    assert_eq!(
        session(&warm, "copilot-cli:default:cp-env").status,
        Status::Ended
    );
    assert_ne!(
        session(&warm, "copilot-cli:default:cp-crashed").status,
        Status::Ended
    );
}

/// Each store has exactly one report with the expected status; locations list their origins.
#[cfg(unix)]
#[test]
fn seam_store_reports_and_locations_are_exact() {
    let seam = build();
    let (_, warm) = cold_warm(&seam, &seam.env());
    let env_o = Origin::env;
    let claude_jsonl = recognized("claude-code jsonl");
    let rollouts = recognized("Codex rollout JSONL files");
    let state5 = recognized("Codex state_5.sqlite (threads table)");
    let hermes_db = recognized("Hermes state.db (sessions table)");
    let grok = recognized("Grok Build sessions (updates.jsonl)");
    let copilot = recognized("Copilot CLI session-state (events.jsonl)");

    let mut expected: BTreeMap<&str, Vec<StoreReport>> = BTreeMap::from([
        (
            "claude-code",
            vec![
                store(
                    in_home(".claude/projects"),
                    Origin::Default,
                    claude_jsonl.clone(),
                    None,
                ),
                store(
                    in_home(".claude/sessions"),
                    Origin::Default,
                    recognized("claude-code session registry"),
                    None,
                ),
                store(
                    ext(&seam.claude_cfg.join("projects")),
                    env_o("CLAUDE_CONFIG_DIR"),
                    claude_jsonl,
                    None,
                ),
            ],
        ),
        (
            "codex",
            vec![
                store(
                    in_home(".codex/state_5.sqlite"),
                    Origin::Default,
                    state5.clone(),
                    None,
                ),
                store(
                    in_home(".codex/sessions"),
                    Origin::Default,
                    rollouts.clone(),
                    None,
                ),
                store(
                    in_home(".codex/archived_sessions"),
                    Origin::Default,
                    rollouts.clone(),
                    Some("archived sessions (finished)"),
                ),
                store(
                    ext(&seam.codex_home.join("sessions")),
                    env_o("CODEX_HOME"),
                    rollouts,
                    None,
                ),
                store(
                    ext(&seam.codex_sqlite.join("state_5.sqlite")),
                    env_o("CODEX_SQLITE_HOME"),
                    state5,
                    Some("newer state_6.sqlite is not recognized; this older version is used"),
                ),
                store(
                    ext(&seam.codex_sqlite.join("state_6.sqlite")),
                    env_o("CODEX_SQLITE_HOME"),
                    StoreStatus::UnknownFormat {
                        expected: "Codex state database with a threads table (id, updated_at)"
                            .into(),
                    },
                    None,
                ),
            ],
        ),
        (
            "grok",
            vec![
                store(
                    ext(&seam.grok_home.join("sessions")),
                    env_o("GROK_HOME"),
                    grok.clone(),
                    None,
                ),
                store(in_home(".grok/sessions"), Origin::Default, grok, None),
            ],
        ),
        (
            "copilot-cli",
            vec![
                store(
                    ext(&seam.copilot_home.join("session-state")),
                    env_o("COPILOT_HOME"),
                    copilot.clone(),
                    None,
                ),
                store(
                    in_home(".copilot/session-state"),
                    Origin::Default,
                    copilot,
                    None,
                ),
            ],
        ),
        (
            "aider",
            vec![store(
                ext(&seam.aider_log),
                env_o("AIDER_ANALYTICS_LOG"),
                recognized("Aider analytics log (JSONL)"),
                None,
            )],
        ),
        (
            "hermes",
            // `HERMES_HOME` names `~/.hermes`: the first location wins the origin label.
            vec![
                store(
                    in_home(".hermes/state.db"),
                    env_o("HERMES_HOME"),
                    hermes_db.clone(),
                    None,
                ),
                store(
                    in_home(".hermes/profiles/legacy/state.db"),
                    env_o("HERMES_HOME"),
                    StoreStatus::UnknownFormat {
                        expected: "a SQLite database with a sessions table that has an id column"
                            .into(),
                    },
                    None,
                ),
                store(
                    in_home(".hermes/profiles/ops/state.db"),
                    env_o("HERMES_HOME"),
                    hermes_db,
                    None,
                ),
            ],
        ),
        (
            "t3-code",
            vec![
                store(
                    ext(&seam.t3_userdata().join("statev2.sqlite")),
                    env_o("T3CODE_HOME"),
                    recognized("T3 Code V2 (statev2.sqlite)"),
                    None,
                ),
                store(
                    ext(&seam.t3_userdata().join("state.sqlite")),
                    env_o("T3CODE_HOME"),
                    recognized("T3 Code V1 (state.sqlite)"),
                    Some(
                        "legacy pre-migration copy; superseded by statev2.sqlite, its threads \
                         are not shown",
                    ),
                ),
            ],
        ),
    ]);
    for list in expected.values_mut() {
        list.sort_by_key(|s| s.path.display_local());
    }
    for id in CORE_SET {
        let stores = sorted_stores(&warm, id);
        let paths: BTreeSet<String> = stores.iter().map(|s| s.path.display_local()).collect();
        assert_eq!(paths.len(), stores.len(), "{id}: one report per store");
        assert_eq!(stores, expected[id], "{id}");
    }

    let exists = || LocationStatus::Exists;
    let missing = || LocationStatus::Missing;
    let expected_locations: BTreeMap<&str, Vec<LocationReport>> = BTreeMap::from([
        (
            "claude-code",
            vec![
                location(
                    in_home(".claude"),
                    Origin::Default,
                    Role::AgentRoot,
                    exists(),
                ),
                location(
                    ext(&seam.claude_cfg),
                    env_o("CLAUDE_CONFIG_DIR"),
                    Role::AgentRoot,
                    exists(),
                ),
            ],
        ),
        (
            "codex",
            vec![
                location(
                    in_home(".codex"),
                    Origin::Default,
                    Role::AgentRoot,
                    exists(),
                ),
                location(
                    ext(&seam.codex_home),
                    env_o("CODEX_HOME"),
                    Role::AgentRoot,
                    exists(),
                ),
                location(
                    ext(&seam.codex_sqlite),
                    env_o("CODEX_SQLITE_HOME"),
                    Role::SqliteDir,
                    exists(),
                ),
            ],
        ),
        (
            "grok",
            vec![
                location(
                    ext(&seam.grok_home),
                    env_o("GROK_HOME"),
                    Role::AgentRoot,
                    exists(),
                ),
                location(in_home(".grok"), Origin::Default, Role::AgentRoot, exists()),
            ],
        ),
        (
            "copilot-cli",
            vec![
                location(
                    ext(&seam.copilot_home),
                    env_o("COPILOT_HOME"),
                    Role::AgentRoot,
                    exists(),
                ),
                location(
                    in_home(".copilot"),
                    Origin::Default,
                    Role::AgentRoot,
                    exists(),
                ),
            ],
        ),
        (
            "aider",
            vec![
                location(
                    ext(&seam.aider_log),
                    env_o("AIDER_ANALYTICS_LOG"),
                    Role::AnalyticsFile,
                    exists(),
                ),
                location(
                    in_home(".aider/analytics.jsonl"),
                    Origin::Default,
                    Role::AnalyticsFile,
                    missing(),
                ),
                location(
                    in_home(".config/aider/analytics.jsonl"),
                    Origin::Default,
                    Role::AnalyticsFile,
                    missing(),
                ),
                location(
                    in_home(".aider.analytics.jsonl"),
                    Origin::Default,
                    Role::AnalyticsFile,
                    missing(),
                ),
            ],
        ),
        (
            "hermes",
            // The default `~/.hermes` is the same place as `HERMES_HOME` and listed once.
            vec![location(
                in_home(".hermes"),
                env_o("HERMES_HOME"),
                Role::AgentRoot,
                exists(),
            )],
        ),
        (
            "t3-code",
            vec![
                location(
                    ext(&seam.t3_userdata()),
                    env_o("T3CODE_HOME"),
                    Role::DataRoot,
                    exists(),
                ),
                location(
                    in_home(".t3/userdata"),
                    Origin::Default,
                    Role::DataRoot,
                    missing(),
                ),
            ],
        ),
    ]);
    for id in CORE_SET {
        assert_eq!(
            discovery(&warm, id).locations,
            expected_locations[id],
            "{id}"
        );
    }

    // Windows conventions on the same home (simulated, native paths): Hermes lists its
    // platform folder `%LOCALAPPDATA%\hermes` before `~/.hermes`.
    let windows = seam.plain_env().with_os(HostOs::Windows);
    let hermes = AdapterRegistry::all();
    let hermes = hermes
        .adapters()
        .iter()
        .find(|a| a.id() == "hermes")
        .unwrap();
    assert_eq!(
        AdapterRegistry::location_reports(hermes.as_ref(), &windows),
        vec![
            location(
                in_home("AppData/Local/hermes"),
                Origin::PlatformDefault,
                Role::AgentRoot,
                missing(),
            ),
            location(
                in_home(".hermes"),
                Origin::Default,
                Role::AgentRoot,
                exists()
            ),
        ]
    );
}

/// Cold and warm runs are identical; warnings render the home as `~` and external roots as
/// origin labels; no canary reaches any channel (snapshot, warnings, doctor, CLI JSON, cache).
#[cfg(unix)]
#[test]
fn seam_cold_and_warm_agree_and_every_channel_is_clean() {
    let seam = build();
    let env = seam.env();
    let (cold, warm) = cold_warm(&seam, &env);
    assert_eq!(cold.fingerprint, warm.fingerprint);
    assert_eq!(
        sessions_json(&cold, &seam.home),
        sessions_json(&warm, &seam.home)
    );
    assert_eq!(cold.warnings, warm.warnings);
    assert_eq!(discovery_view(&cold), discovery_view(&warm));
    assert_eq!(cold.discovery_revision, warm.discovery_revision);

    // Exactly the two deliberate unknown-format warnings, redacted at the output boundary.
    let mut warnings = warm.warnings.clone();
    warnings.sort();
    let mut expected = vec![
        CODEX_UNKNOWN_WARNING.to_string(),
        HERMES_UNKNOWN_WARNING.to_string(),
    ];
    expected.sort();
    assert_eq!(warnings, expected);
    let tmp = seam.dir.path().to_string_lossy().into_owned();
    let home = seam.home.to_string_lossy().into_owned();
    for w in &warm.warnings {
        assert!(!w.contains(&tmp), "{w}");
    }
    for d in &warm.adapters {
        if let Some(detail) = &d.detail {
            assert!(!detail.contains(&tmp), "{}: {detail}", d.id);
        }
    }

    // The test kit: cold + warm over a persistent cache in another data directory.
    let data = seam.data_dir("data-channels");
    let (kit_warm, channels) = collect_channels(&env, NOW, &data);
    assert_eq!(kit_warm.fingerprint, warm.fingerprint);
    assert!(channels.cache_rows > 0, "positive control: cache persisted");
    assert!(
        channels
            .warnings
            .contains("~/.hermes/profiles/legacy/state.db")
            && channels
                .warnings
                .contains("<outside home: CODEX_SQLITE_HOME>"),
        "positive control: {}",
        channels.warnings
    );
    // Positive control: the needle is a real path form (the local snapshot keeps raw paths).
    assert!(channels.snapshot.contains(&tmp));
    assert_absent(&channels.shareable(), &[tmp.as_str(), home.as_str()]);
    let mut canaries: Vec<String> = vec![CANARY_PREFIX.to_string()];
    canaries.extend(hermes_support::all_canaries());
    let canaries: Vec<&str> = canaries.iter().map(String::as_str).collect();
    assert_absent(&channels.named(), &canaries);
}

/// The T3 thread wraps a Codex session (from `CODEX_HOME`) and a Claude session (from
/// `CLAUDE_CONFIG_DIR`); both links resolve in both directions.
#[cfg(unix)]
#[test]
fn seam_t3_wraps_links_resolve_to_codex_and_claude_sessions() {
    let seam = build();
    let (_, warm) = cold_warm(&seam, &seam.env());
    let link = |kind: &str, target: &str| ResolvedLink {
        kind: kind.into(),
        target_id: target.into(),
    };
    let index = link_index(&warm.sessions);
    assert_eq!(
        index,
        BTreeMap::from([
            (
                "claude-code:default:cl-env".to_string(),
                vec![link("wrapped_by", T3_WRAP)]
            ),
            (
                "codex:default:cx-env".to_string(),
                vec![link("wrapped_by", T3_WRAP)]
            ),
            (
                T3_WRAP.to_string(),
                vec![
                    link("wraps", "claude-code:default:cl-env"),
                    link("wraps", "codex:default:cx-env"),
                ]
            ),
        ])
    );
    assert!(Path::new(&session(&warm, "codex:default:cx-env").path).starts_with(&seam.codex_home));
    assert!(
        Path::new(&session(&warm, "claude-code:default:cl-env").path).starts_with(&seam.claude_cfg)
    );
    assert_eq!(
        session(&warm, "codex:default:cx-env").model.as_deref(),
        Some("gpt-from-sqlite-home"),
        "CODEX_SQLITE_HOME pairs with CODEX_HOME"
    );
}

/// Public IDs and paths of default-location sessions do not change when variables add
/// further locations.
#[cfg(unix)]
#[test]
fn seam_default_location_ids_are_stable() {
    let seam = build();
    let plain =
        AdapterRegistry::all().collect_snapshot_with_env(&seam.plain_env(), Some(NOW), None);
    let mut expected = DEFAULT_IDS.to_vec();
    expected.sort_unstable();
    assert_eq!(ids(&plain), expected);
    for id in CORE_SET {
        for l in &discovery(&plain, id).locations {
            assert_eq!(l.origin, Origin::Default, "{id}: {l:?}");
        }
    }
    assert_eq!(plain.warnings, vec![HERMES_UNKNOWN_WARNING.to_string()]);

    let (_, full) = cold_warm(&seam, &seam.env());
    for p in &plain.sessions {
        let f = session(&full, &p.id);
        assert_eq!(f.parent_id, p.parent_id, "{}", p.id);
        if p.id.ends_with(":cl-shared") || p.id.ends_with(":cx-shared") {
            // A newer copy in a variable location wins; the public ID stays the same.
            assert_ne!(f.path, p.path, "{}", p.id);
            continue;
        }
        assert_eq!(f.path, p.path, "{}", p.id);
        assert_eq!(
            (f.input_tokens, f.output_tokens, f.total_tokens_reported),
            (p.input_tokens, p.output_tokens, p.total_tokens_reported),
            "{}",
            p.id
        );
    }
}

/// One persistent cache across environment changes (a variable location is added, then
/// removed again): every run equals a cold run of its own environment; nothing from a removed
/// location survives in the cache output.
#[cfg(unix)]
#[test]
fn seam_cache_follows_added_and_removed_locations() {
    let seam = build();
    let registry = AdapterRegistry::all();
    let cold_plain = registry.collect_snapshot_with_env(&seam.plain_env(), Some(NOW), None);
    let cold_full = registry.collect_snapshot_with_env(&seam.env(), Some(NOW), None);
    let cache_path = seam.data_dir("data-env-switch").join("cache.db");
    for (step, env, cold) in [
        ("plain", seam.plain_env(), &cold_plain),
        ("variables added", seam.env(), &cold_full),
        ("variables removed", seam.plain_env(), &cold_plain),
        ("variables added again", seam.env(), &cold_full),
    ] {
        let cache = MetadataCache::open(Some(&cache_path));
        let snap = registry.collect_snapshot_with_env(&env, Some(NOW), Some(&cache));
        assert_eq!(snap.fingerprint, cold.fingerprint, "{step}");
        assert_eq!(
            sessions_json(&snap, &seam.home),
            sessions_json(cold, &seam.home),
            "{step}"
        );
        assert_eq!(snap.warnings, cold.warnings, "{step}");
        assert_eq!(discovery_view(&snap), discovery_view(cold), "{step}");
    }
}

/// `CLAUDE_CONFIG_DIR` naming the default `~/.claude` (lexically or through a link) is read
/// once: no second location, no second store, nothing counted twice.
#[cfg(unix)]
#[test]
fn seam_claude_config_dir_aliasing_the_default_is_read_once() {
    let seam = build();
    let alias = seam.dir.path().join("claude-alias");
    std::os::unix::fs::symlink(seam.home.join(".claude"), &alias).unwrap();
    for value in [seam.home.join(".claude"), alias] {
        let env = seam.env().with_var("CLAUDE_CONFIG_DIR", value.as_os_str());
        let snap = AdapterRegistry::all().collect_snapshot_with_env(&env, Some(NOW), None);
        let claude: Vec<&str> = ids(&snap)
            .into_iter()
            .filter(|id| adapter_of(id) == "claude-code")
            .collect();
        assert_eq!(
            claude,
            vec![
                "claude-code:default:cl-default",
                "claude-code:default:cl-shared"
            ],
            "{value:?}"
        );
        let d = discovery(&snap, "claude-code");
        assert_eq!(d.session_count, 2, "{value:?}");
        assert_eq!(
            d.locations,
            vec![location(
                in_home(".claude"),
                Origin::Default,
                Role::AgentRoot,
                LocationStatus::Exists
            )],
            "{value:?}"
        );
        assert_eq!(d.stores.len(), 2, "{value:?}: {:?}", d.stores);
        assert!(d.stores.iter().all(|s| s.origin == Origin::Default));
        let shared = session(&snap, "claude-code:default:cl-shared");
        assert_eq!(
            Path::new(&shared.path),
            seam.home
                .join(".claude/projects/-synthetic-seam/cl-shared.jsonl")
        );
        assert_eq!(shared.input_tokens, Some(1));
        // Every other adapter is unaffected; the T3 link to the absent Claude session drops.
        assert_eq!(snap.sessions.len(), 22, "{value:?}");
        assert_eq!(
            link_index(&snap.sessions)[T3_WRAP],
            vec![ResolvedLink {
                kind: "wraps".into(),
                target_id: "codex:default:cx-env".into()
            }]
        );
    }
}

/// Watch targets of all variable locations are registered; the home and its ancestors never.
#[cfg(unix)]
#[test]
fn seam_watch_targets_cover_every_location() {
    let seam = build();
    let env = seam.env();
    let registry = AdapterRegistry::all();
    let home = &seam.home;
    let recursive: BTreeSet<PathBuf> = registry.watch_roots(&env).into_iter().collect();
    let expected: BTreeSet<PathBuf> = [
        home.join(".claude/projects"),
        home.join(".claude/sessions"),
        seam.claude_cfg.join("projects"),
        home.join(".codex/sessions"),
        home.join(".codex/archived_sessions"),
        seam.codex_home.join("sessions"),
        seam.grok_home.join("sessions"),
        home.join(".grok/sessions"),
        seam.copilot_home.join("session-state"),
        home.join(".copilot/session-state"),
    ]
    .into_iter()
    .collect();
    assert_eq!(recursive, expected);
    let flat: BTreeSet<PathBuf> = registry
        .watch_dirs_non_recursive(&env)
        .into_iter()
        .collect();
    let expected_flat: BTreeSet<PathBuf> = [
        home.join(".codex"),
        seam.codex_home.clone(),
        seam.codex_sqlite.clone(),
        home.join(".hermes"),
        home.join(".hermes/profiles"),
        home.join(".hermes/profiles/legacy"),
        home.join(".hermes/profiles/ops"),
        seam.t3_userdata(),
        seam.aider_log.clone(),
    ]
    .into_iter()
    .collect();
    assert_eq!(flat, expected_flat);
    for target in recursive.iter().chain(&flat) {
        assert!(
            !home.starts_with(target),
            "{target:?} is the home or an ancestor"
        );
    }
    // Every candidate is protected (never a data or export directory).
    let protected = registry.protected_roots(&env);
    for (_, c) in registry.location_candidates(&env) {
        assert!(protected.contains(&c.path), "{:?}", c.path);
    }
}

// ---------------------------------------------------------------------------------------------
// Candidate lists per platform (pure, explicit HostOs)
// ---------------------------------------------------------------------------------------------

/// Every core-set variable set to a valid value under `os`; the registry's candidates of all
/// core-set adapters must match exactly (paths, origins, roles, priority order). Pure: no file
/// system access, no path from this host.
fn assert_core_set_candidates(os: HostOs) {
    let home = Path::new("/seam-synthetic-home");
    let (base, sep) = match os {
        HostOs::Linux => ("/srv/seam", "/"),
        HostOs::Macos => ("/Volumes/seam", "/"),
        HostOs::Windows => (r"D:\seam", r"\"),
    };
    let v = |name: &str| format!("{base}{sep}{name}");
    let env = ScanEnv::isolated(home)
        .with_os(os)
        .with_var("CLAUDE_CONFIG_DIR", v("claude"))
        .with_var("CODEX_HOME", v("codex"))
        .with_var("CODEX_SQLITE_HOME", v("codex-sqlite"))
        .with_var("GROK_HOME", v("grok"))
        .with_var("COPILOT_HOME", v("copilot"))
        .with_var("AIDER_ANALYTICS_LOG", v("aider.jsonl"))
        .with_var("HERMES_HOME", v("hermes"))
        .with_var("T3CODE_HOME", v("t3"));
    assert!(
        env.ignored_vars().is_empty(),
        "{os:?}: {:?}",
        env.ignored_vars()
    );

    let p = |s: String| PathBuf::from(s);
    let e = Origin::env;
    let d = Origin::Default;
    let mut expected: Vec<(&str, PathBuf, Origin, Role)> = Vec::new();
    // Registry order: Hermes, Codex, Claude Code, Grok, T3 Code, …, Aider, Copilot CLI.
    expected.push(("hermes", p(v("hermes")), e("HERMES_HOME"), Role::AgentRoot));
    if os == HostOs::Windows {
        // `%LOCALAPPDATA%\hermes` (`ScanEnv::data_local_dir`), before `~/.hermes`.
        expected.push((
            "hermes",
            home.join("AppData").join("Local").join("hermes"),
            Origin::PlatformDefault,
            Role::AgentRoot,
        ));
    }
    expected.extend([
        ("hermes", home.join(".hermes"), d.clone(), Role::AgentRoot),
        ("codex", home.join(".codex"), d.clone(), Role::AgentRoot),
        ("codex", p(v("codex")), e("CODEX_HOME"), Role::AgentRoot),
        (
            "codex",
            p(v("codex-sqlite")),
            e("CODEX_SQLITE_HOME"),
            Role::SqliteDir,
        ),
        (
            "claude-code",
            home.join(".claude"),
            d.clone(),
            Role::AgentRoot,
        ),
        (
            "claude-code",
            p(v("claude")),
            e("CLAUDE_CONFIG_DIR"),
            Role::AgentRoot,
        ),
        ("grok", p(v("grok")), e("GROK_HOME"), Role::AgentRoot),
        ("grok", home.join(".grok"), d.clone(), Role::AgentRoot),
        (
            "t3-code",
            p(v("t3")).join("userdata"),
            e("T3CODE_HOME"),
            Role::DataRoot,
        ),
        (
            "t3-code",
            home.join(".t3").join("userdata"),
            d.clone(),
            Role::DataRoot,
        ),
        (
            "aider",
            p(v("aider.jsonl")),
            e("AIDER_ANALYTICS_LOG"),
            Role::AnalyticsFile,
        ),
        (
            "aider",
            home.join(".aider").join("analytics.jsonl"),
            d.clone(),
            Role::AnalyticsFile,
        ),
        (
            "aider",
            home.join(".config").join("aider").join("analytics.jsonl"),
            d.clone(),
            Role::AnalyticsFile,
        ),
        (
            "aider",
            home.join(".aider.analytics.jsonl"),
            d.clone(),
            Role::AnalyticsFile,
        ),
        (
            "copilot-cli",
            p(v("copilot")),
            e("COPILOT_HOME"),
            Role::AgentRoot,
        ),
        ("copilot-cli", home.join(".copilot"), d, Role::AgentRoot),
    ]);
    let actual: Vec<(&str, PathBuf, Origin, Role)> = AdapterRegistry::all()
        .location_candidates(&env)
        .into_iter()
        .filter(|(id, _)| CORE_SET.contains(id))
        .map(|(id, c)| (id, c.path, c.origin, c.role))
        .collect();
    assert_eq!(actual, expected, "{os:?}");
}

#[test]
fn seam_core_set_candidates_linux() {
    assert_core_set_candidates(HostOs::Linux);
}

#[test]
fn seam_core_set_candidates_macos() {
    assert_core_set_candidates(HostOs::Macos);
}

#[test]
fn seam_core_set_candidates_windows() {
    assert_core_set_candidates(HostOs::Windows);
}
