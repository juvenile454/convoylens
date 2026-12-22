//! Codex: locations (`CODEX_HOME`, `CODEX_SQLITE_HOME`), versioned state database
//! selection, cold `.jsonl.zst` rollouts, archives, duplicate threads and store status.
//!
//! Every fixture is SYNTHETIC (generated here or embedded; the embedded zstd frame was
//! produced once from a synthetic rollout with the libzstd CLI, level 3, no checksum, single
//! frame with content size — the way Codex writes cold rollouts).
// Several fixtures need Unix symlinks or compare exact Unix path strings.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

mod common;

use common::kit::{
    WAL_STATES, WalState, apply_checkpointed, assert_absent, collect_channels_with, dir_inventory,
    pin_mtimes, sessions_json, set_wal_state,
};
use convoylens_adapters::codex::CodexAdapter;
use convoylens_adapters::common::{Adapter, Presence};
use convoylens_adapters::locations::{HostOs, Origin, Role, ScanEnv};
use convoylens_adapters::{AdapterRegistry, MetadataCache};
use convoylens_core::model::{CollectionSnapshot, Session, Status};
use convoylens_core::sources::{StoreReport, StoreStatus};
use rusqlite::Connection;
use ruzstd::encoding::{CompressionLevel, compress_to_vec};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const NOW: f64 = 1_796_918_400.0;

const CANARY_PREFIX: &str = "CANARY_PORT_CODEX_FORBIDDEN_";
const CANARY_TITLE: &str = "CANARY_PORT_CODEX_FORBIDDEN_TITLE_03";
const CANARY_FIRST: &str = "CANARY_PORT_CODEX_FORBIDDEN_FIRSTMSG_04";
const CANARY_PREVIEW: &str = "CANARY_PORT_CODEX_FORBIDDEN_PREVIEW_05";
const CANARY_CONTENT: &str = "CANARY_PORT_CODEX_FORBIDDEN_CONTENT_06";
const CANARY_AUTH: &str = "CANARY_PORT_CODEX_FORBIDDEN_AUTH_07";
const CANARY_OTHER_DB: &str = "CANARY_PORT_CODEX_FORBIDDEN_OTHERDB_08";
const CANARY_CONFIG: &str = "CANARY_PORT_CODEX_FORBIDDEN_CONFIG_09";

/// A synthetic rollout written by the libzstd CLI (`zstd -3 --no-check`): one frame, content
/// size 962 B, decoded to the five JSONL lines the assertions below describe (session
/// `zst-libzstd-1`, model `gpt-5-zst`, cumulative 1800 in / 200 out / 600 cached / 80
/// reasoning, context window 128000, `task_complete`; two lines carry content canaries).
const LIBZSTD_ROLLOUT: &[u8] = &[
    0x28, 0xb5, 0x2f, 0xfd, 0x60, 0xc2, 0x02, 0x2d, 0x0c, 0x00, 0xa6, 0x15, 0x45, 0x25, 0x20, 0x8f,
    0x9b, 0x03, 0x40, 0x7e, 0x64, 0x4d, 0xd8, 0x1b, 0x6d, 0xf6, 0x17, 0xe4, 0x62, 0xbb, 0xc5, 0x96,
    0xfc, 0x2d, 0x74, 0x61, 0xaa, 0x85, 0xdd, 0x68, 0xb8, 0xef, 0xc9, 0x61, 0x84, 0x2a, 0x09, 0x02,
    0xc8, 0x00, 0x40, 0x36, 0x00, 0x3a, 0x00, 0x40, 0x00, 0xcc, 0xd3, 0x6c, 0x89, 0x88, 0x10, 0xd3,
    0x6c, 0xb9, 0xfb, 0x13, 0x7f, 0x71, 0x7f, 0xe0, 0x84, 0x2a, 0x50, 0xfa, 0x3a, 0xec, 0x8d, 0x9e,
    0x9c, 0x91, 0x79, 0xf9, 0xee, 0x2b, 0x55, 0xfa, 0xeb, 0x10, 0xaa, 0xda, 0x50, 0xa7, 0x4c, 0xa2,
    0x8c, 0x69, 0x8c, 0x69, 0x9a, 0xb6, 0xbb, 0x4b, 0x11, 0x6c, 0xde, 0x28, 0xf6, 0x2f, 0x01, 0xa7,
    0xcc, 0x47, 0x46, 0xca, 0x6b, 0xb6, 0x30, 0x03, 0x4c, 0x4b, 0x93, 0xbb, 0x43, 0xfb, 0xcc, 0xe8,
    0xeb, 0xac, 0xfb, 0x62, 0x5b, 0x4e, 0xe7, 0xc9, 0x89, 0x6a, 0xc6, 0xa8, 0xaa, 0x6b, 0xa3, 0x69,
    0x58, 0x43, 0xef, 0x3e, 0xad, 0xc5, 0x8b, 0x50, 0x3b, 0x4b, 0x31, 0x27, 0x09, 0xc0, 0x89, 0xbd,
    0x13, 0x2d, 0x2b, 0x0c, 0x40, 0x71, 0xbe, 0xce, 0x02, 0xcd, 0x01, 0xb2, 0x13, 0xc8, 0xbc, 0x92,
    0xda, 0x8a, 0xd9, 0x13, 0x8e, 0x5e, 0xcb, 0xb5, 0xd8, 0x00, 0xa6, 0x4f, 0x12, 0x81, 0x48, 0x22,
    0x0a, 0x06, 0x4f, 0xd2, 0x00, 0xf1, 0x22, 0x90, 0x83, 0x83, 0x84, 0x02, 0x06, 0x05, 0x84, 0x37,
    0xa0, 0x0b, 0x8f, 0xf7, 0xc0, 0xf0, 0x88, 0x3c, 0x0c, 0xee, 0xde, 0x32, 0xda, 0x8e, 0x6f, 0x59,
    0x4e, 0x89, 0x77, 0x6a, 0xaa, 0xea, 0x68, 0xcc, 0x05, 0x8c, 0xaa, 0xfa, 0xf6, 0x42, 0x52, 0x34,
    0x9d, 0x57, 0xc1, 0x50, 0xa0, 0x6a, 0x8e, 0xa6, 0x39, 0x18, 0x83, 0x60, 0xcf, 0xfe, 0x52, 0x81,
    0x37, 0x91, 0x51, 0x4e, 0x86, 0x3b, 0x05, 0xbc, 0x67, 0x27, 0x1c, 0xe8, 0xb0, 0xa6, 0xe6, 0x97,
    0x2a, 0x81, 0x3b, 0x53, 0x92, 0x8c, 0xbf, 0x50, 0xaf, 0x19, 0x42, 0x5f, 0x53, 0x42, 0xc6, 0xaf,
    0x07, 0x2e, 0x20, 0x90, 0x02, 0x09, 0x8a, 0xea, 0x0e, 0x63, 0x0a, 0xe3, 0xe8, 0x5c, 0x59, 0xb3,
    0x74, 0x1f, 0x0b, 0x63, 0x90, 0xf4, 0xe2, 0xa0, 0x61, 0x2f, 0x70, 0x13, 0x6e, 0x08, 0xc5, 0xd9,
    0x36, 0xc2, 0xba, 0x71, 0xb1, 0xb2, 0xf7, 0xcc, 0x3d, 0x3a, 0x57, 0xf8, 0x71, 0xd7, 0x07, 0x93,
    0x51, 0x05, 0x23, 0x04, 0xb0, 0x2b, 0xf8, 0xe3, 0x0b, 0x47, 0xb8, 0x65, 0x7f, 0xc1, 0x2b, 0x05,
    0x0a, 0x76, 0x06, 0xf8, 0xe4, 0x5b, 0x77, 0x93, 0x01, 0x52, 0xa5, 0x08, 0xd6, 0x09, 0xf2, 0xd7,
    0xb1, 0x1e, 0x24, 0x15, 0xe0, 0x2d, 0xc7, 0x27, 0x9f, 0x89, 0xb5, 0x57, 0x48, 0x4e, 0xba, 0x4b,
    0x43, 0x54, 0x15, 0x70, 0x11, 0x5a, 0x43, 0xb6, 0x0e, 0xe4, 0xdb, 0x93, 0x2b, 0xce, 0x03,
];

