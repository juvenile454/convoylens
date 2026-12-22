//! Synthetic core-set fixture home (Hermes, Codex, Claude Code, Grok, T3 Code) and privacy canaries.
//!
//! All data is SYNTHETIC. Shared by `core_set_tests.rs` and `golden_home.rs`.

use rusqlite::Connection;
use std::fs;
use std::path::Path;

pub const CANARY_PREFIX: &str = "CANARY_CORE_SET_FORBIDDEN_";
pub const CANARY_HERMES_MSG: &str = "CANARY_CORE_SET_FORBIDDEN_HERMES_MSG_01";
pub const CANARY_HERMES_SYSPROMPT: &str = "CANARY_CORE_SET_FORBIDDEN_HERMES_SYSPROMPT_02";
pub const CANARY_HERMES_DISPLAY: &str = "CANARY_CORE_SET_FORBIDDEN_HERMES_DISPLAY_03";
pub const CANARY_HERMES_DESC: &str = "CANARY_CORE_SET_FORBIDDEN_HERMES_DESC_04";
pub const CANARY_HERMES_ORIGIN: &str = "CANARY_CORE_SET_FORBIDDEN_HERMES_ORIGIN_05";
pub const CANARY_HERMES_CHAT: &str = "CANARY_CORE_SET_FORBIDDEN_HERMES_CHAT_06";
pub const CANARY_HERMES_USER: &str = "CANARY_CORE_SET_FORBIDDEN_HERMES_USER_07";
pub const CANARY_HERMES_MODELCFG: &str = "CANARY_CORE_SET_FORBIDDEN_HERMES_MODELCFG_08";

pub const CANARY_CODEX_AUTH: &str = "CANARY_CORE_SET_FORBIDDEN_CODEX_AUTH_09";
pub const CANARY_CODEX_TITLE: &str = "CANARY_CORE_SET_FORBIDDEN_CODEX_TITLE_10";
pub const CANARY_CODEX_FIRSTMSG: &str = "CANARY_CORE_SET_FORBIDDEN_CODEX_FIRSTMSG_11";
pub const CANARY_CODEX_PREVIEW: &str = "CANARY_CORE_SET_FORBIDDEN_CODEX_PREVIEW_12";
pub const CANARY_CODEX_CONTENT: &str = "CANARY_CORE_SET_FORBIDDEN_CODEX_CONTENT_13";
pub const CANARY_CODEX_EVENT: &str = "CANARY_CORE_SET_FORBIDDEN_CODEX_EVENT_14";

pub const CANARY_CLAUDE_KEY: &str = "CANARY_CORE_SET_FORBIDDEN_CLAUDE_KEY_15";
pub const CANARY_CLAUDE_LASTPROMPT: &str = "CANARY_CORE_SET_FORBIDDEN_CLAUDE_LASTPROMPT_16";
pub const CANARY_CLAUDE_CONTENT: &str = "CANARY_CORE_SET_FORBIDDEN_CLAUDE_CONTENT_17";
pub const CANARY_CLAUDE_PEER: &str = "CANARY_CORE_SET_FORBIDDEN_CLAUDE_PEER_18";
pub const CANARY_CLAUDE_SOCK: &str = "CANARY_CORE_SET_FORBIDDEN_CLAUDE_SOCK_19";
pub const CANARY_CLAUDE_REG: &str = "CANARY_CORE_SET_FORBIDDEN_CLAUDE_REG_20";

pub const CANARY_GROK_CHAT: &str = "CANARY_CORE_SET_FORBIDDEN_GROK_CHAT_21";
pub const CANARY_GROK_SYSPROMPT: &str = "CANARY_CORE_SET_FORBIDDEN_GROK_SYSPROMPT_22";
pub const CANARY_GROK_PROMPTCTX: &str = "CANARY_CORE_SET_FORBIDDEN_GROK_PROMPTCTX_23";
pub const CANARY_GROK_SUMMARY: &str = "CANARY_CORE_SET_FORBIDDEN_GROK_SUMMARY_24";
pub const CANARY_GROK_RECAP: &str = "CANARY_CORE_SET_FORBIDDEN_GROK_RECAP_25";
pub const CANARY_GROK_TURNSUM: &str = "CANARY_CORE_SET_FORBIDDEN_GROK_TURNSUM_26";
pub const CANARY_GROK_CHUNK: &str = "CANARY_CORE_SET_FORBIDDEN_GROK_CHUNK_27";
pub const CANARY_GROK_INFO: &str = "CANARY_CORE_SET_FORBIDDEN_GROK_INFO_28";

