//! Regression tests for the central guards of the adapters.
//! Every fixture is SYNTHETIC; canaries are synthetic strings.
//!
//! - SQLite read guard against generated columns and virtual tables.
//! - Central credential denylist.
//! - JSONL incremental cache correctness (warm equals cold).
//! - Registry cache-invariant safety net.
//! - The same classes in the core-set adapters (case-insensitive table names, views, hard-linked
//!   files, per-record cache checks).
// Hard links, exact path layouts and `set_modified` round trips are exercised on Unix only;
// the pure logic is covered by unit tests in `admit.rs`, `common.rs` and `registry.rs`.
#![cfg(unix)]

mod common;

use common::kit::{assert_absent, collect_channels};
use convoylens_adapters::locations::HostOs;
use convoylens_adapters::{AdapterRegistry, MetadataCache, ScanEnv};
use convoylens_core::model::{CollectionSnapshot, Session};
use convoylens_core::sources::StoreStatus;
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

const NOW: f64 = 1_796_918_400.0;
/// Millisecond timestamp used inside SYNTHETIC records.
const TM: i64 = 1_730_000_000_000;

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// Set the modification time of `path` to `secs` after the epoch (outside the 10 s EOF grace).
fn set_mtime(path: &Path, secs: u64) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

fn sql(path: &Path, ddl: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    Connection::open(path).unwrap().execute_batch(ddl).unwrap();
}

/// The fixtures use the Linux layout, so the simulated OS is pinned (also on a macOS host).
fn scan(home: &Path, cache: &MetadataCache) -> CollectionSnapshot {
    AdapterRegistry::all().collect_snapshot_with_env(
        &ScanEnv::isolated(home).with_os(HostOs::Linux),
        Some(NOW),
        Some(cache),
    )
}

fn session<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| {
            panic!(
                "session {id} missing; have {:?}; warnings {:?}",
                snap.sessions.iter().map(|s| &s.id).collect::<Vec<_>>(),
                snap.warnings
            )
        })
}

fn stores<'a>(snap: &'a CollectionSnapshot, adapter: &str) -> Vec<&'a StoreStatus> {
    snap.adapters
        .iter()
        .filter(|a| a.id == adapter)
        .flat_map(|a| a.stores.iter().map(|s| &s.status))
        .collect()
}

fn is_recognized(status: &StoreStatus) -> bool {
    matches!(
        status,
        StoreStatus::Recognized { .. } | StoreStatus::RecognizedEmpty { .. }
    )
}

/// Comparable view of a snapshot: per session the counters and message count, plus warnings.
fn digest(snap: &CollectionSnapshot) -> String {
    let mut rows: Vec<String> = snap
        .sessions
        .iter()
        .map(|s| {
            format!(
                "{} in={:?} out={:?} cr={:?} cw={:?} msgs={:?} models={:?}",
                s.id,
                s.input_tokens,
                s.output_tokens,
                s.cache_read_tokens,
                s.cache_write_tokens,
                s.message_count,
                s.model_usage
            )
        })
        .collect();
    rows.sort();
    format!("{rows:#?}\nwarnings: {:#?}", snap.warnings)
}

// ---------------------------------------------------------------------------------------------
// Read guard: generated columns and virtual tables
// ---------------------------------------------------------------------------------------------

const CANARY_CURSOR_PROMPT: &str = "CANARY_CENTRALGUARD_FORBIDDEN_CURSOR_PROMPT_01";
const CANARY_CODEX_EDGE: &str = "CANARY_CENTRALGUARD_FORBIDDEN_CODEX_EDGE_02";
const CANARY_CODEX_VTAB: &str = "CANARY_CENTRALGUARD_FORBIDDEN_CODEX_VTAB_03";

/// A real `ItemTable` whose `value` is a generated column computed from a
/// `prompt` column. The canary reaches no channel and the store is not recognized.
#[test]
fn cursor_generated_value_column_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let db = home.join(".config/Cursor/User/globalStorage/state.vscdb");
    sql(
        &db,
        &format!(
            "CREATE TABLE ItemTable(key TEXT PRIMARY KEY, prompt TEXT, value TEXT GENERATED ALWAYS AS \
             (json_object('allComposers', json_array(json_object('composerId', 'demo', 'name', prompt)))) VIRTUAL);
             INSERT INTO ItemTable(key, prompt) VALUES ('composer.composerHeaders', '{CANARY_CURSOR_PROMPT}');"
        ),
    );
    let (snap, channels) =
        collect_channels(&ScanEnv::isolated(&home).with_os(HostOs::Linux), NOW, &data);
    assert_absent(&channels.named(), &[CANARY_CURSOR_PROMPT]);
    let cursor = stores(&snap, "cursor");
    assert!(!cursor.is_empty(), "the Cursor store is reported");
    assert!(
        !cursor.iter().any(|s| is_recognized(s)),
        "a store read through a generated column is not recognized: {cursor:?}"
    );
    assert!(!snap.sessions.iter().any(|s| s.id.starts_with("cursor:")));
}

