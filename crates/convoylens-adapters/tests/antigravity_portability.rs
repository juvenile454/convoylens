//! Antigravity app, CLI and IDE bases: profiles, per-base store status, deduplication of
//! copied rows, stable app IDs, per-base liveness, WAL handling and privacy canaries.
//!
//! All fixtures are SYNTHETIC (see `antigravity_support`; every row is invented).

#[path = "antigravity_support/mod.rs"]
mod antigravity_support;
mod common;

use antigravity_support::{
    CANARY_ANNOTATION, CANARY_APP_DATA_DIR, CANARY_HISTORY, CANARY_LEGACY_PB, CANARY_OAUTH,
    CANARY_PLUGIN_TOKEN, CANARY_PREFIX, NOW, Row, app_base, cli_base, ide_base, step,
    write_artifact_only_brain, write_conversation_db, write_forbidden_files, write_summaries,
    write_transcript,
};
use common::kit::{
    WAL_STATES, WalState, apply_checkpointed, assert_absent, cache_row_count,
    collect_channels_with, dir_inventory, pin_mtimes, sessions_json, set_wal_state,
};
use common::{extended_set, layout};
use convoylens_adapters::antigravity::AntigravityAdapter;
use convoylens_adapters::convoylens_core::model::{CollectionSnapshot, Relation, Session};
use convoylens_adapters::convoylens_core::sources::{PathRef, StoreReport, StoreStatus};
use convoylens_adapters::locations::{CustomLocation, HostOs};
use convoylens_adapters::{Adapter, AdapterRegistry, MetadataCache, Origin, Role, ScanEnv};
use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};

const SUMMARIES_FORMAT: &str = "antigravity summaries";
const BRAIN_FORMAT: &str = "antigravity transcript logs";
const CONVS_FORMAT: &str = "antigravity conversation databases";
const LEGACY_FORMAT: &str = "antigravity legacy protobuf conversations";
const CANARY_BACKUP: &str = "CANARY_PORT_ANTIGRAVITY_BACKUP_ROW_26";
const CANARY_ELECTRON: &str = "CANARY_PORT_ANTIGRAVITY_ELECTRON_PROFILE_27";
const CANARY_IDE_INDEX: &str = "CANARY_PORT_ANTIGRAVITY_IDE_INDEX_28";
const CANARY_GEMINI_CONFIG: &str = "CANARY_PORT_ANTIGRAVITY_GEMINI_CONFIG_29";

fn registry() -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(AntigravityAdapter));
    registry
}

fn scan_env(env: &ScanEnv) -> CollectionSnapshot {
    registry().collect_snapshot_with_env(env, Some(NOW), None)
}

fn scan(home: &Path) -> CollectionSnapshot {
    scan_env(&ScanEnv::isolated(home))
}

fn home_in(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("home")
}

fn ids(snap: &CollectionSnapshot) -> Vec<String> {
    let mut ids: Vec<String> = snap.sessions.iter().map(|s| s.id.clone()).collect();
    ids.sort();
    ids
}

fn session<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    snap.sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("session {id} missing in {:?}", ids(snap)))
}

fn stores(snap: &CollectionSnapshot) -> &[StoreReport] {
    &snap.adapters[0].stores
}

/// One line per store: `rel | status[: format] [| note]` (home-relative paths).
fn describe(store: &StoreReport) -> String {
    let path = match &store.path {
        PathRef::Home { rel } => rel.clone(),
        PathRef::External { .. } => format!("<external {:?}>", store.origin),
    };
    let status = match &store.status {
        StoreStatus::Recognized { format } => format!("recognized: {format}"),
        StoreStatus::RecognizedEmpty { format } => format!("empty: {format}"),
        StoreStatus::UnknownFormat { .. } => "unknown format".to_string(),
        StoreStatus::Unreadable { .. } => "unreadable".to_string(),
        StoreStatus::Rejected { .. } => "rejected".to_string(),
    };
    match &store.note {
        Some(note) => format!("{path} | {status} | {note}"),
        None => format!("{path} | {status}"),
    }
}

fn store_lines(snap: &CollectionSnapshot) -> Vec<String> {
    stores(snap).iter().map(describe).collect()
}

fn unknown_format_warnings(snap: &CollectionSnapshot) -> usize {
    snap.warnings
        .iter()
        .filter(|w| w.contains("format is not recognized"))
        .count()
}

const APP: &str = ".gemini/antigravity";
const CLI: &str = ".gemini/antigravity-cli";
const IDE: &str = ".gemini/antigravity-ide";

fn summaries_line(base: &str) -> String {
    format!("{base}/conversation_summaries.db | recognized: {SUMMARIES_FORMAT}")
}

fn brain_line(base: &str) -> String {
    format!("{base}/brain | recognized: {BRAIN_FORMAT}")
}

fn convs_line(base: &str) -> String {
    format!("{base}/conversations | recognized: {CONVS_FORMAT}")
}

// ---------------------------------------------------------------------------------------------
// Candidates (pure, explicit HostOs)
// ---------------------------------------------------------------------------------------------