pub const CANARY_T3_AUTH: &str = "CANARY_CORE_SET_FORBIDDEN_T3_AUTH_29";
pub const CANARY_T3_MSG: &str = "CANARY_CORE_SET_FORBIDDEN_T3_MSG_30";
pub const CANARY_T3_CACHE: &str = "CANARY_CORE_SET_FORBIDDEN_T3_USAGECACHE_31";
pub const CANARY_T3_RUNTIME: &str = "CANARY_CORE_SET_FORBIDDEN_T3_RUNTIME_32";
pub const CANARY_T3_PAYLOAD: &str = "CANARY_CORE_SET_FORBIDDEN_T3_PAYLOAD_33";

pub fn assert_no_canaries(haystack: &str, label: &str) {
    assert!(
        !haystack.contains(CANARY_PREFIX),
        "PRIVACY VIOLATION: forbidden canary prefix leaked into {label}!"
    );
}

/// Cache database plus its `-wal`, lossily decoded. Absent files are skipped; a file that
/// exists but cannot be read fails the test (an unreadable channel never counts as "no leak").
pub fn read_cache_and_wal(cache_path: &Path) -> String {
    let mut combined = String::new();
    let mut wal = cache_path.as_os_str().to_os_string();
    wal.push("-wal");
    for path in [cache_path, Path::new(&wal)] {
        match fs::read(path) {
            Ok(bytes) => combined.push_str(&String::from_utf8_lossy(&bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("cache channel exists but cannot be read: {e}"),
        }
    }
    combined
}

pub fn create_synthetic_core_set_home(home: &Path, now: f64) {
    // 1. Hermes: ~/.hermes/state.db + ~/.hermes/profiles/ops/state.db
    let hermes_dir = home.join(".hermes");
    fs::create_dir_all(hermes_dir.join("profiles").join("ops")).unwrap();
    {
        let conn = Connection::open(hermes_dir.join("state.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, source TEXT, model TEXT, parent_session_id TEXT,
                started_at REAL, ended_at REAL, end_reason TEXT, last_activity_at REAL,
                input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER,
                cache_write_tokens INTEGER, actual_cost_usd REAL, title TEXT,
                model_config TEXT, cwd TEXT, git_branch TEXT, git_repo_root TEXT,
                message_count INTEGER, tool_call_count INTEGER,
                system_prompt TEXT, origin_json TEXT, display_name TEXT,
                last_activity_description TEXT, chat_id TEXT, user_id TEXT
            );
            CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, content TEXT);
            CREATE TABLE session_turn_leases (conversation_id TEXT, expires_at REAL);
            CREATE TABLE session_model_usage (
                session_id TEXT, model TEXT, task TEXT, api_call_count INTEGER,
                input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER,
                cache_write_tokens INTEGER, reasoning_tokens INTEGER,
                actual_cost_usd REAL, estimated_cost_usd REAL, cost_status TEXT, last_seen REAL
            );",
        )
        .unwrap();
        let bad_model_config = serde_json::json!({
            "_delegate_from": "h1",
            "reasoning_config": {"enabled": true, "effort": "high"},
            "_usage_anchor": {
                "prompt_tokens": 146_000,
                "completion_tokens": 179,
                "base_last_fp": CANARY_HERMES_MODELCFG
            },
            "_context_route": {
                "model": "gpt-6.3-astra",
                "context_length": 272_000,
                "base_url": CANARY_HERMES_MODELCFG
            },
            "api_key": CANARY_HERMES_MODELCFG
        })
        .to_string();
        conn.execute(
            "INSERT INTO sessions VALUES (
                'h1', 'telegram', 'hermes-large', NULL, ?1, ?2, 'compression', ?2,
                1000, 200, 300, 50, 0.42, 'Synthetic: Hermes Weekly #1',
                NULL, '/synthetic/convoylens', 'main', '/synthetic/convoylens',
                10, 4, ?3, ?4, ?5, ?6, ?7, ?8
            )",
            rusqlite::params![
                now - 7200.0,
                now - 3600.0,
                CANARY_HERMES_SYSPROMPT,
                CANARY_HERMES_ORIGIN,
                CANARY_HERMES_DISPLAY,
                CANARY_HERMES_DESC,
                CANARY_HERMES_CHAT,
                CANARY_HERMES_USER,
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions VALUES (
                'h2', 'telegram', 'hermes-large', 'h1', ?1, NULL, NULL, ?2,
                2000, 400, 500, 100, 0.88, 'Synthetic: Hermes Weekly #2',
                ?3, '/synthetic/convoylens', 'main', '/synthetic/convoylens',
                15, 7, ?4, ?5, ?6, ?7, ?8, ?9
            )",
            rusqlite::params![
                now - 3600.0,
                now - 30.0,
                // Keep NULL for h2 so h2 stays a continuation; put secret in h3 below.
                Option::<String>::None,
                CANARY_HERMES_SYSPROMPT,
                CANARY_HERMES_ORIGIN,
                CANARY_HERMES_DISPLAY,
                CANARY_HERMES_DESC,
                CANARY_HERMES_CHAT,
                CANARY_HERMES_USER,
            ],
        )
        .unwrap();
        // h3: subagent via _delegate_from + secret inside model_config + NULL input_tokens with cache_read (honest None!)
        conn.execute(
            "INSERT INTO sessions VALUES (
                'h3', 'cli', 'hermes-fast', 'h1', ?1, ?2, 'done', ?2,
                NULL, 100, 50, NULL, -1.0, 'Synthetic: Hermes Subagent',
                ?3, '/synthetic/convoylens', 'main', '/synthetic/convoylens',
                2, 1, ?4, ?5, ?6, ?7, ?8, ?9
            )",
            rusqlite::params![
                now - 3000.0,
                now - 2900.0,
                bad_model_config,
                CANARY_HERMES_SYSPROMPT,
                CANARY_HERMES_ORIGIN,
                CANARY_HERMES_DISPLAY,
                CANARY_HERMES_DESC,
                CANARY_HERMES_CHAT,
                CANARY_HERMES_USER,
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages VALUES (1, 'h1', ?1)",
            rusqlite::params![CANARY_HERMES_MSG],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session_turn_leases VALUES ('h1', ?1)",
            rusqlite::params![now + 600.0],
        )
        .unwrap();
        // Multi-model usage on h2 -> should set mixed_model = true
        conn.execute(
            "INSERT INTO session_model_usage VALUES ('h2', 'hermes-large', '', 3, 1500, 300, 400, 80, 20, 0.70, NULL, 'actual', ?1)",
            rusqlite::params![now - 40.0],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session_model_usage VALUES ('h2', 'hermes-mini', '', 1, 500, 100, 100, 20, 0, 0.18, NULL, 'actual', ?1)",
            rusqlite::params![now - 30.0],
        )
        .unwrap();
    }

    // 2. Codex: ~/.codex/sessions/...jsonl + state_5.sqlite + auth.json (forbidden!)
    let codex_dir = home.join(".codex");
    let codex_sess = codex_dir.join("sessions").join("2026").join("12");
    fs::create_dir_all(&codex_sess).unwrap();
    fs::write(
        codex_dir.join("auth.json"),
        format!(r#"{{"token":"{CANARY_CODEX_AUTH}"}}"#),
    )
    .unwrap();
    {
        let conn = Connection::open(codex_dir.join("state_5.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE threads (
                id TEXT PRIMARY KEY, updated_at INTEGER, model TEXT, name TEXT,
                title TEXT, first_user_message TEXT, preview TEXT,
                cwd TEXT, git_branch TEXT, thread_source TEXT
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO threads VALUES (
                'cx-1', ?1, 'gpt-5', 'Synthetic: Codex Review',
                ?2, ?3, ?4, '/synthetic/convoylens', 'main', 'cli'
            )",
            rusqlite::params![
                (now - 120.0) as i64,
                CANARY_CODEX_TITLE,
                CANARY_CODEX_FIRSTMSG,
                CANARY_CODEX_PREVIEW,
            ],
        )
        .unwrap();
    }
    let codex_jsonl = format!(
        "{}\n{}\n{}\n{}\n",
        serde_json::json!({
            "timestamp": now - 300.0,
            "type": "session_meta",
            "payload": {"id": "cx-1", "session_id": "cx-1", "cwd": "/synthetic/convoylens", "cli_version": "0.21.0"}
        }),
        serde_json::json!({
            "timestamp": now - 250.0,
            "type": "turn_context",
            "payload": {"turn_id": "t1", "model": "gpt-5", "model_context_window": 200000}
        }),
        serde_json::json!({
            "timestamp": now - 200.0,
            "type": "response_item",
            "payload": {"content": CANARY_CODEX_CONTENT}
        }),
        serde_json::json!({
            "timestamp": now - 120.0,
            "type": "token_usage_record",
            "payload": {
                "thread_id": "cx-1",
                "turn_id": "t1",
                "response_id": "r1",
                "usage": {"input_tokens": 4000, "output_tokens": 800, "cached_input_tokens": 2000, "cache_write_input_tokens": 0, "reasoning_output_tokens": 250, "total_tokens": 4800},
                "thread_token_usage": {"input_tokens": 4000, "output_tokens": 800, "cached_input_tokens": 2000, "cache_write_input_tokens": 0, "reasoning_output_tokens": 250, "total_tokens": 4800}
            }
        }),
    );
    fs::write(codex_sess.join("rollout-cx-1.jsonl"), codex_jsonl).unwrap();

    // Second Codex rollout using event_msg/token_count payload.info schema!
    let codex_ev_jsonl = format!(
        "{}\n{}\n",
        serde_json::json!({
            "timestamp": now - 200.0,
            "type": "session_meta",
            "payload": {"id": "cx-2", "cwd": "/synthetic/convoylens", "source": "cli"}
        }),
        serde_json::json!({
            "timestamp": now - 90.0,
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "message": CANARY_CODEX_EVENT,
                "info": {
                    "model_context_window": 256000,
                    "last_token_usage": {"input_tokens": 1200, "output_tokens": 300, "cached_input_tokens": 400, "reasoning_output_tokens": 90, "total_tokens": 1500},
                    "total_token_usage": {"input_tokens": 3000, "output_tokens": 600, "cached_input_tokens": 1000, "reasoning_output_tokens": 180, "total_tokens": 3600}
                }
            }
        }),
    );
    fs::write(codex_sess.join("rollout-cx-2.jsonl"), codex_ev_jsonl).unwrap();

    // 3. Claude Code: ~/.claude/projects/proj/cl-1.jsonl + subagents/agent-sub1.meta.json + forbidden .key + sessions/<pid>.json
    let claude_proj = home.join(".claude").join("projects").join("convoylens");
    let claude_sub = claude_proj.join("cl-1").join("subagents");
    let claude_reg = home.join(".claude").join("sessions");
    fs::create_dir_all(&claude_sub).unwrap();
    fs::create_dir_all(&claude_reg).unwrap();
    fs::write(claude_reg.join("999999.key"), CANARY_CLAUDE_KEY).unwrap();
    fs::write(
        claude_reg.join("999999.json"),
        serde_json::json!({
            "pid": 999999,
            "sessionId": "cl-dead",
            "status": "idle",
            "procStart": null,
            "peerToken": CANARY_CLAUDE_PEER,
            "messagingSocketPath": CANARY_CLAUDE_SOCK,
            "secretNote": CANARY_CLAUDE_REG
        })
        .to_string(),
    )
    .unwrap();
    let claude_jsonl = format!(
        "{}\n{}\n{}\n{}\n{}\n",
        serde_json::json!({
            "timestamp": now - 500.0,
            "type": "last-prompt",
            "lastPrompt": CANARY_CLAUDE_LASTPROMPT
        }),
        serde_json::json!({
            "timestamp": now - 400.0,
            "type": "ai-title",
            "sessionId": "cl-1",
            "aiTitle": "Synthetic: Claude Rust Port",
            "cwd": "/synthetic/convoylens",
            "gitBranch": "main"
        }),
        // Mention literal "last-prompt" inside assistant text content -> MUST NOT drop usage line!
        serde_json::json!({
            "timestamp": now - 300.0,
            "type": "assistant",
            "sessionId": "cl-1",
            "requestId": "req-1",
            "effort": "xhigh",
            "message": {
                "id": "msg-1",
                "model": "claude-opus-4-7",
                "stop_reason": "end_turn",
                "content": [{"type": "text", "text": format!("discussing \"last-prompt\" {CANARY_CLAUDE_CONTENT}")}],
                "usage": {
                    "input_tokens": 500,
                    "output_tokens": 300,
                    "cache_read_input_tokens": 4000,
                    "cache_creation_input_tokens": 500
                }
            }
        }),
        // Stale lower-token replay of req-1 -> monotonic dedup must keep 5000+300!
        serde_json::json!({
            "timestamp": now - 295.0,
            "type": "assistant",
            "sessionId": "cl-1",
            "requestId": "req-1",
            "message": {
                "id": "msg-1",
                "model": "claude-opus-4-7",
                "stop_reason": null,
                "usage": {
                    "input_tokens": 100,
                    "output_tokens": 10,
                    "cache_read_input_tokens": 0,
                    "cache_creation_input_tokens": 0
                }
            }
        }),
        serde_json::json!({
            "timestamp": now - 250.0,
            "type": "cost-state",
            "sessionId": "cl-1",
            "totalCostUSD": 0.75,
            "totalAPIDuration": 4200,
            "totalToolDuration": 1800,
            "totalLinesAdded": 120,
            "totalLinesRemoved": 15
        }),
    );
    fs::write(claude_proj.join("cl-1.jsonl"), claude_jsonl).unwrap();
    fs::write(
        claude_sub.join("agent-sub1.meta.json"),
        serde_json::json!({
            "agentType": "Explore",
            "description": "Synthetic: Scan parser bottlenecks",
            "model": "claude-haiku-4-5",
            "finished": true,
            "peerToken": CANARY_CLAUDE_PEER,
            "messagingSocketPath": CANARY_CLAUDE_SOCK
        })
        .to_string(),
    )
    .unwrap();
    // Nested subagent referencing parentAgentId already prefixed with "agent-" (must not become "agent-agent-")
    fs::write(
        claude_sub.join("agent-sub2.meta.json"),
        serde_json::json!({
            "agentType": "Worker",
            "parentAgentId": "agent-sub1",
            "finished": true
        })
        .to_string(),
    )
    .unwrap();

    // 4. Grok: ~/.grok/sessions/g-1/updates.jsonl + summary.json + signals.json + forbidden files
    let grok_dir = home.join(".grok").join("sessions").join("g-1");
    fs::create_dir_all(&grok_dir).unwrap();
    fs::write(grok_dir.join("chat_history.jsonl"), CANARY_GROK_CHAT).unwrap();
    fs::write(grok_dir.join("system_prompt.txt"), CANARY_GROK_SYSPROMPT).unwrap();
    fs::write(grok_dir.join("prompt_context.json"), CANARY_GROK_PROMPTCTX).unwrap();
    fs::write(
        grok_dir.join("summary.json"),
        serde_json::json!({
            "generated_title": "Synthetic: Grok Refactor",
            "current_model_id": "grok-4",
            "git_root_dir": "/synthetic/convoylens/.worktrees/wt-1",
            "head_branch": "main",
            "num_messages": 12,
            "info": {"cwd": "/synthetic/convoylens", "secretField": CANARY_GROK_INFO},
            "session_summary": CANARY_GROK_SUMMARY,
            "last_recap": CANARY_GROK_RECAP,
            "last_turn_summary": CANARY_GROK_TURNSUM
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        grok_dir.join("signals.json"),
        serde_json::json!({
            "contextTokensUsed": 15000,
            "contextWindowTokens": 128000,
            "agentLinesAdded": 40,
            "errorCount": 1
        })
        .to_string(),
    )
    .unwrap();
    let grok_jsonl = format!(
        "{}\n{}\n",
        serde_json::json!({
            "timestamp": now - 190.0,
            "params": {
                "sessionId": "g-1",
                "update": {
                    "sessionUpdate": "user_message_chunk",
                    "content": CANARY_GROK_CHUNK
                }
            }
        }),
        serde_json::json!({
            "timestamp": now - 180.0,
            "params": {
                "sessionId": "g-1",
                "update": {
                    "sessionUpdate": "turn_completed",
                    "_meta": {"modelId": "grok-4"},
                    "usage": {
                        "inputTokens": 9000,
                        "outputTokens": 1000,
                        "cachedReadTokens": 5000,
                        "cacheCreationTokens": 0,
                        "totalTokens": 10000
                    }
                }
            }
        })
    );
    fs::write(grok_dir.join("updates.jsonl"), grok_jsonl).unwrap();

    // 5. T3 Code: ~/.t3/userdata/state.sqlite wrapping Grok g-1 + forbidden sidecars/tables
    let t3_dir = home.join(".t3").join("userdata");
    fs::create_dir_all(&t3_dir).unwrap();
    fs::write(t3_dir.join("usage-scan-cache.json"), CANARY_T3_CACHE).unwrap();
    fs::write(
        t3_dir.join("server-runtime.json"),
        serde_json::json!({"pid": 999999, "authSecret": CANARY_T3_RUNTIME}).to_string(),
    )
    .unwrap();
    {
        let conn = Connection::open(t3_dir.join("state.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE projection_threads (
                thread_id TEXT PRIMARY KEY, project_id TEXT, title TEXT,
                created_at REAL, updated_at REAL, deleted_at REAL, archived_at REAL,
                model_selection_json TEXT, latest_turn_id TEXT, latest_user_message_at REAL
            );
            CREATE TABLE projection_thread_sessions (
                thread_id TEXT PRIMARY KEY, status TEXT, provider_name TEXT,
                provider_instance_id TEXT, active_turn_id TEXT, updated_at REAL
            );
            CREATE TABLE projection_turns (
                thread_id TEXT, turn_id TEXT, state TEXT,
                requested_at REAL, started_at REAL, completed_at REAL
            );
            CREATE TABLE projection_projects (
                project_id TEXT PRIMARY KEY, title TEXT, workspace_root TEXT, updated_at REAL
            );
            CREATE TABLE provider_session_runtime (
                thread_id TEXT PRIMARY KEY, status TEXT, last_seen_at REAL,
                resume_cursor_json TEXT, runtime_payload_json TEXT
            );
            CREATE TABLE projection_messages (id TEXT, payload TEXT);
            CREATE TABLE auth_tokens (token TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects VALUES ('p1', 'convoylens', '/synthetic/convoylens', ?1)",
            rusqlite::params![now - 100.0],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_threads VALUES (
                't3-1', 'p1', 'Synthetic: T3 Wrapper Thread', ?1, ?2, NULL, NULL,
                '{\"model\":\"grok-4\",\"options\":[{\"id\":\"reasoningEffort\",\"value\":\"xhigh\"},{\"id\":\"serviceTier\",\"value\":\"default\"}]}', 'turn-1', ?2
            )",
            rusqlite::params![now - 500.0, now - 100.0],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_thread_sessions VALUES ('t3-1', 'idle', 'grok', 'grok', NULL, ?1)",
            rusqlite::params![now - 100.0],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_turns VALUES ('t3-1', 'turn-1', 'completed', ?1, ?1, ?2)",
            rusqlite::params![now - 200.0, now - 100.0],
        )
        .unwrap();
        let runtime_payload = serde_json::json!({
            "model": "grok-4",
            "secret": CANARY_T3_PAYLOAD
        })
        .to_string();
        conn.execute(
            "INSERT INTO provider_session_runtime VALUES ('t3-1', 'idle', ?1, '{\"sessionId\":\"g-1\"}', ?2)",
            rusqlite::params![now - 100.0, runtime_payload],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_messages VALUES ('m1', ?1)",
            rusqlite::params![CANARY_T3_MSG],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO auth_tokens VALUES (?1)",
            rusqlite::params![CANARY_T3_AUTH],
        )
        .unwrap();
    }
}