// ---------------------------------------------------------------------------------------------
// Fixture helpers
// ---------------------------------------------------------------------------------------------

fn setup() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    (dir, home)
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

struct Thread {
    id: &'static str,
    updated: i64,
    model: Option<&'static str>,
    tokens: i64,
    rollout_path: Option<String>,
    archived: bool,
    name: Option<&'static str>,
}

fn thread(id: &'static str, updated: i64) -> Thread {
    Thread {
        id,
        updated,
        model: None,
        tokens: 0,
        rollout_path: None,
        archived: false,
        name: None,
    }
}

/// A `state_<N>.sqlite` with the Codex `threads` layout (subset) and canaries in the three
/// prompt-derived columns.
fn create_state_db(path: &Path, threads: &[Thread]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(path);
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE threads (
            id TEXT PRIMARY KEY, rollout_path TEXT, created_at INTEGER, updated_at INTEGER,
            model TEXT, tokens_used INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0,
            name TEXT, cwd TEXT,
            title TEXT NOT NULL DEFAULT '', first_user_message TEXT NOT NULL DEFAULT '',
            preview TEXT NOT NULL DEFAULT ''
        );",
    )
    .unwrap();
    for t in threads {
        conn.execute(
            "INSERT INTO threads (id, rollout_path, created_at, updated_at, model, tokens_used,
                archived, name, cwd, title, first_user_message, preview)
             VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?6, ?7, '/synthetic/project', ?8, ?9, ?10)",
            rusqlite::params![
                t.id,
                t.rollout_path,
                t.updated,
                t.model,
                t.tokens,
                t.archived as i64,
                t.name,
                CANARY_TITLE,
                CANARY_FIRST,
                CANARY_PREVIEW,
            ],
        )
        .unwrap();
    }
}

/// A SQLite database without the columns the adapter needs (no `id`), plus a canary column.
fn create_incompatible_db(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("CREATE TABLE threads (thread_ref TEXT, stamp INTEGER, title TEXT);")
        .unwrap();
    conn.execute(
        "INSERT INTO threads VALUES ('t', 1, ?1)",
        rusqlite::params![CANARY_TITLE],
    )
    .unwrap();
}

/// A rollout with a canary content line; cumulative usage `input`/`output`, last record at
/// `now - age`.
fn rollout(id: &str, age: f64, model: Option<&str>, input: u64, output: u64) -> String {
    let at = NOW - age;
    let mut lines = vec![serde_json::json!({
        "timestamp": at - 30.0,
        "type": "session_meta",
        "payload": {"id": id, "cwd": "/synthetic/project", "cli_version": "0.166.0"}
    })];
    if let Some(model) = model {
        lines.push(serde_json::json!({
            "timestamp": at - 20.0,
            "type": "turn_context",
            "payload": {"turn_id": "t1", "model": model, "model_context_window": 200000}
        }));
    }
    lines.push(serde_json::json!({
        "timestamp": at - 10.0,
        "type": "response_item",
        "payload": {"content": CANARY_CONTENT}
    }));
    lines.push(serde_json::json!({
        "timestamp": at,
        "type": "event_msg",
        "payload": {
            "type": "token_count",
            "info": {
                "total_token_usage": {
                    "input_tokens": input, "output_tokens": output, "total_tokens": input + output
                },
                "last_token_usage": {
                    "input_tokens": input, "output_tokens": output, "total_tokens": input + output
                }
            }
        }
    }));
    lines.push(serde_json::json!({
        "timestamp": at + 1.0,
        "type": "event_msg",
        "payload": {"type": "task_complete"}
    }));
    lines
        .iter()
        .map(|l| format!("{l}\n"))
        .collect::<Vec<_>>()
        .concat()
}

fn zst(text: &str) -> Vec<u8> {
    compress_to_vec(text.as_bytes(), CompressionLevel::Fastest)
}

/// A zstd frame of `blocks` RLE blocks of 128 KiB each (a few bytes per block): a
/// decompression bomb that decodes to `blocks * 128 KiB` of `x` (no newline).
fn rle_bomb(blocks: usize) -> Vec<u8> {
    let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x38];
    for i in 0..blocks {
        let last = u32::from(i + 1 == blocks);
        let header = (131_072u32 << 3) | (1 << 1) | last;
        frame.extend_from_slice(&header.to_le_bytes()[..3]);
        frame.push(b'x');
    }
    frame
}

fn codex_registry() -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(CodexAdapter));
    registry
}

fn scan(env: &ScanEnv) -> CollectionSnapshot {
    codex_registry().collect_snapshot_with_env(env, Some(NOW), None)
}

