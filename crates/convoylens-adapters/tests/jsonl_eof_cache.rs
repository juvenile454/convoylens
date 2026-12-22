//! Warm/cold consistency for a deferred trailing JSONL fragment.
//!
//! The incremental JSONL reader defers an unterminated last line while the file is younger
//! than the EOF grace period (10 s) and caches the state *without* it. Once the period has
//! passed, an unchanged file (same size and mtime) must be re-evaluated instead of served from
//! that cache entry; otherwise a warm scan reports `UnknownFormat`/0 sessions while a cold scan
//! of the same bytes reports `Recognized`/1. All fixtures are SYNTHETIC.

use convoylens_adapters::codex::CodexAdapter;
use convoylens_adapters::{AdapterRegistry, MetadataCache, ScanEnv};
use convoylens_core::model::CollectionSnapshot;
use std::fs::{self, File};
use std::time::{Duration, SystemTime};

/// Age of the file at the first scan: inside the 10 s grace period with margin.
const FIRST_SCAN_AGE: Duration = Duration::from_millis(8_000);
/// Age of the file at the second scan: past the grace period with margin.
const SECOND_SCAN_AGE: Duration = Duration::from_millis(10_800);

type SessionKey = (String, Option<u64>, Option<u64>);

fn codex_view(snap: &CollectionSnapshot) -> (Vec<SessionKey>, String) {
    let mut ids: Vec<SessionKey> = snap
        .sessions
        .iter()
        .map(|s| (s.id.clone(), s.input_tokens, s.output_tokens))
        .collect();
    ids.sort();
    let stores = snap
        .adapters
        .iter()
        .find(|a| a.id == "codex")
        .map(|a| serde_json::to_string(&a.stores).unwrap())
        .unwrap_or_default();
    (ids, stores)
}

#[test]
fn deferred_trailing_fragment_is_reevaluated_after_the_grace_period() {
    let home = tempfile::tempdir().unwrap();
    let dir = home
        .path()
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("12");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rollout-2026-12-10T10-00-00-syn-eof.jsonl");
    // A single valid `session_meta` record WITHOUT the final line feed.
    fs::write(
        &path,
        r#"{"timestamp":"2026-12-10T10:00:00Z","type":"session_meta","payload":{"id":"syn-eof","cwd":"/synthetic/proj"}}"#,
    )
    .unwrap();
    // Resume path: a complete `session_meta` line longer than the 256-byte prefix hash, then an
    // unterminated `token_count` record (the cache entry resumes at its offset).
    let long = dir.join("rollout-2026-12-10T10-00-00-syn-eof-long.jsonl");
    let meta = serde_json::json!({
        "timestamp": "2026-12-10T10:00:00Z",
        "type": "session_meta",
        "payload": {"id": "syn-eof-long", "cwd": format!("/synthetic/{}", "w".repeat(300))}
    });
    let tokens = serde_json::json!({
        "timestamp": "2026-12-10T10:05:00Z",
        "type": "event_msg",
        "payload": {"type": "token_count", "info": {
            "total_token_usage": {"input_tokens": 100, "output_tokens": 20, "cached_input_tokens": 0, "total_tokens": 120}
        }}
    });
    fs::write(&long, format!("{meta}\n{tokens}")).unwrap();
    let written = SystemTime::now() - FIRST_SCAN_AGE;
    for file in [&path, &long] {
        File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(written)
            .unwrap();
    }

    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(CodexAdapter));
    let env = ScanEnv::isolated(home.path());
    let cache = MetadataCache::in_memory();

    // Scan 1 inside the grace period: the fragment is deferred (cold behaves the same).
    let first = registry.collect_snapshot_with_env(&env, None, Some(&cache));
    let age = SystemTime::now().duration_since(written).unwrap();
    assert!(
        age < Duration::from_secs(10),
        "precondition: first scan finished inside the grace period ({age:?})"
    );
    assert_eq!(
        codex_view(&first).0,
        [("codex:default:syn-eof-long".to_string(), None, None)],
        "precondition: fragments deferred while fresh"
    );

    // Wait until the unchanged file is past the grace period.
    let elapsed = SystemTime::now().duration_since(written).unwrap();
    if let Some(rest) = SECOND_SCAN_AGE.checked_sub(elapsed) {
        std::thread::sleep(rest);
    }

    let warm = registry.collect_snapshot_with_env(&env, None, Some(&cache));
    let cold = registry.collect_snapshot_with_env(&env, None, None);
    let (cold_ids, cold_stores) = codex_view(&cold);
    assert_eq!(
        cold_ids,
        [
            ("codex:default:syn-eof".to_string(), None, None),
            (
                "codex:default:syn-eof-long".to_string(),
                Some(100),
                Some(20)
            ),
        ],
        "cold: {cold_stores}"
    );
    assert_eq!(codex_view(&warm), (cold_ids, cold_stores), "warm == cold");

    // A further warm scan serves the now complete cache entry and stays identical.
    let again = registry.collect_snapshot_with_env(&env, None, Some(&cache));
    assert_eq!(codex_view(&again), codex_view(&cold));
}