#[test]
fn candidates_are_the_three_bases_on_every_os_without_variables() {
    for os in [HostOs::Linux, HostOs::Macos, HostOs::Windows] {
        let home = PathBuf::from("/home/synthetic");
        let env = ScanEnv::isolated(&home).with_os(os);
        let gemini = home.join(".gemini");
        let expected: Vec<(PathBuf, Origin, Role)> =
            ["antigravity", "antigravity-cli", "antigravity-ide"]
                .into_iter()
                .map(|d| (gemini.join(d), Origin::Default, Role::DataRoot))
                .collect();
        let got: Vec<_> = AntigravityAdapter
            .location_candidates(&env)
            .into_iter()
            .map(|c| (c.path, c.origin, c.role))
            .collect();
        assert_eq!(got, expected, "{os:?}: home-relative on every OS");
        // The migration copy and the Electron profile are never candidates.
        assert!(got.iter().all(|(p, _, _)| {
            !p.to_string_lossy().contains("backup") && !p.to_string_lossy().contains(".config")
        }));

        // Custom locations of this adapter follow the defaults; other adapters' do not.
        let custom = match os {
            HostOs::Windows => PathBuf::from(r"D:\agy-synthetic"),
            _ => PathBuf::from("/data/agy-synthetic"),
        };
        let with_custom = env
            .clone()
            .with_custom(CustomLocation {
                adapter_id: "antigravity".to_string(),
                path: custom.clone(),
                role: Role::DataRoot,
            })
            .with_custom(CustomLocation {
                adapter_id: "gemini-cli".to_string(),
                path: PathBuf::from("/data/other"),
                role: Role::DataRoot,
            });
        let candidates = AntigravityAdapter.location_candidates(&with_custom);
        assert_eq!(candidates.len(), 4, "{os:?}");
        assert_eq!(candidates[3].path, custom);
        assert_eq!(candidates[3].origin, Origin::Custom);
    }
}

// ---------------------------------------------------------------------------------------------
// Layouts
// ---------------------------------------------------------------------------------------------

#[test]
fn all_three_bases_at_once_keep_their_profiles_and_report_their_stores() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    let (app, cli, ide) = (app_base(&home), cli_base(&home), ide_base(&home));

    write_summaries(
        &app,
        &[
            Row::new("app-1", "Synthetic app one", 900.0).steps(7),
            Row::new("app-2", "Synthetic app two", 800.0),
        ],
    );
    write_transcript(&app, "app-1", &[step(1, 1000, 4000, 200, 600.0)]);
    write_conversation_db(&app, "app-1", &["app-model"]);
    // CLI 1.3.5 copies the app row into its own database.
    write_summaries(
        &cli,
        &[
            Row::new("cli-1", "Synthetic cli one", 700.0).source("CLI"),
            Row::new("app-1", "Synthetic cli copy", 650.0)
                .steps(99)
                .app_data_dir("antigravity"),
        ],
    );
    write_transcript(&cli, "cli-1", &[step(1, 50, 200, 10, 500.0)]);
    write_conversation_db(&cli, "cli-1", &["cli-model"]);
    write_summaries(&ide, &[Row::new("ide-1", "Synthetic ide one", 600.0)]);
    write_transcript(&ide, "ide-1", &[step(1, 5, 10, 1, 400.0)]);

    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(
        ids(&snap),
        [
            "antigravity:cli:cli-1",
            "antigravity:default:app-1",
            "antigravity:default:app-2",
            "antigravity:ide:ide-1",
        ],
        "the copied app row is not a second session"
    );
    let app1 = session(&snap, "antigravity:default:app-1");
    assert_eq!(app1.profile, "default");
    assert_eq!(app1.title.as_deref(), Some("Synthetic app one"));
    assert_eq!(
        app1.message_count,
        Some(7),
        "metadata from the owner's row, not the copy"
    );
    assert_eq!(app1.model.as_deref(), Some("app-model"));
    assert_eq!(
        (
            app1.input_tokens,
            app1.output_tokens,
            app1.cache_read_tokens
        ),
        (Some(5000), Some(200), Some(4000))
    );
    assert!(
        app1.path
            .replace('\\', "/")
            .contains("antigravity/brain/app-1"),
        "{}",
        app1.path
    );
    let cli1 = session(&snap, "antigravity:cli:cli-1");
    assert_eq!(cli1.profile, "cli");
    assert_eq!(cli1.model.as_deref(), Some("cli-model"));
    assert_eq!(cli1.channel.as_deref(), Some("cli"));
    assert_eq!(session(&snap, "antigravity:ide:ide-1").profile, "ide");

    assert_eq!(
        store_lines(&snap),
        [
            summaries_line(APP),
            brain_line(APP),
            convs_line(APP),
            summaries_line(CLI),
            brain_line(CLI),
            convs_line(CLI),
            summaries_line(IDE),
            brain_line(IDE),
        ]
    );
    let adapter = &snap.adapters[0];
    assert!(adapter.detected);
    assert_eq!(adapter.session_count, 4);
    assert_eq!(
        adapter.detail.as_deref(),
        Some("~/.gemini/antigravity, ~/.gemini/antigravity-cli, ~/.gemini/antigravity-ide")
    );
    assert_eq!(adapter.locations.len(), 3);
}

#[test]
fn base_without_summaries_or_without_brain_is_read_from_what_exists() {
    // No summaries database: sessions come from brain/ and the model from the conversation DB.
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    write_transcript(&cli_base(&home), "b1", &[step(1, 10, 20, 5, 300.0)]);
    write_conversation_db(&cli_base(&home), "b1", &["m-brain"]);
    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(ids(&snap), ["antigravity:cli:b1"]);
    let b1 = session(&snap, "antigravity:cli:b1");
    assert_eq!(b1.model.as_deref(), Some("m-brain"));
    assert_eq!(b1.input_tokens, Some(30));
    assert_eq!(b1.channel.as_deref(), Some("cli"));
    assert_eq!(store_lines(&snap), [brain_line(CLI), convs_line(CLI)]);

    // No brain/: sessions come from the summaries (no transcript tokens: honest None).
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    write_summaries(
        &ide_base(&home),
        &[Row::new("s1", "Synthetic summary only", 300.0)],
    );
    write_conversation_db(&ide_base(&home), "s1", &["m-sum"]);
    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(ids(&snap), ["antigravity:ide:s1"]);
    let s1 = session(&snap, "antigravity:ide:s1");
    assert_eq!(s1.input_tokens, None);
    assert_eq!(s1.model.as_deref(), Some("m-sum"));
    assert!(
        s1.path.ends_with("conversation_summaries.db"),
        "{}",
        s1.path
    );
    assert_eq!(store_lines(&snap), [summaries_line(IDE), convs_line(IDE)]);
}