fn codex_state_db(home: &Path, extra_ddl: &str) {
    sql(
        &home.join(".codex/state_5.sqlite"),
        &format!(
            "CREATE TABLE threads (id TEXT PRIMARY KEY, created_at INTEGER, updated_at INTEGER,
                model TEXT, tokens_used INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0,
                name TEXT, cwd TEXT);
             INSERT INTO threads (id, created_at, updated_at, model, name, cwd)
               VALUES ('child', 1796918000, 1796918000, 'gpt-5', 'Synthetic child', '/synthetic/p');
             {extra_ddl}"
        ),
    );
}

/// Core-set example (Codex): `thread_spawn_edges.parent_thread_id` generated from a column holding
/// prompt text. The edge read is refused; the canary reaches no channel.
#[test]
fn codex_generated_edge_column_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    codex_state_db(
        &home,
        &format!(
            "CREATE TABLE thread_spawn_edges (child_thread_id TEXT, note TEXT,
                parent_thread_id TEXT GENERATED ALWAYS AS (note) VIRTUAL);
             INSERT INTO thread_spawn_edges (child_thread_id, note) VALUES ('child', '{CANARY_CODEX_EDGE}');"
        ),
    );
    let (snap, channels) =
        collect_channels(&ScanEnv::isolated(&home).with_os(HostOs::Linux), NOW, &data);
    assert_absent(&channels.named(), &[CANARY_CODEX_EDGE]);
    let child = session(&snap, "codex:default:child");
    assert_eq!(child.parent_id, None, "{:?}", snap.warnings);
    // The refusal is visible, as a fixed category without SQL text.
    assert!(
        snap.warnings.iter().any(|w| w.contains("spawn-edges")),
        "{:?}",
        snap.warnings
    );
    assert!(
        !snap.warnings.iter().any(|w| w.contains("SELECT")),
        "{:?}",
        snap.warnings
    );
}

/// Codex: a virtual table named like the optional edge table is an unknown format
/// with one warning; its content is never read.
#[test]
fn codex_virtual_edge_table_is_unknown_format() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    codex_state_db(
        &home,
        &format!(
            "CREATE VIRTUAL TABLE thread_spawn_edges USING fts5(parent_thread_id, child_thread_id);
             INSERT INTO thread_spawn_edges VALUES ('{CANARY_CODEX_VTAB}', 'child');"
        ),
    );
    let (snap, channels) =
        collect_channels(&ScanEnv::isolated(&home).with_os(HostOs::Linux), NOW, &data);
    assert_absent(&channels.named(), &[CANARY_CODEX_VTAB]);
    let codex = stores(&snap, "codex");
    assert!(
        codex
            .iter()
            .any(|s| matches!(s, StoreStatus::UnknownFormat { .. })),
        "{codex:?}"
    );
    let unknown: Vec<_> = snap
        .warnings
        .iter()
        .filter(|w| w.starts_with("Codex") && w.contains("format is not recognized"))
        .collect();
    assert_eq!(unknown.len(), 1, "{:?}", snap.warnings);
}

// ---------------------------------------------------------------------------------------------
// Central denylist
// ---------------------------------------------------------------------------------------------

/// Credential and account files under `.gemini/`, `chats/` and a
/// subagent folder `chats/parent/` are never opened: no cache entry, no session.
#[test]
fn gemini_credential_files_are_never_opened() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let names = [
        "oauth_creds.json",
        "google_accounts.json",
        "mcp-oauth-tokens.json",
        "a2a-oauth-tokens.json",
        "projects.json",
        "settings.json",
        "installation_id",
        "user_id",
        "google_account_id",
    ];
    let chats = home.join(".gemini/tmp/p/chats");
    for base in [home.join(".gemini"), chats.clone(), chats.join("parent")] {
        for name in names {
            write(&base.join(name), "{}");
        }
    }
    let (snap, channels) =
        collect_channels(&ScanEnv::isolated(&home).with_os(HostOs::Linux), NOW, &data);
    assert_absent(&[("cache file + WAL", &channels.cache)], &names);
    assert!(
        !snap
            .sessions
            .iter()
            .any(|s| s.id.starts_with("gemini-cli:")),
        "{:?}",
        snap.sessions
    );
}

