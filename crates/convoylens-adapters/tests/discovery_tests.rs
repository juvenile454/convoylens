//! Presence probe, store status and discovery revision. All fixtures are SYNTHETIC.

use convoylens_adapters::admit::{EntryKind, list_dir};
use convoylens_adapters::common::{
    Adapter, AdapterOutput, CollectContext, Presence, unknown_format_warning,
};
use convoylens_adapters::locations::{LocationCandidate, Origin, Role, ScanEnv};
use convoylens_adapters::registry::AdapterRegistry;
use convoylens_core::sources::{StoreReport, StoreStatus};
use std::path::PathBuf;

/// Reports every `*.store` file in `~/.probe` as a store: `known-*` recognized, the rest unknown.
struct StoreProbeAdapter;

impl StoreProbeAdapter {
    fn root(env: &ScanEnv) -> PathBuf {
        env.home().join(".probe")
    }
}

impl Adapter for StoreProbeAdapter {
    fn id(&self) -> &'static str {
        "store-probe"
    }
    fn display_name(&self) -> &'static str {
        "Store Probe"
    }
    fn accent_color(&self) -> &'static str {
        "#000000"
    }
    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        vec![LocationCandidate::at_default(
            Self::root(env),
            Role::DataRoot,
        )]
    }
    fn watch_roots(&self, _env: &ScanEnv) -> Vec<PathBuf> {
        Vec::new()
    }
    fn detect(&self, env: &ScanEnv) -> Presence {
        if Self::root(env).is_dir() {
            Presence::indicators(Some("~/.probe".to_string()))
        } else {
            Presence::Absent
        }
    }
    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let root = Self::root(ctx.env);
        let mut out = AdapterOutput::default();
        for (path, kind) in list_dir(&root, &root).unwrap_or_default() {
            if kind != EntryKind::File {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let status = if name.starts_with("known-") {
                StoreStatus::RecognizedEmpty {
                    format: "probe v1".into(),
                }
            } else {
                StoreStatus::UnknownFormat {
                    expected: "probe v1".into(),
                }
            };
            let store = StoreReport::new(&path, ctx.home, Origin::Default, status);
            if !store.status.is_recognized() {
                out.warnings
                    .push(unknown_format_warning("Store Probe", &store, "probe v1"));
            }
            out.stores.push(store);
        }
        out
    }
}

fn registry() -> AdapterRegistry {
    let mut r = AdapterRegistry::empty();
    r.register(Box::new(StoreProbeAdapter));
    r
}

#[test]
fn discovery_revision_tracks_unknown_stores_and_vanishing_warnings() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let root = home.join(".probe");
    std::fs::create_dir_all(&root).unwrap();
    let env = ScanEnv::isolated(&home);
    let reg = registry();

    let empty = reg.collect_snapshot_with_env(&env, Some(1.0), None);
    assert!(empty.sessions.is_empty());
    assert!(
        empty.adapters[0].detected,
        "indicators without stores keep detection"
    );

    // A new unknown store: no session changes, but the discovery must refresh.
    std::fs::write(root.join("mystery.store"), b"?").unwrap();
    let unknown = reg.collect_snapshot_with_env(&env, Some(1.0), None);
    assert!(unknown.sessions.is_empty());
    assert_eq!(unknown.fingerprint, empty.fingerprint);
    assert_ne!(unknown.discovery_revision, empty.discovery_revision);
    assert!(
        !unknown.adapters[0].detected,
        "only unknown stores: not recognized"
    );
    assert_eq!(
        unknown.warnings,
        vec![
            "Store Probe: store found at ~/.probe/mystery.store but its format is not recognized \
             (probe v1). Sessions from it are not shown; ConvoyLens may need an update."
                .to_string()
        ]
    );
    assert!(matches!(
        unknown.adapters[0].stores[0].status,
        StoreStatus::UnknownFormat { .. }
    ));

    // Same state again: same revision (no timings in the hash).
    let again = reg.collect_snapshot_with_env(&env, Some(2.0), None);
    assert_eq!(again.discovery_revision, unknown.discovery_revision);

    // A recognized store next to it: detected.
    std::fs::write(root.join("known-a.store"), b"ok").unwrap();
    let mixed = reg.collect_snapshot_with_env(&env, Some(1.0), None);
    assert!(mixed.adapters[0].detected);
    assert_ne!(mixed.discovery_revision, unknown.discovery_revision);

    // The unknown store disappears and with it the warning: refresh again.
    std::fs::remove_file(root.join("mystery.store")).unwrap();
    let fixed = reg.collect_snapshot_with_env(&env, Some(1.0), None);
    assert!(fixed.warnings.is_empty());
    assert_ne!(fixed.discovery_revision, mixed.discovery_revision);

    // Back to the very first state: back to the very first revision.
    std::fs::remove_file(root.join("known-a.store")).unwrap();
    let back = reg.collect_snapshot_with_env(&env, Some(1.0), None);
    assert_eq!(back.discovery_revision, empty.discovery_revision);

    // Absent: collect is not called at all.
    std::fs::remove_dir(&root).unwrap();
    let absent = reg.collect_snapshot_with_env(&env, Some(1.0), None);
    assert!(!absent.adapters[0].detected);
    assert!(absent.adapters[0].stores.is_empty());
}

#[test]
fn source_health_carries_adapter_id_locations_and_stores() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join(".probe")).unwrap();
    std::fs::write(home.join(".probe").join("known-a.store"), b"ok").unwrap();
    let snap = registry().collect_snapshot_with_env(&ScanEnv::isolated(&home), Some(1.0), None);
    let health = convoylens_core::health::source_health(&snap);
    assert_eq!(health[0].adapter_id.as_deref(), Some("store-probe"));
    assert_eq!(health[0].locations.len(), 1);
    assert_eq!(health[0].locations[0].path.display_local(), "~/.probe");
    assert_eq!(health[0].stores.len(), 1);
    assert_eq!(
        health[0].stores[0].path.display_local(),
        "~/.probe/known-a.store"
    );
}

/// Repeated scans of the same fixture yield the same discovery revision and the same
/// warning order, also with several broken Antigravity conversation databases (their warnings
/// used to follow `HashSet` iteration order).
#[test]
fn discovery_revision_is_deterministic_with_many_broken_conversation_dbs() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let base = home.join(".gemini").join("antigravity");
    for i in 0..8 {
        let id = format!("conv-{i}");
        std::fs::create_dir_all(base.join("brain").join(&id)).unwrap();
        std::fs::create_dir_all(base.join("conversations")).unwrap();
        std::fs::write(
            base.join("conversations").join(format!("{id}.db")),
            b"synthetic: definitely not a SQLite database",
        )
        .unwrap();
    }
    let env = ScanEnv::isolated(&home);
    let registry = AdapterRegistry::all();
    let first = registry.collect_snapshot_with_env(&env, Some(1.0), None);
    let broken = first
        .warnings
        .iter()
        .filter(|w| w.contains("conversation DB unreadable"))
        .count();
    assert_eq!(broken, 8, "positive control: {:?}", first.warnings);
    for _ in 0..6 {
        let again = registry.collect_snapshot_with_env(&env, Some(1.0), None);
        assert_eq!(again.discovery_revision, first.discovery_revision);
        assert_eq!(again.warnings, first.warnings);
    }
}
