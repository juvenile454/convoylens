//! Seam test for the extended-set adapters.
//!
//! All extended-set adapters (OpenCode, Gemini CLI, Antigravity, Cursor, Cline, Roo Code) with all
//! new formats and environment overrides in ONE shared SYNTHETIC home, plus one core-set adapter
//! (Codex) for coexistence across both sets, collected through the real `AdapterRegistry::all()`
//! cold and warm with a persistent cache in a separate data directory. Every fixture is
//! SYNTHETIC (temporary directories, invented IDs, counters and canaries); nothing here is
//! live output.
//!
//! End-to-end tests comparing exact path strings are `#[cfg(target_os = "linux")]`;
//! Windows and macOS conventions are pure candidate tests with an explicit `HostOs`; no test
//! touches a network path.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

mod antigravity_support;
mod common;
mod cursor_support;
#[path = "seam_core_set_support/mod.rs"]
mod seam_core_set_support;
mod seam_extended_set_support;

use common::kit::{assert_absent, collect_channels, sessions_json};
use common::{cline_v4, layout};
use convoylens_adapters::locations::HostOs;
use convoylens_adapters::{AdapterRegistry, MetadataCache, Origin, Role, ScanEnv};
use convoylens_core::model::{AdapterDiscovery, CollectionSnapshot, Session};
use convoylens_core::sources::{LocationReport, LocationStatus, PathRef, StoreReport, StoreStatus};
use seam_extended_set_support::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Adapter IDs of the extended set.
const EXTENDED_SET: [&str; 6] = [
    "opencode",
    "gemini-cli",
    "antigravity",
    "cursor",
    "cline",
    "roo-code",
];