// ---------------------------------------------------------------------------------------------
// JSONL incremental cache: warm == cold (values and warnings)
// ---------------------------------------------------------------------------------------------

const OLD: u64 = 1_700_000_000;

fn gemini_header() -> String {
    format!(
        "{}\n",
        json!({"sessionId": "gm", "projectHash": "p", "summary": "X".repeat(300)})
    )
}

fn gemini_message(input: u64) -> String {
    format!(
        "{}\n",
        json!({"id": "m", "type": "gemini", "model": "demo", "tokens": {"input": input, "output": 1}})
    )
}

fn claude_line(req: &str, input: u64) -> String {
    format!(
        "{}\n",
        json!({
            "type": "assistant", "sessionId": "c1", "timestamp": "2026-12-10T10:00:00Z",
            "requestId": req, "cwd": "/synthetic/project",
            "message": {"id": req, "model": "claude-synthetic",
                        "usage": {"input_tokens": input, "output_tokens": 1}},
            "padding": "Y".repeat(300)
        })
    )
}

/// Case (a): an unterminated last fragment older than the EOF grace is scanned, then the rest
/// of the line (with LF) is appended. Warm must equal a cold scan of the same bytes.
fn partial_then_completed(rel: &str, head: &str, line: &str) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let file = home.join(rel);
    let cut = line.len() - 5;
    write(&file, format!("{head}{}", &line[..cut]));
    set_mtime(&file, OLD);
    let warm_cache = MetadataCache::in_memory();
    let first = scan(&home, &warm_cache);
    let mut f = fs::OpenOptions::new().append(true).open(&file).unwrap();
    f.write_all(&line.as_bytes()[cut..]).unwrap();
    drop(f);
    assert_eq!(fs::read_to_string(&file).unwrap(), format!("{head}{line}"));
    let warm = scan(&home, &warm_cache);
    let cold = scan(&home, &MetadataCache::in_memory());
    assert_eq!(
        digest(&warm),
        digest(&cold),
        "{rel}: warm differs from cold (first scan: {})",
        digest(&first)
    );
}

/// Case (b): an in-place rewrite of the same length (10 → 90) with a new modification time,
/// same inode and same prefix. Warm must equal cold.
fn same_size_rewrite(rel: &str, old: &str, new: &str) {
    assert_eq!(old.len(), new.len());
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let file = home.join(rel);
    write(&file, old);
    set_mtime(&file, OLD);
    let warm_cache = MetadataCache::in_memory();
    let first = scan(&home, &warm_cache);
    let inode = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&file).unwrap().ino()
    };
    fs::write(&file, new).unwrap();
    set_mtime(&file, OLD + 60);
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::metadata(&file).unwrap().ino(), inode, "same inode");
    }
    let warm = scan(&home, &warm_cache);
    let cold = scan(&home, &MetadataCache::in_memory());
    assert_ne!(
        digest(&first),
        digest(&cold),
        "the rewrite changes the values"
    );
    assert_eq!(
        digest(&warm),
        digest(&cold),
        "{rel}: warm differs from cold"
    );
}

#[test]
fn gemini_partial_tail_then_completed_line() {
    partial_then_completed(
        ".gemini/tmp/p/chats/session-1.jsonl",
        &gemini_header(),
        &gemini_message(90),
    );
}

#[test]
fn gemini_same_size_rewrite() {
    let head = gemini_header();
    same_size_rewrite(
        ".gemini/tmp/p/chats/session-1.jsonl",
        &format!("{head}{}", gemini_message(10)),
        &format!("{head}{}", gemini_message(90)),
    );
}

#[test]
fn claude_partial_tail_then_completed_line() {
    partial_then_completed(
        ".claude/projects/p/c1.jsonl",
        &claude_line("r0", 1),
        &claude_line("r1", 90),
    );
}

