//! Output redaction and non-access proofs over the full registry. All fixtures are SYNTHETIC.
// Several fixtures need Unix symlinks or compare exact Unix path strings; on other hosts
// their helpers and imports are unused.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

mod common;

use common::kit::{
    CANARY_PB_PREFIX, Channels, WAL_STATES, WalState, apply_checkpointed, assert_absent,
    collect_channels, collect_channels_with, dir_inventory, pb_length_beyond_buffer, pb_oversized,
    pb_truncated_varint, pin_mtimes, sessions_json, set_wal_state,
};
use common::{cline_v4, core_set, extended_set, extended_set_extra, layout};
use convoylens_adapters::common::{Adapter, AdapterOutput, CollectContext, Presence};
use convoylens_adapters::locations::{CustomLocation, LocationCandidate, Role};
use convoylens_adapters::{AdapterRegistry, ScanEnv};
use convoylens_core::export::{EXPORT_FIELDS, ExportFormat, export_rows};
use convoylens_core::model::CollectionSnapshot;
use std::path::{Path, PathBuf};

const NOW: f64 = 1_796_918_400.0;
const CANARY_EXT_PATH: &str = "CANARY_EXT_PATH";

/// The full SYNTHETIC home: core set + extended set (Golden fixtures) plus the extended-set stores that stay
/// outside the Golden fixture: OpenCode 2.x channel DB, Cursor ≥ 3 global DB
/// and the Cline v4 data folder.
fn full_home(home: &Path) {
    core_set::create_synthetic_core_set_home(home, NOW);
    extended_set::create_synthetic_extended_set_home(home, NOW);
    let env = layout::host_env(home);
    extended_set_extra::create_opencode_v2_store(&env, NOW);
    extended_set_extra::create_cursor_global_db(&env, NOW);
    cline_v4::create_synthetic_cline_v4_home(&env, NOW);
}

/// Positive controls shared by every channel collection: data was read and the cache was
/// captured before and after closing, with rows persisted in the reopened `cache.db`.
fn assert_cache_persisted(channels: &Channels) {
    assert!(
        !channels.cache.is_empty(),
        "positive control: cache file captured"
    );
    assert!(
        channels.cache_rows > 0,
        "positive control: rows persisted in the reopened cache.db"
    );
}

#[test]
fn content_canaries_never_reach_any_channel_cold_or_warm() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    full_home(&home);
    let (snap, channels) = collect_channels(&ScanEnv::isolated(&home), NOW, &data);
    assert!(
        snap.sessions.len() > 20,
        "positive control: fixtures were read"
    );
    assert_cache_persisted(&channels);
    assert_absent(
        &channels.named(),
        &[
            core_set::CANARY_PREFIX,
            extended_set::CANARY_PREFIX,
            cline_v4::CANARY_PREFIX,
        ],
    );
    // Positive controls: the extra extended-set stores were read.
    for id in [
        "opencode:default:oc-v2-1",
        "cursor:default:cur-g3",
        "cline:default:v4-root",
    ] {
        assert!(
            snap.sessions.iter().any(|s| s.id == id),
            "positive control: {id} collected"
        );
    }
}

fn write_opencode_session(root: &Path, id: &str) {
    let dir = root
        .join("opencode")
        .join("storage")
        .join("session")
        .join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{id}.json")),
        format!(
            r#"{{"id":"{id}","title":"Synthetic external","time":{{"created":1796918000000,"updated":1796918100000}}}}"#
        ),
    )
    .unwrap();
    std::fs::write(dir.join("broken.json"), "{ not json").unwrap();
}

/// Where the canary sits relative to the external OpenCode root.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CanaryAt {
    /// In the lexical path the adapter prints.
    PrintedPath,
    /// Only in the link target of the external root.
    LinkTarget,
}