fn stores(snap: &CollectionSnapshot) -> &[StoreReport] {
    &snap
        .adapters
        .iter()
        .find(|a| a.id == "codex")
        .expect("codex adapter result")
        .stores
}

fn session<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    let full = format!("codex:default:{id}");
    snap.sessions
        .iter()
        .find(|s| s.id == full)
        .unwrap_or_else(|| {
            panic!(
                "session {full} missing; have {:?}; warnings {:?}",
                snap.sessions.iter().map(|s| &s.id).collect::<Vec<_>>(),
                snap.warnings
            )
        })
}

fn has_session(snap: &CollectionSnapshot, id: &str) -> bool {
    let full = format!("codex:default:{id}");
    snap.sessions.iter().any(|s| s.id == full)
}

/// The store report whose file name or folder name is `name`.
fn store_named<'a>(snap: &'a CollectionSnapshot, name: &str) -> &'a StoreReport {
    stores(snap)
        .iter()
        .find(|s| s.path.display_local().rsplit(['/', '\\']).next() == Some(name))
        .unwrap_or_else(|| panic!("no store {name}: {:#?}", stores(snap)))
}

fn is_recognized(report: &StoreReport) -> bool {
    matches!(report.status, StoreStatus::Recognized { .. })
}

fn unknown_format_warnings(snap: &CollectionSnapshot) -> Vec<&String> {
    snap.warnings
        .iter()
        .filter(|w| w.contains("format is not recognized"))
        .collect()
}

fn all_text(snap: &CollectionSnapshot) -> String {
    serde_json::to_string(snap).unwrap() + &snap.warnings.join("\n")
}

// ---------------------------------------------------------------------------------------------
// State database version selection
// ---------------------------------------------------------------------------------------------

#[test]
fn v5_alone_is_read_with_honest_zero_token_handling() {
    let (_dir, home) = setup();
    let db = home.join(".codex").join("state_5.sqlite");
    let mut a = thread("db-1", 1_796_918_000);
    a.model = Some("gpt-5");
    a.tokens = 1234;
    a.name = Some("Synthetic thread name");
    create_state_db(&db, &[a, thread("db-2", 1_796_917_000)]);

    let snap = scan(&ScanEnv::isolated(&home));
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    let first = session(&snap, "db-1");
    assert_eq!(first.model.as_deref(), Some("gpt-5"));
    assert_eq!(first.total_tokens_reported, Some(1234));
    assert_eq!(first.input_tokens, None, "no breakdown in the state DB");
    assert_eq!(first.path, db.to_string_lossy());
    // `tokens_used` defaults to 0 in the table: 0 is "not recorded", shown as None.
    assert_eq!(session(&snap, "db-2").total_tokens_reported, None);
    assert_eq!(session(&snap, "db-2").input_tokens, None);

    let store = store_named(&snap, "state_5.sqlite");
    assert!(
        matches!(&store.status, StoreStatus::Recognized { format } if format.contains("state_5"))
    );
    assert_eq!(store.note, None);
    assert_eq!(stores(&snap).len(), 1, "{:#?}", stores(&snap));
    assert!(snap.adapters.iter().any(|a| a.id == "codex" && a.detected));
    assert_absent(
        &[("snapshot and warnings", &all_text(&snap))],
        &[CANARY_PREFIX],
    );
}

#[test]
fn v5_plus_incompatible_v6_reports_unknown_format_and_falls_back() {
    let (_dir, home) = setup();
    let codex = home.join(".codex");
    create_state_db(
        &codex.join("state_5.sqlite"),
        &[thread("old-5", 1_796_918_000)],
    );
    create_incompatible_db(&codex.join("state_6.sqlite"));

    let snap = scan(&ScanEnv::isolated(&home));
    let newer = store_named(&snap, "state_6.sqlite");
    assert!(
        matches!(&newer.status, StoreStatus::UnknownFormat { expected } if expected.contains("threads")),
        "{newer:?}"
    );
    let older = store_named(&snap, "state_5.sqlite");
    assert!(is_recognized(older), "{older:?}");
    assert!(
        older
            .note
            .as_deref()
            .is_some_and(|n| n.contains("state_6") && n.contains("older")),
        "fallback must be visibly marked: {older:?}"
    );
    // Exactly one warning for the unknown store, built by the shared helper (no content).
    let warnings = unknown_format_warnings(&snap);
    assert_eq!(warnings.len(), 1, "{:?}", snap.warnings);
    assert!(warnings[0].starts_with("Codex: store found at ~/.codex/state_6.sqlite"));
    // The fallback database is the one read; its path goes to the DB-only session.
    assert_eq!(
        session(&snap, "old-5").path,
        codex.join("state_5.sqlite").to_string_lossy()
    );
    assert!(snap.adapters.iter().any(|a| a.id == "codex" && a.detected));
    assert_absent(
        &[("snapshot and warnings", &all_text(&snap))],
        &[CANARY_PREFIX],
    );
}

#[test]
fn a_newer_file_that_is_not_sqlite_is_unknown_format_too() {
    let (_dir, home) = setup();
    let codex = home.join(".codex");
    create_state_db(
        &codex.join("state_5.sqlite"),
        &[thread("old-5", 1_796_918_000)],
    );
    write(
        &codex.join("state_7.sqlite"),
        format!("not a database {CANARY_OTHER_DB}"),
    );
    // A database with an `id` but no timestamp column is not usable either.
    let conn = Connection::open(codex.join("state_6.sqlite")).unwrap();
    conn.execute_batch("CREATE TABLE threads (id TEXT, label TEXT);")
        .unwrap();
    drop(conn);

    let snap = scan(&ScanEnv::isolated(&home));
    for name in ["state_7.sqlite", "state_6.sqlite"] {
        assert!(
            matches!(
                store_named(&snap, name).status,
                StoreStatus::UnknownFormat { .. }
            ),
            "{name}"
        );
    }
    assert_eq!(
        unknown_format_warnings(&snap).len(),
        2,
        "{:?}",
        snap.warnings
    );
    assert!(
        store_named(&snap, "state_5.sqlite")
            .note
            .as_deref()
            .is_some_and(|n| n.contains("state_7")),
        "note names the newest unrecognized version"
    );
    assert!(has_session(&snap, "old-5"));
    assert_absent(
        &[("snapshot and warnings", &all_text(&snap))],
        &[CANARY_PREFIX],
    );
}