#[test]
fn claude_same_size_rewrite() {
    let head = claude_line("r0", 1);
    same_size_rewrite(
        ".claude/projects/p/c1.jsonl",
        &format!("{head}{}", claude_line("r1", 10)),
        &format!("{head}{}", claude_line("r1", 90)),
    );
}

/// Normal append and the usual `rename` replacement keep working (controls).
#[test]
fn append_and_rename_controls() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let rel = ".gemini/tmp/p/chats/session-1.jsonl";
    let file = home.join(rel);
    let head = gemini_header();
    write(&file, format!("{head}{}", gemini_message(10)));
    set_mtime(&file, OLD);
    let cache = MetadataCache::in_memory();
    scan(&home, &cache);
    let mut f = fs::OpenOptions::new().append(true).open(&file).unwrap();
    f.write_all(gemini_message(90).as_bytes()).unwrap();
    drop(f);
    let warm = scan(&home, &cache);
    assert_eq!(
        digest(&warm),
        digest(&scan(&home, &MetadataCache::in_memory()))
    );

    let tmp = file.with_extension("tmp");
    write(&tmp, format!("{head}{}", gemini_message(70)));
    fs::rename(&tmp, &file).unwrap();
    let warm = scan(&home, &cache);
    assert_eq!(
        digest(&warm),
        digest(&scan(&home, &MetadataCache::in_memory()))
    );
    assert_eq!(
        session(&warm, "gemini-cli:default:gm").input_tokens,
        Some(70)
    );
}

/// Antigravity note: a transcript with a valid step and a broken line reports the same
/// warning cold and warm (the diagnostics live in the cached state).
#[test]
fn diagnostics_survive_a_cache_hit() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let file =
        home.join(".gemini/antigravity-cli/brain/cli/.system_generated/logs/transcript.jsonl");
    write(&file, "{\"type\":\"USER_INPUT\"}\n{bad json\n");
    set_mtime(&file, OLD);
    let cache = MetadataCache::in_memory();
    let cold = scan(&home, &cache);
    let warm = scan(&home, &cache);
    assert!(
        cold.warnings.iter().any(|w| w.contains("malformed")),
        "{:?}",
        cold.warnings
    );
    assert_eq!(cold.warnings, warm.warnings);
    assert_eq!(digest(&cold), digest(&warm));
}

// ---------------------------------------------------------------------------------------------
// Registry safety net
// ---------------------------------------------------------------------------------------------