fn assert_external_root_redacted(xdg: &Path, home: &Path, data: &Path, out: &Path, at: CanaryAt) {
    let env = ScanEnv::isolated(home).with_var("XDG_DATA_HOME", xdg.as_os_str());
    let (snap, channels) = collect_channels(&env, NOW, data);

    // Positive controls: the external store was read and produced a warning, and the canary
    // really is where this case claims (repaired: no always-true `||` fallback).
    let ext = snap
        .sessions
        .iter()
        .find(|s| s.id == "opencode:default:ses-ext")
        .expect("external OpenCode session collected");
    match at {
        CanaryAt::PrintedPath => assert!(
            ext.path.contains(CANARY_EXT_PATH),
            "local snapshot keeps the full printed path for the local UI"
        ),
        CanaryAt::LinkTarget => {
            assert!(!ext.path.contains(CANARY_EXT_PATH));
            let target = std::fs::canonicalize(&ext.path).unwrap();
            assert!(
                target.to_string_lossy().contains(CANARY_EXT_PATH),
                "the store really lies below the canary link target"
            );
        }
    }
    // Separator-agnostic: on Windows the adapter prints `\`-separated paths.
    assert!(
        channels
            .warnings
            .replace('\\', "/")
            .contains("<outside home: XDG_DATA_HOME>/storage/session/proj/broken.json"),
        "{}",
        channels.warnings
    );
    assert_cache_persisted(&channels);

    assert_absent(&channels.shareable(), &[CANARY_EXT_PATH]);
    for (format, name) in [(ExportFormat::Json, "x.json"), (ExportFormat::Csv, "x.csv")] {
        let target = out.join(name);
        export_rows(&snap.sessions, &target, format, true).unwrap();
        let text = std::fs::read_to_string(&target).unwrap();
        assert!(text.contains("ses-ext"), "positive control: row exported");
        assert_absent(&[("export", &text)], &[CANARY_EXT_PATH]);
    }
}

#[test]
fn external_location_paths_never_reach_shareable_channels_or_export() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let out = dir.path().join("out");

    // Canary in an intermediate directory of the external root.
    let xdg = dir.path().join("ext").join(CANARY_EXT_PATH).join("xdg");
    write_opencode_session(&xdg, "ses-ext");
    let data = dir.path().join("data-a");
    std::fs::create_dir_all(&data).unwrap();
    assert_external_root_redacted(&xdg, &home, &data, &out, CanaryAt::PrintedPath);

    // Canary only in the symlink target of the external root.
    #[cfg(unix)]
    {
        let target = dir.path().join("ext2").join(CANARY_EXT_PATH).join("xdg");
        write_opencode_session(&target, "ses-ext");
        let link = dir.path().join("linked-xdg");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let data = dir.path().join("data-b");
        std::fs::create_dir_all(&data).unwrap();
        assert_external_root_redacted(&link, &home, &data, &out, CanaryAt::LinkTarget);
    }
}

/// Direction 1: a lexically external location (`$XDG_DATA_HOME` with the canary in its
/// printed path) whose link target lies **inside** the home. It used to count as "home" and was
/// missing from the redactor, while the adapter prints the lexical (canary) path.
#[cfg(unix)]
#[test]
fn external_alias_of_a_home_directory_is_redacted() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let inside = home.join("elsewhere").join("xdg");
    write_opencode_session(&inside, "ses-ext");
    let link_parent = dir.path().join("ext").join(CANARY_EXT_PATH);
    std::fs::create_dir_all(&link_parent).unwrap();
    let xdg = link_parent.join("xdg");
    std::os::unix::fs::symlink(&inside, &xdg).unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    assert_external_root_redacted(
        &xdg,
        &home,
        &data,
        &dir.path().join("out"),
        CanaryAt::PrintedPath,
    );
}

/// Prints its store path the way some tools do: fully resolved (`canonicalize`), in a warning
/// and in the detail. With a home location that links outside the home, the printed path is the
/// external link target.
struct ResolvedPathAdapter;

impl ResolvedPathAdapter {
    fn root(env: &ScanEnv) -> PathBuf {
        env.home().join(".resolved-agent")
    }
}

impl Adapter for ResolvedPathAdapter {
    fn id(&self) -> &'static str {
        "resolved-path-synthetic"
    }
    fn display_name(&self) -> &'static str {
        "Resolved Path Synthetic"
    }
    fn accent_color(&self) -> &'static str {
        "#000000"
    }
    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        vec![LocationCandidate::at_default(
            Self::root(env),
            Role::AgentRoot,
        )]
    }
    fn watch_roots(&self, _env: &ScanEnv) -> Vec<PathBuf> {
        Vec::new()
    }
    fn detect(&self, env: &ScanEnv) -> Presence {
        let resolved = std::fs::canonicalize(Self::root(env)).ok();
        Presence::indicators(resolved.map(|p| p.to_string_lossy().into_owned()))
    }
    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let mut out = AdapterOutput::default();
        if let Ok(resolved) = std::fs::canonicalize(Self::root(ctx.env)) {
            out.warnings.push(format!(
                "Resolved Path Synthetic: skipped {}",
                resolved.join("broken.json").display()
            ));
        }
        out
    }
}