#[test]
fn unknown_format_without_a_fallback_shows_no_sessions_from_it() {
    let (_dir, home) = setup();
    create_incompatible_db(&home.join(".codex").join("state_6.sqlite"));
    let snap = scan(&ScanEnv::isolated(&home));
    assert!(snap.sessions.is_empty());
    assert!(matches!(
        store_named(&snap, "state_6.sqlite").status,
        StoreStatus::UnknownFormat { .. }
    ));
    assert_eq!(unknown_format_warnings(&snap).len(), 1);
    // Only an unrecognized store: the adapter is not "detected".
    assert!(snap.adapters.iter().any(|a| a.id == "codex" && !a.detected));
}

#[test]
fn versions_are_ordered_numerically_not_alphabetically() {
    let (_dir, home) = setup();
    let codex = home.join(".codex");
    create_state_db(
        &codex.join("state_5.sqlite"),
        &[thread("v5-thread", 1_796_918_000)],
    );
    create_state_db(
        &codex.join("state_9.sqlite"),
        &[thread("v9-thread", 1_796_918_000)],
    );
    create_state_db(
        &codex.join("state_10.sqlite"),
        &[thread("v10-thread", 1_796_918_000)],
    );
    // Names that are not versions of the state database are ignored.
    create_state_db(&codex.join("state_010.sqlite"), &[thread("zero-pad", 1)]);
    create_state_db(&codex.join("state_x.sqlite"), &[thread("letters", 1)]);
    create_state_db(&codex.join("state_11.sqlite.bak"), &[thread("backup", 1)]);

    let snap = scan(&ScanEnv::isolated(&home));
    assert!(has_session(&snap, "v10-thread"));
    for other in ["v9-thread", "v5-thread", "zero-pad", "letters", "backup"] {
        assert!(!has_session(&snap, other), "{other} must not be read");
    }
    assert_eq!(stores(&snap).len(), 1, "{:#?}", stores(&snap));
    assert!(matches!(
        &store_named(&snap, "state_10.sqlite").status,
        StoreStatus::Recognized { format } if format.contains("state_10")
    ));
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
}

#[test]
fn an_empty_but_compatible_database_is_recognized_empty() {
    let (_dir, home) = setup();
    create_state_db(&home.join(".codex").join("state_5.sqlite"), &[]);
    let snap = scan(&ScanEnv::isolated(&home));
    assert!(snap.sessions.is_empty());
    assert!(matches!(
        store_named(&snap, "state_5.sqlite").status,
        StoreStatus::RecognizedEmpty { .. }
    ));
    assert!(snap.adapters.iter().any(|a| a.id == "codex" && a.detected));
}

#[cfg(unix)]
#[test]
fn a_linked_state_database_is_rejected_with_a_visible_reason() {
    use std::os::unix::fs::symlink;
    let (dir, home) = setup();
    let real = dir.path().join("elsewhere.sqlite");
    create_state_db(&real, &[thread("linked", 1_796_918_000)]);
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    symlink(&real, home.join(".codex").join("state_5.sqlite")).unwrap();

    let snap = scan(&ScanEnv::isolated(&home));
    assert!(!has_session(&snap, "linked"));
    assert!(matches!(
        store_named(&snap, "state_5.sqlite").status,
        StoreStatus::Rejected { .. }
    ));
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("Codex state database not read")),
        "{:?}",
        snap.warnings
    );
}

// ---------------------------------------------------------------------------------------------
// DB-only sessions
// ---------------------------------------------------------------------------------------------