/// Two records: input 10 / output 3, then cache read 100 / output 4 without an input. No
/// shown session or model row may report cache counters its input does not cover.
#[test]
fn no_session_or_model_row_shows_cache_above_input() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let oc = home.join(".local/share/opencode/opencode.db");
    sql(
        &oc,
        &format!(
            "CREATE TABLE session_v2(id TEXT PRIMARY KEY, time_created INTEGER, time_updated INTEGER);
             INSERT INTO session_v2 VALUES ('oc', {TM}, {TM});
             CREATE TABLE session_message(session_id TEXT, type TEXT, time_created INTEGER, data TEXT);"
        ),
    );
    {
        let conn = Connection::open(&oc).unwrap();
        for tokens in [
            json!({"input": 10, "output": 3}),
            json!({"cache": {"read": 100}, "output": 4}),
        ] {
            conn.execute(
                "INSERT INTO session_message VALUES ('oc', 'assistant', ?1, ?2)",
                rusqlite::params![
                    TM,
                    json!({"tokens": tokens, "model": {"id": "demo"}}).to_string()
                ],
            )
            .unwrap();
        }
    }
    let records = [
        json!({"inputTokens": 10, "outputTokens": 3}),
        json!({"cacheReadTokens": 100, "outputTokens": 4}),
    ];
    let msgs: Vec<_> = records
        .iter()
        .enumerate()
        .map(|(i, m)| json!({"id": i.to_string(), "role": "assistant", "ts": TM, "modelInfo": {"id": "demo"}, "metrics": m}))
        .collect();
    write(
        &home.join(".cline/data/sessions/cl/cl.messages.json"),
        json!({"version": 1, "sessionId": "cl", "messages": msgs}).to_string(),
    );
    for task in [
        ".cline/data/tasks/legacy",
        ".config/Code/User/globalStorage/rooveterinaryinc.roo-cline/tasks/roo",
    ] {
        let reqs: Vec<_> = [
            json!({"tokensIn": 10, "tokensOut": 3}),
            json!({"cacheReads": 100, "tokensOut": 4}),
        ]
        .iter()
        .map(|t| json!({"ts": TM, "say": "api_req_started", "text": t.to_string()}))
        .collect();
        write(
            &home.join(task).join("ui_messages.json"),
            json!(reqs).to_string(),
        );
    }
    let gem: String = [json!({"sessionId": "gm", "projectHash": "p"})]
        .into_iter()
        .chain(
            [
                json!({"input": 10, "output": 3}),
                json!({"cached": 100, "output": 4}),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, t)| json!({"id": i.to_string(), "type": "gemini", "timestamp": TM, "model": "demo", "tokens": t})),
        )
        .map(|v| format!("{v}\n"))
        .collect();
    write(&home.join(".gemini/tmp/p/chats/session-gm.jsonl"), gem);
    let events: String = [
        json!({"type": "session.start", "timestamp": NOW - 100.0, "data": {"sessionId": "cop", "selectedModel": "demo"}}),
        json!({"type": "assistant.usage", "timestamp": NOW - 90.0, "data": {"model": "demo", "inputTokens": 10, "outputTokens": 3}}),
        json!({"type": "assistant.usage", "timestamp": NOW - 80.0, "data": {"model": "demo", "cacheReadTokens": 100, "outputTokens": 4}}),
    ]
    .iter()
    .map(|e| format!("{e}\n"))
    .collect();
    write(
        &home.join(".copilot/session-state/cop/events.jsonl"),
        events,
    );

    let snap = scan(&home, &MetadataCache::in_memory());
    let mut checked = 0;
    for s in &snap.sessions {
        let cache = s.cache_read_tokens.unwrap_or(0) + s.cache_write_tokens.unwrap_or(0);
        if s.cache_read_tokens.is_some() || s.cache_write_tokens.is_some() {
            assert!(
                s.input_tokens.is_some_and(|i| cache <= i),
                "{}: cache {cache} above input {:?}",
                s.id,
                s.input_tokens
            );
        }
        for m in s.model_usage.iter().flatten() {
            let mc = m.cache_read_tokens.unwrap_or(0) + m.cache_write_tokens.unwrap_or(0);
            if m.cache_read_tokens.is_some() || m.cache_write_tokens.is_some() {
                assert!(
                    m.input_tokens.is_some_and(|i| mc <= i),
                    "{} / {}: cache {mc} above input {:?}",
                    s.id,
                    m.model,
                    m.input_tokens
                );
            }
        }
        checked += 1;
    }
    for id in [
        "opencode:default:oc",
        "gemini-cli:default:gm",
        "cline:default:cl",
        "cline:default:legacy",
        "roo-code:default:roo",
        "copilot-cli:default:cop",
    ] {
        let s = session(&snap, id);
        assert_eq!(
            (s.input_tokens, s.output_tokens, s.cache_read_tokens),
            (Some(10), Some(7), None),
            "{id}: {:?}",
            snap.warnings
        );
    }
    assert!(checked >= 6);
}

// ---------------------------------------------------------------------------------------------
// Core-set adapters: same classes
// ---------------------------------------------------------------------------------------------

/// Hermes: table names resolve like SQLite (case-insensitive) — an upper-case `SESSIONS`
/// table is read.
#[test]
fn hermes_table_names_resolve_case_insensitively() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    sql(
        &home.join(".hermes/state.db"),
        "CREATE TABLE SESSIONS (id TEXT PRIMARY KEY, model TEXT, started_at REAL,
            input_tokens INTEGER, output_tokens INTEGER);
         INSERT INTO SESSIONS VALUES ('h-upper', 'demo', 1796918000, 11, 5);",
    );
    let snap = scan(&home, &MetadataCache::in_memory());
    let s = session(&snap, "hermes:default:h-upper");
    assert_eq!((s.input_tokens, s.output_tokens), (Some(11), Some(5)));
    assert!(stores(&snap, "hermes").iter().all(|s| is_recognized(s)));
}