/// Direction 2: a home location linking to an external target that carries the canary;
/// the adapter prints the resolved target path. Checked in warnings, doctor and CLI JSON.
#[cfg(unix)]
#[test]
fn resolved_external_target_of_a_home_location_is_redacted() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let target = dir.path().join("ext").join(CANARY_EXT_PATH).join("agent");
    std::fs::create_dir_all(&target).unwrap();
    std::os::unix::fs::symlink(&target, home.join(".resolved-agent")).unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();

    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(ResolvedPathAdapter));
    let (snap, channels) = collect_channels_with(&registry, &ScanEnv::isolated(&home), NOW, &data);
    // Positive controls: the printed path really is the canary target.
    assert!(snap.warnings.iter().any(|w| w.contains("broken.json")));
    assert!(
        std::fs::canonicalize(home.join(".resolved-agent"))
            .unwrap()
            .to_string_lossy()
            .contains(CANARY_EXT_PATH)
    );
    assert!(
        channels
            .warnings
            .contains("<outside home: default>/broken.json"),
        "{}",
        channels.warnings
    );
    assert_absent(&channels.shareable(), &[CANARY_EXT_PATH]);
}

/// Owns a custom location that is an ancestor of the home and prints paths below both.
struct AncestorRootAdapter;

impl Adapter for AncestorRootAdapter {
    fn id(&self) -> &'static str {
        "ancestor-synthetic"
    }
    fn display_name(&self) -> &'static str {
        "Ancestor Synthetic"
    }
    fn accent_color(&self) -> &'static str {
        "#000000"
    }
    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        env.custom_candidates(self.id())
    }
    fn watch_roots(&self, _env: &ScanEnv) -> Vec<PathBuf> {
        Vec::new()
    }
    fn detect(&self, env: &ScanEnv) -> Presence {
        Presence::indicators(Some(
            env.home().join(".agent").to_string_lossy().into_owned(),
        ))
    }
    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let shared = ctx.home.parent().unwrap();
        let mut out = AdapterOutput::default();
        out.warnings.push(format!(
            "Ancestor Synthetic: skipped {} and {}",
            ctx.home.join(".agent").join("a.jsonl").display(),
            shared.join("bob").join("b.jsonl").display()
        ));
        out
    }
}

/// One redactor after all warnings exist. An external root that is an ancestor of the home
/// (`/x` with home `/x/alice`) must not swallow the home boundary: `/x/alice/…` becomes `~/…`,
/// `/x/bob/…` gets the label. Checked in warnings, detail, doctor and CLI JSON. Unix only
/// (exact `/`-separated path strings; `convoylens_core::sources` unit-tests the
/// separator-agnostic redaction on every OS).
#[cfg(unix)]
#[test]
fn external_ancestor_of_home_keeps_home_boundary_in_every_channel() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("x");
    let home = shared.join("alice");
    std::fs::create_dir_all(&home).unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let env = ScanEnv::isolated(&home).with_custom(CustomLocation {
        adapter_id: "ancestor-synthetic".into(),
        path: shared.clone(),
        role: Role::DataRoot,
    });
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(AncestorRootAdapter));
    let (snap, channels) = collect_channels_with(&registry, &env, NOW, &data);

    let expected =
        "Ancestor Synthetic: skipped ~/.agent/a.jsonl and <outside home: custom>/bob/b.jsonl";
    assert_eq!(snap.warnings, vec![expected.to_string()]);
    assert_eq!(snap.adapters[0].detail.as_deref(), Some("~/.agent"));
    for (name, text) in channels.shareable() {
        assert!(text.contains("~/.agent/a.jsonl"), "{name}: {text}");
        assert!(
            text.contains("<outside home: custom>/bob/b.jsonl"),
            "{name}: {text}"
        );
        assert!(
            !text.contains("<outside home: custom>/alice"),
            "{name}: {text}"
        );
        assert!(!text.contains(&*shared.to_string_lossy()), "{name}: {text}");
    }
}