#[test]
fn db_only_sessions_carry_the_real_database_path_or_the_resolved_rollout() {
    let (_dir, home) = setup();
    let codex = home.join(".codex");
    let db = codex.join("state_6.sqlite");
    let sessions = codex.join("sessions").join("2026").join("12");

    // The rollout the database names exists only in its cold form and carries no session
    // meta record, so the thread stays DB-only; its path is resolved to the existing file.
    let recorded = sessions.join("rollout-2026-12-10T10-00-00-cold-only.jsonl");
    let cold_path = sessions.join("rollout-2026-12-10T10-00-00-cold-only.jsonl.zst");
    write(
        &cold_path,
        zst(r#"{"timestamp":1796917000,"type":"event_msg","payload":{"type":"token_count"}}"#),
    );
    let mut with_path = thread("cold-only", 1_796_918_000);
    with_path.rollout_path = Some(recorded.to_string_lossy().into_owned());
    let mut foreign = thread("foreign-path", 1_796_918_000);
    foreign.rollout_path = Some("/elsewhere/old-machine/rollout-x.jsonl".to_string());
    create_state_db(&db, &[with_path, foreign, thread("no-path", 1_796_918_000)]);

    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(
        session(&snap, "cold-only").path,
        cold_path.to_string_lossy()
    );
    assert_eq!(
        session(&snap, "foreign-path").path,
        "/elsewhere/old-machine/rollout-x.jsonl",
        "a recorded path outside every scanned home is shown as recorded, never opened"
    );
    assert_eq!(session(&snap, "no-path").path, db.to_string_lossy());
}

// ---------------------------------------------------------------------------------------------
// CODEX_HOME, CODEX_SQLITE_HOME and several homes
// ---------------------------------------------------------------------------------------------

#[test]
fn location_candidates_follow_the_environment_and_stay_pure() {
    let (dir, home) = setup();
    let isolated = ScanEnv::isolated(&home);
    let default = CodexAdapter.location_candidates(&isolated);
    assert_eq!(default.len(), 1);
    assert_eq!(default[0].path, home.join(".codex"));
    assert_eq!(default[0].origin, Origin::Default);
    assert_eq!(default[0].role, Role::AgentRoot);

    let ext = dir.path().join("ext-codex");
    let sqlite = dir.path().join("ext-sqlite");
    let env = ScanEnv::isolated(&home)
        .with_var("CODEX_HOME", ext.as_os_str())
        .with_var("CODEX_SQLITE_HOME", sqlite.as_os_str());
    let found: Vec<_> = CodexAdapter
        .location_candidates(&env)
        .into_iter()
        .map(|c| (c.path, c.origin, c.role))
        .collect();
    assert_eq!(
        found,
        vec![
            (home.join(".codex"), Origin::Default, Role::AgentRoot),
            (ext.clone(), Origin::env("CODEX_HOME"), Role::AgentRoot),
            (
                sqlite.clone(),
                Origin::env("CODEX_SQLITE_HOME"),
                Role::SqliteDir
            ),
        ]
    );
    // Pure: none of the directories was created or touched.
    assert!(!ext.exists() && !sqlite.exists());
}

#[test]
fn relative_or_network_values_are_dropped_before_any_access() {
    let (_dir, home) = setup();
    let relative = ScanEnv::isolated(&home)
        .with_var(
            "CODEX_HOME",
            "relative/CANARY_PORT_CODEX_FORBIDDEN_ENV_VALUE",
        )
        .with_var("CODEX_SQLITE_HOME", "also/relative");
    assert_eq!(CodexAdapter.location_candidates(&relative).len(), 1);
    let snap = scan(&relative);
    for name in ["CODEX_HOME", "CODEX_SQLITE_HOME"] {
        assert!(
            snap.warnings
                .iter()
                .any(|w| w == &format!("Environment variable {name} ignored: not an absolute path")),
            "{:?}",
            snap.warnings
        );
    }
    assert!(!all_text(&snap).contains("CANARY_PORT_CODEX_FORBIDDEN_ENV_VALUE"));
}

/// Windows and macOS conventions are checked as pure unit tests with an explicit OS.
#[test]
fn windows_and_macos_values_are_judged_by_their_own_conventions() {
    let home = Path::new("/synthetic-home");
    let windows = ScanEnv::isolated(home)
        .with_os(HostOs::Windows)
        .with_var("CODEX_HOME", r"D:\Synthetic\codex")
        .with_var(
            "CODEX_SQLITE_HOME",
            r"\\synthetic-server.invalid\share\sqlite",
        );
    let candidates = CodexAdapter.location_candidates(&windows);
    assert!(
        candidates
            .iter()
            .any(|c| c.origin == Origin::env("CODEX_HOME")
                && c.path == Path::new(r"D:\Synthetic\codex")),
        "{candidates:?}"
    );
    assert!(
        !candidates
            .iter()
            .any(|c| c.origin == Origin::env("CODEX_SQLITE_HOME")),
        "a network path is not a candidate"
    );
    assert!(
        windows
            .ignored_vars()
            .iter()
            .any(|(name, _)| *name == "CODEX_SQLITE_HOME")
    );

    let mac = ScanEnv::isolated(home).with_os(HostOs::Macos);
    let candidates = CodexAdapter.location_candidates(&mac);
    assert_eq!(
        candidates[0].path,
        home.join(".codex"),
        "no platform folder for Codex"
    );
}

#[test]
fn codex_sqlite_home_supplies_the_database_and_pairs_with_the_default_home() {
    let (dir, home) = setup();
    let codex = home.join(".codex");
    let sqlite = dir.path().join("sqlite-home");
    write(
        &codex.join("sessions/2026/12/rollout-sq.jsonl"),
        rollout("sq-1", 600.0, None, 100, 10),
    );
    let mut row = thread("sq-1", 1_796_918_000);
    row.model = Some("gpt-from-sqlite-home");
    let mut only = thread("sq-only", 1_796_917_000);
    only.tokens = 77;
    create_state_db(&sqlite.join("state_5.sqlite"), &[row, only]);
    // The default home has a stale database of its own; the paired directory goes first.
    let mut stale = thread("sq-1", 1_796_900_000);
    stale.model = Some("gpt-from-default-home");
    create_state_db(&codex.join("state_5.sqlite"), &[stale]);

    let env = ScanEnv::isolated(&home).with_var("CODEX_SQLITE_HOME", sqlite.as_os_str());
    let snap = scan(&env);
    assert_eq!(
        session(&snap, "sq-1").model.as_deref(),
        Some("gpt-from-sqlite-home")
    );
    assert_eq!(session(&snap, "sq-1").input_tokens, Some(100));
    assert_eq!(
        session(&snap, "sq-only").path,
        sqlite.join("state_5.sqlite").to_string_lossy()
    );
    let reports: Vec<_> = stores(&snap)
        .iter()
        .filter(|s| s.path.display_local().ends_with("state_5.sqlite"))
        .collect();
    assert_eq!(reports.len(), 2, "{reports:#?}");
    assert!(
        reports
            .iter()
            .any(|s| s.origin == Origin::env("CODEX_SQLITE_HOME") && is_recognized(s))
    );
    assert!(
        reports
            .iter()
            .any(|s| s.origin == Origin::Default && is_recognized(s))
    );
    // In shareable output the external folder is replaced by its origin label.
    let shared = serde_json::to_string(
        &codex_registry()
            .shareable_snapshot_json(&snap, &env)
            .unwrap(),
    )
    .unwrap();
    assert!(
        !shared.contains(sqlite.to_string_lossy().as_ref()),
        "{shared}"
    );
    assert!(shared.contains("CODEX_SQLITE_HOME"), "{shared}");
}

#[test]
fn codex_sqlite_home_belongs_to_codex_home_of_the_same_environment() {
    let (dir, home) = setup();
    let ext = dir.path().join("ext-codex");
    let sqlite = dir.path().join("sqlite-home");
    write(
        &ext.join("sessions/rollout-pair.jsonl"),
        rollout("pair-1", 600.0, None, 50, 5),
    );
    let mut paired = thread("pair-1", 1_796_900_000);
    paired.model = Some("gpt-paired");
    create_state_db(&sqlite.join("state_5.sqlite"), &[paired]);
    // The default home knows the thread too (newer), but belongs to another environment.
    let mut other = thread("pair-1", 1_796_918_000);
    other.model = Some("gpt-default-home");
    create_state_db(&home.join(".codex/state_5.sqlite"), &[other]);

    let env = ScanEnv::isolated(&home)
        .with_var("CODEX_HOME", ext.as_os_str())
        .with_var("CODEX_SQLITE_HOME", sqlite.as_os_str());
    let snap = scan(&env);
    assert_eq!(
        session(&snap, "pair-1").model.as_deref(),
        Some("gpt-paired")
    );
    assert_eq!(session(&snap, "pair-1").input_tokens, Some(50));
}

#[test]
fn the_same_thread_in_several_homes_is_one_session_by_the_v6_rules() {
    let (dir, home) = setup();
    let ext = dir.path().join("ext-codex");
    let env = ScanEnv::isolated(&home).with_var("CODEX_HOME", ext.as_os_str());

    // (a) Newer database format wins over a newer `updated_at`; totals are never summed.
    let mut d = thread("dup-a", 1_796_918_000);
    d.tokens = 111;
    let mut x = thread("dup-a", 1_796_900_000);
    x.tokens = 222;
    create_state_db(&home.join(".codex/state_5.sqlite"), &[d]);
    create_state_db(&ext.join("state_6.sqlite"), &[x]);
    let snap = scan(&env);
    assert_eq!(session(&snap, "dup-a").total_tokens_reported, Some(222));

    // (b) Same format: the newer `updated_at` wins.
    let mut d = thread("dup-b", 1_796_900_000);
    d.tokens = 111;
    let mut x = thread("dup-b", 1_796_918_000);
    x.tokens = 222;
    create_state_db(&home.join(".codex/state_5.sqlite"), &[d]);
    create_state_db(&ext.join("state_5.sqlite"), &[x]);
    std::fs::remove_file(ext.join("state_6.sqlite")).unwrap();
    let snap = scan(&env);
    assert_eq!(session(&snap, "dup-b").total_tokens_reported, Some(222));

    // (c) Everything equal: the smaller path key wins, whichever home is listed first.
    let mut d = thread("dup-c", 1_796_918_000);
    d.tokens = 111;
    let mut x = thread("dup-c", 1_796_918_000);
    x.tokens = 222;
    std::fs::remove_file(home.join(".codex/state_5.sqlite")).unwrap();
    std::fs::remove_file(ext.join("state_5.sqlite")).unwrap();
    create_state_db(&home.join(".codex/state_5.sqlite"), &[d]);
    create_state_db(&ext.join("state_5.sqlite"), &[x]);
    let snap = scan(&env);
    let keys = [
        home.join(".codex/state_5.sqlite")
            .to_string_lossy()
            .into_owned(),
        ext.join("state_5.sqlite").to_string_lossy().into_owned(),
    ];
    let winner = if keys[0] < keys[1] { 111 } else { 222 };
    assert_eq!(session(&snap, "dup-c").total_tokens_reported, Some(winner));
    assert_eq!(
        snap.sessions
            .iter()
            .filter(|s| s.id == "codex:default:dup-c")
            .count(),
        1
    );
}

#[test]
fn rollouts_of_the_same_thread_in_two_homes_are_not_summed() {
    let (dir, home) = setup();
    let ext = dir.path().join("ext-codex");
    write(
        &home.join(".codex/sessions/rollout-d.jsonl"),
        rollout("dup-r", 5_000.0, None, 100, 10),
    );
    write(
        &ext.join("sessions/rollout-x.jsonl"),
        rollout("dup-r", 600.0, None, 5_000, 500),
    );
    let env = ScanEnv::isolated(&home).with_var("CODEX_HOME", ext.as_os_str());
    let snap = scan(&env);
    let s = session(&snap, "dup-r");
    assert_eq!((s.input_tokens, s.output_tokens), (Some(5_000), Some(500)));
    assert_eq!(
        snap.sessions
            .iter()
            .filter(|s| s.id == "codex:default:dup-r")
            .count(),
        1
    );
}

#[cfg(unix)]
#[test]
fn an_alias_of_the_default_home_is_read_once() {
    use std::os::unix::fs::symlink;
    let (dir, home) = setup();
    write(
        &home.join(".codex/sessions/rollout-a.jsonl"),
        rollout("alias-1", 600.0, None, 100, 10),
    );
    create_state_db(
        &home.join(".codex/state_5.sqlite"),
        &[thread("alias-db", 1_796_918_000)],
    );
    let alias = dir.path().join("codex-alias");
    symlink(home.join(".codex"), &alias).unwrap();
    let env = ScanEnv::isolated(&home).with_var("CODEX_HOME", alias.as_os_str());
    let snap = scan(&env);
    assert!(has_session(&snap, "alias-1") && has_session(&snap, "alias-db"));
    assert_eq!(
        stores(&snap)
            .iter()
            .filter(|s| s.path.display_local().ends_with("state_5.sqlite"))
            .count(),
        1,
        "{:#?}",
        stores(&snap)
    );
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
}

#[test]
fn detect_sees_every_kind_of_codex_store() {
    let (_dir, home) = setup();
    let env = ScanEnv::isolated(&home);
    assert_eq!(CodexAdapter.detect(&env), Presence::Absent);
    create_state_db(&home.join(".codex/state_12.sqlite"), &[]);
    assert!(
        CodexAdapter.detect(&env).is_present(),
        "a newer version alone"
    );
    std::fs::remove_file(home.join(".codex/state_12.sqlite")).unwrap();
    std::fs::create_dir_all(home.join(".codex/archived_sessions")).unwrap();
    assert!(
        CodexAdapter.detect(&env).is_present(),
        "archive folder alone"
    );
}

// ---------------------------------------------------------------------------------------------
// Archive
// ---------------------------------------------------------------------------------------------

#[test]
fn archived_rollouts_and_threads_are_ended() {
    let (_dir, home) = setup();
    let codex = home.join(".codex");
    write(
        &codex.join("archived_sessions/rollout-2026-12-10T10-00-00-arch-1.jsonl"),
        rollout("arch-1", 120.0, Some("gpt-5"), 100, 10),
    );
    write(
        &codex.join("archived_sessions/rollout-2026-12-10T10-00-01-arch-2.jsonl.zst"),
        zst(&rollout("arch-2", 100.0, Some("gpt-5"), 200, 20)),
    );
    write(
        &codex.join("sessions/rollout-2026-12-16T09-00-00-live-1.jsonl"),
        rollout("live-1", 120.0, Some("gpt-5"), 300, 30),
    );
    write(
        &codex.join("sessions/rollout-2026-12-16T09-00-01-flagged.jsonl"),
        rollout("flagged", 120.0, Some("gpt-5"), 400, 40),
    );
    let mut archived_row = thread("arch-db", 1_796_918_000);
    archived_row.archived = true;
    let mut flagged_row = thread("flagged", 1_796_918_000);
    flagged_row.archived = true;
    create_state_db(
        &codex.join("state_5.sqlite"),
        &[archived_row, flagged_row, thread("live-1", 1_796_918_000)],
    );

    let snap = scan(&ScanEnv::isolated(&home));
    for id in ["arch-1", "arch-2", "arch-db", "flagged"] {
        assert_eq!(session(&snap, id).status, Status::Ended, "{id}");
    }
    assert_eq!(session(&snap, "live-1").status, Status::Recent);
    assert_eq!(session(&snap, "arch-2").input_tokens, Some(200));
    let archive = store_named(&snap, "archived_sessions");
    assert!(is_recognized(archive));
    assert_eq!(
        archive.note.as_deref(),
        Some("archived sessions (finished)")
    );
    assert!(is_recognized(store_named(&snap, "sessions")));
}

// ---------------------------------------------------------------------------------------------
// zstd rollouts
// ---------------------------------------------------------------------------------------------

#[test]
fn a_libzstd_rollout_is_read_without_touching_the_directory() {
    let (_dir, home) = setup();
    let sessions = home.join(".codex").join("sessions").join("2026").join("12");
    let file = sessions.join("rollout-2026-12-10T10-00-00-zst-libzstd-1.jsonl.zst");
    write(&file, LIBZSTD_ROLLOUT);
    pin_mtimes(&home, NOW);
    let before = dir_inventory(&sessions);

    let snap = scan(&ScanEnv::isolated(&home));
    let s = session(&snap, "zst-libzstd-1");
    assert_eq!(s.path, file.to_string_lossy());
    assert_eq!(s.model.as_deref(), Some("gpt-5-zst"));
    assert_eq!(s.input_tokens, Some(1800));
    assert_eq!(s.output_tokens, Some(200));
    assert_eq!(s.cache_read_tokens, Some(600));
    assert_eq!(s.reasoning_tokens, Some(80));
    assert_eq!(s.context_limit, Some(128_000));
    assert_eq!(s.cwd.as_deref(), Some("/synthetic/zst-project"));
    assert_eq!(s.client_version.as_deref(), Some("0.166.0"));
    // A cold file is finished: the status comes from the timestamps, never "active".
    assert_eq!(s.status, Status::Idle);
    assert_eq!(s.live, None);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert!(is_recognized(store_named(&snap, "sessions")));
    // Read only: no `.jsonl` materialized, nothing rewritten, no temp file.
    assert_eq!(dir_inventory(&sessions), before);
    assert_absent(
        &[("snapshot and warnings", &all_text(&snap))],
        &[CANARY_PREFIX],
    );
}

#[test]
fn plain_jsonl_wins_over_a_compressed_sibling_and_temp_files_are_ignored() {
    let (_dir, home) = setup();
    let sessions = home.join(".codex").join("sessions").join("2026").join("12");
    // Same stem: the plain file (resumed session) wins, even though the `.zst` says more.
    write(
        &sessions.join("rollout-same.jsonl"),
        rollout("same-1", 600.0, None, 10, 1),
    );
    write(
        &sessions.join("rollout-same.jsonl.zst"),
        zst(&rollout("same-1", 900.0, None, 9_999, 99)),
    );
    // Different stems are both read.
    write(
        &sessions.join("rollout-cold.jsonl.zst"),
        zst(&rollout("cold-1", 900.0, None, 40, 4)),
    );
    // Never rollouts: temporary, lock, locked-for-compression and materialize files.
    let would_be = zst(&rollout("ignored-1", 900.0, None, 1, 1));
    for name in [
        "rollout-tmp.jsonl.zst.tmp",
        "rollout-tmp2.jsonl.tmp",
        "rollout-lock.jsonl.zst.lock",
        "rollout-compress-locked-abc.jsonl.zst",
        "rollout-compress-locked-abc.tmp",
        ".rollout-materialize-xyz.jsonl",
        ".hidden.jsonl.zst",
        "notes.zst",
        "history.zst",
    ] {
        write(&sessions.join(name), &would_be);
    }
    write(
        &sessions.join(".rollout-materialize-plain.jsonl"),
        rollout("ignored-2", 900.0, None, 1, 1),
    );

    let snap = scan(&ScanEnv::isolated(&home));
    let same = session(&snap, "same-1");
    assert_eq!((same.input_tokens, same.output_tokens), (Some(10), Some(1)));
    assert_eq!(
        same.path,
        sessions.join("rollout-same.jsonl").to_string_lossy()
    );
    assert_eq!(session(&snap, "cold-1").input_tokens, Some(40));
    for id in ["ignored-1", "ignored-2"] {
        assert!(!has_session(&snap, id), "{id}");
    }
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
}

#[test]
fn broken_oversized_and_foreign_compressed_files_are_skipped_with_content_free_warnings() {
    let (_dir, home) = setup();
    let sessions = home.join(".codex").join("sessions").join("2026").join("12");
    write(
        &sessions.join("rollout-good.jsonl"),
        rollout("good-1", 600.0, None, 10, 1),
    );
    // Truncated frame (the canary sits in the readable part).
    write(
        &sessions.join("rollout-truncated.jsonl.zst"),
        &LIBZSTD_ROLLOUT[..LIBZSTD_ROLLOUT.len() / 2],
    );
    // Not zstd at all.
    write(
        &sessions.join("rollout-text.jsonl.zst"),
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{CANARY_CONTENT}\"}}}}\n"),
    );
    // Empty file.
    write(&sessions.join("rollout-empty.jsonl.zst"), b"");
    // Decompression bomb: 4097 RLE blocks decode to 512 MiB + 128 KiB from ~16 KB.
    let bomb = rle_bomb(4_097);
    assert!(bomb.len() < 32 * 1024, "the bomb itself is tiny");
    write(&sessions.join("rollout-bomb.jsonl.zst"), bomb);
    // Compressed size over the limit (513 MiB, sparse; Unix only so no CI host writes 513 MiB
    // of zeros): never opened.
    #[cfg(unix)]
    {
        let big = std::fs::File::create(sessions.join("rollout-big.jsonl.zst")).unwrap();
        big.set_len(513 * 1024 * 1024).unwrap();
    }

    let snap = scan(&ScanEnv::isolated(&home));
    assert!(has_session(&snap, "good-1"), "other rollouts still show");
    assert_eq!(snap.sessions.len(), 1, "{:?}", snap.sessions);
    let text = snap.warnings.join("\n");
    let mut needles = vec![
        "rollout-truncated.jsonl.zst",
        "rollout-text.jsonl.zst",
        "rollout-empty.jsonl.zst",
        "rollout-bomb.jsonl.zst",
    ];
    if cfg!(unix) {
        needles.push("rollout-big.jsonl.zst");
    }
    for needle in needles {
        assert!(
            snap.warnings.iter().any(|w| w.contains(needle)),
            "{needle}: {text}"
        );
    }
    assert!(text.contains("truncated or corrupt"), "{text}");
    assert!(text.contains("not a readable zstd stream"), "{text}");
    assert!(text.contains("512 MiB decoded size limit"), "{text}");
    if cfg!(unix) {
        assert!(text.contains("512 MiB size limit"), "{text}");
    }
    assert_absent(
        &[("snapshot and warnings", &(all_text(&snap)))],
        &[CANARY_PREFIX],
    );
    assert!(is_recognized(store_named(&snap, "sessions")));
}