/// Hermes: a view under a table name the adapter reads is an unknown format with
/// exactly one warning, never a silently ignored table.
#[test]
fn hermes_view_under_a_read_table_is_unknown_format() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    sql(
        &home.join(".hermes/state.db"),
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, model TEXT, started_at REAL);
         INSERT INTO sessions VALUES ('h1', 'demo', 1796918000);
         CREATE TABLE raw_usage (session_id TEXT, model TEXT, input_tokens INTEGER);
         CREATE VIEW session_model_usage AS SELECT session_id, model, input_tokens FROM raw_usage;",
    );
    let snap = scan(&home, &MetadataCache::in_memory());
    let hermes = stores(&snap, "hermes");
    assert!(
        matches!(hermes.as_slice(), [StoreStatus::UnknownFormat { .. }]),
        "{hermes:?}"
    );
    let unknown: Vec<_> = snap
        .warnings
        .iter()
        .filter(|w| w.starts_with("Hermes"))
        .collect();
    assert_eq!(unknown.len(), 1, "{:?}", snap.warnings);
    assert!(!snap.sessions.iter().any(|s| s.id.starts_with("hermes:")));
}

/// Codex: a view named like the optional edge table is an unknown format, not a
/// silently skipped table.
#[test]
fn codex_view_edge_table_is_unknown_format() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    codex_state_db(
        &home,
        "CREATE TABLE raw_edges (p TEXT, c TEXT);
         CREATE VIEW thread_spawn_edges AS SELECT p AS parent_thread_id, c AS child_thread_id FROM raw_edges;",
    );
    let snap = scan(&home, &MetadataCache::in_memory());
    assert!(
        stores(&snap, "codex")
            .iter()
            .any(|s| matches!(s, StoreStatus::UnknownFormat { .. })),
        "{:?}",
        stores(&snap, "codex")
    );
}

/// Claude: a transcript hard-linked under a second name in the same location is parsed
/// once — one session, tokens not doubled. The lines carry no `sessionId`, so each file name
/// would otherwise become its own session.
#[test]
fn claude_hard_linked_transcript_is_read_once() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let a = home.join(".claude/projects/p/c1.jsonl");
    let line = json!({
        "type": "assistant", "timestamp": "2026-12-10T10:00:00Z", "requestId": "r0",
        "cwd": "/synthetic/project",
        "message": {"id": "r0", "model": "claude-synthetic",
                    "usage": {"input_tokens": 40, "output_tokens": 1}}
    });
    write(&a, format!("{line}\n"));
    set_mtime(&a, OLD);
    fs::hard_link(&a, home.join(".claude/projects/p/c2.jsonl")).unwrap();
    let snap = scan(&home, &MetadataCache::in_memory());
    let claude: Vec<_> = snap
        .sessions
        .iter()
        .filter(|s| s.id.starts_with("claude-code:"))
        .collect();
    assert_eq!(claude.len(), 1, "{claude:#?}");
    assert_eq!(claude[0].input_tokens, Some(40));
}

/// Grok: a sidecar hard-linked into a second session folder is read once per run, so its
/// counters are not attributed to two sessions.
#[test]
fn grok_hard_linked_sidecar_is_read_once() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    for sid in ["g-a", "g-b"] {
        let updates = format!(
            "{}\n",
            json!({"timestamp": NOW - 100.0, "params": {"sessionId": sid, "update": {
                "sessionUpdate": "turn_completed", "_meta": {"modelId": "grok-4"},
                "usage": {"inputTokens": 10, "outputTokens": 2, "totalTokens": 12}}}})
        );
        write(
            &home.join(".grok/sessions").join(sid).join("updates.jsonl"),
            updates,
        );
    }
    let signals = home.join(".grok/sessions/g-a/signals.json");
    write(&signals, json!({"agentLinesAdded": 40}).to_string());
    fs::hard_link(&signals, home.join(".grok/sessions/g-b/signals.json")).unwrap();
    let snap = scan(&home, &MetadataCache::in_memory());
    let a = session(&snap, "grok:default:g-a");
    let b = session(&snap, "grok:default:g-b");
    assert_eq!(a.lines_added, Some(40));
    assert_eq!(
        b.lines_added, None,
        "the linked sidecar is not counted twice"
    );
}