#[test]
fn conversation_databases_only_and_legacy_pb_only_are_recognized_empty_without_sessions() {
    // Only conversations/*.db (IDE >= 2.0 layout, never observed: no summaries, no brain).
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    write_conversation_db(&ide_base(&home), "only-db", &["m"]);
    let snap = scan(&home);
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(
        store_lines(&snap),
        [format!(
            "{IDE}/conversations | empty: {CONVS_FORMAT} | conversation DBs present, not supported"
        )]
    );
    assert!(
        snap.adapters[0].detected,
        "a recognized store makes the adapter detected"
    );

    // Only conversations/*.pb (IDE < 2.0, 6.1): listed by name, never opened.
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    let convs = app_base(&home).join("conversations");
    fs::create_dir_all(&convs).unwrap();
    fs::write(convs.join("legacy-1.pb"), CANARY_LEGACY_PB).unwrap();
    fs::write(convs.join("legacy-2.pb"), CANARY_LEGACY_PB).unwrap();
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let (snap, channels) =
        collect_channels_with(&registry(), &ScanEnv::isolated(&home), NOW, &data);
    assert!(snap.sessions.is_empty());
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(
        store_lines(&snap),
        [format!(
            "{APP}/conversations | empty: {LEGACY_FORMAT} | legacy .pb conversations not supported"
        )]
    );
    assert_absent(&channels.named(), &[CANARY_LEGACY_PB]);

    // A base with none of the known entries is not present at all.
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    fs::create_dir_all(app_base(&home).join("annotations")).unwrap();
    fs::create_dir_all(cli_base(&home).join("log")).unwrap();
    let snap = scan(&home);
    assert!(!snap.adapters[0].detected);
    assert!(stores(&snap).is_empty());
}

#[test]
fn brain_without_transcripts_or_records_is_recognized_empty_and_keeps_its_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    // A folder with markdown artifacts only (no transcript): the session stays, as before.
    write_artifact_only_brain(&app_base(&home), "art-1");
    let snap = scan(&home);
    assert_eq!(ids(&snap), ["antigravity:default:art-1"]);
    assert_eq!(
        store_lines(&snap),
        [format!(
            "{APP}/brain | empty: {BRAIN_FORMAT} | no transcript logs"
        )]
    );

    // A transcript whose lines carry nothing recognized: the store has no recognized file, so
    // it is an unknown format with exactly one warning and no (phantom) session
    // (before: `RecognizedEmpty` with a session `odd-1`).
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    let logs = cli_base(&home).join("brain/odd-1/.system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("transcript.jsonl"), "{}\n{\"unrelated\": 1}\n").unwrap();
    let snap = scan(&home);
    assert!(ids(&snap).is_empty(), "{:?}", ids(&snap));
    assert_eq!(
        store_lines(&snap),
        [format!("{CLI}/brain | unknown format")]
    );
    assert_eq!(unknown_format_warnings(&snap), 1, "{:?}", snap.warnings);
    assert_eq!(snap.warnings.len(), 1, "{:?}", snap.warnings);
}

#[test]
fn summaries_status_follows_table_and_columns_with_one_warning_per_store() {
    // Empty table.
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    write_summaries(&app_base(&home), &[]);
    let snap = scan(&home);
    assert_eq!(
        store_lines(&snap),
        [format!(
            "{APP}/conversation_summaries.db | empty: {SUMMARIES_FORMAT}"
        )]
    );
    assert!(snap.warnings.is_empty());

    // Table missing, required column missing, not a database: UnknownFormat, one warning each,
    // no sessions from that store — the base's brain folder is still read.
    for (case, setup) in [
        ("table missing", "CREATE TABLE other (x TEXT);"),
        (
            "conversation_id missing",
            "CREATE TABLE conversation_summaries (title TEXT, step_count INTEGER);\
             INSERT INTO conversation_summaries VALUES ('CANARY_PORT_ANTIGRAVITY_NO_ID_ROW', 3);",
        ),
        ("not a database", ""),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(&dir);
        let base = cli_base(&home);
        write_transcript(&base, "keep-1", &[step(1, 1, 1, 1, 100.0)]);
        let db = base.join("conversation_summaries.db");
        if setup.is_empty() {
            fs::write(&db, "synthetic: definitely not a SQLite database").unwrap();
        } else {
            Connection::open(&db).unwrap().execute_batch(setup).unwrap();
        }
        let data = dir.path().join("data");
        fs::create_dir_all(&data).unwrap();
        let (snap, channels) =
            collect_channels_with(&registry(), &ScanEnv::isolated(&home), NOW, &data);
        assert_eq!(ids(&snap), ["antigravity:cli:keep-1"], "{case}");
        assert_eq!(
            store_lines(&snap),
            [
                format!("{CLI}/conversation_summaries.db | unknown format"),
                brain_line(CLI)
            ],
            "{case}"
        );
        assert_eq!(snap.warnings.len(), 1, "{case}: {:?}", snap.warnings);
        assert_eq!(unknown_format_warnings(&snap), 1, "{case}");
        assert!(
            snap.warnings[0].contains("~/.gemini/antigravity-cli/conversation_summaries.db"),
            "{case}: {:?}",
            snap.warnings
        );
        assert_absent(&channels.named(), &["CANARY_PORT_ANTIGRAVITY_NO_ID_ROW"]);
    }
}

// ---------------------------------------------------------------------------------------------
// Colliding raw IDs across bases
// ---------------------------------------------------------------------------------------------

