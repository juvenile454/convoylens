//! Synthetic extended-set fixture home (OpenCode, Gemini CLI, Cursor, Cline, Roo Code, Aider, Copilot CLI,
//! Antigravity), protobuf helpers and privacy canaries.
//!
//! All data is SYNTHETIC. Shared by `extended_set_tests.rs` and `golden_home.rs`. Store locations come
//! from `super::layout` (OS-specific via `ScanEnv`).

use super::layout;
use convoylens_adapters::locations::ScanEnv;
use rusqlite::Connection;
use std::fs;
use std::path::Path;

pub const CANARY_PREFIX: &str = "CANARY_EXTENDED_SET_FORBIDDEN_";
pub const CANARY_OC_AUTH: &str = "CANARY_EXTENDED_SET_FORBIDDEN_OC_AUTH_01";
pub const CANARY_OC_PART_FILE: &str = "CANARY_EXTENDED_SET_FORBIDDEN_OC_PART_FILE_02";
pub const CANARY_OC_MSG_CONTENT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_OC_MSG_CONTENT_03";
pub const CANARY_OC_PART_DB: &str = "CANARY_EXTENDED_SET_FORBIDDEN_OC_PART_DB_04";
pub const CANARY_GEM_OAUTH: &str = "CANARY_EXTENDED_SET_FORBIDDEN_GEM_OAUTH_05";
pub const CANARY_GEM_CONTENT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_GEM_CONTENT_06";
pub const CANARY_GEM_CORRUPT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_GEM_CORRUPT_07";
pub const CANARY_CUR_CONV: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CUR_CONV_08";
pub const CANARY_CUR_PROMPTS: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CUR_PROMPTS_09";
pub const CANARY_CLINE_HIST: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CLINE_HIST_10";
pub const CANARY_CLINE_REQ: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CLINE_REQ_11";
pub const CANARY_CLINE_CHAT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CLINE_CHAT_12";
pub const CANARY_CLINE_CORRUPT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CLINE_CORRUPT_13";
pub const CANARY_AIDER_CHAT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AIDER_CHAT_14";
pub const CANARY_AIDER_INPUT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AIDER_INPUT_15";
pub const CANARY_AIDER_ENV: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AIDER_ENV_16";
pub const CANARY_AIDER_PROMPT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AIDER_PROMPT_17";
pub const CANARY_COP_CONFIG: &str = "CANARY_EXTENDED_SET_FORBIDDEN_COP_CONFIG_18";
pub const CANARY_COP_MSG: &str = "CANARY_EXTENDED_SET_FORBIDDEN_COP_MSG_19";
pub const CANARY_AGY_PREVIEW: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AGY_PREVIEW_20";
pub const CANARY_AGY_RAWSUM: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AGY_RAWSUM_21";
pub const CANARY_AGY_FTS: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AGY_FTS_22";
pub const CANARY_AGY_MD: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AGY_MD_23";
pub const CANARY_AGY_CONTENT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AGY_CONTENT_24";
pub const CANARY_AGY_THINKING: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AGY_THINKING_25";
pub const CANARY_AGY_STEPS_PAYLOAD: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AGY_STEPS_26";
pub const CANARY_AGY_REQ_BLOB: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AGY_REQ_BLOB_27";
pub const CANARY_AGY_GEN_META_OTHER: &str = "CANARY_EXTENDED_SET_FORBIDDEN_AGY_META_OTHER_28";
pub const CANARY_CUR_BUBBLE: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CUR_BUBBLE_29";

pub fn pb_push_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