/// A variable value with a `..` component is refused by a pure check before any
/// file system access. The raw value really resolves (through `..`) to a readable OpenCode
/// store, yet nothing is read, the warning names only the variable, and the canary from the
/// value reaches no channel.
#[test]
fn non_normalized_variable_value_is_refused_before_any_access() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(dir.path().join("x").join(CANARY_EXT_PATH)).unwrap();
    write_opencode_session(
        &dir.path().join("x").join("home").join("data"),
        "ses-dotdot",
    );
    let raw = format!(
        "{}/x/{CANARY_EXT_PATH}/../home/data",
        dir.path().to_string_lossy()
    );
    assert!(
        Path::new(&raw).join("opencode").is_dir(),
        "positive control: the raw value resolves to a real store"
    );

    let env = ScanEnv::isolated(&home).with_var("XDG_DATA_HOME", &raw);
    assert_eq!(env.var_path("XDG_DATA_HOME"), None);
    let registry = AdapterRegistry::all();
    assert!(
        !registry
            .location_candidates(&env)
            .iter()
            .any(|(_, c)| c.path.to_string_lossy().contains(CANARY_EXT_PATH)),
        "refused before it became a candidate"
    );
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let (snap, channels) = collect_channels(&env, NOW, &data);
    assert!(
        snap.warnings.iter().any(|w| w
            == "Environment variable XDG_DATA_HOME ignored: not a normalized path (contains . or ..)"),
        "{:?}",
        snap.warnings
    );
    assert!(
        !snap.sessions.iter().any(|s| s.id.contains("ses-dotdot")),
        "the store behind the refused value was read"
    );
    assert_absent(&channels.named(), &[CANARY_EXT_PATH]);
}

#[test]
fn export_contract_stays_at_27_metadata_fields() {
    assert_eq!(EXPORT_FIELDS.len(), 27);
    for forbidden in ["path", "cwd", "locations", "stores", "detail", "warnings"] {
        assert!(!EXPORT_FIELDS.contains(&forbidden), "{forbidden} exported");
    }
}

/// Every SQLite database the synthetic home contains (relative to the home), with an
/// adapter-relevant, schema-independent mutation that lands in the WAL part. Extended-set stores sit
/// at the OS-specific location of the host scan environment (`common::layout`); on
/// Linux the list is the same as before (`.config/Cursor/User/…` etc.).
fn sqlite_dbs(home: &Path) -> Vec<(PathBuf, &'static str)> {
    let env = layout::host_env(home);
    let rel = |path: PathBuf| layout::home_relative(&env, &path);
    vec![
        (PathBuf::from(".hermes/state.db"), "DELETE FROM sessions"),
        (
            PathBuf::from(".codex/state_5.sqlite"),
            "DELETE FROM threads",
        ),
        (
            PathBuf::from(".t3/userdata/state.sqlite"),
            "DELETE FROM projection_threads",
        ),
        (
            rel(layout::opencode_data_dir(&env).join("opencode.db")),
            "DELETE FROM session",
        ),
        (
            rel(layout::cursor_user_dir(&env)
                .join("workspaceStorage")
                .join("ws-1")
                .join("state.vscdb")),
            "DELETE FROM ItemTable",
        ),
        (
            rel(layout::antigravity_dir(&env).join("conversation_summaries.db")),
            "DELETE FROM conversation_summaries",
        ),
        (
            rel(layout::antigravity_dir(&env)
                .join("conversations")
                .join("agy-conv-1.db")),
            "DELETE FROM gen_metadata",
        ),
        // Extended-set databases outside the Golden fixture.
        (
            rel(extended_set_extra::opencode_v2_db(&env)),
            "DELETE FROM session_v2",
        ),
        (
            rel(extended_set_extra::cursor_global_db(&env)),
            "DELETE FROM composerHeaders",
        ),
        (
            rel(layout::cline_data_dir(&env).join("db").join("sessions.db")),
            "DELETE FROM sessions",
        ),
    ]
}

/// Substrings of every SQLite refusal reason (`admit::Rejection` / `admit.rs` open refusals).
const REFUSAL_MARKERS: [&str; 10] = [
    "refusing to open",
    "no -shm index",
    "could not be opened immutably",
    "SQLite sidecar",
    "hard link",
    "cannot be read",
    "changed during admission",
    "cannot be resolved",
    "symbolic link",
    "not a SQLite database",
];

/// Collect a prepared home (mtimes pinned) without cache.
fn scan(home: &Path) -> CollectionSnapshot {
    AdapterRegistry::all().collect_snapshot_with_env(&ScanEnv::isolated(home), Some(NOW), None)
}