/// Build the shared SYNTHETIC seam home.
fn build() -> SeamHome {
    let seam = SeamHome::new();
    let home = &seam.home;
    let plain = seam.plain_env();

    // OpenCode: default data root with a v1 `opencode.db` and a v2 channel database,
    // `XDG_DATA_HOME` with a v2 `opencode.db` (`oc-shared` also exists as an older-looking
    // v2 row: v2 beats v1 across stores), and an absolute `OPENCODE_DB` file.
    let oc_default = layout::opencode_data_dir(&plain);
    oc_v1_db(
        &oc_default.join("opencode.db"),
        &[
            oc("oc-v1", 900.0, Some((800, 200, 0, 400, 0, 0.11))),
            oc("oc-shared", 2000.0, Some((10, 1, 0, 0, 0, 0.01))),
        ],
    );
    let mut child = oc("oc-v2-child", 450.0, Some((40, 4, 0, 0, 0, 0.01)));
    child.parent = Some("oc-v2");
    oc_v2_db(
        &oc_default.join("opencode-local.db"),
        &[
            oc("oc-v2", 500.0, Some((300, 100, 20, 900, 50, 0.2))),
            child,
        ],
    );
    write(&oc_default.join("auth.json"), CANARY_OC_AUTH);
    oc_v2_db(
        &seam.xdg_opencode().join("opencode.db"),
        &[
            oc("oc-xdg", 700.0, Some((100, 10, 0, 0, 0, 0.0))),
            oc("oc-shared", 3000.0, Some((5000, 500, 0, 0, 0, 0.5))),
        ],
    );
    oc_v2_db(
        &seam.opencode_db,
        &[oc("oc-ext", 600.0, Some((70, 7, 0, 0, 0, 0.07)))],
    );

    // Gemini CLI: default `~/.gemini/tmp` with a JSONL main session, its sub-agent and a
    // legacy JSON session; `GEMINI_CLI_HOME` with one JSONL session.
    let chats = gemini_chats(&layout::gemini_tmp_dir(&plain), "proj");
    jsonl_lines(
        &chats.join("session-2026-12-10T10-00-gm-main.jsonl"),
        &[
            gemini_header("gm-main", "main", 1000.0, 900.0),
            gemini_user("u1", 950.0),
            gemini_reply(
                "g1",
                900.0,
                "gemini-seam-pro",
                [1000, 200, 600, 50, 30, 1280],
            ),
        ],
    );
    jsonl_lines(
        &chats.join("gm-main").join("agent-sub.jsonl"),
        &[
            gemini_header("agent-sub", "subagent", 890.0, 880.0),
            gemini_reply("s1", 880.0, "gemini-seam-flash", [100, 10, 0, 0, 0, 110]),
        ],
    );
    write(
        &chats.join("session-2026-12-10T09-00-gm-json.json"),
        gemini_legacy_json("gm-json", 1500.0, [400, 40, 100, 0, 0, 440]),
    );
    gemini_forbidden_files(&layout::gemini_dir(&plain));
    jsonl_lines(
        &gemini_chats(&seam.gemini_env_tmp(), "p2").join("session-2026-12-10T11-00-gm-env.jsonl"),
        &[
            gemini_header("gm-env", "main", 600.0, 500.0),
            gemini_reply("g1", 500.0, "gemini-seam-pro", [500, 50, 0, 0, 0, 550]),
        ],
    );

    // Antigravity: app base and CLI base. The CLI base carries a copy of the app row
    // (`app_data_dir` of another base) and a brain transcript of it with huge counters: the
    // app base owns the conversation (database + brain), nothing from the copy is summed.
    {
        use antigravity_support::{
            CANARY_APP_DATA_DIR, Row, app_base, cli_base, step, write_conversation_db,
            write_forbidden_files, write_summaries, write_transcript,
        };
        let app = app_base(home);
        write_summaries(&app, &[Row::new("agy-app", "Synthetic: app", 300.0)]);
        write_conversation_db(&app, "agy-app", &["gemini-seam-app"]);
        write_transcript(&app, "agy-app", &[step(1, 1000, 400, 100, 280.0)]);
        write_forbidden_files(&app, "agy-app");
        let cli = cli_base(home);
        write_summaries(
            &cli,
            &[
                Row::new("agy-cli", "Synthetic: cli", 200.0),
                Row::new("agy-app", "Synthetic: copy", 250.0)
                    .steps(99)
                    .app_data_dir(CANARY_APP_DATA_DIR),
            ],
        );
        write_conversation_db(&cli, "agy-cli", &["gemini-seam-cli"]);
        write_transcript(&cli, "agy-cli", &[step(1, 2000, 0, 200, 190.0)]);
        write_transcript(&cli, "agy-app", &[step(1, 900_000, 0, 90_000, 240.0)]);
        write_forbidden_files(&cli, "agy-cli");
    }

    // Cursor: gen 0 workspace (`cur-g0`, `cur-both`) and the gen-3 global database
    // (`cur-g3`, `cur-both`): the gen-3 row wins although the gen-0 copy is newer.
    {
        use cursor_support::{
            Gen3Row, add_conversation_table, add_secret_items, create_header_table,
            create_item_table, gen0_entry, global_db, header_value, insert_gen3, open_db,
            write_workspace, ws_with_path,
        };
        let user = layout::cursor_user_dir(&plain);
        let conn = open_db(&global_db(&user));
        create_item_table(&conn);
        create_header_table(&conn);
        add_secret_items(&conn);
        add_conversation_table(&conn, "cur-g3");
        for (id, name, age) in [
            ("cur-g3", "Synthetic: Cursor 3", 400.0),
            ("cur-both", "Synthetic: Cursor 3 copy", 1000.0),
        ] {
            insert_gen3(
                &conn,
                &Gen3Row {
                    id,
                    workspace_id: None,
                    created_ms: Some(ms(age + 600.0)),
                    updated_ms: Some(ms(age)),
                    archived: false,
                    subagent: false,
                    value: header_value(
                        id,
                        Some(name),
                        ms(age),
                        ws_with_path("ws-g3", "/synthetic/cursor-g3"),
                    ),
                },
            );
        }
        drop(conn);
        write_workspace(
            &user,
            "ws-1",
            Some("file:///synthetic/cursor-ws"),
            Some(json!({"allComposers": [
                gen0_entry("cur-g0", "Synthetic: Cursor 0", ms(600.0)),
                gen0_entry("cur-both", "Synthetic: Cursor 0 copy", ms(300.0)),
            ]})),
        );
        // `XDG_CONFIG_HOME` (Linux): one more gen-0 workspace in `$XDG_CONFIG_HOME/Cursor/User`.
        write_workspace(
            &seam.xdg_config.join("Cursor").join("User"),
            "ws-xdg",
            Some("file:///synthetic/cursor-xdg"),
            Some(json!({"allComposers": [
                gen0_entry("cur-xdg", "Synthetic: Cursor XDG", ms(550.0)),
            ]})),
        );
    }

    // Cline classic (VS Code `globalStorage`), Roo Code, the Cline v4 default data folder
    // (`common::cline_v4`) and one more v4 session under `CLINE_DIR`.
    cline_v4::write_task(
        &layout::cline_tasks_dir(&plain),
        "cl-classic",
        NOW - 800.0,
        cline_v4::std_payload(),
    );
    cline_v4::write_task(
        &layout::roo_tasks_dir(&plain),
        "roo-1",
        NOW - 700.0,
        cline_v4::std_payload(),
    );
    // Roo Code task in `$XDG_CONFIG_HOME/Code/User` (Linux, additive to `~/.config`).
    cline_v4::write_task(
        &seam
            .xdg_config
            .join("Code/User/globalStorage")
            .join(layout::ROO_EXTENSION_ID)
            .join("tasks"),
        "roo-xdg",
        NOW - 750.0,
        cline_v4::std_payload(),
    );
    cline_v4::create_synthetic_cline_v4_home(&plain, NOW);
    cline_v4::write_messages(
        &seam.cline_env_data().join("sessions"),
        "v4-env",
        "v4-env",
        &cline_v4::messages_file(
            "v4-env",
            "lead",
            1,
            &[
                cline_v4::user("u1"),
                cline_v4::assistant(
                    "a1",
                    NOW - 650.0,
                    "claude-sonnet-4-6",
                    Some(json!({"inputTokens": 600, "outputTokens": 60,
                                "cacheReadTokens": 200, "cacheWriteTokens": 0, "cost": 0.006})),
                ),
            ],
        ),
    );

    // Codex (core set): default `~/.codex` and `CODEX_HOME`.
    {
        use seam_core_set_support::{CodexUsage, codex_rollout};
        let u = |input, cached, output, reasoning| CodexUsage {
            input,
            cached,
            output,
            reasoning,
        };
        write(
            &home.join(".codex/sessions/2026/12/10/rollout-2026-12-10T10-00-00-cx-w2.jsonl"),
            codex_rollout(
                "cx-w2",
                NOW - 1200.0,
                Some("gpt-seam"),
                u(1000, 400, 200, 50),
            ),
        );
        write(
            &seam
                .codex_home
                .join("sessions/2026/12/10/rollout-2026-12-10T11-00-00-cx-env.jsonl"),
            codex_rollout("cx-env", NOW - 650.0, None, u(800, 300, 80, 20)),
        );
        write(
            &home.join(".codex/auth.json"),
            format!(
                "{{\"token\":\"{}\"}}",
                seam_core_set_support::CANARY_CODEX_AUTH
            ),
        );
    }

    // File mtimes pinned: only recorded timestamps decide recency.
    for root in seam.roots() {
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

/// Editor products (`nameShort`) in the Cline/Roo priority order.
const EDITOR_PRODUCTS: [&str; 7] = [
    "Code",
    "Cursor",
    "Windsurf",
    "VSCodium",
    "Code - Insiders",
    "Code - OSS",
    "VSCodium - Insiders",
];
/// Flatpak IDs and their `nameShort` (Linux only).
const EDITOR_FLATPAKS: [(&str, &str); 5] = [
    ("com.visualstudio.code", "Code"),
    ("com.visualstudio.code.insiders", "Code - Insiders"),
    ("com.visualstudio.code.oss", "Code - OSS"),
    ("com.vscodium.codium", "VSCodium"),
    ("com.vscodium.codium-insiders", "VSCodium - Insiders"),
];
/// Remote/server data folders (`.windsurf-server` is not scanned).
const EDITOR_SERVER_DIRS: [&str; 7] = [
    ".vscode-server",
    ".vscode-server-insiders",
    ".vscode-server-oss",
    ".vscodium-server",
    ".vscodium-server-insiders",
    ".vscode-remote",
    ".cursor-server",
];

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

/// Expected session IDs per adapter with every seam variable set.
fn expected_ids() -> BTreeMap<&'static str, Vec<&'static str>> {
    BTreeMap::from([
        (
            "antigravity",
            vec!["antigravity:cli:agy-cli", "antigravity:default:agy-app"],
        ),
        (
            "cline",
            vec![
                "cline:default:cl-classic",
                "cline:default:legacy-1",
                "cline:default:v4-db-only",
                "cline:default:v4-env",
                "cline:default:v4-root",
                "cline:default:v4-root__agent7",
            ],
        ),
        ("codex", vec!["codex:default:cx-env", "codex:default:cx-w2"]),
        (
            "cursor",
            vec![
                "cursor:default:cur-both",
                "cursor:default:cur-g0",
                "cursor:default:cur-g3",
                "cursor:default:cur-xdg",
            ],
        ),
        (
            "gemini-cli",
            vec![
                "gemini-cli:default:agent-sub",
                "gemini-cli:default:gm-env",
                "gemini-cli:default:gm-json",
                "gemini-cli:default:gm-main",
            ],
        ),
        (
            "opencode",
            vec![
                "opencode:default:oc-ext",
                "opencode:default:oc-shared",
                "opencode:default:oc-v1",
                "opencode:default:oc-v2",
                "opencode:default:oc-v2-child",
                "opencode:default:oc-xdg",
            ],
        ),
        (
            "roo-code",
            vec!["roo-code:default:roo-1", "roo-code:default:roo-xdg"],
        ),
    ])
}

/// Session IDs found at default locations only (no variable set). These public IDs must stay
/// the same when variables add further locations.
const DEFAULT_IDS: [&str; 19] = [
    "antigravity:cli:agy-cli",
    "antigravity:default:agy-app",
    "cline:default:cl-classic",
    "cline:default:legacy-1",
    "cline:default:v4-db-only",
    "cline:default:v4-root",
    "cline:default:v4-root__agent7",
    "codex:default:cx-w2",
    "cursor:default:cur-both",
    "cursor:default:cur-g0",
    "cursor:default:cur-g3",
    "gemini-cli:default:agent-sub",
    "gemini-cli:default:gm-json",
    "gemini-cli:default:gm-main",
    "opencode:default:oc-shared",
    "opencode:default:oc-v1",
    "opencode:default:oc-v2",
    "opencode:default:oc-v2-child",
    "roo-code:default:roo-1",
];

/// Every canary of the seam home (seam-owned prefixes plus the canaries of the per-adapter fixtures).
fn all_canaries() -> Vec<String> {
    let mut v: Vec<String> = vec![
        CANARY_PREFIX.to_string(),
        seam_core_set_support::CANARY_PREFIX.to_string(),
        antigravity_support::CANARY_PREFIX.to_string(),
        cline_v4::CANARY_PREFIX.to_string(),
    ];
    v.extend(cursor_support::all_canaries().into_iter().map(String::from));
    v
}

// ---------------------------------------------------------------------------------------------
// End-to-end over the shared home (Linux: exact path strings and the Linux editor layout)
// ---------------------------------------------------------------------------------------------

/// Every extended-set adapter (and Codex) is detected with its exact session IDs; IDs are unique and
/// nothing found through two locations, generations or formats is counted twice.
#[cfg(target_os = "linux")]
#[test]
fn seam_extended_set_detects_every_adapter_with_exact_ids_and_unique_rows() {
    let seam = build();
    let (_, warm) = cold_warm(&seam, &seam.env());

    let mut by_adapter: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for id in ids(&warm) {
        by_adapter.entry(adapter_of(id)).or_default().push(id);
    }
    assert_eq!(by_adapter, expected_ids());

    for id in EXTENDED_SET.iter().chain(&["codex"]) {
        let d = discovery(&warm, id);
        assert!(d.detected, "{id}: {d:?}");
        assert_eq!(
            d.session_count,
            expected_ids()[id].len(),
            "{id}: exactly one row per session"
        );
    }
    for d in warm
        .adapters
        .iter()
        .filter(|a| !EXTENDED_SET.contains(&a.id.as_str()) && a.id != "codex")
    {
        assert!(!d.detected, "{}: nothing of it in the seam home", d.id);
        assert_eq!(d.session_count, 0, "{}", d.id);
        assert!(d.stores.is_empty(), "{}: {:?}", d.id, d.stores);
    }

    let unique: BTreeSet<&str> = warm.sessions.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(unique.len(), warm.sessions.len());
    assert_eq!(warm.sessions.len(), 26);
    let reported: usize = warm.adapters.iter().map(|a| a.session_count).sum();
    assert_eq!(reported, warm.sessions.len());

    // The same OpenCode ID in a v1 store (default, newer) and a v2 store (`XDG_DATA_HOME`,
    // older): the v2 row wins, nothing is summed.
    let oc = session(&warm, "opencode:default:oc-shared");
    assert_eq!(Path::new(&oc.path), seam.xdg_opencode().join("opencode.db"));
    assert_eq!((oc.input_tokens, oc.output_tokens), (Some(5000), Some(500)));
    // The same Cursor composer in gen 0 (newer) and gen 3: the gen-3 row wins.
    let cur = session(&warm, "cursor:default:cur-both");
    assert_eq!(
        Path::new(&cur.path),
        layout::cursor_user_dir(&seam.plain_env())
            .join("globalStorage")
            .join("state.vscdb")
    );
    // The Antigravity conversation copied into the CLI base belongs to the app base: one
    // session, counters from the owner's brain only (the copy's 900 000 are ignored).
    let agy = session(&warm, "antigravity:default:agy-app");
    assert_eq!(
        (agy.input_tokens, agy.output_tokens),
        (Some(1400), Some(100))
    );
    assert!(
        Path::new(&agy.path).starts_with(seam.home.join(".gemini/antigravity/")),
        "{}",
        agy.path
    );
    // Variable locations are read: OPENCODE_DB, GEMINI_CLI_HOME, CLINE_DIR, CODEX_HOME,
    // XDG_CONFIG_HOME (Cursor and Roo Code).
    for (id, root) in [
        ("opencode:default:oc-ext", seam.opencode_db.clone()),
        ("gemini-cli:default:gm-env", seam.gemini_home.clone()),
        ("cline:default:v4-env", seam.cline_dir.clone()),
        ("codex:default:cx-env", seam.codex_home.clone()),
        ("cursor:default:cur-xdg", seam.xdg_config.clone()),
        ("roo-code:default:roo-xdg", seam.xdg_config.clone()),
    ] {
        assert!(
            Path::new(&session(&warm, id).path).starts_with(&root),
            "{id}: {}",
            session(&warm, id).path
        );
    }
}

/// Token totals follow AGENTS.md: missing values are `None` (never 0), input includes cache
/// read/write, reasoning is not added again, parents never include their children.
#[cfg(target_os = "linux")]
#[test]
fn seam_extended_set_token_accounting_follows_agents_md() {
    let seam = build();
    let (_, warm) = cold_warm(&seam, &seam.env());
    type Row = (
        Option<u64>,
        Option<u64>,
        Option<u64>,
        Option<u64>,
        Option<u64>,
    );
    // (input, output, cache read, cache write, reasoning)
    let n = None;
    let s = Some;
    let expected: BTreeMap<&str, Row> = BTreeMap::from([
        // OpenCode v1: input 800 + cache read 400 (unchanged v1 rule).
        ("opencode:default:oc-v1", (s(1200), s(200), s(400), s(0), n)),
        // OpenCode v2: input 300 + cache 900 + 50, output 100 + reasoning 20.
        (
            "opencode:default:oc-v2",
            (s(1250), s(120), s(900), s(50), s(20)),
        ),
        // The child is its own session; the parent above does not include its 40/4.
        ("opencode:default:oc-v2-child", (s(40), s(4), s(0), s(0), n)),
        ("opencode:default:oc-xdg", (s(100), s(10), s(0), s(0), n)),
        (
            "opencode:default:oc-shared",
            (s(5000), s(500), s(0), s(0), n),
        ),
        ("opencode:default:oc-ext", (s(70), s(7), s(0), s(0), n)),
        // Gemini: input 1000 + tool 30, output 200 + thoughts 50; no cache write.
        (
            "gemini-cli:default:gm-main",
            (s(1030), s(250), s(600), n, s(50)),
        ),
        ("gemini-cli:default:agent-sub", (s(100), s(10), s(0), n, n)),
        ("gemini-cli:default:gm-json", (s(400), s(40), s(100), n, n)),
        ("gemini-cli:default:gm-env", (s(500), s(50), s(0), n, n)),
        // Antigravity: direct input + cache read (owner base only).
        (
            "antigravity:default:agy-app",
            (s(1400), s(100), s(400), n, n),
        ),
        ("antigravity:cli:agy-cli", (s(2000), s(200), s(0), n, n)),
        // Cursor: tokens are unknown (None), never 0.
        ("cursor:default:cur-g0", (n, n, n, n, n)),
        ("cursor:default:cur-g3", (n, n, n, n, n)),
        ("cursor:default:cur-both", (n, n, n, n, n)),
        ("cursor:default:cur-xdg", (n, n, n, n, n)),
        // Cline classic: tokensIn 1500 + cacheReads 1000 + cacheWrites 200.
        (
            "cline:default:cl-classic",
            (s(2700), s(350), s(1000), s(200), n),
        ),
        (
            "cline:default:legacy-1",
            (s(2700), s(350), s(1000), s(200), n),
        ),
        // Cline v4: `inputTokens` include the cache, output + reasoningTokenCount.
        (
            "cline:default:v4-root",
            (s(3000), s(550), s(2100), s(100), s(50)),
        ),
        (
            "cline:default:v4-root__agent7",
            (s(400), s(40), s(100), s(0), n),
        ),
        ("cline:default:v4-db-only", (n, n, n, n, n)),
        ("cline:default:v4-env", (s(600), s(60), s(200), s(0), n)),
        // Roo Code: `tokensIn` already includes the cache.
        (
            "roo-code:default:roo-1",
            (s(1500), s(350), s(1000), s(200), n),
        ),
        (
            "roo-code:default:roo-xdg",
            (s(1500), s(350), s(1000), s(200), n),
        ),
        // Codex (core set): input includes cached input, output includes reasoning.
        ("codex:default:cx-w2", (s(1000), s(200), s(400), n, s(50))),
        ("codex:default:cx-env", (s(800), s(80), s(300), n, s(20))),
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
                ),
            )
        })
        .collect();
    assert_eq!(actual, expected);

    for s in &warm.sessions {
        assert_eq!(s.total_tokens_reported, None, "{}", s.id);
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

    // Children point at their parents; the parents above exclude them.
    for (child, parent) in [
        ("opencode:default:oc-v2-child", "opencode:default:oc-v2"),
        ("gemini-cli:default:agent-sub", "gemini-cli:default:gm-main"),
        ("cline:default:v4-root__agent7", "cline:default:v4-root"),
    ] {
        assert_eq!(
            session(&warm, child).parent_id.as_deref(),
            Some(parent),
            "{child}"
        );
    }
    assert_eq!(
        session(&warm, "opencode:default:oc-v2").own_total(),
        Some(1370)
    );
    assert_eq!(
        session(&warm, "gemini-cli:default:gm-main").own_total(),
        Some(1280)
    );
    assert_eq!(
        session(&warm, "cline:default:v4-root").own_total(),
        Some(3550)
    );
    // Recorded cost 0 is "not recorded" (OpenCode `DEFAULT 0`); other costs are kept.
    assert_eq!(session(&warm, "opencode:default:oc-xdg").cost_usd, None);
    assert_eq!(
        session(&warm, "opencode:default:oc-ext").cost_usd,
        Some(0.07)
    );
    for id in ["gemini-cli:default:gm-main", "antigravity:cli:agy-cli"] {
        assert_eq!(session(&warm, id).cost_usd, None, "{id}: no cost field");
    }
}

/// Each store has exactly one report with the expected status; locations list their origins.
#[cfg(target_os = "linux")]
#[test]
fn seam_extended_set_store_reports_and_locations_are_exact() {
    let seam = build();
    let (_, warm) = cold_warm(&seam, &seam.env());
    let env_o = Origin::env;
    let d = || Origin::Default;
    let oc_v1 = recognized("OpenCode SQLite v1 (session table)");
    let oc_v2 = recognized("OpenCode SQLite v2 (session_v2 table)");
    let gemini = recognized("gemini-cli chat json/jsonl");
    let tasks = recognized("extension tasks (ui_messages.json)");
    let v4 = recognized("Cline v4 sessions (messages.json v1)");
    let rollouts = recognized("Codex rollout JSONL files");
    let agy = |base: &str| {
        vec![
            store(
                in_home(&format!(".gemini/{base}/brain")),
                d(),
                recognized("antigravity transcript logs"),
                None,
            ),
            store(
                in_home(&format!(".gemini/{base}/conversation_summaries.db")),
                d(),
                recognized("antigravity summaries"),
                None,
            ),
            store(
                in_home(&format!(".gemini/{base}/conversations")),
                d(),
                recognized("antigravity conversation databases"),
                None,
            ),
        ]
    };

    let mut expected: BTreeMap<&str, Vec<StoreReport>> = BTreeMap::from([
        (
            "opencode",
            vec![
                store(
                    in_home(".local/share/opencode/opencode.db"),
                    d(),
                    oc_v1,
                    None,
                ),
                store(
                    in_home(".local/share/opencode/opencode-local.db"),
                    d(),
                    oc_v2.clone(),
                    None,
                ),
                store(
                    ext(&seam.xdg_opencode().join("opencode.db")),
                    env_o("XDG_DATA_HOME"),
                    oc_v2.clone(),
                    None,
                ),
                store(ext(&seam.opencode_db), env_o("OPENCODE_DB"), oc_v2, None),
            ],
        ),
        (
            "gemini-cli",
            vec![
                store(in_home(".gemini/tmp"), d(), gemini.clone(), None),
                store(
                    ext(&seam.gemini_env_tmp()),
                    env_o("GEMINI_CLI_HOME"),
                    gemini,
                    None,
                ),
            ],
        ),
        ("antigravity", {
            let mut v = agy("antigravity");
            v.extend(agy("antigravity-cli"));
            v
        }),
        (
            "cursor",
            vec![
                store(
                    in_home(".config/Cursor/User/globalStorage/state.vscdb"),
                    d(),
                    recognized("Cursor composerHeaders table (3.24+, experimental)"),
                    None,
                ),
                store(
                    in_home(".config/Cursor/User/workspaceStorage"),
                    d(),
                    recognized("Cursor workspace composer lists (composer.composerData)"),
                    Some("1 workspace database(s)"),
                ),
                store(
                    ext(&seam.xdg_config.join("Cursor/User/workspaceStorage")),
                    env_o("XDG_CONFIG_HOME"),
                    recognized("Cursor workspace composer lists (composer.composerData)"),
                    Some("1 workspace database(s)"),
                ),
            ],
        ),
        (
            "cline",
            vec![
                store(
                    in_home(".config/Code/User/globalStorage/saoudrizwan.claude-dev/tasks"),
                    d(),
                    tasks.clone(),
                    None,
                ),
                store(in_home(".cline/data/sessions"), d(), v4.clone(), None),
                store(
                    in_home(".cline/data/db/sessions.db"),
                    d(),
                    recognized("Cline v4 session index (sessions.db)"),
                    None,
                ),
                store(
                    in_home(".cline/data/tasks"),
                    d(),
                    tasks.clone(),
                    Some("Cline legacy tasks (read by Cline v4 as task history)"),
                ),
                store(
                    ext(&seam.cline_env_data().join("sessions")),
                    env_o("CLINE_DIR"),
                    v4,
                    None,
                ),
            ],
        ),
        (
            "roo-code",
            vec![
                store(
                    in_home(".config/Code/User/globalStorage/rooveterinaryinc.roo-cline/tasks"),
                    d(),
                    tasks.clone(),
                    None,
                ),
                store(
                    ext(&seam
                        .xdg_config
                        .join("Code/User/globalStorage/rooveterinaryinc.roo-cline/tasks")),
                    env_o("XDG_CONFIG_HOME"),
                    tasks,
                    None,
                ),
            ],
        ),
        (
            "codex",
            vec![
                store(in_home(".codex/sessions"), d(), rollouts.clone(), None),
                store(
                    ext(&seam.codex_home.join("sessions")),
                    env_o("CODEX_HOME"),
                    rollouts,
                    None,
                ),
            ],
        ),
    ]);
    for list in expected.values_mut() {
        list.sort_by_key(|s| s.path.display_local());
    }
    for id in EXTENDED_SET.iter().chain(&["codex"]) {
        let stores = sorted_stores(&warm, id);
        let paths: BTreeSet<String> = stores.iter().map(|s| s.path.display_local()).collect();
        assert_eq!(paths.len(), stores.len(), "{id}: one report per store");
        assert_eq!(stores, expected[id], "{id}");
    }

    // Locations in priority order with their origins.
    let exists = || LocationStatus::Exists;
    let missing = || LocationStatus::Missing;
    let editor_locations = || {
        let status = |p: &str| {
            if ["Code", "Cursor"].contains(&p) {
                exists()
            } else {
                missing()
            }
        };
        let mut v: Vec<LocationReport> = EDITOR_PRODUCTS
            .iter()
            .map(|p| {
                location(
                    in_home(&format!(".config/{p}/User")),
                    d(),
                    Role::EditorUserRoot,
                    status(p),
                )
            })
            .collect();
        v.extend(EDITOR_PRODUCTS.iter().map(|p| {
            location(
                ext(&seam.xdg_config.join(p).join("User")),
                env_o("XDG_CONFIG_HOME"),
                Role::EditorUserRoot,
                status(p),
            )
        }));
        v.extend(EDITOR_FLATPAKS.iter().map(|(id, p)| {
            location(
                in_home(&format!(".var/app/{id}/config/{p}/User")),
                d(),
                Role::EditorUserRoot,
                missing(),
            )
        }));
        v.extend(EDITOR_SERVER_DIRS.iter().map(|s| {
            location(
                in_home(&format!("{s}/data/User")),
                d(),
                Role::EditorUserRoot,
                missing(),
            )
        }));
        v
    };
    let expected_locations: BTreeMap<&str, Vec<LocationReport>> = BTreeMap::from([
        (
            "opencode",
            vec![
                location(
                    in_home(".local/share/opencode"),
                    d(),
                    Role::DataRoot,
                    exists(),
                ),
                location(
                    ext(&seam.xdg_opencode()),
                    env_o("XDG_DATA_HOME"),
                    Role::DataRoot,
                    exists(),
                ),
                location(
                    ext(&seam.opencode_db),
                    env_o("OPENCODE_DB"),
                    Role::SqliteFile,
                    exists(),
                ),
            ],
        ),
        (
            "gemini-cli",
            vec![
                location(in_home(".gemini/tmp"), d(), Role::DataRoot, exists()),
                location(
                    ext(&seam.gemini_env_tmp()),
                    env_o("GEMINI_CLI_HOME"),
                    Role::DataRoot,
                    exists(),
                ),
            ],
        ),
        (
            "antigravity",
            vec![
                location(
                    in_home(".gemini/antigravity"),
                    d(),
                    Role::DataRoot,
                    exists(),
                ),
                location(
                    in_home(".gemini/antigravity-cli"),
                    d(),
                    Role::DataRoot,
                    exists(),
                ),
                location(
                    in_home(".gemini/antigravity-ide"),
                    d(),
                    Role::DataRoot,
                    missing(),
                ),
            ],
        ),
        (
            "cursor",
            vec![
                location(
                    in_home(".config/Cursor/User"),
                    d(),
                    Role::EditorUserRoot,
                    exists(),
                ),
                location(
                    ext(&seam.xdg_config.join("Cursor/User")),
                    env_o("XDG_CONFIG_HOME"),
                    Role::EditorUserRoot,
                    exists(),
                ),
            ],
        ),
        ("cline", {
            let mut v = editor_locations();
            v.push(location(
                in_home(".cline/data"),
                d(),
                Role::DataRoot,
                exists(),
            ));
            v.push(location(
                ext(&seam.cline_dir),
                env_o("CLINE_DIR"),
                Role::AgentRoot,
                exists(),
            ));
            v
        }),
        ("roo-code", editor_locations()),
        (
            "codex",
            vec![
                location(in_home(".codex"), d(), Role::AgentRoot, exists()),
                location(
                    ext(&seam.codex_home),
                    env_o("CODEX_HOME"),
                    Role::AgentRoot,
                    exists(),
                ),
            ],
        ),
    ]);
    for id in EXTENDED_SET.iter().chain(&["codex"]) {
        assert_eq!(
            discovery(&warm, id).locations,
            expected_locations[id],
            "{id}"
        );
    }
    // Presence details name the home as `~` and stay free of temporary paths.
    assert_eq!(
        discovery(&warm, "antigravity").detail.as_deref(),
        Some("~/.gemini/antigravity, ~/.gemini/antigravity-cli")
    );
    assert_eq!(
        discovery(&warm, "gemini-cli").detail.as_deref(),
        Some("~/.gemini/tmp/*/chats")
    );
}

/// Cold and warm runs are identical; no warning at all; the home renders as `~` and external
/// roots as origin labels; no canary reaches any channel (snapshot, warnings, doctor, CLI
/// JSON, cache file + WAL).
#[cfg(target_os = "linux")]
#[test]
fn seam_extended_set_cold_and_warm_agree_and_every_channel_is_clean() {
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
    assert!(warm.warnings.is_empty(), "{:?}", warm.warnings);

    let tmp = seam.dir.path().to_string_lossy().into_owned();
    let home = seam.home.to_string_lossy().into_owned();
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
    // Positive control: the needle is a real path form (the local snapshot keeps raw paths).
    assert!(channels.snapshot.contains(&tmp));
    assert_absent(&channels.shareable(), &[tmp.as_str(), home.as_str()]);
    let canaries = all_canaries();
    let canaries: Vec<&str> = canaries.iter().map(String::as_str).collect();
    // Positive control: the canaries are really in the home.
    let oc_db = std::fs::read(seam.home.join(".local/share/opencode/opencode-local.db")).unwrap();
    assert!(String::from_utf8_lossy(&oc_db).contains(CANARY_OC_V2_CONTENT));
    assert_absent(&channels.named(), &canaries);
}

/// Public IDs of default-location sessions do not change when variables add further
/// locations; only the shared OpenCode ID moves to the newer-format copy.
#[cfg(target_os = "linux")]
#[test]
fn seam_extended_set_default_location_ids_are_stable() {
    let seam = build();
    let plain =
        AdapterRegistry::all().collect_snapshot_with_env(&seam.plain_env(), Some(NOW), None);
    let mut expected = DEFAULT_IDS.to_vec();
    expected.sort_unstable();
    assert_eq!(ids(&plain), expected);
    for id in EXTENDED_SET.iter().chain(&["codex"]) {
        for l in &discovery(&plain, id).locations {
            assert_eq!(l.origin, Origin::Default, "{id}: {l:?}");
        }
    }
    assert!(plain.warnings.is_empty(), "{:?}", plain.warnings);
    // Without `XDG_DATA_HOME` the v1 copy of `oc-shared` is the only one.
    let oc = session(&plain, "opencode:default:oc-shared");
    assert_eq!((oc.input_tokens, oc.output_tokens), (Some(10), Some(1)));

    let (_, full) = cold_warm(&seam, &seam.env());
    for p in &plain.sessions {
        let f = session(&full, &p.id);
        assert_eq!(f.parent_id, p.parent_id, "{}", p.id);
        if p.id == "opencode:default:oc-shared" {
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

/// One persistent cache across environment changes (variable locations are added, then
/// removed again): every run equals a cold run of its own environment.
#[cfg(target_os = "linux")]
#[test]
fn seam_extended_set_cache_follows_added_and_removed_locations() {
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

/// Variables that name the default locations (lexically or through a link) add nothing: every
/// store is read once, the sessions equal the plain scan, no warning.
#[cfg(target_os = "linux")]
#[test]
fn seam_extended_set_variables_naming_the_defaults_are_read_once() {
    let seam = build();
    let home = &seam.home;
    let plain =
        AdapterRegistry::all().collect_snapshot_with_env(&seam.plain_env(), Some(NOW), None);
    let links = seam.dir.path().join("links");
    std::fs::create_dir_all(&links).unwrap();
    for (name, target) in [
        ("share", home.join(".local/share")),
        ("config", home.join(".config")),
        ("home", home.clone()),
        ("cline", home.join(".cline")),
        ("codex", home.join(".codex")),
    ] {
        std::os::unix::fs::symlink(target, links.join(name)).unwrap();
    }
    let lexical = ScanEnv::isolated(home)
        .with_var("XDG_DATA_HOME", home.join(".local/share").as_os_str())
        .with_var("XDG_CONFIG_HOME", home.join(".config").as_os_str())
        .with_var(
            "OPENCODE_DB",
            home.join(".local/share/opencode/opencode.db").as_os_str(),
        )
        .with_var("GEMINI_CLI_HOME", home.as_os_str())
        .with_var("CLINE_DIR", home.join(".cline").as_os_str())
        .with_var("CODEX_HOME", home.join(".codex").as_os_str());
    let linked = ScanEnv::isolated(home)
        .with_var("XDG_DATA_HOME", links.join("share").as_os_str())
        .with_var("XDG_CONFIG_HOME", links.join("config").as_os_str())
        .with_var(
            "OPENCODE_DB",
            links.join("share/opencode/opencode.db").as_os_str(),
        )
        .with_var("GEMINI_CLI_HOME", links.join("home").as_os_str())
        .with_var("CLINE_DIR", links.join("cline").as_os_str())
        .with_var("CODEX_HOME", links.join("codex").as_os_str());
    for (label, env) in [("lexical", lexical), ("linked", linked)] {
        // Positive control: every variable was accepted and became a candidate.
        assert!(env.ignored_vars().is_empty(), "{label}");
        let origins: Vec<Origin> = AdapterRegistry::all()
            .location_candidates(&env)
            .into_iter()
            .map(|(_, c)| c.origin)
            .collect();
        for name in [
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "OPENCODE_DB",
            "GEMINI_CLI_HOME",
            "CLINE_DIR",
            "CODEX_HOME",
        ] {
            // `GEMINI_CLI_HOME` equal to the home itself yields no second candidate at all
            // ("Variable = Home → one candidate").
            if label == "lexical" && name == "GEMINI_CLI_HOME" {
                continue;
            }
            assert!(origins.contains(&Origin::env(name)), "{label}: {name}");
        }
        let snap = AdapterRegistry::all().collect_snapshot_with_env(&env, Some(NOW), None);
        assert!(snap.warnings.is_empty(), "{label}: {:?}", snap.warnings);
        assert_eq!(
            sessions_json(&snap, home),
            sessions_json(&plain, home),
            "{label}"
        );
        for id in EXTENDED_SET.iter().chain(&["codex"]) {
            let d = discovery(&snap, id);
            assert_eq!(
                d.session_count,
                discovery(&plain, id).session_count,
                "{label}/{id}"
            );
            assert_eq!(
                sorted_stores(&snap, id),
                sorted_stores(&plain, id),
                "{label}/{id}: every store once, with its default origin"
            );
        }
    }
}

/// Watch targets of all variable locations are registered; the home and its ancestors never.
/// Every candidate and every new monitored root of `paths.rs` is protected.
#[cfg(target_os = "linux")]
#[test]
fn seam_extended_set_watch_targets_cover_every_location() {
    let seam = build();
    let env = seam.env();
    let registry = AdapterRegistry::all();
    let home = &seam.home;
    let recursive: BTreeSet<PathBuf> = registry.watch_roots(&env).into_iter().collect();
    let expected: BTreeSet<PathBuf> = [
        // Gemini CLI
        home.join(".gemini/tmp"),
        seam.gemini_env_tmp(),
        // Antigravity (per existing base: brain, conversations; no presence folder here)
        home.join(".gemini/antigravity/brain"),
        home.join(".gemini/antigravity/conversations"),
        home.join(".gemini/antigravity-cli/brain"),
        home.join(".gemini/antigravity-cli/conversations"),
        // Cursor
        home.join(".config/Cursor/User/workspaceStorage"),
        seam.xdg_config.join("Cursor/User/workspaceStorage"),
        // Cline / Roo Code
        home.join(".config/Code/User/globalStorage/saoudrizwan.claude-dev/tasks"),
        home.join(".config/Code/User/globalStorage/rooveterinaryinc.roo-cline/tasks"),
        seam.xdg_config
            .join("Code/User/globalStorage/rooveterinaryinc.roo-cline/tasks"),
        home.join(".cline/data/sessions"),
        home.join(".cline/data/tasks"),
        seam.cline_env_data().join("sessions"),
        // Codex
        home.join(".codex/sessions"),
        seam.codex_home.join("sessions"),
    ]
    .into_iter()
    .collect();
    assert_eq!(recursive, expected);
    let flat: BTreeSet<PathBuf> = registry
        .watch_dirs_non_recursive(&env)
        .into_iter()
        .collect();
    let expected_flat: BTreeSet<PathBuf> = [
        // OpenCode: data roots and the folder of the explicit database.
        home.join(".local/share/opencode"),
        seam.xdg_opencode(),
        seam.opencode_db.parent().unwrap().to_path_buf(),
        // Antigravity bases
        home.join(".gemini/antigravity"),
        home.join(".gemini/antigravity-cli"),
        // Cursor global database folder
        home.join(".config/Cursor/User/globalStorage"),
        // Cline v4 `db` folder
        home.join(".cline/data/db"),
        // Codex
        home.join(".codex"),
        seam.codex_home.clone(),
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
    // The extended-set additions to the static monitored roots (core `paths.rs`).
    let monitored = convoylens_core::paths::monitored_agent_roots(home);
    for rel in [
        ".cache/.gemini",
        ".vscode-server-oss",
        ".vscodium-server-insiders",
        ".vscode-remote",
        ".windsurf-server",
        ".var/app/com.visualstudio.code.oss",
        ".local/share/opencode",
        ".gemini",
        ".cline",
    ] {
        assert!(monitored.contains(&home.join(rel)), "{rel} not monitored");
        assert!(protected.contains(&home.join(rel)), "{rel} not protected");
    }
}

// ---------------------------------------------------------------------------------------------
// Candidate lists per platform (pure, explicit HostOs)
// ---------------------------------------------------------------------------------------------

type Cand = (PathBuf, Origin, Role);

/// Every extended-set variable set to a valid value under `os`; the registry's candidates of all
/// extended-set adapters must match exactly (paths, origins, roles, priority order). Pure: no file
/// system access, no path from this host.
fn assert_extended_set_candidates(os: HostOs) {
    let home = Path::new("/seam-w2-synthetic-home");
    let (base, sep) = match os {
        HostOs::Linux => ("/srv/seam-w2", "/"),
        HostOs::Macos => ("/Volumes/seam-w2", "/"),
        HostOs::Windows => (r"D:\seam-w2", r"\"),
    };
    let v = |name: &str| PathBuf::from(format!("{base}{sep}{name}"));
    let env = ScanEnv::isolated(home)
        .with_os(os)
        .with_var("XDG_DATA_HOME", v("xdg-data"))
        .with_var("XDG_CONFIG_HOME", v("xdg-config"))
        .with_var("OPENCODE_DB", v("opencode-ext.db"))
        .with_var("GEMINI_CLI_HOME", v("gemini-home"))
        .with_var("CLINE_DIR", v("cline"))
        .with_var("CLINE_DATA_DIR", v("cline-data"))
        .with_var("CLINE_SESSION_DATA_DIR", v("cline-sessions"))
        .with_var("CLINE_DB_DATA_DIR", v("cline-db"));
    assert!(
        env.ignored_vars().is_empty(),
        "{os:?}: {:?}",
        env.ignored_vars()
    );
    let e = Origin::env;
    let d = || Origin::Default;
    let pd = || Origin::PlatformDefault;
    let config_dir = match os {
        HostOs::Linux => home.join(".config"),
        HostOs::Macos => home.join("Library").join("Application Support"),
        HostOs::Windows => home.join("AppData").join("Roaming"),
    };

    let mut expected: BTreeMap<&str, Vec<Cand>> = BTreeMap::new();
    // OpenCode: `~/.local/share/opencode` and `$XDG_DATA_HOME/opencode` on every OS,
    // then the explicit `OPENCODE_DB` file.
    expected.insert(
        "opencode",
        vec![
            (
                home.join(".local").join("share").join("opencode"),
                d(),
                Role::DataRoot,
            ),
            (
                v("xdg-data").join("opencode"),
                e("XDG_DATA_HOME"),
                Role::DataRoot,
            ),
            (v("opencode-ext.db"), e("OPENCODE_DB"), Role::SqliteFile),
        ],
    );
    // Gemini CLI: `GEMINI_CLI_HOME` replaces the home; the Seatbelt sandbox exists on macOS.
    let mut gemini = vec![
        (home.join(".gemini").join("tmp"), d(), Role::DataRoot),
        (
            v("gemini-home").join(".gemini").join("tmp"),
            e("GEMINI_CLI_HOME"),
            Role::DataRoot,
        ),
    ];
    if os == HostOs::Macos {
        gemini.extend([
            (
                home.join(".cache").join(".gemini").join("tmp"),
                pd(),
                Role::DataRoot,
            ),
            (
                v("gemini-home").join(".cache").join(".gemini").join("tmp"),
                e("GEMINI_CLI_HOME"),
                Role::DataRoot,
            ),
        ]);
    }
    expected.insert("gemini-cli", gemini);
    // Antigravity: three home-relative bases on every OS, no variable.
    expected.insert(
        "antigravity",
        ["antigravity", "antigravity-cli", "antigravity-ide"]
            .iter()
            .map(|b| (home.join(".gemini").join(b), d(), Role::DataRoot))
            .collect(),
    );
    // Cursor: the OS's own user folder only; `XDG_CONFIG_HOME` on Linux only.
    let cursor_user = |base: &Path| base.join("Cursor").join("User");
    expected.insert(
        "cursor",
        match os {
            HostOs::Linux => vec![
                (cursor_user(&config_dir), d(), Role::EditorUserRoot),
                (
                    cursor_user(&v("xdg-config")),
                    e("XDG_CONFIG_HOME"),
                    Role::EditorUserRoot,
                ),
            ],
            _ => vec![(cursor_user(&config_dir), pd(), Role::EditorUserRoot)],
        },
    );
    // Cline / Roo Code: editor products (+ XDG and Flatpak on Linux), then the server folders.
    let mut editor: Vec<Cand> = Vec::new();
    let origin = if os == HostOs::Linux { d() } else { pd() };
    for p in EDITOR_PRODUCTS {
        editor.push((
            config_dir.join(p).join("User"),
            origin.clone(),
            Role::EditorUserRoot,
        ));
    }
    if os == HostOs::Linux {
        for p in EDITOR_PRODUCTS {
            editor.push((
                v("xdg-config").join(p).join("User"),
                e("XDG_CONFIG_HOME"),
                Role::EditorUserRoot,
            ));
        }
        for (id, p) in EDITOR_FLATPAKS {
            editor.push((
                home.join(".var")
                    .join("app")
                    .join(id)
                    .join("config")
                    .join(p)
                    .join("User"),
                d(),
                Role::EditorUserRoot,
            ));
        }
    }
    for s in EDITOR_SERVER_DIRS {
        editor.push((
            home.join(s).join("data").join("User"),
            d(),
            Role::EditorUserRoot,
        ));
    }
    let mut cline = editor.clone();
    cline.extend([
        (home.join(".cline").join("data"), d(), Role::DataRoot),
        (v("cline"), e("CLINE_DIR"), Role::AgentRoot),
        (v("cline-data"), e("CLINE_DATA_DIR"), Role::DataRoot),
        (
            v("cline-sessions"),
            e("CLINE_SESSION_DATA_DIR"),
            Role::DataRoot,
        ),
        (v("cline-db"), e("CLINE_DB_DATA_DIR"), Role::SqliteDir),
    ]);
    expected.insert("cline", cline);
    expected.insert("roo-code", editor);

    let mut actual: BTreeMap<&str, Vec<Cand>> = BTreeMap::new();
    for (id, c) in AdapterRegistry::all().location_candidates(&env) {
        if EXTENDED_SET.contains(&id) {
            actual
                .entry(id)
                .or_default()
                .push((c.path, c.origin, c.role));
        }
    }
    for id in EXTENDED_SET {
        assert_eq!(actual.get(id), expected.get(id), "{os:?}/{id}");
    }
    // No candidate of another OS layout (no `Library`, `AppData` or `.config` elsewhere).
    let foreign: &[&str] = match os {
        HostOs::Linux => &["Library", "AppData"],
        HostOs::Macos => &[".config", "AppData", ".var"],
        HostOs::Windows => &[".config", "Library", ".var"],
    };
    for (id, cands) in &actual {
        for (p, _, _) in cands {
            if let Ok(rel) = p.strip_prefix(home) {
                let first = rel.components().next().unwrap();
                assert!(
                    !foreign.contains(&first.as_os_str().to_str().unwrap()),
                    "{os:?}/{id}: {p:?}"
                );
            }
        }
    }
}

#[test]
fn seam_extended_set_candidates_linux() {
    assert_extended_set_candidates(HostOs::Linux);
}

#[test]
fn seam_extended_set_candidates_macos() {
    assert_extended_set_candidates(HostOs::Macos);
}

#[test]
fn seam_extended_set_candidates_windows() {
    assert_extended_set_candidates(HostOs::Windows);
}