/// Aider: each `message_send` event passes the record cache check before summing.
#[test]
fn aider_checks_every_usage_record() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let lines: String = [
        json!({"event": "message_send", "time": 1796918000, "properties": {
            "session_id": "ai", "main_model": "demo", "prompt_tokens": 10, "completion_tokens": 3}}),
        json!({"event": "message_send", "time": 1796918010, "properties": {
            "session_id": "ai", "main_model": "demo", "cache_read_tokens": 100, "completion_tokens": 4}}),
    ]
    .iter()
    .map(|e| format!("{e}\n"))
    .collect();
    let log = home.join(".aider/analytics.jsonl");
    write(&log, lines);
    set_mtime(&log, OLD);
    let snap = scan(&home, &MetadataCache::in_memory());
    let s = snap
        .sessions
        .iter()
        .find(|s| s.id.starts_with("aider:"))
        .unwrap_or_else(|| panic!("{:?} {:?}", snap.sessions, snap.warnings));
    assert_eq!(
        (s.input_tokens, s.output_tokens, s.cache_read_tokens),
        (Some(10), Some(7), None),
        "{:?}",
        snap.warnings
    );
    assert!(
        s.model_usage
            .iter()
            .flatten()
            .all(|m| m.cache_read_tokens.is_none())
    );
    let drops = snap
        .warnings
        .iter()
        .filter(|w| w.starts_with("Aider: cache counters of 1 usage event"))
        .count();
    assert_eq!(drops, 1, "{:?}", snap.warnings);
}

/// Codex: each `token_usage_record` response passes the record cache check before the
/// responses are summed (session and per model), with one warning per rollout.
#[test]
fn codex_checks_every_response_record() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let lines: String = [
        json!({"timestamp": "2026-12-10T10:00:00Z", "type": "session_meta",
               "payload": {"id": "cx-sum", "cwd": "/synthetic/project", "cli_version": "0.166.0"}}),
        json!({"timestamp": "2026-12-10T10:00:10Z", "type": "turn_context",
               "payload": {"turn_id": "t1", "model": "gpt-5"}}),
        json!({"timestamp": "2026-12-10T10:00:20Z", "type": "token_usage_record",
               "payload": {"response_id": "r1", "usage": {
                   "input_tokens": 10, "output_tokens": 3, "cached_input_tokens": 0}}}),
        json!({"timestamp": "2026-12-10T10:00:30Z", "type": "token_usage_record",
               "payload": {"response_id": "r2", "usage": {
                   "output_tokens": 4, "cached_input_tokens": 100}}}),
    ]
    .iter()
    .map(|e| format!("{e}\n"))
    .collect();
    let rollout = home.join(".codex/sessions/2026/12/10/rollout-2026-12-10T10-00-00-cx-sum.jsonl");
    write(&rollout, lines);
    set_mtime(&rollout, OLD);
    let snap = scan(&home, &MetadataCache::in_memory());
    let s = session(&snap, "codex:default:cx-sum");
    assert_eq!(s.cache_read_tokens, None, "{:?}", snap.warnings);
    assert!(
        s.model_usage
            .iter()
            .flatten()
            .all(|m| m.cache_read_tokens.is_none()),
        "{:?}",
        s.model_usage
    );
    let drops = snap
        .warnings
        .iter()
        .filter(|w| w.starts_with("Codex: cache counters of 1 response record"))
        .count();
    assert_eq!(drops, 1, "{:?}", snap.warnings);
}

/// Copilot: each usage event passes the record cache check before summing, with one
/// content-free warning per file.
#[test]
fn copilot_checks_every_usage_record() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let events: String = [
        json!({"type": "session.start", "timestamp": NOW - 100.0, "data": {"sessionId": "cop", "selectedModel": "demo"}}),
        json!({"type": "assistant.usage", "timestamp": NOW - 90.0, "data": {"model": "demo", "inputTokens": 10, "outputTokens": 3}}),
        json!({"type": "assistant.usage", "timestamp": NOW - 80.0, "data": {"model": "demo", "cacheReadTokens": 100, "outputTokens": 4}}),
    ]
    .iter()
    .map(|e| format!("{e}\n"))
    .collect();
    write(
        &home.join(".copilot/session-state/cop/events.jsonl"),
        events,
    );
    let snap = scan(&home, &MetadataCache::in_memory());
    let s = session(&snap, "copilot-cli:default:cop");
    assert_eq!(
        (s.input_tokens, s.output_tokens, s.cache_read_tokens),
        (Some(10), Some(7), None)
    );
    let drops: Vec<_> = snap
        .warnings
        .iter()
        .filter(|w| w.starts_with("Copilot CLI: cache counters of 1 usage event"))
        .collect();
    assert_eq!(drops.len(), 1, "{:?}", snap.warnings);
    assert!(
        !snap
            .warnings
            .iter()
            .any(|w| w.contains("violated contract")),
        "the adapter drops the record before the registry has to: {:?}",
        snap.warnings
    );
}