#[test]
fn copied_row_with_app_data_dir_is_one_session_owned_by_the_base_with_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    let (app, cli) = (app_base(&home), cli_base(&home));
    write_summaries(&app, &[Row::new("x", "owner title", 900.0).steps(7)]);
    write_transcript(&app, "x", &[step(1, 1000, 4000, 200, 600.0)]);
    write_conversation_db(&app, "x", &["m-app"]);
    // The CLI copy of the row and — to prove nothing is summed — its own brain with huge counts.
    write_summaries(
        &cli,
        &[Row::new("x", "copy title", 650.0)
            .steps(99)
            .app_data_dir("antigravity")],
    );
    write_transcript(&cli, "x", &[step(1, 77_777, 88_888, 99_999, 500.0)]);
    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(ids(&snap), ["antigravity:default:x"]);
    let x = session(&snap, "antigravity:default:x");
    assert_eq!(x.title.as_deref(), Some("owner title"));
    assert_eq!(x.message_count, Some(7));
    assert_eq!(x.model.as_deref(), Some("m-app"));
    assert_eq!(
        (x.input_tokens, x.output_tokens),
        (Some(5000), Some(200)),
        "tokens only from the owner base, never summed"
    );
    assert!(!x.evidence.contains("copy"), "{}", x.evidence);
}

#[test]
fn owner_without_summary_row_takes_only_metadata_from_the_copy() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    let (app, cli) = (app_base(&home), cli_base(&home));
    // `x`: the app has brain + database but no summary row; the CLI holds the only row.
    write_transcript(&app, "x", &[step(1, 1000, 4000, 200, 600.0)]);
    write_conversation_db(&app, "x", &["m-app"]);
    // `y`: the app has only the database; the CLI copy has row and brain with tokens.
    write_conversation_db(&app, "y", &["m-app-y"]);
    write_summaries(
        &cli,
        &[
            Row::new("x", "copy title", 650.0)
                .steps(11)
                .app_data_dir("antigravity"),
            Row::new("y", "copy y", 640.0).app_data_dir("antigravity"),
        ],
    );
    write_transcript(&cli, "y", &[step(1, 123, 456, 78, 500.0)]);
    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(
        ids(&snap),
        ["antigravity:default:x", "antigravity:default:y"]
    );
    let x = session(&snap, "antigravity:default:x");
    assert_eq!(
        x.title.as_deref(),
        Some("copy title"),
        "summary metadata from the copy"
    );
    assert_eq!(x.message_count, Some(11));
    assert_eq!(x.model.as_deref(), Some("m-app"));
    assert_eq!(x.input_tokens, Some(5000));
    assert!(
        x.evidence
            .contains("summary metadata from a copy in another Antigravity base"),
        "{}",
        x.evidence
    );
    let y = session(&snap, "antigravity:default:y");
    assert_eq!(y.title.as_deref(), Some("copy y"));
    assert_eq!(y.model.as_deref(), Some("m-app-y"));
    assert_eq!(y.input_tokens, None, "the copy's brain is never used");
    assert!(
        y.evidence.contains("no local transcript token log"),
        "{}",
        y.evidence
    );
}

#[test]
fn owner_order_is_database_then_brain_then_own_row_then_priority() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    let (app, cli) = (app_base(&home), cli_base(&home));
    // z: brain in the CLI, row (foreign marker) in the app -> owner cli.
    write_summaries(
        &app,
        &[
            Row::new("z", "app row z", 900.0).app_data_dir("antigravity-cli"),
            // w: foreign marker in the app, own (empty) marker in the CLI -> owner cli.
            Row::new("w", "app row w", 900.0).app_data_dir("antigravity-cli"),
            // v: both rows foreign -> priority default. The app value is a canary: the column
            // is compared, never output.
            Row::new("v", "app row v", 900.0).app_data_dir(CANARY_APP_DATA_DIR),
            // u: the app row names the app folder itself -> own, owner default.
            Row::new("u", "app row u", 900.0).app_data_dir("antigravity"),
        ],
    );
    write_transcript(&cli, "z", &[step(1, 10, 20, 3, 100.0)]);
    write_summaries(
        &cli,
        &[
            Row::new("w", "cli row w", 800.0),
            Row::new("v", "cli row v", 800.0).app_data_dir("elsewhere"),
            Row::new("u", "cli row u", 800.0),
        ],
    );
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let (snap, channels) =
        collect_channels_with(&registry(), &ScanEnv::isolated(&home), NOW, &data);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(
        ids(&snap),
        [
            "antigravity:cli:w",
            "antigravity:cli:z",
            "antigravity:default:u",
            "antigravity:default:v",
        ]
    );
    assert_eq!(
        session(&snap, "antigravity:cli:w").title.as_deref(),
        Some("cli row w")
    );
    assert_eq!(
        session(&snap, "antigravity:default:v").title.as_deref(),
        Some("app row v")
    );
    assert_eq!(
        session(&snap, "antigravity:default:u").title.as_deref(),
        Some("app row u")
    );
    assert_eq!(session(&snap, "antigravity:cli:z").input_tokens, Some(30));
    assert_absent(&channels.named(), &[CANARY_APP_DATA_DIR]);
}

#[test]
fn parent_links_need_an_existing_target_and_use_the_targets_owner_profile() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    write_summaries(&app_base(&home), &[Row::new("p", "parent", 900.0)]);
    write_summaries(
        &cli_base(&home),
        &[
            Row::new("child", "child", 800.0).parent("p"),
            Row::new("orphan", "orphan", 800.0).parent("no-such-session"),
            Row::new("rootish", "root", 800.0).parent(""),
            Row::new("selfref", "self", 800.0).parent("selfref"),
        ],
    );
    let snap = scan(&home);
    let child = session(&snap, "antigravity:cli:child");
    assert_eq!(child.parent_id.as_deref(), Some("antigravity:default:p"));
    assert_eq!(child.relation, Some(Relation::Subagent));
    for id in ["orphan", "rootish", "selfref"] {
        let s = session(&snap, &format!("antigravity:cli:{id}"));
        assert_eq!(s.parent_id, None, "{id}");
        assert_eq!(s.relation, None, "{id}");
    }
}

