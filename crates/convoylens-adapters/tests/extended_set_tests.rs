//! Synthetic tests, regression suites & comprehensive privacy canaries for the extended-set adapters
//! (OpenCode, Gemini CLI, Cursor, Cline, Roo Code, Aider, Copilot CLI, Antigravity).
//!
//! Fixture locations come from `common::layout` for the host OS (`ScanEnv::isolated`), so the
//! tests scan the same OS-specific places the adapters look at.

use convoylens_adapters::aider::AiderAdapter;
use convoylens_adapters::common::Adapter;
use convoylens_adapters::locations::ScanEnv;
use convoylens_adapters::{AdapterRegistry, MetadataCache};
use convoylens_core::model::{Relation, Status};
use rusqlite::Connection;
use std::fs;
use tempfile::tempdir;

mod common;
use common::extended_set::*;
use common::layout;

#[test]
fn extended_set_all_adapters_and_privacy_canary_guard() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let cache_path = dir.path().join("cache.db");
    fs::create_dir_all(&home).unwrap();

    let now = 1_796_918_400.0; // ~2026-12-10
    create_synthetic_extended_set_home(&home, now);

    // Regression: Aider must NEVER watch `$HOME` recursively or non-recursively!
    let aider_adapter = AiderAdapter;
    assert!(
        aider_adapter
            .watch_roots(&ScanEnv::isolated(&home))
            .is_empty(),
        "Aider watch_roots must be empty"
    );
    let aider_nr = aider_adapter.watch_dirs_non_recursive(&ScanEnv::isolated(&home));
    assert!(
        !aider_nr.contains(&home),
        "Aider must NEVER watch $HOME: {aider_nr:?}"
    );
    assert!(aider_nr.contains(&home.join(".aider.analytics.jsonl")));

    let registry = AdapterRegistry::all();
    assert_eq!(registry.adapters().len(), 13);

    let cache = MetadataCache::open(Some(&cache_path));
    let snap = registry.collect_snapshot(&home, Some(now), Some(&cache));
    assert!(
        snap.warnings.is_empty(),
        "Unexpected warnings: {:?}",
        snap.warnings
    );

    // 3 OpenCode (2 JSON + 1 SQLite) + 1 Gemini + 1 Cursor + 1 Cline + 1 Roo + 1 Aider + 2 Copilot + 2 Antigravity = 12 sessions
    assert_eq!(snap.sessions.len(), 12);

    let oc = snap
        .sessions
        .iter()
        .find(|s| s.id == "opencode:default:oc-1")
        .unwrap();
    assert_eq!(oc.input_tokens, Some(4_400)); // 1200 direct + 3000 read + 200 write
    assert_eq!(oc.output_tokens, Some(400));
    assert_eq!(oc.cost_usd, Some(0.19));
    assert_eq!(oc.lines_added, Some(85));

    let oc_db = snap
        .sessions
        .iter()
        .find(|s| s.id == "opencode:default:oc-db-1")
        .unwrap();
    assert_eq!(oc_db.input_tokens, Some(1_200)); // 800 + 400
    assert_eq!(oc_db.output_tokens, Some(200));
    assert_eq!(oc_db.cache_read_tokens, Some(400));
    assert_eq!(
        oc_db.cache_write_tokens, None,
        "OpenCode missing cache.write must stay None"
    );

    let oc_sub = snap
        .sessions
        .iter()
        .find(|s| s.id == "opencode:default:oc-sub")
        .unwrap();
    assert_eq!(oc_sub.parent_id.as_deref(), Some("opencode:default:oc-1"));
    assert_eq!(oc_sub.relation, Some(Relation::Subagent));

    let gem = snap
        .sessions
        .iter()
        .find(|s| s.id == "gemini-cli:default:gem-1")
        .unwrap();
    assert_eq!(gem.input_tokens, Some(6_000));
    assert_eq!(gem.cache_read_tokens, Some(4_000));
    assert_eq!(
        gem.cache_write_tokens, None,
        "Gemini CLI cache_write_tokens must stay None"
    );
    assert_eq!(gem.reasoning_tokens, Some(250));

    let cur = snap
        .sessions
        .iter()
        .find(|s| s.id == "cursor:default:cur-1")
        .unwrap();
    assert_eq!(cur.project.as_deref(), Some("convoylens"));
    assert_eq!(cur.lines_added, Some(52));

    let cline = snap
        .sessions
        .iter()
        .find(|s| s.id == "cline:default:cline-1")
        .unwrap();
    assert_eq!(cline.input_tokens, Some(2_700)); // 1500 + 1000 + 200
    assert_eq!(cline.cost_usd, Some(0.08));
    assert_eq!(cline.cancel_count, Some(1));

    let roo = snap
        .sessions
        .iter()
        .find(|s| s.id == "roo-code:default:roo-1")
        .unwrap();
    assert_eq!(roo.output_tokens, Some(350));

    // Aider merged both analytics files cleanly + kept cache_write_tokens as honest None!
    let aider = snap
        .sessions
        .iter()
        .find(|s| s.id == "aider:default:aid-1")
        .unwrap();
    assert_eq!(aider.input_tokens, Some(5_000)); // 3000 + 2000
    assert_eq!(aider.output_tokens, Some(700)); // 400 + 300
    assert_eq!(aider.cache_read_tokens, Some(2_500)); // 1500 + 1000
    assert_eq!(aider.cache_write_tokens, None);
    assert!((aider.cost_usd.unwrap() - 0.12).abs() < 1e-9);

    let cop = snap
        .sessions
        .iter()
        .find(|s| s.id == "copilot-cli:default:cop-1")
        .unwrap();
    assert_eq!(cop.status, Status::Ended);
    assert_eq!(cop.input_tokens, Some(7_000));
    assert_eq!(cop.cache_write_tokens, None);
    assert_eq!(cop.git_branch.as_deref(), Some("main"));

    // Resumed Copilot session cleared ended_at!
    let cop2 = snap
        .sessions
        .iter()
        .find(|s| s.id == "copilot-cli:default:cop-2")
        .unwrap();
    assert_eq!(cop2.ended_at, None);
    assert_ne!(cop2.status, Status::Ended);

    // Antigravity: >2048B line parsed accurately (not fooled by spoofed tokens in content!),
    // step_index 0 did NOT collide with unindexed fallback record, cache_write is honest None!
    let agy = snap
        .sessions
        .iter()
        .find(|s| s.id == "antigravity:default:agy-conv-1")
        .unwrap();
    assert_eq!(agy.title.as_deref(), Some("Synthetic: Antigravity Session"));
    assert_eq!(agy.model.as_deref(), Some("synthetic-gemini-model"));
    assert_eq!(agy.project.as_deref(), Some("convoylens"));
    assert_eq!(agy.message_count, Some(14));
    assert_eq!(agy.api_call_count, Some(2));
    assert_eq!(agy.input_tokens, Some(12_500)); // (2000+8000) + (500+2000)
    assert_eq!(agy.cache_read_tokens, Some(10_000));
    assert_eq!(agy.cache_write_tokens, None);
    assert_eq!(agy.output_tokens, Some(600));
    assert_eq!(agy.context_tokens, Some(2_600)); // latest step: 500 + 2000 + 100

    let agy_child = snap
        .sessions
        .iter()
        .find(|s| s.id == "antigravity:default:agy-child-1")
        .unwrap();
    assert_eq!(
        agy_child.parent_id.as_deref(),
        Some("antigravity:default:agy-conv-1")
    );
    assert_eq!(agy_child.relation, Some(Relation::Subagent));

    // PRIVACY CANARY ASSERTION across serialized snapshot AND persistent cache.db + WAL!
    let json = serde_json::to_string(&snap).unwrap();
    assert_no_canaries(&json, "extended-set snapshot JSON");
    let doctor = convoylens_core::health::doctor_report_with_home(&snap, &[], Some(&home));
    assert_no_canaries(&doctor, "extended-set doctor report");
    drop(cache);
    let cache_text = read_cache_and_wal(&cache_path);
    assert!(
        cache_text.contains("gem-1")
            && cache_text.contains("cline-1")
            && cache_text.contains("aid-1"),
        "expected extended-set JSON + JSONL sessions to be persisted in cache.db"
    );
    assert_no_canaries(&cache_text, "extended-set cache.db + WAL");

    // Warm reload from persistent cache must produce identical fingerprint
    let cache2 = MetadataCache::open(Some(&cache_path));
    let snap_warm = registry.collect_snapshot(&home, Some(now), Some(&cache2));
    assert_eq!(snap_warm.fingerprint, snap.fingerprint);
}