#[test]
fn every_sqlite_reader_reads_wal_frames_or_refuses_without_touching_directories() {
    let base = tempfile::tempdir().unwrap();
    let pristine = base.path().join("pristine");
    full_home(&pristine);
    pin_mtimes(&pristine, NOW);
    let baseline = sessions_json(&scan(&pristine), &pristine);

    for (rel_path, mutation) in sqlite_dbs(&pristine) {
        let rel = rel_path.display();
        assert!(pristine.join(&rel_path).is_file(), "fixture missing: {rel}");

        // Expectation: the same mutation applied directly (checkpointed) in a home copy.
        let exp_dir = tempfile::tempdir().unwrap();
        let exp_home = exp_dir.path().join("home");
        full_home(&exp_home);
        apply_checkpointed(&exp_home.join(&rel_path), mutation);
        pin_mtimes(&exp_home, NOW);
        let exp_snap = scan(&exp_home);
        let expectation = sessions_json(&exp_snap, &exp_home);
        assert_ne!(
            expectation, baseline,
            "{rel}: positive control — {mutation:?} must change the adapter output"
        );

        for state in WAL_STATES {
            let case = tempfile::tempdir().unwrap();
            let home = case.path().join("home");
            full_home(&home);
            let db = home.join(&rel_path);
            set_wal_state(&db, state, mutation);
            pin_mtimes(&home, NOW);
            let dir = db.parent().unwrap();
            let before = dir_inventory(dir);
            let snap = scan(&home);
            assert_eq!(
                dir_inventory(dir),
                before,
                "{rel} ({state:?}): directory inventory changed"
            );
            let result = sessions_json(&snap, &home);
            match state {
                WalState::NoSidecars | WalState::ActiveWal => {
                    assert_eq!(
                        result, expectation,
                        "{rel} ({state:?}): WAL content not read as committed"
                    );
                    // Equal sessions alone could hide a refused store whose rows the
                    // mutation deleted anyway; there must be no refusal warning at all, and
                    // exactly the warnings of the directly mutated expectation.
                    let refusals: Vec<&String> = snap
                        .warnings
                        .iter()
                        .filter(|w| REFUSAL_MARKERS.iter().any(|m| w.contains(m)))
                        .collect();
                    assert!(
                        refusals.is_empty(),
                        "{rel} ({state:?}): store refused: {refusals:?}"
                    );
                    assert_eq!(
                        snap.warnings, exp_snap.warnings,
                        "{rel} ({state:?}): warnings differ from the expectation"
                    );
                }
                WalState::MissingShm => {
                    // The reader refuses: a refusal warning exists and the stale main file was
                    // not read either (result != baseline). For full-table DELETE mutations a
                    // refused store yields the same *sessions* as the expectation, so
                    // "result != expectation" is asserted over sessions plus warnings.
                    let refusal = snap.warnings.iter().any(|w| w.contains("no -shm index"));
                    assert!(
                        refusal,
                        "{rel}: refusal warning missing: {:?}",
                        snap.warnings
                    );
                    assert!(
                        snap.warnings
                            .iter()
                            .any(|w| REFUSAL_MARKERS.iter().any(|m| w.contains(m))),
                        "positive control: REFUSAL_MARKERS detect the refusal"
                    );
                    assert_ne!(result, baseline, "{rel}: stale main file was read");
                    assert_ne!(
                        (result, &snap.warnings),
                        (expectation.clone(), &exp_snap.warnings),
                        "{rel}: MissingShm must not look like a successful read"
                    );
                }
            }
        }
    }
}

#[test]
fn malformed_and_oversized_protobuf_never_panics_or_leaks() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    full_home(&home);
    let db = home.join(".gemini/antigravity/conversations/agy-conv-1.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    for (i, blob) in [
        pb_truncated_varint(),
        pb_length_beyond_buffer(),
        pb_oversized(1, 4 * 1024 * 1024),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            String::from_utf8_lossy(&blob).contains(CANARY_PB_PREFIX),
            "positive control: fixture {i} carries a canary"
        );
        conn.execute(
            "INSERT INTO gen_metadata (idx, data, size) VALUES (?1, ?2, ?3)",
            rusqlite::params![1000 + i as i64, blob, blob.len() as i64],
        )
        .unwrap();
    }
    drop(conn);
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let (snap, channels) = collect_channels(&ScanEnv::isolated(&home), NOW, &data);
    assert!(
        !snap.warnings.iter().any(|w| w.contains("panicked")),
        "{:?}",
        snap.warnings
    );
    assert!(
        snap.sessions
            .iter()
            .any(|s| s.id == "antigravity:default:agy-conv-1"),
        "conversation still collected"
    );
    assert_cache_persisted(&channels);
    assert_absent(&channels.named(), &[CANARY_PB_PREFIX]);
}