#[test]
fn app_ids_stay_identical_to_the_golden_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    extended_set::create_synthetic_extended_set_home(&home, NOW);
    let snap = scan(&home);
    assert_eq!(
        ids(&snap),
        [
            "antigravity:default:agy-child-1",
            "antigravity:default:agy-conv-1"
        ]
    );
    for s in &snap.sessions {
        assert_eq!(s.profile, "default");
    }
    let child = session(&snap, "antigravity:default:agy-child-1");
    assert_eq!(
        child.parent_id.as_deref(),
        Some("antigravity:default:agy-conv-1")
    );
    let (summaries, brain, convs) = (summaries_line(APP), brain_line(APP), convs_line(APP));
    assert_eq!(store_lines(&snap), [summaries, brain, convs]);
    assert_eq!(
        snap.adapters[0].detail.as_deref(),
        Some("~/.gemini/antigravity")
    );
}

// ---------------------------------------------------------------------------------------------
// Never scanned
// ---------------------------------------------------------------------------------------------

#[test]
fn backup_electron_profile_ide_index_and_gemini_config_are_never_scanned() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    let env = ScanEnv::isolated(&home);
    // The migration copy: a complete layout that would produce a session.
    let backup = home.join(".gemini").join("antigravity-backup");
    write_summaries(&backup, &[Row::new("bk-1", CANARY_BACKUP, 500.0)]);
    write_transcript(&backup, "bk-1", &[step(1, 1, 1, 1, 100.0)]);
    write_conversation_db(&backup, "bk-1", &["bk-model"]);
    // Electron profile, IDE index, shared configuration.
    let electron = env.config_dir().join("Antigravity");
    fs::create_dir_all(&electron).unwrap();
    fs::write(electron.join("app_storage.json"), CANARY_ELECTRON).unwrap();
    let ide_user = layout::editor_user_dir(&env, "Antigravity IDE").join("globalStorage");
    fs::create_dir_all(&ide_user).unwrap();
    fs::write(ide_user.join("state.vscdb"), CANARY_IDE_INDEX).unwrap();
    let config = home.join(".gemini").join("config");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("config.json"), CANARY_GEMINI_CONFIG).unwrap();
    // One real base so the adapter runs.
    write_summaries(
        &app_base(&home),
        &[Row::new("real-1", "Synthetic real", 300.0)],
    );

    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let (snap, channels) = collect_channels_with(&registry(), &env, NOW, &data);
    assert_eq!(ids(&snap), ["antigravity:default:real-1"]);
    assert_absent(
        &channels.named(),
        &[
            CANARY_BACKUP,
            CANARY_ELECTRON,
            CANARY_IDE_INDEX,
            CANARY_GEMINI_CONFIG,
            "antigravity-backup",
        ],
    );
    // Not a candidate, not a watch target.
    let reg = registry();
    let listed: Vec<String> = reg
        .location_candidates(&env)
        .into_iter()
        .map(|(_, c)| {
            c.path
                .strip_prefix(&home)
                .unwrap_or(&c.path)
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(
        listed
            .iter()
            .all(|p| !p.contains("backup") && !p.contains(".config"))
    );
}

// ---------------------------------------------------------------------------------------------
// Aliases and custom locations
// ---------------------------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn a_base_that_links_to_another_is_read_once_and_custom_bases_use_their_folder_name() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    write_summaries(&app_base(&home), &[Row::new("a-1", "Synthetic app", 500.0)]);
    // The CLI base is a link to the app base: one physical store.
    std::os::unix::fs::symlink(app_base(&home), cli_base(&home)).unwrap();
    let snap = scan(&home);
    assert_eq!(ids(&snap), ["antigravity:default:a-1"]);
    assert_eq!(store_lines(&snap), [summaries_line(APP)]);

    // Custom bases outside the home: profile from the folder name, else `custom`.
    let elsewhere = dir.path().join("elsewhere");
    let custom = elsewhere.join("my-agy");
    let custom_cli = elsewhere.join("x").join("antigravity-cli");
    write_summaries(&custom, &[Row::new("cu-1", "Synthetic custom", 400.0)]);
    write_summaries(
        &custom_cli,
        &[Row::new("cc-1", "Synthetic custom cli", 400.0)],
    );
    let env = ScanEnv::isolated(&home)
        .with_custom(CustomLocation {
            adapter_id: "antigravity".to_string(),
            path: custom,
            role: Role::DataRoot,
        })
        .with_custom(CustomLocation {
            adapter_id: "antigravity".to_string(),
            path: custom_cli,
            role: Role::DataRoot,
        })
        // The same directory as the default: read once.
        .with_custom(CustomLocation {
            adapter_id: "antigravity".to_string(),
            path: app_base(&home),
            role: Role::DataRoot,
        });
    let snap = scan_env(&env);
    assert_eq!(
        ids(&snap),
        [
            "antigravity:cli:cc-1",
            "antigravity:custom:cu-1",
            "antigravity:default:a-1"
        ]
    );
    let custom_stores: Vec<&StoreReport> = stores(&snap)
        .iter()
        .filter(|s| s.origin == Origin::Custom)
        .collect();
    assert_eq!(custom_stores.len(), 2, "{custom_stores:?}");
    assert!(custom_stores.iter().all(|s| s.status.is_recognized()));
}

