//! Additional SYNTHETIC extended-set stores that are NOT part of `extended_set::create_synthetic_extended_set_home`
//! (so the Golden reference stays unchanged). They cover OpenCode 2.x and Cursor ≥ 3 and are
//! shared by `privacy_kit_tests`, `sql_access_tests` and `seam_extended_set` through one definition.
//!
//! Canaries carry the extended-set prefix (`extended_set::CANARY_PREFIX`), so every existing
//! `assert_absent(…, &[extended_set::CANARY_PREFIX])` covers them.

use super::layout;
use convoylens_adapters::ScanEnv;
use std::path::PathBuf;

pub const CANARY_OC_V2_CONTENT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_OC_V2_CONTENT_90";
pub const CANARY_OC_V2_PART: &str = "CANARY_EXTENDED_SET_FORBIDDEN_OC_V2_PART_91";
pub const CANARY_CUR_SUBTITLE: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CUR_SUBTITLE_92";

/// Session id of the OpenCode 2.x fixture row (`opencode:default:oc-v2-1`).
pub const OC_V2_SESSION: &str = "oc-v2-1";
/// Composer id of the Cursor gen-3 fixture row (`cursor:default:cur-g3`).
pub const CURSOR_GEN3_COMPOSER: &str = "cur-g3";

/// Path of the OpenCode 2.x channel database `opencode-local.db`.
pub fn opencode_v2_db(env: &ScanEnv) -> PathBuf {
    layout::opencode_data_dir(env).join("opencode-local.db")
}

/// Path of the Cursor global state database `globalStorage/state.vscdb`.
pub fn cursor_global_db(env: &ScanEnv) -> PathBuf {
    layout::cursor_user_dir(env)
        .join("globalStorage")
        .join("state.vscdb")
}

/// SYNTHETIC OpenCode 2.x channel database (reduced):
/// `session_v2` + `session_message`, canaries in `session_message.data` content and in
/// `session_part`. The adapter reads `data` only through the closed `json_extract` path list.
/// One assistant message: input 300 + cache read 900 → 1200, output 100 + reasoning 20 → 120.
pub fn create_opencode_v2_store(env: &ScanEnv, now: f64) {
    let db = opencode_v2_db(env);
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE session_v2 (id text PRIMARY KEY, parent_id text, title text,
           directory text, version text, cost real DEFAULT 0 NOT NULL,
           tokens_input integer DEFAULT 0 NOT NULL, tokens_output integer DEFAULT 0 NOT NULL,
           model text, time_created integer NOT NULL, time_updated integer NOT NULL);
         CREATE TABLE session_message (id text PRIMARY KEY, session_id text NOT NULL,
           type text NOT NULL, time_created integer NOT NULL, data text NOT NULL);
         CREATE TABLE session_part (message_id text, session_id text, data text);",
    )
    .unwrap();
    let t = |age: f64| ((now - age) * 1000.0) as i64;
    conn.execute(
        "INSERT INTO session_v2 VALUES (?1, NULL, 'Synthetic: OpenCode v2',
           '/synthetic/convoylens', '2.5.1', 0, 0, 0,
           '{\"id\":\"claude-x\",\"providerID\":\"anthropic\"}', ?2, ?3)",
        rusqlite::params![OC_V2_SESSION, t(700.0), t(60.0)],
    )
    .unwrap();
    let data = serde_json::json!({
        "content": [{"type": "text", "text": CANARY_OC_V2_CONTENT}],
        "cost": 0.2,
        "tokens": {"input": 300, "output": 100, "reasoning": 20, "cache": {"read": 900, "write": 0}},
        "time": {"created": t(80.0), "completed": t(70.0)}
    })
    .to_string();
    conn.execute(
        "INSERT INTO session_message VALUES ('oc-v2-m1', ?1, 'assistant', ?2, ?3)",
        rusqlite::params![OC_V2_SESSION, t(80.0), data],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO session_part VALUES ('oc-v2-m1', ?1, ?2)",
        rusqlite::params![
            OC_V2_SESSION,
            format!("{{\"text\":\"{CANARY_OC_V2_PART}\"}}")
        ],
    )
    .unwrap();
}

/// SYNTHETIC Cursor ≥ 3 global database (`composerHeaders`, gen 3) next to the gen-0
/// workspace fixture of `extended_set`, at the OS location of `env`. The `value` JSON carries a
/// `subtitle` canary (never deserialized: `IgnoredAny`).
pub fn create_cursor_global_db(env: &ScanEnv, now: f64) {
    let db = cursor_global_db(env);
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE ItemTable (key TEXT UNIQUE, value BLOB); \
         CREATE TABLE composerHeaders(composerId TEXT PRIMARY KEY, workspaceId TEXT, \
         createdAt INTEGER, lastUpdatedAt INTEGER, isArchived INTEGER, isSubagent INTEGER, \
         value TEXT);",
    )
    .unwrap();
    let ms = ((now - 300.0) * 1000.0) as i64;
    let value = serde_json::json!({"composerId": CURSOR_GEN3_COMPOSER,
        "name": "Synthetic: Cursor 3", "lastUpdatedAt": ms, "subtitle": CANARY_CUR_SUBTITLE});
    conn.execute(
        "INSERT INTO composerHeaders VALUES (?1, NULL, ?2, ?2, 0, 0, ?3)",
        rusqlite::params![CURSOR_GEN3_COMPOSER, ms, value.to_string()],
    )
    .unwrap();
}