pub fn pb_push_bytes(out: &mut Vec<u8>, field_num: u32, data: &[u8]) {
    pb_push_varint(out, (u64::from(field_num) << 3) | 2);
    pb_push_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

pub fn pb_push_varint_field(out: &mut Vec<u8>, field_num: u32, v: u64) {
    pb_push_varint(out, u64::from(field_num) << 3);
    pb_push_varint(out, v);
}

pub fn synthetic_agy_response_meta(model: &str, extra_canary: Option<&str>) -> Vec<u8> {
    let mut inner = Vec::new();
    pb_push_varint_field(&mut inner, 3, 1535);
    pb_push_bytes(&mut inner, 19, model.as_bytes());
    if let Some(canary) = extra_canary {
        pb_push_bytes(&mut inner, 20, canary.as_bytes());
    }
    let mut top = Vec::new();
    pb_push_bytes(&mut top, 2, b"\x26\x27");
    pb_push_bytes(&mut top, 1, &inner);
    top
}

pub fn assert_no_canaries(haystack: &str, label: &str) {
    assert!(
        !haystack.contains(CANARY_PREFIX),
        "PRIVACY VIOLATION: forbidden canary leaked into {label}!"
    );
}

pub fn read_cache_and_wal(cache_path: &Path) -> String {
    let mut combined = String::new();
    if let Ok(bytes) = fs::read(cache_path) {
        combined.push_str(&String::from_utf8_lossy(&bytes));
    }
    let mut wal = cache_path.as_os_str().to_os_string();
    wal.push("-wal");
    if let Ok(bytes) = fs::read(Path::new(&wal)) {
        combined.push_str(&String::from_utf8_lossy(&bytes));
    }
    combined
}

pub fn create_synthetic_extended_set_home(home: &Path, now: f64) {
    create_synthetic_extended_set_home_for(&layout::host_env(home), now);
}

/// [`create_synthetic_extended_set_home`] for an explicit scan environment: every store is placed at
/// the OS-specific location of `env` (see `layout`), so the same fixture can be scanned under
/// simulated macOS/Windows conventions (`ScanEnv::isolated(home).with_os(..)`). With the
/// host environment on Linux the layout is byte-identical to the original Linux fixture.
pub fn create_synthetic_extended_set_home_for(env: &ScanEnv, now: f64) {
    let home = env.home();
    // 1. OpenCode (JSON storage + SQLite opencode.db + forbidden parts + auth.json)
    let oc_root = layout::opencode_data_dir(env);
    fs::create_dir_all(oc_root.join("storage").join("session").join("proj1")).unwrap();
    fs::create_dir_all(oc_root.join("storage").join("message").join("oc-1")).unwrap();
    fs::create_dir_all(oc_root.join("storage").join("part").join("msg1")).unwrap();
    fs::write(
        oc_root.join("auth.json"),
        format!(r#"{{"key":"{CANARY_OC_AUTH}"}}"#),
    )
    .unwrap();
    fs::write(
        oc_root
            .join("storage")
            .join("part")
            .join("msg1")
            .join("p1.json"),
        format!(r#"{{"text":"{CANARY_OC_PART_FILE}"}}"#),
    )
    .unwrap();
    fs::write(
        oc_root
            .join("storage")
            .join("session")
            .join("proj1")
            .join("oc-1.json"),
        serde_json::json!({
            "id": "oc-1",
            "title": "Synthetic: OpenCode Rust Migration",
            "directory": "/synthetic/convoylens",
            "version": "1.2.3",
            "time": {"created": (now - 600.0) * 1000.0, "updated": (now - 100.0) * 1000.0},
            "summary": {"additions": 85, "deletions": 12, "files": 4}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        oc_root
            .join("storage")
            .join("session")
            .join("proj1")
            .join("oc-sub.json"),
        serde_json::json!({
            "id": "oc-sub",
            "parentID": "oc-1",
            "title": "Synthetic: OpenCode Subagent",
            "directory": "/synthetic/convoylens",
            "time": {"created": (now - 300.0) * 1000.0, "updated": (now - 120.0) * 1000.0}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        oc_root
            .join("storage")
            .join("message")
            .join("oc-1")
            .join("m1.json"),
        serde_json::json!({
            "role": "assistant",
            "providerID": "anthropic",
            "modelID": "claude-sonnet-4.5",
            "cost": 0.19,
            "content": CANARY_OC_MSG_CONTENT,
            "tokens": {"input": 1200, "output": 400, "reasoning": 100, "cache": {"read": 3000, "write": 200}},
            "time": {"created": (now - 200.0) * 1000.0, "completed": (now - 150.0) * 1000.0}
        })
        .to_string(),
    )
    .unwrap();
    // OpenCode SQLite DB (`opencode.db`) with a SQLite session + forbidden `part` table!
    {
        let conn = Connection::open(oc_root.join("opencode.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE session (
                id TEXT PRIMARY KEY, parent_id TEXT, title TEXT, directory TEXT,
                version TEXT, time_created INTEGER, time_updated INTEGER,
                summary_additions INTEGER, summary_deletions INTEGER, summary_files INTEGER
            );
            CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
            CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, data TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session VALUES ('oc-db-1', NULL, 'Synthetic: OpenCode SQLite', '/synthetic/convoylens', '1.3.0', ?1, ?2, 30, 5, 2)",
            rusqlite::params![((now - 500.0) * 1000.0) as i64, ((now - 90.0) * 1000.0) as i64],
        )
        .unwrap();
        let msg_json = serde_json::json!({
            "role": "assistant",
            "providerID": "openai",
            "modelID": "gpt-5",
            "cost": 0.11,
            "tokens": {"input": 800, "output": 200, "cache": {"read": 400}}
        })
        .to_string();
        conn.execute(
            "INSERT INTO message VALUES ('m-db-1', 'oc-db-1', ?1, ?2)",
            rusqlite::params![((now - 95.0) * 1000.0) as i64, msg_json],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO part VALUES ('p-db-1', 'm-db-1', ?1)",
            rusqlite::params![CANARY_OC_PART_DB],
        )
        .unwrap();
    }

    // 2. Gemini CLI
    let gem_chats = layout::gemini_tmp_dir(env).join("abc123").join("chats");
    fs::create_dir_all(&gem_chats).unwrap();
    fs::write(
        layout::gemini_dir(env).join("oauth_creds.json"),
        CANARY_GEM_OAUTH,
    )
    .unwrap();
    fs::write(
        gem_chats.join("session-2026-12-10-g1.json"),
        serde_json::json!({
            "sessionId": "gem-1",
            "startTime": "2026-12-10T10:00:00Z",
            "lastUpdated": "2026-12-10T10:15:00Z",
            "messages": [
                {"timestamp": "2026-12-10T10:00:00Z", "type": "user", "content": CANARY_GEM_CONTENT},
                {
                    "timestamp": "2026-12-10T10:05:00Z",
                    "type": "gemini",
                    "model": "gemini-2.5-pro",
                    "content": CANARY_GEM_CONTENT,
                    "tokens": {"input": 6000, "output": 900, "cached": 4000, "thoughts": 250, "total": 6900}
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    // 3. Cursor — real SQLite BLOB `ItemTable.value` + UTF-8 percent-encoded workspace URI
    // (`<config_dir>/Cursor/User`: `~/.config/Cursor/User` on Linux).
    let cursor_ws = layout::cursor_user_dir(env)
        .join("workspaceStorage")
        .join("ws-1");
    fs::create_dir_all(&cursor_ws).unwrap();
    fs::write(
        cursor_ws.join("workspace.json"),
        r#"{"folder":"file:///synthetic/convoylens"}"#,
    )
    .unwrap();
    {
        let conn = Connection::open(cursor_ws.join("state.vscdb")).unwrap();
        conn.execute_batch("CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value BLOB);")
            .unwrap();
        let composer_blob = serde_json::json!({
            "allComposers": [{
                "composerId": "cur-1",
                "name": "Synthetic: Cursor Composer",
                "createdAt": (now - 1000.0) * 1000.0,
                "lastUpdatedAt": (now - 200.0) * 1000.0,
                "unifiedMode": "agent",
                "totalLinesAdded": 52,
                "totalLinesRemoved": 8,
                "filesChangedCount": 3,
                "conversation": [{"text": CANARY_CUR_CONV}]
            }]
        })
        .to_string()
        .into_bytes();
        conn.execute(
            "INSERT INTO ItemTable VALUES ('composer.composerData', ?1)",
            rusqlite::params![composer_blob],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ItemTable VALUES ('aiService.prompts', ?1)",
            rusqlite::params![CANARY_CUR_PROMPTS.as_bytes()],
        )
        .unwrap();
        // Cursor ≥ 3 keeps conversation bubbles in `cursorDiskKV` (`bubbleId:*` keys): the
        // adapter must never read that table (SQL authorizer + static test).
        conn.execute_batch("CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value BLOB);")
            .unwrap();
        conn.execute(
            "INSERT INTO cursorDiskKV VALUES ('bubbleId:cur-1:b-1', ?1)",
            rusqlite::params![CANARY_CUR_BUBBLE.as_bytes()],
        )
        .unwrap();
    }

    // 4. Cline & Roo Code — test both key orders (`say` before `text` AND `text` before `say`) + `cancelReason`
    // (`<config_dir>/Code/User/globalStorage/<ext>/tasks`: `~/.config/Code/…` on Linux).
    for (ext_id, task_id) in [
        (layout::CLINE_EXTENSION_ID, "cline-1"),
        (layout::ROO_EXTENSION_ID, "roo-1"),
    ] {
        let task_dir = layout::extension_tasks_dir(env, layout::VSCODE, ext_id).join(task_id);
        fs::create_dir_all(&task_dir).unwrap();
        fs::write(
            task_dir.join("api_conversation_history.json"),
            CANARY_CLINE_HIST,
        )
        .unwrap();
        let req_blob = serde_json::json!({
            "request": CANARY_CLINE_REQ,
            "tokensIn": 1500,
            "tokensOut": 350,
            "cacheWrites": 200,
            "cacheReads": 1000,
            "cost": 0.08,
            "cancelReason": "user_cancelled"
        })
        .to_string();
        // Raw JSON string to test explicit key ordering (`text` before `say` on second chat message!)
        let ui_json = format!(
            "[{{\"ts\":{},\"say\":\"text\",\"text\":\"{CANARY_CLINE_CHAT}\"}},\
              {{\"text\":\"{CANARY_CLINE_CHAT}\",\"say\":\"text\",\"ts\":{}}},\
              {{\"ts\":{},\"say\":\"api_req_started\",\"text\":{}}}]",
            (now - 400.0) * 1000.0,
            (now - 300.0) * 1000.0,
            (now - 200.0) * 1000.0,
            serde_json::to_string(&req_blob).unwrap()
        );
        fs::write(task_dir.join("ui_messages.json"), ui_json).unwrap();
    }

    // 5. Aider — BOTH `~/.aider/analytics.jsonl` AND `~/.aider.analytics.jsonl` + forbidden files!
    let aider_dir = home.join(".aider");
    fs::create_dir_all(&aider_dir).unwrap();
    fs::write(home.join(".aider.chat.history.md"), CANARY_AIDER_CHAT).unwrap();
    fs::write(home.join(".aider.input.history"), CANARY_AIDER_INPUT).unwrap();
    fs::write(
        home.join(".env"),
        format!("OPENAI_API_KEY={CANARY_AIDER_ENV}\n"),
    )
    .unwrap();
    fs::write(
        aider_dir.join("analytics.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "event": "message_send",
                "time": now - 300.0,
                "session_id": "aid-1",
                "properties": {
                    "model": "claude-sonnet-4.5",
                    "prompt_tokens": 3000,
                    "completion_tokens": 400,
                    "cache_read_tokens": 1500,
                    "cost": 0.07,
                    "user_prompt": CANARY_AIDER_PROMPT
                }
            })
        ),
    )
    .unwrap();
    // Same session_id in ~/.aider.analytics.jsonl -> MUST merge instead of overwrite!
    fs::write(
        home.join(".aider.analytics.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "event": "message_send",
                "time": now - 250.0,
                "session_id": "aid-1",
                "properties": {
                    "model": "claude-sonnet-4.5",
                    "prompt_tokens": 2000,
                    "completion_tokens": 300,
                    "cache_read_tokens": 1000,
                    "cost": 0.05
                }
            })
        ),
    )
    .unwrap();

    // 6. GitHub Copilot CLI (including shutdown -> resume -> assistant.usage regression!)
    let cop_dir = home.join(".copilot").join("session-state").join("cop-1");
    fs::create_dir_all(&cop_dir).unwrap();
    fs::write(
        home.join(".copilot").join("config.json"),
        format!(r#"{{"oauth_token":"{CANARY_COP_CONFIG}"}}"#),
    )
    .unwrap();
    let cop_events = format!(
        "{}\n{}\n{}\n{}\n",
        serde_json::json!({
            "type": "session.start",
            "timestamp": now - 600.0,
            "data": {
                "sessionId": "cop-1",
                "copilotVersion": "0.9.1",
                "context": {"cwd": "/synthetic/convoylens", "repository": "convoylens", "branch": "main"}
            }
        }),
        serde_json::json!({
            "type": "user.message",
            "timestamp": now - 500.0,
            "data": {"content": CANARY_COP_MSG}
        }),
        serde_json::json!({
            "type": "assistant.usage",
            "timestamp": now - 400.0,
            "data": {
                "model": "gpt-5",
                "inputTokens": 7000,
                "outputTokens": 1100,
                "cacheReadTokens": 3000,
                "cost": 0.25
            }
        }),
        serde_json::json!({
            "type": "session.shutdown",
            "timestamp": now - 350.0,
            "data": {}
        }),
    );
    fs::write(cop_dir.join("events.jsonl"), cop_events).unwrap();

    // Resumed Copilot session (`session.shutdown` followed by `session.resume` + `assistant.usage`)
    let cop2_dir = home.join(".copilot").join("session-state").join("cop-2");
    fs::create_dir_all(&cop2_dir).unwrap();
    let cop2_events = format!(
        "{}\n{}\n{}\n{}\n",
        serde_json::json!({
            "type": "session.start",
            "timestamp": now - 500.0,
            "data": {"sessionId": "cop-2"}
        }),
        serde_json::json!({
            "type": "session.shutdown",
            "timestamp": now - 400.0,
            "data": {}
        }),
        serde_json::json!({
            "type": "session.resume",
            "timestamp": now - 100.0,
            "data": {"sessionId": "cop-2"}
        }),
        serde_json::json!({
            "type": "assistant.usage",
            "timestamp": now - 50.0,
            "data": {"model": "gpt-5", "inputTokens": 500, "outputTokens": 100}
        }),
    );
    fs::write(cop2_dir.join("events.jsonl"), cop2_events).unwrap();

    // 7. Antigravity (brain/ + conversation_summaries.db + >2048B line + step_index 0 vs fallback + parent)
    let agy_base = layout::antigravity_dir(env);
    let agy_logs = agy_base
        .join("brain")
        .join("agy-conv-1")
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&agy_logs).unwrap();
    {
        let conn = Connection::open(agy_base.join("conversation_summaries.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY, title TEXT, preview TEXT, step_count INTEGER,
                last_modified_time TEXT, workspace_uris TEXT, status TEXT, source TEXT,
                agent_name TEXT, parent_conversation_id TEXT, not_fully_idle INTEGER,
                killed INTEGER, last_user_input_time TEXT, raw_summary TEXT
            );
            CREATE TABLE conversations_fts (conversation_id TEXT, user_body TEXT, agent_body TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (
                'agy-conv-1', 'Synthetic: Antigravity Session', ?1, 14,
                '2026-12-10 11:05:00.123456+00:00', '[\"file:///synthetic/convoylens\"]',
                'CASCADE_RUN_STATUS_IDLE', '', NULL, NULL, 0, 0,
                '2026-12-10 11:00:00+00:00', ?2
            )",
            rusqlite::params![CANARY_AGY_PREVIEW, CANARY_AGY_RAWSUM],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (
                'agy-child-1', 'Synthetic: Antigravity Subagent', ?1, 3,
                '2026-12-10 11:03:00+00:00', '[\"file:///synthetic/convoylens\"]',
                'CASCADE_RUN_STATUS_IDLE', '', 'Researcher', 'agy-conv-1', 0, 0,
                '2026-12-10 11:01:00+00:00', ?2
            )",
            rusqlite::params![CANARY_AGY_PREVIEW, CANARY_AGY_RAWSUM],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversations_fts VALUES ('agy-conv-1', ?1, ?1)",
            rusqlite::params![CANARY_AGY_FTS],
        )
        .unwrap();
    }
    fs::write(
        agy_base.join("brain").join("agy-conv-1").join("notes.md"),
        CANARY_AGY_MD,
    )
    .unwrap();
    // >2048-byte line with spoofed `"input_tokens": 999999` inside content AND real fields in the middle!
    let pad = "x".repeat(1200);
    let spoofed_content = format!(
        "{pad} {CANARY_AGY_CONTENT} \"input_tokens\":999999 \"output_tokens\":888888 {pad}"
    );
    let agy_transcript = format!(
        "{}\n{}\n{}\n",
        serde_json::json!({
            "step_index": 0,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-10T11:00:00Z",
            "content": spoofed_content,
            "input_tokens": 2000,
            "cache_read_tokens": 8000,
            "output_tokens": 500,
            "thinking": format!("{pad} {CANARY_AGY_THINKING}")
        }),
        serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-10T11:02:00Z",
            "input_tokens": 500,
            "cache_read_tokens": 2000,
            "output_tokens": 100,
            "content": CANARY_AGY_CONTENT
        }),
        serde_json::json!({
            "step_index": 2,
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-12-10T11:03:00Z",
            "content": CANARY_AGY_CONTENT
        }),
    );
    fs::write(agy_logs.join("transcript.jsonl"), agy_transcript).unwrap();

    // Synthetic conversations/agy-conv-1.db:
    // - `steps.step_payload` carries a forbidden canary (must never be queried)
    // - `gen_metadata` row 1 is a small response-metadata row with the real model + a canary in sub-field 20
    // - `gen_metadata` row 2 is a >16 KiB request-snapshot row with top field 3 + prompt canary
    // - `gen_metadata` row 3 is a small spoofed request-snapshot row (top field 3 AFTER field 1) with canary in sub-field 19
    let agy_convs = agy_base.join("conversations");
    fs::create_dir_all(&agy_convs).unwrap();
    {
        let conn = Connection::open(agy_convs.join("agy-conv-1.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_payload BLOB);
             CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB, size INTEGER NOT NULL DEFAULT 0);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO steps VALUES (0, ?1)",
            rusqlite::params![CANARY_AGY_STEPS_PAYLOAD.as_bytes()],
        )
        .unwrap();

        let resp_blob =
            synthetic_agy_response_meta("synthetic-gemini-model", Some(CANARY_AGY_GEN_META_OTHER));
        conn.execute(
            "INSERT INTO gen_metadata VALUES (1, ?1, ?2)",
            rusqlite::params![&resp_blob, resp_blob.len() as i64],
        )
        .unwrap();

        let mut large_req = Vec::new();
        let mut big_prompt = CANARY_AGY_REQ_BLOB.as_bytes().to_vec();
        big_prompt.resize(20_000, b'p');
        pb_push_bytes(&mut large_req, 3, b"config");
        pb_push_bytes(&mut large_req, 1, &big_prompt);
        conn.execute(
            "INSERT INTO gen_metadata VALUES (2, ?1, ?2)",
            rusqlite::params![&large_req, large_req.len() as i64],
        )
        .unwrap();

        let mut small_req_spoof = synthetic_agy_response_meta(CANARY_AGY_REQ_BLOB, None);
        pb_push_bytes(&mut small_req_spoof, 3, b"request-config");
        conn.execute(
            "INSERT INTO gen_metadata VALUES (3, ?1, ?2)",
            rusqlite::params![&small_req_spoof, small_req_spoof.len() as i64],
        )
        .unwrap();
    }
}
