//! Regression tests for core-set usage accounting: a Copilot partial multi-model shutdown and the
//! optional zstd leading skippable frame.
//!
//! Every fixture is SYNTHETIC and generated here. No real agent store is read.

use convoylens_adapters::codex::CodexAdapter;
use convoylens_adapters::convoylens_core::model::{CollectionSnapshot, Session};
use convoylens_adapters::convoylens_core::usage::{breakdown, hourly_tokens};
use convoylens_adapters::copilot::CopilotCliAdapter;
use convoylens_adapters::{Adapter, AdapterRegistry, MetadataCache, ScanEnv};
use ruzstd::encoding::{CompressionLevel, compress_to_vec};
use serde_json::json;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const NOW: f64 = 1_796_918_400.0;

fn setup() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    (dir, home)
}

fn registry(adapter: Box<dyn Adapter>) -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(adapter);
    registry
}

/// Cold scan, then two scans with one shared cache (fill, hit). All three must agree.
fn scan_cold_and_warm(make: fn() -> Box<dyn Adapter>, env: &ScanEnv) -> CollectionSnapshot {
    let cold = registry(make()).collect_snapshot_with_env(env, Some(NOW), None);
    let cache = MetadataCache::in_memory();
    let reg = registry(make());
    let fill = reg.collect_snapshot_with_env(env, Some(NOW), Some(&cache));
    let warm = reg.collect_snapshot_with_env(env, Some(NOW), Some(&cache));
    for (pass, snap) in [("fill", &fill), ("warm", &warm)] {
        assert_eq!(
            serde_json::to_string(&cold.sessions).unwrap(),
            serde_json::to_string(&snap.sessions).unwrap(),
            "cold and {pass} sessions differ"
        );
        assert_eq!(
            cold.warnings, snap.warnings,
            "cold and {pass} warnings differ"
        );
    }
    cold
}

fn session<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("session {id} missing"))
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn jsonl(lines: &[serde_json::Value]) -> String {
    lines.iter().map(|l| format!("{l}\n")).collect()
}

fn bucket_sum(s: &Session) -> u64 {
    s.usage_buckets.iter().flatten().map(|b| b.1).sum()
}

// ---------------------------------------------------------------------------------------------
// Copilot: per model and per field `reported.or(live)`, then the cache invariant
// ---------------------------------------------------------------------------------------------

const T: f64 = NOW - 3_600.0;

fn usage(model: &str, input: u64, output: u64, cache_read: u64) -> serde_json::Value {
    json!({"type": "assistant.usage", "timestamp": T,
           "data": {"model": model, "inputTokens": input, "outputTokens": output,
                    "cacheReadTokens": cache_read}})
}

fn shutdown(metrics: serde_json::Value) -> serde_json::Value {
    let map: serde_json::Map<String, serde_json::Value> = metrics
        .as_object()
        .unwrap()
        .iter()
        .map(|(m, u)| (m.clone(), json!({"usage": u})))
        .collect();
    json!({"type": "session.shutdown", "timestamp": T + 20.0,
           "data": {"modelMetrics": map}})
}

fn copilot_case(state: &Path, name: &str, lines: &[serde_json::Value]) {
    write(&state.join(name).join("events.jsonl"), jsonl(lines));
}

/// `(model, input, output, cache read)` of one per-model usage entry.
type ModelRow = (String, Option<u64>, Option<u64>, Option<u64>);

/// [`ModelRow`]s of a session's per-model usage, sorted by model.
fn models(s: &Session) -> Vec<ModelRow> {
    let mut out: Vec<_> = s
        .model_usage
        .iter()
        .flatten()
        .map(|m| {
            (
                m.model.clone(),
                m.input_tokens,
                m.output_tokens,
                m.cache_read_tokens,
            )
        })
        .collect();
    out.sort();
    out
}

#[test]
fn copilot_partial_multi_model_shutdown_merges_per_model_and_field() {
    let (_dir, home) = setup();
    let state = home.join(".copilot/session-state");
    let a = usage("a", 100, 20, 40);
    let b = usage("b", 200, 30, 80);
    copilot_case(
        &state,
        "full",
        &[
            a.clone(),
            b.clone(),
            shutdown(json!({"a": {"inputTokens": 100, "outputTokens": 20},
                            "b": {"inputTokens": 200, "outputTokens": 30}})),
        ],
    );
    // Model b only reports its output; its input stays live.
    copilot_case(
        &state,
        "partial",
        &[
            a.clone(),
            b.clone(),
            shutdown(json!({"a": {"inputTokens": 100, "outputTokens": 20},
                            "b": {"outputTokens": 30}})),
        ],
    );
    copilot_case(
        &state,
        "partial2",
        &[
            a.clone(),
            b.clone(),
            shutdown(json!({"a": {"inputTokens": 100}, "b": {"outputTokens": 30}})),
        ],
    );
    // A model only the shutdown knows adds its own reported counters.
    copilot_case(
        &state,
        "extra",
        &[
            a.clone(),
            shutdown(json!({"a": {"inputTokens": 100, "outputTokens": 20},
                            "c": {"inputTokens": 50, "outputTokens": 10}})),
        ],
    );

    let snap = scan_cold_and_warm(|| Box::new(CopilotCliAdapter), &ScanEnv::isolated(&home));
    let a_live = ("a".to_string(), Some(100), Some(20), Some(40));
    let b_live = ("b".to_string(), Some(200), Some(30), Some(80));
    for name in ["full", "partial", "partial2"] {
        let s = session(&snap, &format!("copilot-cli:default:{name}"));
        assert_eq!(s.own_total(), Some(350), "{name}");
        assert_eq!(
            (s.input_tokens, s.output_tokens, s.cache_read_tokens),
            (Some(300), Some(50), Some(120)),
            "{name}"
        );
        assert_eq!(models(s), vec![a_live.clone(), b_live.clone()], "{name}");
        assert_eq!(bucket_sum(s), 350, "{name}: hourly bucket");
        assert_eq!(
            hourly_tokens(std::slice::from_ref(s), NOW, 24)
                .iter()
                .sum::<u64>(),
            350,
            "{name}"
        );
        assert!(s.validate().is_empty(), "{name}");
    }
    let extra = session(&snap, "copilot-cli:default:extra");
    assert_eq!(extra.own_total(), Some(180));
    assert_eq!(
        models(extra),
        vec![a_live, ("c".to_string(), Some(50), Some(10), None)]
    );
    assert_eq!(bucket_sum(extra), 180);
    assert_eq!(breakdown(&snap.sessions).total, 3 * 350 + 180);
    assert!(
        snap.warnings.is_empty(),
        "no contract or merge warning: {:?}",
        snap.warnings
    );
}