// ---------------------------------------------------------------------------------------------
// Admission (rejected entries are reported, not skipped)
// ---------------------------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn linked_brain_summaries_and_conversation_entries_are_reported_as_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    let outside = dir.path().join("outside");

    // brain/ is a link; the summaries database is a link; one conversation DB is a link.
    write_transcript(&outside, "linked-brain", &[step(1, 1, 1, 1, 100.0)]);
    write_summaries(
        &outside,
        &[Row::new(
            "s-linked",
            "CANARY_PORT_ANTIGRAVITY_LINKED_TITLE",
            100.0,
        )],
    );
    let base = cli_base(&home);
    fs::create_dir_all(&base).unwrap();
    std::os::unix::fs::symlink(outside.join("brain"), base.join("brain")).unwrap();
    std::os::unix::fs::symlink(
        outside.join("conversation_summaries.db"),
        base.join("conversation_summaries.db"),
    )
    .unwrap();
    // A valid session in the app base whose conversation DB is a link.
    let app = app_base(&home);
    write_summaries(&app, &[Row::new("keep", "Synthetic keep", 100.0)]);
    write_conversation_db(&outside, "real", &["linked-model"]);
    fs::create_dir_all(app.join("conversations")).unwrap();
    std::os::unix::fs::symlink(
        outside.join("conversations").join("real.db"),
        app.join("conversations").join("keep.db"),
    )
    .unwrap();

    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let (snap, channels) =
        collect_channels_with(&registry(), &ScanEnv::isolated(&home), NOW, &data);
    assert_eq!(
        ids(&snap),
        ["antigravity:default:keep"],
        "no session from a refused store"
    );
    assert_eq!(session(&snap, "antigravity:default:keep").model, None);
    let lines = store_lines(&snap);
    assert_eq!(
        lines,
        [
            summaries_line(APP),
            // The link is not a regular file in the listing, but its database is read by name
            // and refused: the store is unreadable, never silently empty.
            format!("{APP}/conversations | unreadable"),
            format!("{CLI}/conversation_summaries.db | rejected"),
            format!("{CLI}/brain | rejected"),
        ]
    );
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("conversation DB unreadable")),
        "{:?}",
        snap.warnings
    );
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("brain folder not read")),
        "{:?}",
        snap.warnings
    );
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("summaries DB unreadable")),
        "{:?}",
        snap.warnings
    );
    assert_absent(
        &channels.named(),
        &["CANARY_PORT_ANTIGRAVITY_LINKED_TITLE", "linked-model"],
    );
}

// ---------------------------------------------------------------------------------------------
// Liveness per base (Linux: foreign child processes named like the Antigravity processes)
// ---------------------------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod liveness {
    use super::*;
    use crate::antigravity_support::write_presence_lock;
    use convoylens_adapters::convoylens_core::model::Status;

    use crate::common::process::FakeProcess;

    /// `true` if a process that the app base's fallback would accept already runs on this machine.
    fn ambient_antigravity_process() -> bool {
        convoylens_adapters::liveness::any_process_matching(|comm| {
            let lower = comm.to_ascii_lowercase();
            lower.contains("language_server") || lower.contains("antigravity")
        })
    }

    /// A home with a running, fresh session `a-run` in the app base and `c-run` in the CLI base,
    /// both with a presence lock. Returns the lock paths `(app, cli)`.
    fn running_pair(home: &Path) -> (PathBuf, PathBuf) {
        let (app, cli) = (app_base(home), cli_base(home));
        write_summaries(
            &app,
            &[Row::new("a-run", "Synthetic app run", 20.0).running()],
        );
        write_summaries(
            &cli,
            &[Row::new("c-run", "Synthetic cli run", 20.0).running()],
        );
        (
            write_presence_lock(&app, "a-run"),
            write_presence_lock(&cli, "c-run"),
        )
    }

    #[test]
    fn an_agy_process_holding_a_cli_file_makes_only_the_cli_session_live() {
        let _serial = crate::common::process::serial();
        let ambient = ambient_antigravity_process();
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(&dir);
        let (_, cli_lock) = running_pair(&home);
        let _agy = FakeProcess::spawn(&dir.path().join("bin"), "agy", Some(&cli_lock));
        let snap = scan(&home);
        let cli = session(&snap, "antigravity:cli:c-run");
        assert_eq!(cli.live, Some(true), "{}", cli.evidence);
        assert_eq!(cli.status, Status::Active);
        assert!(cli.evidence.contains("agy"), "{}", cli.evidence);
        let app = session(&snap, "antigravity:default:a-run");
        if ambient {
            eprintln!("skipped one assertion: an Antigravity process runs on this machine");
        } else {
            // `agy` is not an app process name and holds nothing under the app base.
            assert_ne!(app.live, Some(true), "{}", app.evidence);
            assert_ne!(app.status, Status::Active);
        }
    }

    #[test]
    fn an_agy_process_holding_an_app_file_does_not_make_the_app_session_live() {
        let _serial = crate::common::process::serial();
        let ambient = ambient_antigravity_process();
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(&dir);
        let (app_lock, _) = running_pair(&home);
        let _agy = FakeProcess::spawn(&dir.path().join("bin"), "agy", Some(&app_lock));
        let snap = scan(&home);
        if ambient {
            eprintln!("skipped: an Antigravity process runs on this machine");
            return;
        }
        // The CLI-only process name is not accepted as a holder of app files.
        let app = session(&snap, "antigravity:default:a-run");
        assert_ne!(app.live, Some(true), "{}", app.evidence);
    }

    #[test]
    fn the_app_process_fallback_never_applies_to_the_cli_base() {
        let _serial = crate::common::process::serial();
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(&dir);
        let (app_lock, _) = running_pair(&home);
        // A `language_server` process holds the app lock: the app session is live through its
        // holder; the CLI session has no holder under its own base and no fallback.
        let _server =
            FakeProcess::spawn(&dir.path().join("bin"), "language_server", Some(&app_lock));
        let snap = scan(&home);
        let app = session(&snap, "antigravity:default:a-run");
        assert_eq!(app.live, Some(true), "{}", app.evidence);
        assert_eq!(app.status, Status::Active);
        let cli = session(&snap, "antigravity:cli:c-run");
        assert_ne!(cli.live, Some(true), "{}", cli.evidence);
        assert_ne!(cli.status, Status::Active, "{}", cli.evidence);
    }
}

