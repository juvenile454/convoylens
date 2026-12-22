//! Synthetic tests & comprehensive privacy canaries for the core-set adapters
//! (Hermes, Codex, Claude Code, Grok, T3 Code).

use convoylens_adapters::common::Adapter;
use convoylens_adapters::locations::ScanEnv;
use convoylens_adapters::t3::T3Adapter;
use convoylens_adapters::{AdapterRegistry, MetadataCache};
use convoylens_core::links::link_index;
use convoylens_core::model::{CostScope, Relation, Status};
use rusqlite::Connection;
use std::fs;
use tempfile::tempdir;

mod common;
use common::core_set::*;

#[test]
fn core_set_adapters_parity_and_privacy_canary_guard() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let cache_path = dir.path().join("cache.db");
    fs::create_dir_all(&home).unwrap();

    let now = 1_750_000_000.0;
    create_synthetic_core_set_home(&home, now);

    // T3 watches ~/.t3/userdata non-recursively (never recursively)
    let t3 = T3Adapter;
    assert!(t3.watch_roots(&ScanEnv::isolated(&home)).is_empty());
    assert_eq!(
        t3.watch_dirs_non_recursive(&ScanEnv::isolated(&home)),
        vec![home.join(".t3").join("userdata")]
    );

    let registry = AdapterRegistry::all();
    let cache = MetadataCache::open(Some(&cache_path));

    // Cold collection
    let snap = registry.collect_snapshot(&home, Some(now), Some(&cache));
    assert!(
        snap.warnings.is_empty(),
        "Unexpected warnings: {:?}",
        snap.warnings
    );
    // Expected: 3 Hermes + 2 Codex + 3 Claude (main + 2 subagent metas) + 1 Grok + 1 T3 = 10 sessions
    assert_eq!(snap.sessions.len(), 10);
    let detected: Vec<&str> = snap
        .adapters
        .iter()
        .filter(|a| a.detected)
        .map(|a| a.display_name.as_str())
        .collect();
    assert_eq!(
        detected,
        ["Hermes", "Codex", "Claude Code", "Grok", "T3 Code"]
    );

    // Verify Hermes compression-lineage active lease, mixed_model, and honest None on h3
    let h2 = snap
        .sessions
        .iter()
        .find(|s| s.id == "hermes:default:h2")
        .unwrap();
    assert_eq!(h2.status, Status::Active);
    assert_eq!(h2.live, Some(true));
    assert_eq!(h2.parent_id.as_deref(), Some("hermes:default:h1"));
    assert_eq!(h2.relation, Some(Relation::Continuation));
    assert_eq!(h2.input_tokens, Some(2_600)); // 2000 + 500 + 100
    assert_eq!(h2.cost_scope, Some(CostScope::Own));
    assert!(
        h2.mixed_model,
        "Hermes multi-model session must set mixed_model=true"
    );

    let h3 = snap
        .sessions
        .iter()
        .find(|s| s.id == "hermes:default:h3")
        .unwrap();
    assert_eq!(h3.relation, Some(Relation::Subagent));
    assert_eq!(h3.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(h3.context_tokens, Some(146_179));
    assert_eq!(h3.context_limit, Some(272_000));
    assert_eq!(h2.reasoning_effort, None);
    assert_eq!(h2.context_tokens, None);
    assert_eq!(h2.context_limit, None);
    assert_eq!(
        h3.input_tokens, None,
        "Missing raw input_tokens must remain None"
    );
    assert_eq!(
        h3.cost_usd, None,
        "Negative actual_cost_usd must be rejected"
    );

    // Verify Claude Code normalized input (monotonic dedup kept 5000+300!) + "last-prompt" content didn't drop line
    let cl1 = snap
        .sessions
        .iter()
        .find(|s| s.id == "claude-code:default:cl-1")
        .unwrap();
    assert_eq!(cl1.input_tokens, Some(5_000));
    assert_eq!(cl1.output_tokens, Some(300));
    assert_eq!(cl1.cost_usd, Some(0.75));
    assert_eq!(cl1.cost_scope, Some(CostScope::Tree));
    assert_eq!(cl1.lines_added, Some(120));
    assert_eq!(cl1.reasoning_effort.as_deref(), Some("xhigh"));

    let cl_sub = snap
        .sessions
        .iter()
        .find(|s| s.id == "claude-code:default:agent-sub1")
        .unwrap();
    assert_eq!(
        cl_sub.parent_id.as_deref(),
        Some("claude-code:default:cl-1")
    );
    assert_eq!(cl_sub.relation, Some(Relation::Subagent));
    assert_eq!(cl_sub.status, Status::Ended);

    let cl_sub2 = snap
        .sessions
        .iter()
        .find(|s| s.id == "claude-code:default:agent-sub2")
        .unwrap();
    assert_eq!(
        cl_sub2.parent_id.as_deref(),
        Some("claude-code:default:agent-sub1"),
        "parentAgentId already starting with agent- must not double-prefix"
    );

    // Verify Codex DB title ignored + reasoning_output_tokens + event_msg/token_count support
    let cx1 = snap
        .sessions
        .iter()
        .find(|s| s.id == "codex:default:cx-1")
        .unwrap();
    assert_eq!(cx1.title.as_deref(), Some("Synthetic: Codex Review"));
    assert_eq!(cx1.input_tokens, Some(4_000));
    assert_eq!(cx1.reasoning_tokens, Some(250));
    assert_eq!(cx1.context_limit, Some(200_000));

    let cx2 = snap
        .sessions
        .iter()
        .find(|s| s.id == "codex:default:cx-2")
        .unwrap();
    assert_eq!(cx2.input_tokens, Some(3_000));
    assert_eq!(cx2.output_tokens, Some(600));
    assert_eq!(cx2.cache_read_tokens, Some(1_000));
    assert_eq!(cx2.reasoning_tokens, Some(180));
    assert_eq!(cx2.context_tokens, Some(1_500));
    assert_eq!(cx2.context_limit, Some(256_000));

    // Verify Grok worktree git_root_dir collapsed to repo name
    let g1 = snap
        .sessions
        .iter()
        .find(|s| s.id == "grok:default:g-1")
        .unwrap();
    assert_eq!(g1.project.as_deref(), Some("convoylens"));

    // Verify T3 Code wraps Grok g-1 bidirectionally + extracts reasoningEffort option
    let t3_1 = snap
        .sessions
        .iter()
        .find(|s| s.id == "t3-code:convoylens:t3-1")
        .unwrap();
    assert_eq!(t3_1.reasoning_effort.as_deref(), Some("xhigh"));
    let links = link_index(&snap.sessions);
    assert_eq!(links["t3-code:convoylens:t3-1"][0].kind, "wraps");
    assert_eq!(
        links["t3-code:convoylens:t3-1"][0].target_id,
        "grok:default:g-1"
    );
    assert_eq!(links["grok:default:g-1"][0].kind, "wrapped_by");

    // PRIVACY CANARY ASSERTION: zero forbidden strings in snapshot JSON OR persistent cache.db + WAL!
    let snap_json = serde_json::to_string(&snap).unwrap();
    assert_no_canaries(&snap_json, "snapshot JSON");
    let doctor = convoylens_core::health::doctor_report_with_home(&snap, &[], Some(&home));
    assert_no_canaries(&doctor, "doctor report");
    drop(cache);
    let cache_text = read_cache_and_wal(&cache_path);
    assert!(
        cache_text.contains("cl-1") && cache_text.contains("cx-1") && cache_text.contains("g-1"),
        "expected JSONL sessions to be persisted in cache.db"
    );
    assert_no_canaries(&cache_text, "persistent cache.db + WAL");

    // Warm reload from persistent cache must produce identical fingerprint
    let cache2 = MetadataCache::open(Some(&cache_path));
    let snap_warm = registry.collect_snapshot(&home, Some(now), Some(&cache2));
    assert_eq!(snap_warm.fingerprint, snap.fingerprint);
}