#[test]
fn copilot_shutdown_that_breaks_the_cache_invariant_keeps_the_live_model_values() {
    let (_dir, home) = setup();
    let state = home.join(".copilot/session-state");
    let a = usage("a", 100, 20, 40);
    // The shutdown only reports cache 150 (> live input 100).
    copilot_case(
        &state,
        "cache",
        &[a.clone(), shutdown(json!({"a": {"cacheReadTokens": 150}}))],
    );
    // The shutdown only reports input 30 (< live cache 40).
    copilot_case(
        &state,
        "cache2",
        &[a.clone(), shutdown(json!({"a": {"inputTokens": 30}}))],
    );

    let snap = scan_cold_and_warm(|| Box::new(CopilotCliAdapter), &ScanEnv::isolated(&home));
    for name in ["cache", "cache2"] {
        let s = session(&snap, &format!("copilot-cli:default:{name}"));
        assert_eq!(
            (s.input_tokens, s.output_tokens, s.cache_read_tokens),
            (Some(100), Some(20), Some(40)),
            "{name}: live values of model a kept"
        );
        assert_eq!(
            models(s),
            vec![("a".to_string(), Some(100), Some(20), Some(40))]
        );
        assert_eq!(bucket_sum(s), 120, "{name}");
        assert!(s.validate().is_empty(), "{name}");
    }
    // One content-free warning per affected file; no contract violation.
    assert_eq!(snap.warnings.len(), 2, "{:?}", snap.warnings);
    for w in &snap.warnings {
        assert!(w.starts_with("Copilot CLI "), "{w}");
        assert!(w.contains("cache"), "{w}");
        assert!(!w.contains("violated contract"), "{w}");
    }
}

// ---------------------------------------------------------------------------------------------
// Optional · zstd stream with a leading skippable frame
// ---------------------------------------------------------------------------------------------

fn zst(text: &str) -> Vec<u8> {
    compress_to_vec(text.as_bytes(), CompressionLevel::Fastest)
}

fn skippable(payload: &[u8]) -> Vec<u8> {
    let mut out = 0x184D_2A50u32.to_le_bytes().to_vec();
    out.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_le_bytes());
    out.extend_from_slice(payload);
    out
}

#[test]
fn zstd_leading_skippable_frames_are_skipped() {
    let (_dir, home) = setup();
    let sessions = home.join(".codex/sessions");
    let rollout = |id: &str| {
        let meta = format!(
            "{}\n",
            json!({"type": "session_meta", "payload": {"id": id}})
        );
        let tokens = format!(
            "{}\n",
            json!({"type": "event_msg", "timestamp": NOW - 60.0,
                   "payload": {"type": "token_count",
                               "info": {"total_token_usage": {"input_tokens": 100,
                                                              "output_tokens": 20}}}})
        );
        (zst(&meta), zst(&tokens))
    };
    let (meta, tokens) = rollout("start");
    let mut start = skippable(b"abc");
    start.extend(skippable(b""));
    start.extend(meta);
    start.extend(tokens);
    write(&sessions.join("rollout-start.jsonl.zst"), start);
    let (meta, tokens) = rollout("mid");
    let mut mid = meta;
    mid.extend(skippable(b"abc"));
    mid.extend(tokens);
    write(&sessions.join("rollout-mid.jsonl.zst"), mid);
    // Only skippable frames, or a truncated skippable frame: no zstd content, skipped.
    write(
        &sessions.join("rollout-onlyskip.jsonl.zst"),
        skippable(b"abc"),
    );
    let mut cut = skippable(b"abcdef");
    cut.truncate(10);
    write(&sessions.join("rollout-cut.jsonl.zst"), cut);

    let snap = scan_cold_and_warm(|| Box::new(CodexAdapter), &ScanEnv::isolated(&home));
    for id in ["start", "mid"] {
        let s = session(&snap, &format!("codex:default:{id}"));
        assert_eq!(
            (s.input_tokens, s.output_tokens),
            (Some(100), Some(20)),
            "{id}"
        );
    }
    assert_eq!(snap.sessions.len(), 2, "{:?}", snap.warnings);
    assert!(
        !snap.warnings.iter().any(|w| w.contains("rollout-start")),
        "{:?}",
        snap.warnings
    );
    for name in ["rollout-onlyskip", "rollout-cut"] {
        assert!(
            snap.warnings
                .iter()
                .any(|w| w.contains(name) && w.contains("skipped")),
            "{name}: {:?}",
            snap.warnings
        );
    }
}
