//! Golden-home probe: guards the complete result of a scan against unintended changes.
//!
//! All data is SYNTHETIC (fixture homes from `common/`). The probe runs every registered
//! adapter (`AdapterRegistry::all()`) against fixed synthetic homes with a fixed clock, cold and
//! warm (persistent metadata cache), and compares a normalized view of the result with the
//! recorded reference file.
//!
//! Comparison rule: every value in the reference must be present and equal in the current
//! result. New object keys are allowed (additive fields); arrays must keep their length and
//! order. Doctor lines are compared as an ordered subsequence (whitespace-collapsed), so new
//! diagnostic lines may be added but existing ones may not change.
//!
//! Regenerate the reference only on purpose:
//! `CONVOYLENS_WRITE_GOLDEN=1 cargo test -p convoylens-adapters --test golden_home`
#![cfg(target_os = "linux")]

mod common;

use convoylens_adapters::locations::ScanEnv;
use convoylens_adapters::{AdapterRegistry, MetadataCache};
use convoylens_core::health::{doctor_report_with_home, source_health_with_home};
use convoylens_core::model::CollectionSnapshot;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tempfile::tempdir;

const GOLDEN_FILE: &str = "tests/golden/baseline.json";
const WRITE_ENV: &str = "CONVOYLENS_WRITE_GOLDEN";
const DOCTOR_KEY: &str = "doctor_lines";
/// Age of every fixture file relative to the synthetic clock.
const PINNED_MTIME_AGE_S: f64 = 120.0;

fn golden_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(GOLDEN_FILE)
}

/// Remove run-time dependent values (durations) so the result only reflects collected data.
fn zero_timings(snapshot: &CollectionSnapshot) -> CollectionSnapshot {
    let mut s = snapshot.clone();
    s.total_duration_ms = 0.0;
    for v in s.timings_ms.values_mut() {
        *v = 0.0;
    }
    for a in &mut s.adapters {
        a.duration_ms = 0.0;
    }
    s.warnings.sort();
    s
}

fn home_variants(home: &Path) -> Vec<String> {
    let mut v = vec![home.to_string_lossy().into_owned()];
    if let Ok(c) = fs::canonicalize(home) {
        v.push(c.to_string_lossy().into_owned());
    }
    v.sort();
    v.dedup();
    v.sort_by_key(|s| std::cmp::Reverse(s.len()));
    v
}

fn redact_home(value: Value, home: &Path) -> Value {
    let mut text = serde_json::to_string(&value).unwrap();
    for h in home_variants(home) {
        text = text.replace(&h, "<HOME>");
    }
    serde_json::from_str(&text).unwrap()
}

fn rel_paths(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

fn normalize(snapshot: &CollectionSnapshot, home: &Path) -> Value {
    let s = zero_timings(snapshot);
    let doctor = doctor_report_with_home(&s, &[], Some(home));
    let sources = source_health_with_home(&s, Some(home));
    let mut snap = serde_json::to_value(&s).unwrap();
    // The fingerprint hashes every session field and changes with any additive field; the
    // discovery revision hashes adapter details that contain the (temporary) home path.
    let obj = snap.as_object_mut().unwrap();
    obj.remove("fingerprint");
    obj.remove("discovery_revision");
    let doctor_lines: Vec<String> = doctor.lines().map(str::to_string).collect();
    json!({
        "snapshot": snap,
        "sources": sources,
        DOCTOR_KEY: doctor_lines,
    })
}

/// Pin every file's mtime to a fixed point relative to the synthetic clock: several adapters fall
/// back to file mtimes, which would otherwise make the probe depend on the wall clock.
fn pin_mtimes(dir: &Path, mtime: SystemTime) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let file_type = entry.file_type().unwrap();
        if file_type.is_dir() {
            pin_mtimes(&entry.path(), mtime);
        } else if file_type.is_file() {
            let file = fs::OpenOptions::new()
                .write(true)
                .open(entry.path())
                .unwrap();
            file.set_modified(mtime).unwrap();
        }
    }
}