#[test]
fn core_set_regressions_grok_cycle_partial_usage_and_codex_fallback_sum() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    // Use a synthetic timestamp above wall-clock file mtime so ordering is deterministic.
    let now = 2_000_000_000.0;

    // Grok cycle between g-a and g-b + totalTokens-only usage on g-b
    let ga = home.join(".grok").join("sessions").join("g-a");
    let gb = home.join(".grok").join("sessions").join("g-b");
    fs::create_dir_all(&ga).unwrap();
    fs::create_dir_all(&gb).unwrap();
    fs::write(
        ga.join("resources_state.json"),
        r#"{"state":{"grok_build.ReportedTaskCompletions":{"reported":["g-b"]}}}"#,
    )
    .unwrap();
    fs::write(
        gb.join("resources_state.json"),
        r#"{"state":{"grok_build.ReportedTaskCompletions":{"reported":["g-a"]}}}"#,
    )
    .unwrap();
    fs::write(
        ga.join("updates.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "timestamp": now - 100.0,
                "params": {
                    "sessionId": "g-a",
                    "update": {
                        "sessionUpdate": "turn_completed",
                        "usage": {"inputTokens": 500}
                    }
                }
            })
        ),
    )
    .unwrap();
    fs::write(
        gb.join("updates.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "timestamp": now - 200.0,
                "params": {
                    "sessionId": "g-b",
                    "update": {
                        "sessionUpdate": "turn_completed",
                        "usage": {"totalTokens": 777}
                    }
                }
            })
        ),
    )
    .unwrap();

    // Codex rollout with only per-response usage (no thread_token_usage) -> fallback sum!
    let codex_sess = home.join(".codex").join("sessions");
    fs::create_dir_all(&codex_sess).unwrap();
    let codex_fallback = format!(
        "{}\n{}\n{}\n",
        serde_json::json!({
            "timestamp": now - 300.0,
            "type": "session_meta",
            "payload": {"id": "cx-sum"}
        }),
        serde_json::json!({
            "timestamp": now - 200.0,
            "type": "token_usage_record",
            "payload": {
                "thread_id": "cx-sum",
                "response_id": "r1",
                "usage": {"input_tokens": 100, "output_tokens": 20, "cached_input_tokens": 30, "cache_write_input_tokens": 0}
            }
        }),
        serde_json::json!({
            "timestamp": now - 100.0,
            "type": "token_usage_record",
            "payload": {
                "thread_id": "cx-sum",
                "response_id": "r2",
                "usage": {"input_tokens": 200, "output_tokens": 50, "cached_input_tokens": 40, "cache_write_input_tokens": 10}
            }
        }),
    );
    fs::write(codex_sess.join("rollout-sum.jsonl"), codex_fallback).unwrap();

    let registry = AdapterRegistry::all();
    let snap = registry.collect_snapshot(&home, Some(now), None);

    let s_ga = snap
        .sessions
        .iter()
        .find(|s| s.id == "grok:default:g-a")
        .unwrap();
    let s_gb = snap
        .sessions
        .iter()
        .find(|s| s.id == "grok:default:g-b")
        .unwrap();
    // Cycle must be broken: newer g-a owns g-b, g-a has NO parent!
    assert_eq!(s_ga.parent_id, None);
    assert_eq!(s_gb.parent_id.as_deref(), Some("grok:default:g-a"));
    // g-a had inputTokens only without outputTokens -> honest None for output
    assert_eq!(s_ga.input_tokens, Some(500));
    assert_eq!(s_ga.output_tokens, None);
    // g-b had totalTokens only -> surfaced as total_tokens_reported
    assert_eq!(s_gb.input_tokens, None);
    assert_eq!(s_gb.total_tokens_reported, Some(777));

    let s_cx = snap
        .sessions
        .iter()
        .find(|s| s.id == "codex:default:cx-sum")
        .unwrap();
    assert_eq!(s_cx.input_tokens, Some(300));
    assert_eq!(s_cx.output_tokens, Some(70));
    assert_eq!(s_cx.cache_read_tokens, Some(70));
    assert_eq!(s_cx.cache_write_tokens, Some(10));
}