#[test]
fn extended_set_corrupt_files_never_leak_canaries_in_warnings() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let now = 1_796_918_400.0;

    let gem_chats = layout::gemini_tmp_dir(&layout::host_env(&home))
        .join("h1")
        .join("chats");
    fs::create_dir_all(&gem_chats).unwrap();
    fs::write(
        gem_chats.join("session-corrupt.json"),
        format!(r#"{{"content": "{CANARY_GEM_CORRUPT}" BROKEN_JSON"#),
    )
    .unwrap();

    let cline_task = layout::cline_tasks_dir(&layout::host_env(&home)).join("bad-task");
    fs::create_dir_all(&cline_task).unwrap();
    fs::write(
        cline_task.join("ui_messages.json"),
        format!(r#"[{{"say":"text","text":"{CANARY_CLINE_CORRUPT}" BROKEN]"#),
    )
    .unwrap();

    let registry = AdapterRegistry::all();
    let snap = registry.collect_snapshot(&home, Some(now), None);
    assert!(
        snap.warnings.len() >= 2,
        "expected malformed warnings, got: {:?}",
        snap.warnings
    );
    let all_warnings = snap.warnings.join("\n");
    assert_no_canaries(&all_warnings, "corrupt-file warnings");
    let doctor = convoylens_core::health::doctor_report_with_home(&snap, &[], Some(&home));
    assert_no_canaries(&doctor, "corrupt-file doctor report");
}

/// Synthetic fixture: Cline `ui_messages.json` with `"text"` ALWAYS placed BEFORE `"say"`,
/// including JSON-object-looking chat strings with spoofed token counters and canary secrets.
#[test]
fn cline_text_before_say_parses_api_req_and_never_leaks_canaries() {
    const CANARY_OOO_CHAT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CLINE_OOO_CHAT_26";
    const CANARY_OOO_SPOOF: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CLINE_OOO_SPOOF_27";
    const CANARY_OOO_REQ: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CLINE_OOO_REQ_28";
    const CANARY_OOO_ASK: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CLINE_OOO_ASK_29";
    const CANARY_OOO_PLAIN: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CLINE_OOO_PLAIN_30";

    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let cache_path = dir.path().join("cache.db");
    let now = 1_796_918_400.0;
    let task_dir = layout::cline_tasks_dir(&layout::host_env(&home)).join("cline-ooo");
    fs::create_dir_all(&task_dir).unwrap();

    // Chat text that *looks* like an `api_req_started` payload (spoofed counters) but `say: text`.
    let spoof_blob = serde_json::json!({
        "request": CANARY_OOO_SPOOF,
        "tokensIn": 99_999,
        "tokensOut": 88_888,
        "cost": 9.99
    })
    .to_string();
    // `ask` entries carry no `say` at all -> any parsed payload must be discarded.
    let ask_blob = serde_json::json!({
        "request": CANARY_OOO_ASK,
        "tokensIn": 77_777
    })
    .to_string();
    let req_blob = serde_json::json!({
        "request": CANARY_OOO_REQ,
        "tokensIn": 1500,
        "tokensOut": 350,
        "cacheWrites": 200,
        "cacheReads": 1000,
        "cost": 0.08
    })
    .to_string();
    let ts = |offset: f64| (now - offset) * 1000.0;
    let s = |v: &str| serde_json::to_string(v).unwrap();
    // Raw JSON (not `json!`, whose map may re-sort keys) to pin `"text"` BEFORE `"say"`/`"ask"`.
    let ui_json = format!(
        "[{{\"text\":{},\"say\":\"text\",\"ts\":{}}},\
          {{\"text\":{},\"say\":\"text\",\"type\":\"say\",\"ts\":{}}},\
          {{\"text\":12345,\"say\":\"text\",\"ts\":{}}},\
          {{\"text\":{},\"type\":\"ask\",\"ask\":\"followup\",\"ts\":{}}},\
          {{\"text\":{},\"say\":\"api_req_started\",\"ts\":{}}},\
          {{\"text\":{},\"say\":\"api_req_started\",\"ts\":{}}}]",
        s(CANARY_OOO_CHAT),
        ts(500.0),
        s(&spoof_blob),
        ts(450.0),
        ts(420.0),
        s(&ask_blob),
        ts(400.0),
        s(&req_blob),
        ts(300.0),
        s(CANARY_OOO_PLAIN),
        ts(200.0),
    );
    // Guard the fixture itself: `"text"` really precedes `"say"` for chat AND api_req entries.
    assert!(ui_json.contains(&format!(r#"{{"text":"{CANARY_OOO_CHAT}","say":"text""#)));
    assert!(ui_json.contains(&format!(
        r#"{{"text":"{CANARY_OOO_PLAIN}","say":"api_req_started""#
    )));
    assert!(ui_json.contains(r#"}","say":"api_req_started""#));
    serde_json::from_str::<serde_json::Value>(&ui_json).expect("fixture is valid JSON");
    fs::write(task_dir.join("ui_messages.json"), &ui_json).unwrap();

    let registry = AdapterRegistry::all();
    let cache = MetadataCache::open(Some(&cache_path));
    let snap = registry.collect_snapshot(&home, Some(now), Some(&cache));
    assert!(
        snap.warnings.is_empty(),
        "Unexpected warnings: {:?}",
        snap.warnings
    );
    let cline = snap
        .sessions
        .iter()
        .find(|s| s.id == "cline:default:cline-ooo")
        .expect("synthetic Cline task collected");
    // Only the genuine `api_req_started` payload counts; spoofed chat counters are discarded.
    assert_eq!(cline.api_call_count, Some(2));
    assert_eq!(cline.input_tokens, Some(2_700)); // 1500 + 1000 + 200
    assert_eq!(cline.output_tokens, Some(350));
    assert_eq!(cline.cache_read_tokens, Some(1_000));
    assert_eq!(cline.cache_write_tokens, Some(200));
    assert_eq!(cline.cost_usd, Some(0.08));
    assert_eq!(cline.cancel_count, None);
    assert_eq!(cline.started_at, Some(now - 500.0));
    assert_eq!(cline.updated_at, Some(now - 200.0));

    let json = serde_json::to_string(&snap).unwrap();
    assert_no_canaries(&json, "out-of-order Cline snapshot JSON");
    assert_no_canaries(&snap.warnings.join("\n"), "out-of-order Cline warnings");
    let doctor = convoylens_core::health::doctor_report_with_home(&snap, &[], Some(&home));
    assert_no_canaries(&doctor, "out-of-order Cline doctor report");
    drop(cache);
    let cache_text = read_cache_and_wal(&cache_path);
    assert!(
        cache_text.contains("cline-ooo"),
        "expected the Cline task state to be persisted in cache.db"
    );
    assert_no_canaries(&cache_text, "out-of-order Cline cache.db + WAL");

    // Warm reload from the persistent cache keeps the exact numeric state.
    let cache2 = MetadataCache::open(Some(&cache_path));
    let warm = registry.collect_snapshot(&home, Some(now), Some(&cache2));
    assert_eq!(warm.fingerprint, snap.fingerprint);
    assert_no_canaries(
        &serde_json::to_string(&warm).unwrap(),
        "warm out-of-order Cline snapshot JSON",
    );
}

/// Synthetic fixture: Cline `ui_messages.json` with non-string `say` values (number, null,
/// bool, array, object holding a canary). They must be tolerated per entry — never failing the
/// whole file — while the genuine `api_req_started` entry is still counted.
#[test]
fn cline_tolerates_non_string_say_values_without_leaking() {
    const CANARY_SAY_OBJ: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CLINE_SAY_OBJECT_31";
    const CANARY_SAY_TEXT: &str = "CANARY_EXTENDED_SET_FORBIDDEN_CLINE_SAY_TEXT_32";

    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let now = 1_796_918_400.0;
    let task_dir = layout::cline_tasks_dir(&layout::host_env(&home)).join("cline-say-types");
    fs::create_dir_all(&task_dir).unwrap();

    let req_blob =
        serde_json::json!({ "request": "synthetic", "tokensIn": 100, "tokensOut": 40 }).to_string();
    let ts = |offset: f64| (now - offset) * 1000.0;
    let s = |v: &str| serde_json::to_string(v).unwrap();
    let ui_json = format!(
        "[{{\"ts\":{},\"say\":42,\"text\":{}}},\
          {{\"ts\":{},\"say\":null,\"text\":{}}},\
          {{\"ts\":{},\"say\":true,\"text\":{}}},\
          {{\"ts\":{},\"say\":[\"api_req_started\"],\"text\":{}}},\
          {{\"ts\":{},\"say\":{{\"secret\":{}}},\"text\":{}}},\
          {{\"ts\":{},\"say\":\"api_req_started\",\"text\":{}}}]",
        ts(600.0),
        s(CANARY_SAY_TEXT),
        ts(500.0),
        s(CANARY_SAY_TEXT),
        ts(450.0),
        s(CANARY_SAY_TEXT),
        ts(400.0),
        s(&req_blob),
        ts(350.0),
        s(CANARY_SAY_OBJ),
        s(&req_blob),
        ts(300.0),
        s(&req_blob),
    );
    serde_json::from_str::<serde_json::Value>(&ui_json).expect("fixture is valid JSON");
    fs::write(task_dir.join("ui_messages.json"), &ui_json).unwrap();

    let registry = AdapterRegistry::all();
    let cache = MetadataCache::in_memory();
    let snap = registry.collect_snapshot(&home, Some(now), Some(&cache));
    assert!(
        snap.warnings.is_empty(),
        "Unexpected warnings: {:?}",
        snap.warnings
    );
    let cline = snap
        .sessions
        .iter()
        .find(|s| s.id == "cline:default:cline-say-types")
        .expect("synthetic Cline task collected despite non-string say values");
    // Only the single string `say: "api_req_started"` entry counts.
    assert_eq!(cline.api_call_count, Some(1));
    assert_eq!(cline.input_tokens, Some(100));
    assert_eq!(cline.output_tokens, Some(40));
    let json = serde_json::to_string(&snap).unwrap();
    assert!(!json.contains(CANARY_SAY_OBJ));
    assert!(!json.contains(CANARY_SAY_TEXT));
    let doctor = convoylens_core::health::doctor_report_with_home(&snap, &[], Some(&home));
    assert!(!doctor.contains(CANARY_SAY_OBJ));
    assert!(!doctor.contains(CANARY_SAY_TEXT));
}

/// Synthetic fixture: Antigravity `conversations/<id>.db` in checkpointed WAL mode inside a
/// writable directory must yield its allowlisted model ID without creating `-wal` or `-shm`.
#[test]
fn antigravity_conversation_db_wal_zero_write() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let now = 1_796_918_400.0;
    let agy_base = layout::antigravity_dir(&layout::host_env(&home));
    let convs_dir = agy_base.join("conversations");
    fs::create_dir_all(&convs_dir).unwrap();
    fs::create_dir_all(agy_base.join("brain").join("agy-wal")).unwrap();

    let conv_db = convs_dir.join("agy-wal.db");
    {
        let conn = Connection::open(&conv_db).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        conn.execute_batch(
            "CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB, size INTEGER NOT NULL DEFAULT 0);",
        )
        .unwrap();
        let blob = synthetic_agy_response_meta("synthetic-wal-model", None);
        conn.execute(
            "INSERT INTO gen_metadata VALUES (1, ?1, ?2)",
            rusqlite::params![&blob, blob.len() as i64],
        )
        .unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
    }
    let _ = fs::remove_file(convs_dir.join("agy-wal.db-wal"));
    let _ = fs::remove_file(convs_dir.join("agy-wal.db-shm"));
    assert!(!convs_dir.join("agy-wal.db-wal").exists());
    assert!(!convs_dir.join("agy-wal.db-shm").exists());

    let registry = AdapterRegistry::all();
    let cache = MetadataCache::in_memory();
    let snap = registry.collect_snapshot(&home, Some(now), Some(&cache));
    assert!(
        snap.warnings.is_empty(),
        "Unexpected warnings: {:?}",
        snap.warnings
    );
    let agy = snap
        .sessions
        .iter()
        .find(|s| s.id == "antigravity:default:agy-wal")
        .expect("synthetic WAL Antigravity conversation collected");
    assert_eq!(agy.model.as_deref(), Some("synthetic-wal-model"));
    assert!(
        !convs_dir.join("agy-wal.db-wal").exists(),
        "reading checkpointed WAL conversation DB must not create -wal"
    );
    assert!(
        !convs_dir.join("agy-wal.db-shm").exists(),
        "reading checkpointed WAL conversation DB must not create -shm"
    );
}