#[test]
fn a_folder_without_any_session_meta_is_unknown_format_with_one_warning() {
    let (_dir, home) = setup();
    write(
        &home.join(".codex/sessions/rollout-odd.jsonl"),
        "{\"timestamp\":1796917000,\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\"}}\n",
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert!(snap.sessions.is_empty());
    assert!(matches!(
        store_named(&snap, "sessions").status,
        StoreStatus::UnknownFormat { .. }
    ));
    assert_eq!(
        unknown_format_warnings(&snap).len(),
        1,
        "{:?}",
        snap.warnings
    );
}

#[test]
fn cold_and_warm_runs_agree_and_the_compressed_state_is_cached_without_content() {
    let (dir, home) = setup();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let codex = home.join(".codex");
    write(
        &codex.join("sessions/2026/12/rollout-zst.jsonl.zst"),
        LIBZSTD_ROLLOUT,
    );
    write(
        &codex.join("sessions/2026/12/rollout-ours.jsonl.zst"),
        zst(&rollout("ours-1", 600.0, Some("gpt-5"), 70, 7)),
    );
    write(
        &codex.join("sessions/2026/12/rollout-plain.jsonl"),
        rollout("plain-1", 600.0, Some("gpt-5"), 80, 8),
    );
    write(
        &codex.join("auth.json"),
        format!("{{\"token\":\"{CANARY_AUTH}\"}}"),
    );
    write(
        &codex.join("config.toml"),
        format!("secret = \"{CANARY_CONFIG}\""),
    );
    write(
        &codex.join("history.jsonl"),
        format!("{{\"text\":\"{CANARY_CONTENT}\"}}\n"),
    );
    create_state_db(
        &codex.join("state_5.sqlite"),
        &[thread("db-1", 1_796_918_000)],
    );
    for other in [
        "thread_history_1",
        "turn_metadata_1",
        "logs_2",
        "goals_1",
        "memories_1",
        "queue_1",
    ] {
        let conn = Connection::open(codex.join(format!("{other}.sqlite"))).unwrap();
        conn.execute_batch("CREATE TABLE items (item_json TEXT);")
            .unwrap();
        conn.execute("INSERT INTO items VALUES (?1)", [CANARY_OTHER_DB])
            .unwrap();
    }
    write(
        &codex.join("session_index.jsonl"),
        format!("{{\"thread_name\":\"{CANARY_OTHER_DB}\"}}\n"),
    );

    let registry = codex_registry();
    let (warm, channels) = collect_channels_with(&registry, &ScanEnv::isolated(&home), NOW, &data);
    for id in ["zst-libzstd-1", "ours-1", "plain-1", "db-1"] {
        assert!(has_session(&warm, id), "{id}");
    }
    assert!(channels.cache_rows > 0, "positive control: cache persisted");
    assert!(
        channels.cache.contains("zst-libzstd-1") && channels.cache.contains("ours-1"),
        "positive control: the compressed rollouts' counters were cached"
    );
    assert_absent(&channels.named(), &[CANARY_PREFIX]);

    // Cold and warm snapshots are identical (fingerprint over every session field).
    let cold =
        codex_registry().collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), None);
    assert_eq!(cold.fingerprint, warm.fingerprint);
    assert_eq!(sessions_json(&cold, &home), sessions_json(&warm, &home));
    // A second warm run over the persisted cache reads nothing new and warns about nothing.
    let cache = MetadataCache::open(Some(&data.join("cache.db")));
    let again =
        registry.collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(NOW), Some(&cache));
    assert_eq!(again.fingerprint, cold.fingerprint);
    assert!(again.warnings.is_empty(), "{:?}", again.warnings);
}