#[test]
fn core_set_reasoning_effort_edge_cases_and_canaries() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let now = 2_000_000_000.0;

    // 1. Hermes: disabled (enabled:false), enabled:true without effort, malformed reasoning_config preserving _delegate_from
    let hermes_dir = home.join(".hermes");
    fs::create_dir_all(&hermes_dir).unwrap();
    {
        let conn = Connection::open(hermes_dir.join("state.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, source TEXT, model TEXT, parent_session_id TEXT,
                started_at REAL, ended_at REAL, end_reason TEXT, last_activity_at REAL,
                model_config TEXT
            );",
        )
        .unwrap();
        let rows = [
            (
                "h-off",
                None::<&str>,
                serde_json::json!({
                    "reasoning_config": {"enabled": false},
                    "_usage_anchor": {"prompt_tokens": 0, "completion_tokens": 50},
                    "_context_route": {"context_length": 0}
                })
                .to_string(),
            ),
            (
                "h-off-effort",
                None,
                serde_json::json!({
                    "reasoning_config": {"enabled": false, "effort": "high"},
                    "_usage_anchor": {"prompt_tokens": 50_000}
                })
                .to_string(),
            ),
            (
                "h-unset",
                None,
                serde_json::json!({"reasoning_config": {"enabled": true}}).to_string(),
            ),
            (
                "h-malformed",
                Some("h-off"),
                serde_json::json!({
                    "_delegate_from": "h-off",
                    "reasoning_config": "not-an-object",
                    "_usage_anchor": "bad-anchor",
                    "_context_route": [1, 2, 3],
                    "secret": CANARY_HERMES_MODELCFG
                })
                .to_string(),
            ),
        ];
        for (id, parent, mc) in rows {
            conn.execute(
                "INSERT INTO sessions VALUES (?1, 'subagent', 'hermes-test', ?2, ?3, ?4, 'done', ?4, ?5)",
                rusqlite::params![id, parent, now - 200.0, now - 100.0, mc],
            )
            .unwrap();
        }
    }

    // 2. Claude Code: effort transition medium -> max, non-string effort doesn't drop usage,
    //    user-line effort ignored, large (>2KB) assistant line with effort not skipped by fast path
    let claude_proj = home.join(".claude").join("projects").join("effort-proj");
    fs::create_dir_all(&claude_proj).unwrap();
    let big_padding = "x".repeat(2500);
    let claude_jsonl = format!(
        "{}\n{}\n{}\n{}\n{}\n",
        serde_json::json!({
            "timestamp": now - 500.0,
            "type": "user",
            "sessionId": "cl-eff",
            "cwd": "/synthetic/effort",
            "effort": "should-be-ignored-user",
            "message": {"content": CANARY_CLAUDE_CONTENT}
        }),
        serde_json::json!({
            "timestamp": now - 400.0,
            "type": "assistant",
            "sessionId": "cl-eff",
            "requestId": "r1",
            "effort": "medium",
            "message": {
                "id": "m1",
                "model": "claude-opus-5-5",
                "usage": {"input_tokens": 100, "output_tokens": 50}
            }
        }),
        // Non-string effort must not break JSON deserialization or clobber existing effort
        serde_json::json!({
            "timestamp": now - 300.0,
            "type": "assistant",
            "sessionId": "cl-eff",
            "requestId": "r2",
            "effort": {"unexpected": 42},
            "message": {
                "id": "m2",
                "model": "claude-opus-5-5",
                "usage": {"input_tokens": 200, "output_tokens": 60}
            }
        }),
        // Large (>2KB) assistant line without usage but with updated effort must not be skipped
        serde_json::json!({
            "timestamp": now - 200.0,
            "type": "assistant",
            "sessionId": "cl-eff",
            "effort": "max",
            "message": {"id": "m3", "content": big_padding}
        }),
        // User line afterwards must not overwrite assistant effort
        serde_json::json!({
            "timestamp": now - 100.0,
            "type": "user",
            "sessionId": "cl-eff",
            "effort": "low"
        }),
    );
    fs::write(claude_proj.join("cl-eff.jsonl"), claude_jsonl).unwrap();

    // 3. T3 Code: list with "effort" + bool option + foreign secret option, map options, runtime fallback
    let t3_dir = home.join(".t3").join("userdata");
    fs::create_dir_all(&t3_dir).unwrap();
    {
        let conn = Connection::open(t3_dir.join("state.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE projection_threads (
                thread_id TEXT PRIMARY KEY, project_id TEXT, title TEXT,
                created_at REAL, updated_at REAL, deleted_at REAL, archived_at REAL,
                model_selection_json TEXT, latest_turn_id TEXT, latest_user_message_at REAL
            );
            CREATE TABLE provider_session_runtime (
                thread_id TEXT PRIMARY KEY, status TEXT, last_seen_at REAL,
                resume_cursor_json TEXT, runtime_payload_json TEXT
            );",
        )
        .unwrap();
        let ms_list = serde_json::json!({
            "instanceId": "claudeAgent",
            "model": "claude-opus-5-5",
            "options": [
                "stray-scalar",
                {"id": "fastMode", "value": false},
                {"id": "secretPrompt", "value": CANARY_T3_PAYLOAD},
                {"id": "effort", "value": "medium"}
            ]
        })
        .to_string();
        let ms_map = serde_json::json!({
            "model": "gpt-6-astra",
            "options": {"reasoningEffort": "high", "other": 123}
        })
        .to_string();
        let ms_fallback = serde_json::json!({"model": "gpt-6-astra"}).to_string();
        let rt_payload = serde_json::json!({
            "modelSelection": {
                "model": "gpt-6-astra",
                "options": [{"id": "reasoningEffort", "value": "max"}]
            }
        })
        .to_string();

        for (tid, ms) in [
            ("t3-list", ms_list),
            ("t3-map", ms_map),
            ("t3-rt", ms_fallback),
        ] {
            conn.execute(
                "INSERT INTO projection_threads VALUES (?1, NULL, 'Synthetic', ?2, ?3, NULL, NULL, ?4, NULL, ?3)",
                rusqlite::params![tid, now - 300.0, now - 100.0, ms],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO provider_session_runtime VALUES ('t3-rt', 'idle', ?1, NULL, ?2)",
            rusqlite::params![now - 100.0, rt_payload],
        )
        .unwrap();
    }

    let registry = AdapterRegistry::all();
    let snap = registry.collect_snapshot(&home, Some(now), None);
    assert!(
        snap.warnings.is_empty(),
        "Unexpected warnings: {:?}",
        snap.warnings
    );

    let find = |id: &str| snap.sessions.iter().find(|s| s.id == id).unwrap();
    let h_off = find("hermes:default:h-off");
    assert_eq!(h_off.reasoning_effort.as_deref(), Some("none"));
    assert_eq!(h_off.context_tokens, None);
    assert_eq!(h_off.context_limit, None);

    let h_off_effort = find("hermes:default:h-off-effort");
    assert_eq!(h_off_effort.reasoning_effort.as_deref(), Some("none"));
    assert_eq!(h_off_effort.context_tokens, Some(50_000));
    assert_eq!(h_off_effort.context_limit, None);

    assert_eq!(find("hermes:default:h-unset").reasoning_effort, None);
    let h_mal = find("hermes:default:h-malformed");
    assert_eq!(h_mal.reasoning_effort, None);
    assert_eq!(h_mal.context_tokens, None);
    assert_eq!(h_mal.context_limit, None);
    assert_eq!(h_mal.relation, Some(Relation::Subagent));

    let cl = find("claude-code:default:cl-eff");
    assert_eq!(cl.reasoning_effort.as_deref(), Some("max"));
    assert_eq!(cl.input_tokens, Some(300));
    assert_eq!(cl.output_tokens, Some(110));

    assert_eq!(
        find("t3-code:default:t3-list").reasoning_effort.as_deref(),
        Some("medium")
    );
    assert_eq!(
        find("t3-code:default:t3-map").reasoning_effort.as_deref(),
        Some("high")
    );
    assert_eq!(
        find("t3-code:default:t3-rt").reasoning_effort.as_deref(),
        Some("max")
    );

    let snap_json = serde_json::to_string(&snap).unwrap();
    assert_no_canaries(&snap_json, "reasoning effort edge-case snapshot");
}