/// A name taken from the database inside a SQLite error message (SYNTHETIC).
const CANARY_SQLERR: &str = "CANARY_GRC_FORBIDDEN_SQLITE_ERROR_TEXT";

/// Rewrite `db` (rollback journal, so the regular read-only open path reports SQLite's own
/// message) with `sql` run under `writable_schema`.
fn rewrite_schema(db: &Path, sql: &str) {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = DELETE; PRAGMA writable_schema = ON; {sql}"
    ))
    .unwrap();
}

/// One registry run over `home`; returns the snapshot and all channels.
fn sqlerr_channels(home: &Path, case: &tempfile::TempDir) -> (CollectionSnapshot, Channels) {
    pin_mtimes(home, NOW);
    let data = case.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    collect_channels(&ScanEnv::isolated(home), NOW, &data)
}

#[test]
fn sqlite_error_text_never_reaches_any_channel() {
    let pristine = tempfile::tempdir().unwrap();
    full_home(pristine.path());

    // (a) Every SQLite store: a schema object named after the canary that SQLite cannot parse.
    // Opening the database fails with `malformed database schema (CANARY…)`.
    for (rel_path, _) in sqlite_dbs(pristine.path()) {
        let rel = rel_path.display();
        let case = tempfile::tempdir().unwrap();
        let home = case.path().join("home");
        full_home(&home);
        let db = home.join(&rel_path);
        rewrite_schema(
            &db,
            &format!(
                "INSERT INTO sqlite_master (type, name, tbl_name, rootpage, sql)
                   VALUES ('table', '{CANARY_SQLERR}', '{CANARY_SQLERR}', 0,
                           'CREATE TABLE {CANARY_SQLERR} (');"
            ),
        );
        // Positive control: SQLite itself quotes the canary for this database.
        let direct = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_err();
        assert!(
            direct.to_string().contains(CANARY_SQLERR),
            "{rel}: {direct}"
        );

        let (snap, channels) = sqlerr_channels(&home, &case);
        let file_name = db.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            snap.warnings
                .iter()
                .any(|w| w.contains(&file_name) && w.contains("database is corrupt")),
            "{rel}: the damaged store must be reported by its category: {:?}",
            snap.warnings
        );
        assert_absent(&channels.named(), &[CANARY_SQLERR]);
    }

    // (b) Query time: a column the adapter sorts by directly carries an unknown collation
    // named after the canary (`no such collation sequence: CANARY…` on prepare).
    let env = layout::host_env(pristine.path());
    let sorted_columns = [
        (
            PathBuf::from(".t3/userdata/state.sqlite"),
            "projection_threads",
            "updated_at REAL",
            "T3 Code store unreadable",
        ),
        (
            layout::home_relative(
                &env,
                &layout::antigravity_dir(&env).join("conversation_summaries.db"),
            ),
            "conversation_summaries",
            "last_modified_time TEXT",
            "Antigravity summaries DB unreadable",
        ),
    ];
    for (rel_path, table, column, warning) in sorted_columns {
        let rel = rel_path.display();
        let case = tempfile::tempdir().unwrap();
        let home = case.path().join("home");
        full_home(&home);
        let db = home.join(&rel_path);
        rewrite_schema(
            &db,
            &format!(
                "UPDATE sqlite_master SET sql = replace(sql, '{column}',
                   '{column} COLLATE {CANARY_SQLERR}') WHERE name = '{table}';"
            ),
        );
        let sql: String = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = ?1",
                [table],
                |r| r.get(0),
            )
            .unwrap();
        assert!(sql.contains(CANARY_SQLERR), "{rel}: fixture rewritten");

        let (snap, channels) = sqlerr_channels(&home, &case);
        assert!(
            snap.warnings
                .iter()
                .any(|w| w.contains(warning) && w.contains("query failed (unsupported schema)")),
            "{rel}: the failing query must be reported by its category: {:?}",
            snap.warnings
        );
        assert_absent(&channels.named(), &[CANARY_SQLERR]);
    }
}