fn run_scenario(build: impl Fn(&Path, f64), now: f64) -> Value {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    build(&home, now);
    pin_mtimes(
        &home,
        UNIX_EPOCH + Duration::from_secs_f64(now - PINNED_MTIME_AGE_S),
    );

    let registry = AdapterRegistry::all();
    let cache = MetadataCache::open(Some(&dir.path().join("cache.db")));
    let cold = registry.collect_snapshot(&home, Some(now), Some(&cache));
    let warm = registry.collect_snapshot(&home, Some(now), Some(&cache));

    let value = json!({
        "now": now,
        "watch_roots": rel_paths(&registry.watch_roots(&ScanEnv::isolated(&home))),
        "watch_dirs_non_recursive": rel_paths(&registry.watch_dirs_non_recursive(&ScanEnv::isolated(&home))),
        "cold": normalize(&cold, &home),
        "warm": normalize(&warm, &home),
    });
    redact_home(value, &home)
}

fn current() -> Value {
    json!({
        "synthetic": true,
        "note": "SYNTHETIC golden-home reference. Regenerate only on purpose (see golden_home.rs).",
        "scenarios": {
            "empty_home": run_scenario(|_, _| {}, 1_796_918_400.0),
            "core_set_home": run_scenario(common::core_set::create_synthetic_core_set_home, 1_750_000_000.0),
            "extended_set_home": run_scenario(common::extended_set::create_synthetic_extended_set_home, 1_796_918_400.0),
        }
    })
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn assert_subset(expected: &Value, actual: &Value, at: &str, errors: &mut Vec<String>) {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            for (k, ev) in e {
                let here = format!("{at}.{k}");
                match a.get(k) {
                    None => errors.push(format!("{here}: missing")),
                    Some(av) if k == DOCTOR_KEY => assert_doctor_lines(ev, av, &here, errors),
                    Some(av) => assert_subset(ev, av, &here, errors),
                }
            }
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                errors.push(format!("{at}: length {} != expected {}", a.len(), e.len()));
                return;
            }
            for (i, (ev, av)) in e.iter().zip(a).enumerate() {
                assert_subset(ev, av, &format!("{at}[{i}]"), errors);
            }
        }
        (e, a) if e == a => {}
        (e, a) => errors.push(format!("{at}: {a} != expected {e}")),
    }
}

fn assert_doctor_lines(expected: &Value, actual: &Value, at: &str, errors: &mut Vec<String>) {
    let lines = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(collapse_ws)
                    .collect()
            })
            .unwrap_or_default()
    };
    let actual_lines = lines(actual);
    let mut cursor = 0usize;
    for line in lines(expected) {
        match actual_lines[cursor..].iter().position(|l| *l == line) {
            Some(pos) => cursor += pos + 1,
            None => errors.push(format!("{at}: missing or reordered line {line:?}")),
        }
    }
}

#[test]
fn golden_home_matches_baseline() {
    let now_value = current();
    let path = golden_path();
    if std::env::var_os(WRITE_ENV).is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut text = serde_json::to_string_pretty(&now_value).unwrap();
        text.push('\n');
        fs::write(&path, text).unwrap();
        return;
    }
    let reference: Value = serde_json::from_str(
        &fs::read_to_string(&path).expect("golden reference file missing (see module docs)"),
    )
    .unwrap();
    let mut errors = Vec::new();
    assert_subset(&reference, &now_value, "$", &mut errors);
    assert!(
        errors.is_empty(),
        "golden-home drift ({} difference(s)):\n{}",
        errors.len(),
        errors.join("\n")
    );
}

#[test]
fn golden_home_is_deterministic() {
    assert_eq!(
        current(),
        current(),
        "golden-home probe must be deterministic"
    );
}