// ---------------------------------------------------------------------------------------------
// WAL probe on the selected state database
// ---------------------------------------------------------------------------------------------

fn wal_home(home: &Path) {
    let codex = home.join(".codex");
    create_state_db(
        &codex.join("state_5.sqlite"),
        &[
            thread("wal-1", 1_796_918_000),
            thread("wal-2", 1_796_917_000),
        ],
    );
    // A newer unrecognized version next to it must not change the WAL behaviour of state_5.
    create_incompatible_db(&codex.join("state_6.sqlite"));
}

#[test]
fn the_selected_state_database_reads_wal_frames_or_refuses_without_touching_the_directory() {
    let base = tempfile::tempdir().unwrap();
    let pristine = base.path().join("pristine");
    wal_home(&pristine);
    pin_mtimes(&pristine, NOW);
    let baseline = sessions_json(&scan(&ScanEnv::isolated(&pristine)), &pristine);
    assert!(baseline.contains("wal-1"), "positive control");

    // The expectation: the mutation applied directly (checkpointed).
    let mutation = "DELETE FROM threads";
    let exp_dir = tempfile::tempdir().unwrap();
    let exp_home = exp_dir.path().join("home");
    wal_home(&exp_home);
    apply_checkpointed(&exp_home.join(".codex/state_5.sqlite"), mutation);
    pin_mtimes(&exp_home, NOW);
    let exp_snap = scan(&ScanEnv::isolated(&exp_home));
    let expectation = sessions_json(&exp_snap, &exp_home);
    assert_ne!(
        expectation, baseline,
        "positive control: the mutation is visible"
    );

    for state in WAL_STATES {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().join("home");
        wal_home(&home);
        let db = home.join(".codex/state_5.sqlite");
        set_wal_state(&db, state, mutation);
        pin_mtimes(&home, NOW);
        let before = dir_inventory(db.parent().unwrap());
        let snap = scan(&ScanEnv::isolated(&home));
        assert_eq!(
            dir_inventory(db.parent().unwrap()),
            before,
            "{state:?}: directory inventory changed"
        );
        let report = store_named(&snap, "state_5.sqlite");
        match state {
            WalState::NoSidecars | WalState::ActiveWal => {
                assert_eq!(
                    sessions_json(&snap, &home),
                    expectation,
                    "{state:?}: WAL content not read as committed"
                );
                assert!(
                    matches!(report.status, StoreStatus::RecognizedEmpty { .. }),
                    "{state:?}: {report:?}"
                );
            }
            WalState::MissingShm => {
                assert!(
                    matches!(report.status, StoreStatus::Rejected { .. }),
                    "{report:?}"
                );
                assert!(
                    snap.warnings.iter().any(|w| w.contains("no -shm index")),
                    "{:?}",
                    snap.warnings
                );
                // The stale main file is not read either.
                assert!(!has_session(&snap, "wal-1"));
            }
        }
    }
}