// ---------------------------------------------------------------------------------------------
// WAL probe (CLI databases are WAL-mode)
// ---------------------------------------------------------------------------------------------

#[test]
fn cli_summaries_wal_probe_reads_committed_frames_or_refuses_without_touching_the_directory() {
    const MUTATION: &str = "DELETE FROM conversation_summaries WHERE conversation_id = 'c-gone'";
    let build = |home: &Path| {
        write_summaries(
            &cli_base(home),
            &[
                Row::new("c-keep", "Synthetic keep", 600.0),
                Row::new("c-gone", "Synthetic gone", 500.0),
            ],
        );
        pin_mtimes(home, NOW);
    };
    let base = tempfile::tempdir().unwrap();
    let pristine = base.path().join("pristine");
    build(&pristine);
    let baseline = sessions_json(&scan(&pristine), &pristine);

    let exp_dir = tempfile::tempdir().unwrap();
    let exp_home = exp_dir.path().join("home");
    build(&exp_home);
    apply_checkpointed(
        &cli_base(&exp_home).join("conversation_summaries.db"),
        MUTATION,
    );
    pin_mtimes(&exp_home, NOW);
    let exp_snap = scan(&exp_home);
    let expectation = sessions_json(&exp_snap, &exp_home);
    assert_ne!(
        expectation, baseline,
        "positive control: the mutation matters"
    );

    for state in WAL_STATES {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().join("home");
        build(&home);
        set_wal_state(
            &cli_base(&home).join("conversation_summaries.db"),
            state,
            MUTATION,
        );
        pin_mtimes(&home, NOW);
        let before = dir_inventory(&cli_base(&home));
        let snap = scan(&home);
        assert_eq!(
            dir_inventory(&cli_base(&home)),
            before,
            "{state:?}: directory inventory changed"
        );
        match state {
            WalState::NoSidecars | WalState::ActiveWal => {
                assert_eq!(sessions_json(&snap, &home), expectation, "{state:?}");
                assert_eq!(snap.warnings, exp_snap.warnings, "{state:?}");
                assert_eq!(store_lines(&snap), store_lines(&exp_snap), "{state:?}");
            }
            WalState::MissingShm => {
                assert!(
                    snap.warnings
                        .iter()
                        .any(|w| w.contains("summaries DB unreadable")),
                    "{:?}",
                    snap.warnings
                );
                assert!(snap.sessions.is_empty(), "stale main file must not be read");
                assert_eq!(
                    store_lines(&snap),
                    [format!("{CLI}/conversation_summaries.db | unreadable")]
                );
            }
        }
    }
}