#[test]
fn grok_turn_cancelled_before_response_is_not_a_collection_warning() {
    // Synthetic fixture: Grok writes `turn_completed` with `stop_reason: cancelled` and no
    // `usage` when the user aborts a turn before the agent answers.
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let now = 2_000_000_000.0;
    let sessions = home.join(".grok").join("sessions");

    let user = |sid: &str, t: f64| {
        serde_json::json!({
            "timestamp": t,
            "params": {"sessionId": sid, "update": {
                "sessionUpdate": "user_message_chunk",
                "content": "CANARY_CORE_SET_FORBIDDEN_GROK_CANCEL_PROMPT_90"
            }}
        })
    };
    let agent = |sid: &str, t: f64| {
        serde_json::json!({
            "timestamp": t,
            "params": {"sessionId": sid, "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": "CANARY_CORE_SET_FORBIDDEN_GROK_CANCEL_ANSWER_91"
            }}
        })
    };
    let done = |sid: &str, t: f64, reason: &str| {
        serde_json::json!({
            "timestamp": t,
            "params": {"sessionId": sid, "update": {
                "sessionUpdate": "turn_completed",
                "prompt_id": "p-1",
                "stop_reason": reason,
                "elapsed_ms": 1292
            }}
        })
    };
    let write = |sid: &str, lines: Vec<serde_json::Value>| {
        let d = sessions.join(sid);
        fs::create_dir_all(&d).unwrap();
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        fs::write(d.join("updates.jsonl"), body).unwrap();
    };

    // Expected gap: cancelled before any agent output.
    write(
        "g-cancel",
        vec![
            user("g-cancel", now - 500.0),
            done("g-cancel", now - 499.0, "cancelled"),
        ],
    );
    // Cancelled after the agent already produced output: tokens were consumed but are unknown.
    write(
        "g-cancel-mid",
        vec![
            user("g-cancel-mid", now - 400.0),
            agent("g-cancel-mid", now - 399.0),
            done("g-cancel-mid", now - 398.0, "cancelled"),
        ],
    );
    // A normally finished turn without usage stays a real data gap.
    write(
        "g-mixed",
        vec![
            user("g-mixed", now - 300.0),
            done("g-mixed", now - 299.0, "cancelled"),
            user("g-mixed", now - 298.0),
            done("g-mixed", now - 297.0, "end_turn"),
        ],
    );
    // No turn_completed record at all.
    write("g-open", vec![user("g-open", now - 200.0)]);

    let cache_path = dir.path().join("data").join("cache.db");
    fs::create_dir_all(cache_path.parent().unwrap()).unwrap();
    let registry = AdapterRegistry::all();

    for pass in ["cold", "warm"] {
        let cache = MetadataCache::open(Some(&cache_path));
        let snap = registry.collect_snapshot(&home, Some(now), Some(&cache));
        cache.flush();

        let grok_missing: Vec<&String> = snap
            .warnings
            .iter()
            .filter(|w| w.starts_with("Grok token totals unknown (no turn_completed usage):"))
            .collect();
        assert_eq!(grok_missing.len(), 3, "{pass}: {grok_missing:?}");
        assert!(
            !grok_missing
                .iter()
                .any(|w| w.contains(&format!("g-cancel{}", std::path::MAIN_SEPARATOR))),
            "{pass}: cancelled-before-response session must not warn: {grok_missing:?}"
        );
        for sid in ["g-cancel-mid", "g-mixed", "g-open"] {
            assert!(
                grok_missing
                    .iter()
                    .any(|w| w.contains(&format!("{sid}{}", std::path::MAIN_SEPARATOR))),
                "{pass}: expected warning for {sid}: {grok_missing:?}"
            );
        }

        let find = |id: &str| snap.sessions.iter().find(|s| s.id == id).unwrap();
        let cancel = find("grok:default:g-cancel");
        // Honest accounting: unknown stays None, never 0.
        assert_eq!(cancel.input_tokens, None);
        assert_eq!(cancel.output_tokens, None);
        assert_eq!(cancel.total_tokens_reported, None);
        assert!(
            cancel.evidence.starts_with(
                "Grok turn cancelled before a response; no usage reported; token totals unknown; "
            ),
            "{pass}: {}",
            cancel.evidence
        );
        assert!(
            find("grok:default:g-cancel-mid")
                .evidence
                .starts_with("Grok log has no completed usage record; token totals unknown; ")
        );

        let snap_json = serde_json::to_string(&snap).unwrap();
        assert_no_canaries(
            &snap_json,
            &format!("grok cancelled-turn snapshot ({pass})"),
        );
    }
    assert_no_canaries(
        &read_cache_and_wal(&cache_path),
        "grok cancelled-turn persistent cache.db + WAL",
    );
}