#[test]
fn cli_conversation_db_wal_probe_reads_committed_frames_or_refuses_without_touching_the_directory()
{
    const MUTATION: &str = "DELETE FROM gen_metadata WHERE idx = 2";
    let db_of = |home: &Path| cli_base(home).join("conversations").join("cc.db");
    let build = |home: &Path| {
        write_summaries(
            &cli_base(home),
            &[Row::new("cc", "Synthetic cli conv", 600.0)],
        );
        write_conversation_db(&cli_base(home), "cc", &["model-one", "model-two"]);
        pin_mtimes(home, NOW);
    };
    let base = tempfile::tempdir().unwrap();
    let pristine = base.path().join("pristine");
    build(&pristine);
    let pristine_snap = scan(&pristine);
    assert_eq!(
        session(&pristine_snap, "antigravity:cli:cc")
            .model
            .as_deref(),
        Some("model-two")
    );
    let baseline = sessions_json(&pristine_snap, &pristine);

    let exp_dir = tempfile::tempdir().unwrap();
    let exp_home = exp_dir.path().join("home");
    build(&exp_home);
    apply_checkpointed(&db_of(&exp_home), MUTATION);
    pin_mtimes(&exp_home, NOW);
    let exp_snap = scan(&exp_home);
    assert_eq!(
        session(&exp_snap, "antigravity:cli:cc").model.as_deref(),
        Some("model-one")
    );
    let expectation = sessions_json(&exp_snap, &exp_home);
    assert_ne!(
        expectation, baseline,
        "positive control: the mutation matters"
    );

    for state in WAL_STATES {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().join("home");
        build(&home);
        set_wal_state(&db_of(&home), state, MUTATION);
        pin_mtimes(&home, NOW);
        let dir = cli_base(&home).join("conversations");
        let before = dir_inventory(&dir);
        let snap = scan(&home);
        assert_eq!(
            dir_inventory(&dir),
            before,
            "{state:?}: directory inventory changed"
        );
        match state {
            WalState::NoSidecars | WalState::ActiveWal => {
                assert_eq!(sessions_json(&snap, &home), expectation, "{state:?}");
                assert_eq!(snap.warnings, exp_snap.warnings, "{state:?}");
                assert_eq!(store_lines(&snap), store_lines(&exp_snap), "{state:?}");
            }
            WalState::MissingShm => {
                assert!(
                    snap.warnings
                        .iter()
                        .any(|w| w.contains("conversation DB unreadable")),
                    "{:?}",
                    snap.warnings
                );
                let s = session(&snap, "antigravity:cli:cc");
                assert_eq!(s.model, None, "stale main file must not be read");
                assert_eq!(
                    store_lines(&snap),
                    [
                        summaries_line(CLI),
                        format!("{CLI}/conversations | unreadable")
                    ]
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Cold/warm agreement, watch targets, canaries
// ---------------------------------------------------------------------------------------------

/// Three bases including the layouts without recognizable content.
fn mixed_home(home: &Path) {
    let (app, cli, ide) = (app_base(home), cli_base(home), ide_base(home));
    write_summaries(&app, &[Row::new("m-1", "Synthetic mixed one", 900.0)]);
    write_transcript(&app, "m-1", &[step(1, 100, 400, 20, 600.0)]);
    write_conversation_db(&app, "m-1", &["m-model"]);
    fs::create_dir_all(app.join("conversations")).unwrap();
    fs::write(
        app.join("conversations").join("legacy.pb"),
        CANARY_LEGACY_PB,
    )
    .unwrap();
    write_conversation_db(&cli, "only-db", &["unused"]);
    write_artifact_only_brain(&ide, "art-1");
    let logs = ide.join("brain/odd-1/.system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("transcript.jsonl"), "{}\n{\"unrelated\": 1}\n").unwrap();
}

#[test]
fn cold_and_warm_runs_agree_on_sessions_and_store_status() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    mixed_home(&home);
    pin_mtimes(&home, NOW);
    let env = ScanEnv::isolated(&home);
    let cache_path = dir.path().join("cache.db");

    let cold = {
        let cache = MetadataCache::open(Some(&cache_path));
        let snap = registry().collect_snapshot_with_env(&env, Some(NOW), Some(&cache));
        drop(cache);
        snap
    };
    assert!(
        cache_row_count(&cache_path) > 0,
        "the transcripts are persisted"
    );
    let cache = MetadataCache::open(Some(&cache_path));
    let warm = registry().collect_snapshot_with_env(&env, Some(NOW), Some(&cache));
    assert_eq!(
        store_lines(&cold),
        [
            summaries_line(APP),
            brain_line(APP),
            format!(
                "{APP}/conversations | recognized: {CONVS_FORMAT} | legacy .pb conversations not supported"
            ),
            format!(
                "{CLI}/conversations | empty: {CONVS_FORMAT} | conversation DBs present, not supported"
            ),
            // No recognized transcript next to an artifact-only folder: unknown format without
            // sessions (before: `RecognizedEmpty` with `art-1` and `odd-1`).
            format!("{IDE}/brain | unknown format"),
        ]
    );
    assert_eq!(store_lines(&warm), store_lines(&cold));
    assert_eq!(
        serde_json::to_string(&warm.sessions).unwrap(),
        serde_json::to_string(&cold.sessions).unwrap()
    );
    assert_eq!(warm.warnings, cold.warnings);
    assert_eq!(ids(&cold), ["antigravity:default:m-1"], "{:?}", ids(&cold));
}

#[test]
fn watch_targets_cover_brain_presence_and_conversations_of_every_base() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    for base in [app_base(&home), cli_base(&home), ide_base(&home)] {
        for sub in ["brain", "presence", "conversations"] {
            fs::create_dir_all(base.join(sub)).unwrap();
        }
    }
    let env = ScanEnv::isolated(&home);
    let reg = AdapterRegistry::all();
    let roots = reg.watch_roots(&env);
    let non_recursive = reg.watch_dirs_non_recursive(&env);
    for base in [app_base(&home), cli_base(&home), ide_base(&home)] {
        for sub in ["brain", "presence", "conversations"] {
            assert!(
                roots.contains(&base.join(sub)),
                "{sub} of {base:?}: {roots:?}"
            );
        }
        assert!(non_recursive.contains(&base), "{base:?}: {non_recursive:?}");
        assert!(
            !roots.contains(&base),
            "a base itself is not watched recursively"
        );
    }
}

#[test]
fn canaries_in_forbidden_stores_never_reach_any_channel() {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(&dir);
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let (app, cli, ide) = (app_base(&home), cli_base(&home), ide_base(&home));

    write_summaries(&app, &[Row::new("k-app", "Synthetic canary app", 900.0)]);
    write_transcript(&app, "k-app", &[step(1, 100, 400, 20, 600.0)]);
    write_conversation_db(&app, "k-app", &["k-model"]);
    write_artifact_only_brain(&app, "k-art");
    fs::create_dir_all(app.join("conversations")).unwrap();
    fs::write(
        app.join("conversations").join("legacy.pb"),
        CANARY_LEGACY_PB,
    )
    .unwrap();
    write_summaries(
        &cli,
        &[
            Row::new("k-cli", "Synthetic canary cli", 800.0),
            Row::new("k-app", "Synthetic canary copy", 700.0).app_data_dir(CANARY_APP_DATA_DIR),
        ],
    );
    write_transcript(&cli, "k-cli", &[step(1, 10, 40, 2, 500.0)]);
    write_conversation_db(&cli, "k-cli", &["k-cli-model"]);
    write_summaries(&ide, &[Row::new("k-ide", "Synthetic canary ide", 600.0)]);
    for (base, id) in [(&app, "k-app"), (&cli, "k-cli"), (&ide, "k-ide")] {
        write_forbidden_files(base, id);
    }

    let (snap, channels) = collect_channels_with(
        &AdapterRegistry::all(),
        &ScanEnv::isolated(&home),
        NOW,
        &data,
    );
    // Positive controls: every store was read (titles, tokens, models), so a missing canary is
    // not an empty scan.
    let mut got = ids(&snap);
    got.retain(|id| id.starts_with("antigravity:"));
    assert_eq!(
        got,
        [
            "antigravity:cli:k-cli",
            "antigravity:default:k-app",
            "antigravity:default:k-art",
            "antigravity:ide:k-ide",
        ]
    );
    let k_app = session(&snap, "antigravity:default:k-app");
    assert_eq!(k_app.model.as_deref(), Some("k-model"));
    assert_eq!(k_app.input_tokens, Some(500));
    assert_eq!(
        session(&snap, "antigravity:cli:k-cli").input_tokens,
        Some(50)
    );
    assert!(channels.snapshot.contains("Synthetic canary app"));

    let needles = [
        CANARY_PREFIX,
        CANARY_HISTORY,
        CANARY_OAUTH,
        CANARY_PLUGIN_TOKEN,
        CANARY_ANNOTATION,
        CANARY_LEGACY_PB,
    ];
    assert_absent(&channels.named(), &needles);
}
