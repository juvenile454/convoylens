//! OpenCode 2.x: per-OS candidates, `XDG_DATA_HOME`/`OPENCODE_DB`, v1/v2 decision
//! matrix, store status, closed JSON path projection, accounting.
//!
//! All fixtures are SYNTHETIC: every row is
//! invented. Canaries start with [`CANARY_PREFIX`].

mod common;

use common::kit::{
    WAL_STATES, WalState, apply_checkpointed, assert_absent, collect_channels, dir_inventory,
    sessions_json, set_wal_state,
};
use common::layout;
use convoylens_adapters::common::Adapter;
use convoylens_adapters::locations::{
    CustomLocation, EnvValueIssue, HostOs, LocationCandidate, Origin, Role, ScanEnv,
};
use convoylens_adapters::opencode::OpenCodeAdapter;
use convoylens_adapters::{AdapterRegistry, MetadataCache};
use convoylens_core::model::{AdapterDiscovery, CollectionSnapshot, Relation, Session};
use convoylens_core::sources::{PathRef, StoreReport, StoreStatus};
use rusqlite::{Connection, params};
use serde_json::json;
use std::path::{Path, PathBuf};

const NOW: f64 = 1_796_918_400.0;

const CANARY_PREFIX: &str = "CANARY_PORT_OPENCODE_";
const CANARY_PART: &str = "CANARY_PORT_OPENCODE_SESSION_PART_DATA_01";
const CANARY_MSG_CONTENT: &str = "CANARY_PORT_OPENCODE_SESSION_MESSAGE_CONTENT_02";
const CANARY_USER_MSG: &str = "CANARY_PORT_OPENCODE_USER_MESSAGE_03";
const CANARY_SUMMARY_DIFFS: &str = "CANARY_PORT_OPENCODE_SUMMARY_DIFFS_04";
const CANARY_METADATA: &str = "CANARY_PORT_OPENCODE_METADATA_05";
const CANARY_PERMISSION: &str = "CANARY_PORT_OPENCODE_PERMISSION_06";
const CANARY_SHARE_URL: &str = "CANARY_PORT_OPENCODE_SHARE_URL_07";
const CANARY_ACCESS_TOKEN: &str = "CANARY_PORT_OPENCODE_ACCOUNT_ACCESS_TOKEN_08";
const CANARY_CREDENTIAL: &str = "CANARY_PORT_OPENCODE_CREDENTIAL_09";
const CANARY_ENV_SECRET: &str = "CANARY_PORT_OPENCODE_ENV_SECRET_10";
const CANARY_KV: &str = "CANARY_PORT_OPENCODE_KV_11";
const CANARY_AUTH_JSON: &str = "CANARY_PORT_OPENCODE_AUTH_JSON_12";
const CANARY_REVERT: &str = "CANARY_PORT_OPENCODE_REVERT_13";
const CANARY_FORK: &str = "CANARY_PORT_OPENCODE_FORK_BOUNDARY_14";
const CANARY_SLUG: &str = "CANARY_PORT_OPENCODE_SLUG_15";
const CANARY_PATH: &str = "CANARY_PORT_OPENCODE_SESSION_PATH_16";
const CANARY_INBOX: &str = "CANARY_PORT_OPENCODE_INBOX_17";
const CANARY_ASSET: &str = "CANARY_PORT_OPENCODE_ASSET_18";
const CANARY_VARIANT: &str = "CANARY_PORT_OPENCODE_MODEL_VARIANT_19";
const CANARY_V1_PART: &str = "CANARY_PORT_OPENCODE_V1_PART_20";
const CANARY_V1_MSG_EXTRA: &str = "CANARY_PORT_OPENCODE_V1_MESSAGE_EXTRA_21";
const CANARY_EVENT: &str = "CANARY_PORT_OPENCODE_EVENT_22";
const CANARY_TODO: &str = "CANARY_PORT_OPENCODE_TODO_23";
const CANARY_SYSTEM_MSG: &str = "CANARY_PORT_OPENCODE_SYSTEM_MESSAGE_24";
const CANARY_ENV_VALUE: &str = "CANARY_PORT_OPENCODE_ENV_VALUE_25";

const FORMAT_V1: &str = "OpenCode SQLite v1 (session table)";
const FORMAT_V2: &str = "OpenCode SQLite v2 (session_v2 table)";
const FORMAT_V1_V2: &str = "OpenCode SQLite v1+v2 (migration in progress)";
const FORMAT_NO_TABLES: &str = "OpenCode SQLite (no tables yet)";
const FORMAT_JSON: &str = "OpenCode JSON storage (legacy)";

fn ms(age: f64) -> i64 {
    ((NOW - age) * 1000.0) as i64
}

// ------------------------------------------------------------------------------------------
// SYNTHETIC fixtures
// ------------------------------------------------------------------------------------------

/// SYNTHETIC v2 schema (full `session_v2`) plus the content and
/// credential tables that must never be read.
const V2_SCHEMA: &str = "
CREATE TABLE project (id text PRIMARY KEY, worktree text NOT NULL, vcs text, name text,
  time_created integer NOT NULL, time_updated integer NOT NULL, sandboxes text NOT NULL);
CREATE TABLE session_v2 (
  id text PRIMARY KEY, project_id text NOT NULL, workspace_id text, parent_id text,
  fork_session_id text, fork_boundary text, slug text NOT NULL, directory text NOT NULL,
  path text, title text, version text NOT NULL, share_url text,
  summary_additions integer, summary_deletions integer, summary_files integer,
  summary_diffs text, metadata text,
  cost real DEFAULT 0 NOT NULL,
  tokens_input integer DEFAULT 0 NOT NULL, tokens_output integer DEFAULT 0 NOT NULL,
  tokens_reasoning integer DEFAULT 0 NOT NULL, tokens_cache_read integer DEFAULT 0 NOT NULL,
  tokens_cache_write integer DEFAULT 0 NOT NULL,
  revert text, permission text, agent text, model text,
  time_created integer NOT NULL, time_updated integer NOT NULL,
  time_busy integer, time_idle integer, time_viewed integer, idle_outcome text,
  time_compacting integer, time_archived integer, time_suspended integer,
  resume_attempts integer DEFAULT 0 NOT NULL);
CREATE TABLE session_message (id text PRIMARY KEY, session_id text NOT NULL, type text NOT NULL,
  seq integer NOT NULL, time_created integer NOT NULL, time_updated integer NOT NULL,
  data text NOT NULL);
CREATE TABLE session_part (message_id text NOT NULL, session_id text NOT NULL,
  ordinal integer NOT NULL, type text NOT NULL, call_id text, time_created integer NOT NULL,
  time_updated integer NOT NULL, data text NOT NULL, PRIMARY KEY(message_id, ordinal));
CREATE TABLE session_inbox (id text PRIMARY KEY, session_id text, payload text);
CREATE TABLE session_asset (id text PRIMARY KEY, session_id text, name text, path text, text text);
CREATE TABLE account (id text PRIMARY KEY, email text, access_token text);
CREATE TABLE credential (id text PRIMARY KEY, value text);
CREATE TABLE env_secret (id text PRIMARY KEY, value text);
CREATE TABLE kv (key text PRIMARY KEY, value text);
CREATE TABLE event (id text PRIMARY KEY, data text);
";

/// SYNTHETIC v1 schema (incl. the later `ALTER TABLE` columns) with `message`, `part`, `todo`.
const V1_SCHEMA: &str = "
CREATE TABLE session (id text PRIMARY KEY, project_id text NOT NULL, parent_id text,
  slug text NOT NULL, directory text NOT NULL, title text NOT NULL, version text NOT NULL,
  share_url text, summary_additions integer, summary_deletions integer, summary_files integer,
  summary_diffs text, revert text, permission text, time_created integer NOT NULL,
  time_updated integer NOT NULL, time_compacting integer, time_archived integer,
  workspace_id text, path text, agent text, model text, cost real DEFAULT 0 NOT NULL,
  tokens_input integer DEFAULT 0 NOT NULL, tokens_output integer DEFAULT 0 NOT NULL,
  tokens_reasoning integer DEFAULT 0 NOT NULL, tokens_cache_read integer DEFAULT 0 NOT NULL,
  tokens_cache_write integer DEFAULT 0 NOT NULL, metadata text);
CREATE TABLE message (id text PRIMARY KEY, session_id text NOT NULL,
  time_created integer NOT NULL, time_updated integer NOT NULL, data text NOT NULL);
CREATE TABLE part (id text PRIMARY KEY, message_id text NOT NULL, session_id text NOT NULL,
  time_created integer NOT NULL, time_updated integer NOT NULL, data text NOT NULL);
CREATE TABLE todo (session_id text, content text);
";

fn open_new(db: &Path) -> Connection {
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    Connection::open(db).unwrap()
}

/// A v2 database with the full schema and canaries in every forbidden table.
fn v2_db(db: &Path) -> Connection {
    let conn = open_new(db);
    conn.execute_batch(V2_SCHEMA).unwrap();
    conn.execute_batch(&format!(
        "INSERT INTO project VALUES ('p1', '/synthetic/oc', 'git', 'oc', 1, 1, '[]');
         INSERT INTO session_part VALUES ('m-x', 'ses-x', 0, 'text', NULL, 1, 1, '{{\"text\":\"{CANARY_PART}\"}}');
         INSERT INTO session_inbox VALUES ('i1', 'ses-x', '{CANARY_INBOX}');
         INSERT INTO session_asset VALUES ('a1', 'ses-x', 'n', '/x', '{CANARY_ASSET}');
         INSERT INTO account VALUES ('acc', 'synthetic@example.invalid', '{CANARY_ACCESS_TOKEN}');
         INSERT INTO credential VALUES ('c1', '{CANARY_CREDENTIAL}');
         INSERT INTO env_secret VALUES ('e1', '{CANARY_ENV_SECRET}');
         INSERT INTO kv VALUES ('migration.v1-v2', '{CANARY_KV}');
         INSERT INTO event VALUES ('ev1', '{CANARY_EVENT}');"
    ))
    .unwrap();
    conn
}

/// One SYNTHETIC `session_v2` row. `tokens` = input, output, reasoning, cache read, cache write.
struct V2Session<'a> {
    id: &'a str,
    parent: Option<&'a str>,
    age: f64,
    tokens: [i64; 5],
    cost: f64,
    model: Option<serde_json::Value>,
}

impl<'a> V2Session<'a> {
    fn new(id: &'a str, age: f64) -> Self {
        Self {
            id,
            parent: None,
            age,
            tokens: [0; 5],
            cost: 0.0,
            model: Some(
                json!({"id": "claude-x", "providerID": "anthropic", "variant": CANARY_VARIANT}),
            ),
        }
    }
}

fn add_v2(conn: &Connection, s: &V2Session<'_>) {
    conn.execute(
        "INSERT INTO session_v2 (id, project_id, parent_id, fork_boundary, slug, directory, path,
           title, version, share_url, summary_additions, summary_deletions, summary_files,
           summary_diffs, metadata, cost, tokens_input, tokens_output, tokens_reasoning,
           tokens_cache_read, tokens_cache_write, revert, permission, agent, model,
           time_created, time_updated, time_busy, idle_outcome)
         VALUES (?1, 'p1', ?2, ?3, ?4, '/synthetic/oc', ?5, ?6, '2.5.1', ?7, 12, 3, 2, ?8, ?9,
           ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, 'build', ?18, ?19, ?20, ?20, 'done')",
        params![
            s.id,
            s.parent,
            CANARY_FORK,
            CANARY_SLUG,
            CANARY_PATH,
            format!("Synthetic v2 {}", s.id),
            CANARY_SHARE_URL,
            CANARY_SUMMARY_DIFFS,
            CANARY_METADATA,
            s.cost,
            s.tokens[0],
            s.tokens[1],
            s.tokens[2],
            s.tokens[3],
            s.tokens[4],
            CANARY_REVERT,
            CANARY_PERMISSION,
            s.model.as_ref().map(|m| m.to_string()),
            ms(s.age + 600.0),
            ms(s.age),
        ],
    )
    .unwrap();
}

fn add_msg(
    conn: &Connection,
    id: &str,
    sid: &str,
    kind: &str,
    seq: i64,
    age: f64,
    data: serde_json::Value,
) {
    conn.execute(
        "INSERT INTO session_message VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
        params![id, sid, kind, seq, ms(age), data.to_string()],
    )
    .unwrap();
}

/// An assistant `data` document: counters next to forbidden content.
fn assistant_data(
    tokens: [u64; 5],
    cost: f64,
    provider: &str,
    model: &str,
    age: f64,
) -> serde_json::Value {
    json!({
        "agent": "build",
        "model": {"id": model, "providerID": provider, "variant": CANARY_VARIANT},
        "content": [{"type": "text", "text": CANARY_MSG_CONTENT}],
        "cost": cost,
        "tokens": {"input": tokens[0], "output": tokens[1], "reasoning": tokens[2],
                   "cache": {"read": tokens[3], "write": tokens[4]}},
        "time": {"created": ms(age + 5.0), "completed": ms(age)}
    })
}

/// A v1 database with canaries in `part`, `todo` and the forbidden columns.
fn v1_db(db: &Path) -> Connection {
    let conn = open_new(db);
    conn.execute_batch(V1_SCHEMA).unwrap();
    conn.execute_batch(&format!(
        "INSERT INTO part VALUES ('pt1', 'm1', 'ses-x', 1, 1, '{{\"text\":\"{CANARY_V1_PART}\"}}');
         INSERT INTO todo VALUES ('ses-x', '{CANARY_TODO}');"
    ))
    .unwrap();
    conn
}

fn add_v1(conn: &Connection, id: &str, title: &str, age: f64) {
    conn.execute(
        "INSERT INTO session (id, project_id, slug, directory, title, version, share_url,
           summary_additions, summary_diffs, revert, permission, time_created, time_updated,
           path, model, tokens_input, metadata)
         VALUES (?1, 'p1', ?2, '/synthetic/oc-v1', ?3, '1.2.0', ?4, 7, ?5, ?6, ?7, ?8, ?9, ?10,
           ?11, 999, ?12)",
        params![
            id,
            CANARY_SLUG,
            title,
            CANARY_SHARE_URL,
            CANARY_SUMMARY_DIFFS,
            CANARY_REVERT,
            CANARY_PERMISSION,
            ms(age + 600.0),
            ms(age),
            CANARY_PATH,
            json!({"id": "m", "variant": CANARY_VARIANT}).to_string(),
            CANARY_METADATA,
        ],
    )
    .unwrap();
}

fn add_v1_msg(conn: &Connection, id: &str, sid: &str, age: f64, data: serde_json::Value) {
    conn.execute(
        "INSERT INTO message VALUES (?1, ?2, ?3, ?3, ?4)",
        params![id, sid, ms(age), data.to_string()],
    )
    .unwrap();
}

fn v1_assistant(input: u64, output: u64, cache_read: u64) -> serde_json::Value {
    json!({
        "role": "assistant", "providerID": "openai", "modelID": "gpt-v1", "cost": 0.07,
        "system": CANARY_V1_MSG_EXTRA,
        "path": {"cwd": CANARY_V1_MSG_EXTRA},
        "tokens": {"input": input, "output": output, "reasoning": 0, "cache": {"read": cache_read, "write": 0}}
    })
}

fn data_dir(home: &Path) -> PathBuf {
    home.join(".local").join("share").join("opencode")
}

// ------------------------------------------------------------------------------------------
// Scan helpers
// ------------------------------------------------------------------------------------------

fn oc_registry() -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(OpenCodeAdapter));
    registry
}

fn scan_env(env: &ScanEnv) -> CollectionSnapshot {
    oc_registry().collect_snapshot_with_env(env, Some(NOW), None)
}

fn scan(home: &Path) -> CollectionSnapshot {
    scan_env(&ScanEnv::isolated(home))
}

fn oc(snap: &CollectionSnapshot) -> &AdapterDiscovery {
    snap.adapters.iter().find(|a| a.id == "opencode").unwrap()
}

fn path_text(p: &PathRef) -> String {
    match p {
        PathRef::Home { rel } => rel.clone(),
        PathRef::External { path } => path.replace('\\', "/"),
    }
}

fn stores_named<'a>(snap: &'a CollectionSnapshot, file: &str) -> Vec<&'a StoreReport> {
    oc(snap)
        .stores
        .iter()
        .filter(|s| path_text(&s.path).ends_with(&format!("/{file}")) || path_text(&s.path) == file)
        .collect()
}

fn store<'a>(snap: &'a CollectionSnapshot, file: &str) -> &'a StoreReport {
    let found = stores_named(snap, file);
    assert_eq!(
        found.len(),
        1,
        "exactly one store report for {file}: {:?} / {:?}",
        oc(snap).stores,
        snap.warnings
    );
    found[0]
}

fn session<'a>(snap: &'a CollectionSnapshot, id: &str) -> &'a Session {
    let full = format!("opencode:default:{id}");
    snap.sessions
        .iter()
        .find(|s| s.id == full)
        .unwrap_or_else(|| panic!("missing {id}: {:?}", ids(snap)))
}

fn ids(snap: &CollectionSnapshot) -> Vec<&str> {
    let mut v: Vec<&str> = snap.sessions.iter().map(|s| s.id.as_str()).collect();
    v.sort();
    v
}

fn unknown_format_warnings(snap: &CollectionSnapshot) -> usize {
    snap.warnings
        .iter()
        .filter(|w| w.contains("format is not recognized"))
        .count()
}

fn recognized(format: &str) -> StoreStatus {
    StoreStatus::Recognized {
        format: format.to_string(),
    }
}

fn recognized_empty(format: &str) -> StoreStatus {
    StoreStatus::RecognizedEmpty {
        format: format.to_string(),
    }
}

fn approx(a: Option<f64>, b: f64) {
    let a = a.expect("value present");
    assert!((a - b).abs() < 1e-9, "{a} != {b}");
}

// ------------------------------------------------------------------------------------------
// Candidates (pure, explicit HostOs)
// ------------------------------------------------------------------------------------------

fn assert_candidates(os: HostOs) {
    let home = PathBuf::from("/home/oc-synthetic");
    let (xdg, db, custom_db) = match os {
        HostOs::Windows => (r"D:\xdg-synthetic", r"D:\oc\custom.db", r"D:\oc\custom2.db"),
        HostOs::Macos => (
            "/Volumes/xdg-synthetic",
            "/Volumes/oc/custom.db",
            "/Volumes/oc/custom2.db",
        ),
        HostOs::Linux => (
            "/srv/xdg-synthetic",
            "/srv/oc/custom.db",
            "/srv/oc/custom2.db",
        ),
    };
    let default = LocationCandidate::at_default(
        home.join(".local").join("share").join("opencode"),
        Role::DataRoot,
    );
    let plain = ScanEnv::isolated(&home).with_os(os);
    assert_eq!(
        OpenCodeAdapter.location_candidates(&plain),
        vec![default.clone()],
        "{os:?}: ~/.local/share/opencode on every OS, no Library/AppData location"
    );

    let env = plain
        .clone()
        .with_var("XDG_DATA_HOME", xdg)
        .with_var("OPENCODE_DB", db)
        .with_custom(CustomLocation {
            adapter_id: "opencode".into(),
            path: PathBuf::from(xdg).join("custom-root"),
            role: Role::DataRoot,
        })
        .with_custom(CustomLocation {
            adapter_id: "opencode".into(),
            path: PathBuf::from(custom_db),
            role: Role::SqliteFile,
        })
        .with_custom(CustomLocation {
            adapter_id: "opencode".into(),
            path: PathBuf::from(xdg).join("agent-root"),
            role: Role::AgentRoot,
        });
    assert!(env.ignored_vars().is_empty(), "{os:?}");
    let expected = vec![
        default.clone(),
        LocationCandidate::new(
            PathBuf::from(xdg).join("opencode"),
            Origin::env("XDG_DATA_HOME"),
            Role::DataRoot,
        ),
        LocationCandidate::new(
            PathBuf::from(db),
            Origin::env("OPENCODE_DB"),
            Role::SqliteFile,
        ),
        LocationCandidate::new(
            PathBuf::from(xdg).join("custom-root"),
            Origin::Custom,
            Role::DataRoot,
        ),
        LocationCandidate::new(PathBuf::from(custom_db), Origin::Custom, Role::SqliteFile),
    ];
    let got = OpenCodeAdapter.location_candidates(&env);
    assert_eq!(got, expected, "{os:?}");
    for c in &got {
        let text = c.path.to_string_lossy();
        assert!(
            !text.contains("Library") && !text.contains("AppData"),
            "{os:?}: no platform-specific OpenCode location: {text}"
        );
    }

    // Invalid values: no candidate, reported by name only.
    let mut invalid: Vec<(&str, EnvValueIssue)> = vec![
        ("../x.db", EnvValueIssue::NotAbsolute),
        ("sub/x.db", EnvValueIssue::NotAbsolute),
        ("opencode-local.db", EnvValueIssue::NotAbsolute),
    ];
    match os {
        HostOs::Windows => invalid.extend([
            (r"C:x.db", EnvValueIssue::NotAbsolute),
            (
                r"\\srv-synthetic.invalid\share\x.db",
                EnvValueIssue::NetworkPath,
            ),
            ("/srv/x.db", EnvValueIssue::NotAbsolute),
        ]),
        _ => invalid.push(("/srv/a/../x.db", EnvValueIssue::NotNormalized)),
    }
    for (raw, issue) in invalid {
        let env = plain.clone().with_var("OPENCODE_DB", raw);
        assert_eq!(
            OpenCodeAdapter.location_candidates(&env),
            vec![default.clone()],
            "{os:?} {raw}"
        );
        assert_eq!(
            env.ignored_vars(),
            vec![("OPENCODE_DB", issue)],
            "{os:?} {raw}"
        );
    }
    let bad_xdg = plain.clone().with_var("XDG_DATA_HOME", "relative/xdg");
    assert_eq!(
        OpenCodeAdapter.location_candidates(&bad_xdg),
        vec![default.clone()]
    );
    assert_eq!(
        bad_xdg.ignored_vars(),
        vec![("XDG_DATA_HOME", EnvValueIssue::NotAbsolute)]
    );
    // `:memory:` is an in-memory database: no candidate, no warning.
    let memory = plain.with_var("OPENCODE_DB", ":memory:");
    assert_eq!(OpenCodeAdapter.location_candidates(&memory), vec![default]);
    assert!(memory.ignored_vars().is_empty());
}

#[test]
fn candidates_linux() {
    assert_candidates(HostOs::Linux);
}

#[test]
fn candidates_macos() {
    assert_candidates(HostOs::Macos);
}

#[test]
fn candidates_windows() {
    assert_candidates(HostOs::Windows);
}

/// Through the registry: an invalid `OPENCODE_DB` is a name-only warning, the value (with a
/// canary) appears nowhere, and the data directory is still scanned.
#[test]
fn invalid_opencode_db_is_reported_by_name_only_and_memory_is_silent() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let conn = v2_db(&data_dir(&home).join("opencode.db"));
    add_v2(&conn, &V2Session::new("ses-a", 100.0));
    drop(conn);
    let env = ScanEnv::isolated(&home).with_var("OPENCODE_DB", format!("{CANARY_ENV_VALUE}/x.db"));
    let snap = scan_env(&env);
    assert_eq!(
        snap.warnings,
        vec!["Environment variable OPENCODE_DB ignored: not an absolute path".to_string()]
    );
    assert!(
        !serde_json::to_string(&snap)
            .unwrap()
            .contains(CANARY_ENV_VALUE)
    );
    assert_eq!(ids(&snap), vec!["opencode:default:ses-a"]);

    let memory = scan_env(&ScanEnv::isolated(&home).with_var("OPENCODE_DB", ":memory:"));
    assert!(memory.warnings.is_empty(), "{:?}", memory.warnings);
    assert_eq!(ids(&memory), vec!["opencode:default:ses-a"]);
}

// ------------------------------------------------------------------------------------------
// Decision matrix
// ------------------------------------------------------------------------------------------

#[test]
fn matrix_v1_and_v2_in_one_database_prefers_v2_per_id() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let db = data_dir(&home).join("opencode.db");
    let conn = v2_db(&db);
    conn.execute_batch(V1_SCHEMA).unwrap();
    // Migrated session: v1 row left intact, copied to session_v2 with the same ID.
    add_v1(&conn, "ses-both", "Synthetic v1 copy", 50.0);
    add_v1_msg(&conn, "m-both", "ses-both", 60.0, v1_assistant(10, 1, 0));
    let mut both = V2Session::new("ses-both", 200.0);
    both.tokens = [100, 10, 0, 0, 0];
    add_v2(&conn, &both);
    // Not migrated yet: only in v1.
    add_v1(&conn, "ses-v1only", "Synthetic v1 only", 300.0);
    add_v1_msg(
        &conn,
        "m-v1",
        "ses-v1only",
        310.0,
        v1_assistant(800, 200, 400),
    );
    add_v2(&conn, &V2Session::new("ses-v2only", 100.0));
    drop(conn);

    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(
        ids(&snap),
        vec![
            "opencode:default:ses-both",
            "opencode:default:ses-v1only",
            "opencode:default:ses-v2only"
        ]
    );
    assert_eq!(store(&snap, "opencode.db").status, recognized(FORMAT_V1_V2));
    let b = session(&snap, "ses-both");
    assert_eq!(b.title.as_deref(), Some("Synthetic v2 ses-both"), "v2 wins");
    assert_eq!(
        b.input_tokens,
        Some(100),
        "v2 columns, never v1 + v2 summed"
    );
    let v1 = session(&snap, "ses-v1only");
    assert_eq!(
        v1.input_tokens,
        Some(1_200),
        "v1 reader unchanged: 800 + 400 cache"
    );
    assert_eq!(v1.output_tokens, Some(200));
    assert_eq!(v1.model.as_deref(), Some("openai/gpt-v1"));
    assert!(v1.path.ends_with("opencode.db"));
}

#[test]
fn matrix_v2_only_and_v2_empty() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let conn = v2_db(&data_dir(&home).join("opencode.db"));
    add_v2(&conn, &V2Session::new("ses-a", 100.0));
    drop(conn);
    // Empty v2 database (fresh install) in a channel store.
    drop(v2_db(&data_dir(&home).join("opencode-beta1.db")));
    // Empty v2 and empty v1 tables: still empty.
    let conn = v2_db(&data_dir(&home).join("opencode-dev2.db"));
    conn.execute_batch(V1_SCHEMA).unwrap();
    drop(conn);

    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(store(&snap, "opencode.db").status, recognized(FORMAT_V2));
    assert_eq!(
        store(&snap, "opencode-beta1.db").status,
        recognized_empty(FORMAT_V2)
    );
    assert_eq!(
        store(&snap, "opencode-dev2.db").status,
        recognized_empty(FORMAT_V1_V2)
    );
    assert!(oc(&snap).detected);
    assert_eq!(ids(&snap), vec!["opencode:default:ses-a"]);
}

#[test]
fn matrix_only_v1_is_read_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let conn = v1_db(&data_dir(&home).join("opencode.db"));
    add_v1(&conn, "ses-v1", "Synthetic v1", 100.0);
    add_v1_msg(&conn, "m1", "ses-v1", 110.0, v1_assistant(800, 200, 400));
    // Messages the former typed reader rejected stay skipped (wrong types).
    add_v1_msg(
        &conn,
        "m2",
        "ses-v1",
        105.0,
        json!({"role": "assistant", "tokens": {"input": -5}}),
    );
    add_v1_msg(&conn, "m3", "ses-v1", 104.0, json!({"role": 7}));
    add_v1_msg(&conn, "m4", "ses-v1", 103.0, json!(["not", "an", "object"]));
    conn.execute(
        "INSERT INTO message VALUES ('m5', 'ses-v1', 1, 1, '{ not json')",
        [],
    )
    .unwrap();
    drop(conn);

    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(store(&snap, "opencode.db").status, recognized(FORMAT_V1));
    let s = session(&snap, "ses-v1");
    assert_eq!(
        s.message_count,
        Some(1),
        "invalid messages are skipped like before"
    );
    assert_eq!(s.input_tokens, Some(1_200));
    assert_eq!(s.cache_read_tokens, Some(400));
    approx(s.cost_usd, 0.07);
    assert_eq!(s.title.as_deref(), Some("Synthetic v1"));
}

#[test]
fn matrix_incomplete_v2_falls_back_to_v1_with_note_and_one_warning() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let conn = v1_db(&data_dir(&home).join("opencode.db"));
    add_v1(&conn, "ses-v1", "Synthetic v1", 100.0);
    conn.execute_batch("CREATE TABLE session_v2 (id text PRIMARY KEY, time_created integer);")
        .unwrap();
    drop(conn);

    let snap = scan(&home);
    let st = store(&snap, "opencode.db");
    assert_eq!(st.status, recognized(FORMAT_V1));
    assert_eq!(st.note.as_deref(), Some("v2 schema not recognized"));
    assert_eq!(unknown_format_warnings(&snap), 1, "{:?}", snap.warnings);
    assert_eq!(snap.warnings.len(), 1);
    assert_eq!(ids(&snap), vec!["opencode:default:ses-v1"]);
}

#[test]
fn matrix_incomplete_v2_without_v1_and_foreign_tables_are_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let root = data_dir(&home);
    open_new(&root.join("opencode.db"))
        .execute_batch(
            "CREATE TABLE session_v2 (id text PRIMARY KEY, time_created integer);
             INSERT INTO session_v2 VALUES ('ses-hidden', 1);",
        )
        .unwrap();
    open_new(&root.join("opencode-foreign.db"))
        .execute_batch(
            "CREATE TABLE project (id text PRIMARY KEY); INSERT INTO project VALUES ('p');",
        )
        .unwrap();
    // v1 table without `id`: no valid v1 either.
    open_new(&root.join("opencode-noid.db"))
        .execute_batch("CREATE TABLE session (title text); INSERT INTO session VALUES ('t');")
        .unwrap();

    let snap = scan(&home);
    for file in ["opencode.db", "opencode-foreign.db", "opencode-noid.db"] {
        assert!(
            matches!(store(&snap, file).status, StoreStatus::UnknownFormat { .. }),
            "{file}: {:?}",
            store(&snap, file)
        );
    }
    assert_eq!(unknown_format_warnings(&snap), 3, "{:?}", snap.warnings);
    assert!(
        snap.sessions.is_empty(),
        "an unknown format yields no sessions"
    );
    assert!(!oc(&snap).detected, "only unknown stores: not detected");
}

#[test]
fn matrix_no_tables_unreadable_and_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let root = data_dir(&home);
    // A SQLite file without tables (fresh database).
    open_new(&root.join("opencode.db"))
        .execute_batch("PRAGMA user_version = 1;")
        .unwrap();
    // Not a SQLite database.
    std::fs::write(
        root.join("opencode-broken.db"),
        b"SYNTHETIC not a database at all......",
    )
    .unwrap();
    // A directory with a database name.
    std::fs::create_dir_all(root.join("opencode-dir.db")).unwrap();
    // Ignored: sidecars, auth.json, other names.
    std::fs::write(root.join("opencode.db-journal"), b"").unwrap();
    std::fs::write(
        root.join("auth.json"),
        format!("{{\"k\":\"{CANARY_AUTH_JSON}\"}}"),
    )
    .unwrap();
    std::fs::write(root.join("other.db"), b"x").unwrap();

    let snap = scan(&home);
    assert_eq!(
        store(&snap, "opencode.db").status,
        recognized_empty(FORMAT_NO_TABLES)
    );
    match &store(&snap, "opencode-broken.db").status {
        StoreStatus::Unreadable { detail } => assert_eq!(detail, "not a SQLite database"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        store(&snap, "opencode-dir.db").status,
        StoreStatus::Rejected { .. }
    ));
    assert_eq!(oc(&snap).stores.len(), 3, "{:?}", oc(&snap).stores);
    for w in &snap.warnings {
        assert!(!w.contains("SELECT") && !w.contains("sqlite_master"), "{w}");
    }
    assert!(
        !serde_json::to_string(&snap)
            .unwrap()
            .contains(CANARY_AUTH_JSON)
    );
}

#[cfg(unix)]
#[test]
fn linked_databases_are_rejected_and_never_hide_the_real_file() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let root = data_dir(&home);
    let elsewhere = dir.path().join("elsewhere.db");
    let conn = v2_db(&elsewhere);
    add_v2(&conn, &V2Session::new("ses-elsewhere", 10.0));
    drop(conn);
    let conn = v2_db(&root.join("opencode-real.db"));
    add_v2(&conn, &V2Session::new("ses-real", 10.0));
    drop(conn);
    std::os::unix::fs::symlink(&elsewhere, root.join("opencode.db")).unwrap();
    std::os::unix::fs::symlink(
        root.join("opencode-real.db"),
        root.join("opencode-local.db"),
    )
    .unwrap();

    let snap = scan(&home);
    for file in ["opencode.db", "opencode-local.db"] {
        assert!(
            matches!(store(&snap, file).status, StoreStatus::Rejected { .. }),
            "{file}"
        );
    }
    assert_eq!(
        store(&snap, "opencode-real.db").status,
        recognized(FORMAT_V2)
    );
    assert_eq!(ids(&snap), vec!["opencode:default:ses-real"]);
}

// ------------------------------------------------------------------------------------------
// Channels, OPENCODE_DB, XDG_DATA_HOME, deduplication
// ------------------------------------------------------------------------------------------

#[test]
fn channel_databases_are_separate_stores_and_newer_format_wins() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let root = data_dir(&home);
    // Main database: v1 with a newer copy of `ses-same`.
    let conn = v1_db(&root.join("opencode.db"));
    add_v1(&conn, "ses-same", "Synthetic v1 newer", 10.0);
    add_v1(&conn, "ses-main", "Synthetic main", 20.0);
    drop(conn);
    // `opencode-next.db`: v2 with an older `ses-same` — the newer format wins.
    let conn = v2_db(&root.join("opencode-next.db"));
    add_v2(&conn, &V2Session::new("ses-same", 500.0));
    drop(conn);
    // Source-build channel database.
    let conn = v2_db(&root.join("opencode-local.db"));
    add_v2(&conn, &V2Session::new("ses-local", 30.0));
    drop(conn);

    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(oc(&snap).stores.len(), 3);
    assert_eq!(
        store(&snap, "opencode-local.db").status,
        recognized(FORMAT_V2)
    );
    assert_eq!(
        ids(&snap),
        vec![
            "opencode:default:ses-local",
            "opencode:default:ses-main",
            "opencode:default:ses-same"
        ]
    );
    let same = session(&snap, "ses-same");
    assert!(same.path.ends_with("opencode-next.db"), "{}", same.path);
    assert_eq!(same.title.as_deref(), Some("Synthetic v2 ses-same"));
    assert!(
        session(&snap, "ses-local")
            .path
            .ends_with("opencode-local.db")
    );
}

#[test]
fn opencode_db_naming_the_main_database_is_read_once_and_external_files_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let main = data_dir(&home).join("opencode.db");
    let conn = v2_db(&main);
    add_v2(&conn, &V2Session::new("ses-main", 10.0));
    drop(conn);

    let env = ScanEnv::isolated(&home).with_var("OPENCODE_DB", main.as_os_str());
    let snap = scan_env(&env);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_eq!(
        stores_named(&snap, "opencode.db").len(),
        1,
        "read exactly once"
    );
    assert_eq!(store(&snap, "opencode.db").origin, Origin::Default);

    // An external database named by OPENCODE_DB (absolute) is its own store.
    let ext = dir.path().join("ext").join("work.db");
    let conn = v2_db(&ext);
    add_v2(&conn, &V2Session::new("ses-ext", 10.0));
    drop(conn);
    let env = ScanEnv::isolated(&home).with_var("OPENCODE_DB", ext.as_os_str());
    let snap = scan_env(&env);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    let st = store(&snap, "work.db");
    assert_eq!(st.origin, Origin::env("OPENCODE_DB"));
    assert_eq!(st.status, recognized(FORMAT_V2));
    assert_eq!(
        ids(&snap),
        vec!["opencode:default:ses-ext", "opencode:default:ses-main"]
    );

    // A refused explicit file (wrong extension) is reported, never opened.
    let wrong = dir.path().join("ext").join("work.txt");
    std::fs::copy(&ext, &wrong).unwrap();
    let snap = scan_env(&ScanEnv::isolated(&home).with_var("OPENCODE_DB", wrong.as_os_str()));
    assert!(matches!(
        store(&snap, "work.txt").status,
        StoreStatus::Rejected { .. }
    ));
    assert_eq!(ids(&snap), vec!["opencode:default:ses-main"]);
}

#[test]
fn xdg_data_home_is_scanned_on_every_os_convention() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let xdg = dir.path().join("xdg");
    let conn = v2_db(&xdg.join("opencode").join("opencode.db"));
    add_v2(&conn, &V2Session::new("ses-xdg", 10.0));
    drop(conn);
    let env = ScanEnv::isolated(&home).with_var("XDG_DATA_HOME", xdg.as_os_str());
    let snap = scan_env(&env);
    assert_eq!(ids(&snap), vec!["opencode:default:ses-xdg"]);
    assert_eq!(
        store(&snap, "opencode.db").origin,
        Origin::env("XDG_DATA_HOME")
    );
}

// ------------------------------------------------------------------------------------------
// Accounting
// ------------------------------------------------------------------------------------------

fn accounting_home(home: &Path) {
    let conn = v2_db(&data_dir(home).join("opencode.db"));
    // Column source: no counters in session_message.
    let mut col = V2Session::new("ses-col", 100.0);
    col.tokens = [1_000, 300, 50, 4_000, 200];
    col.cost = 0.42;
    add_v2(&conn, &col);
    // Child of ses-col with its own usage: never added to the parent.
    let mut child = V2Session::new("ses-child", 90.0);
    child.parent = Some("ses-col");
    child.tokens = [10, 5, 0, 0, 0];
    add_v2(&conn, &child);
    // All counters 0 (upstream defaults).
    let mut zero = V2Session::new("ses-zero", 80.0);
    zero.model = None;
    add_v2(&conn, &zero);
    // Message source: counters in session_message; columns deliberately differ.
    let mut msg = V2Session::new("ses-msg", 50.0);
    msg.tokens = [1, 1, 1, 1, 1];
    msg.cost = 9.0;
    add_v2(&conn, &msg);
    add_msg(
        &conn,
        "u1",
        "ses-msg",
        "user",
        1,
        70.0,
        json!({"content": [{"type": "text", "text": CANARY_USER_MSG}]}),
    );
    add_msg(
        &conn,
        "a1",
        "ses-msg",
        "assistant",
        2,
        65.0,
        assistant_data([100, 40, 10, 500, 20], 0.25, "anthropic", "claude-x", 65.0),
    );
    add_msg(
        &conn,
        "a2",
        "ses-msg",
        "assistant",
        3,
        55.0,
        assistant_data([50, 20, 0, 0, 0], 0.05, "openai", "gpt-x", 55.0),
    );
    add_msg(
        &conn,
        "c1",
        "ses-msg",
        "compaction",
        4,
        52.0,
        assistant_data([0, 0, 0, 0, 0], 0.0, "openai", "gpt-x", 52.0),
    );
    // Other message types never count, even with counters.
    let mut system = assistant_data([99_999, 99_999, 0, 0, 0], 5.0, "x", "y", 51.0);
    system["content"] = json!(CANARY_SYSTEM_MSG);
    add_msg(&conn, "s1", "ses-msg", "system", 5, 51.0, system);
    add_msg(&conn, "bad", "ses-msg", "assistant", 6, 51.0, json!("x"));
    conn.execute(
        "INSERT INTO session_message VALUES ('bad2', 'ses-msg', 'assistant', 7, 1, 1, '{ not json')",
        [],
    )
    .unwrap();
    drop(conn);
}

#[test]
fn v2_accounting_column_source_zero_values_and_no_child_sums() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    accounting_home(&home);
    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);

    let col = session(&snap, "ses-col");
    assert_eq!(col.input_tokens, Some(5_200), "input = 1000 + 4000 + 200");
    assert_eq!(col.output_tokens, Some(350), "output = 300 + 50 reasoning");
    assert_eq!(col.reasoning_tokens, Some(50));
    assert_eq!(col.cache_read_tokens, Some(4_000));
    assert_eq!(col.cache_write_tokens, Some(200));
    approx(col.cost_usd, 0.42);
    assert_eq!(col.cost_kind.as_deref(), Some("recorded"));
    assert_eq!(serde_json::to_value(col.cost_scope).unwrap(), json!("own"));
    assert_eq!(
        col.usage_buckets, None,
        "column totals have no time buckets"
    );
    assert_eq!(col.context_tokens, None);
    assert_eq!(col.message_count, None);
    assert_eq!(col.model.as_deref(), Some("anthropic/claude-x"));
    assert_eq!(col.agent_type.as_deref(), Some("build"));
    let mu = col.model_usage.as_ref().unwrap();
    assert_eq!(mu.len(), 1);
    assert_eq!(mu[0].model, "anthropic/claude-x");
    assert_eq!(mu[0].input_tokens, Some(5_200));
    assert_eq!(mu[0].output_tokens, Some(350));
    assert_eq!(col.lines_added, Some(12));

    let child = session(&snap, "ses-child");
    assert_eq!(child.parent_id.as_deref(), Some("opencode:default:ses-col"));
    assert_eq!(child.relation, Some(Relation::Subagent));
    assert_eq!(child.input_tokens, Some(10));

    let zero = session(&snap, "ses-zero");
    for v in [
        zero.input_tokens,
        zero.output_tokens,
        zero.reasoning_tokens,
        zero.cache_read_tokens,
        zero.cache_write_tokens,
    ] {
        assert_eq!(v, None, "all-zero counters are missing values");
    }
    assert_eq!(zero.cost_usd, None, "cost 0 is a missing value");
    assert_eq!(zero.model_usage, None);
    assert_eq!(zero.model, None);

    for s in &snap.sessions {
        if let Some(input) = s.input_tokens {
            assert!(
                s.cache_read_tokens.unwrap_or(0) + s.cache_write_tokens.unwrap_or(0) <= input,
                "{}: cache <= input",
                s.id
            );
        }
        assert!(s.validate().is_empty(), "{}: {:?}", s.id, s.validate());
    }
}

#[test]
fn v2_accounting_message_source_sums_equal_buckets() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    accounting_home(&home);
    let snap = scan(&home);
    let s = session(&snap, "ses-msg");
    // a1: 100 + 500 + 20 = 620 in, 40 + 10 = 50 out; a2: 50 in, 20 out; c1: all zero.
    assert_eq!(s.input_tokens, Some(670));
    assert_eq!(s.output_tokens, Some(70));
    assert_eq!(s.reasoning_tokens, Some(10));
    assert_eq!(s.cache_read_tokens, Some(500));
    assert_eq!(s.cache_write_tokens, Some(20));
    approx(s.cost_usd, 0.30);
    assert_eq!(s.message_count, Some(3), "user + assistant messages");
    assert_eq!(s.api_call_count, Some(3), "assistant + compaction rows");
    assert_eq!(
        s.model.as_deref(),
        Some("anthropic/claude-x"),
        "session_v2.model"
    );
    assert!(s.mixed_model);
    let mu = s.model_usage.as_ref().unwrap();
    let models: Vec<&str> = mu.iter().map(|m| m.model.as_str()).collect();
    assert_eq!(models, vec!["anthropic/claude-x", "openai/gpt-x"]);
    let bucket_sum: u64 = s.usage_buckets.as_ref().unwrap().iter().map(|b| b.1).sum();
    assert_eq!(
        bucket_sum,
        s.input_tokens.unwrap() + s.output_tokens.unwrap(),
        "totals and buckets come from the same message rows"
    );
    let mu_in: u64 = mu.iter().filter_map(|m| m.input_tokens).sum();
    assert_eq!(mu_in, 670);
}

#[test]
fn minimal_v2_schema_with_required_columns_only() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    open_new(&data_dir(&home).join("opencode.db"))
        .execute(
            "CREATE TABLE session_v2 (id text PRIMARY KEY, time_created integer NOT NULL,
               time_updated integer NOT NULL)",
            [],
        )
        .unwrap();
    let conn = Connection::open(data_dir(&home).join("opencode.db")).unwrap();
    conn.execute(
        "INSERT INTO session_v2 VALUES ('ses-min', ?1, ?2)",
        params![ms(700.0), ms(100.0)],
    )
    .unwrap();
    // `session_message` without `data`: recognized database, session totals only.
    conn.execute_batch("CREATE TABLE session_message (id text, session_id text, type text);")
        .unwrap();
    drop(conn);
    let snap = scan(&home);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    let st = store(&snap, "opencode.db");
    assert_eq!(st.status, recognized(FORMAT_V2));
    assert_eq!(
        st.note.as_deref(),
        Some("session_message not recognized; session totals only")
    );
    let s = session(&snap, "ses-min");
    assert_eq!(s.input_tokens, None);
    assert_eq!(s.cost_usd, None);
    assert_eq!(s.title, None);
    assert!(
        (s.updated_at.unwrap() - (NOW - 100.0)).abs() < 1e-3,
        "epoch ms"
    );
}

// ------------------------------------------------------------------------------------------
// Store status cold/warm, detect, watch
// ------------------------------------------------------------------------------------------

fn mixed_home(home: &Path) {
    accounting_home(home);
    let root = data_dir(home);
    let conn = v1_db(&root.join("opencode-old.db"));
    add_v1(&conn, "ses-old", "Synthetic old", 4_000.0);
    add_v1_msg(&conn, "m-old", "ses-old", 4_010.0, v1_assistant(10, 2, 0));
    conn.execute_batch("CREATE TABLE session_v2 (id text);")
        .unwrap();
    drop(conn);
    open_new(&root.join("opencode-foreign.db"))
        .execute_batch("CREATE TABLE project (id text);")
        .unwrap();
    // Legacy JSON storage with forbidden part files and auth.json.
    let sess = root.join("storage").join("session").join("proj");
    std::fs::create_dir_all(&sess).unwrap();
    std::fs::write(
        sess.join("ses-json.json"),
        json!({"id": "ses-json", "title": "Synthetic JSON", "time": {"created": ms(9_000.0), "updated": ms(8_000.0)}}).to_string(),
    )
    .unwrap();
    std::fs::write(sess.join("broken.json"), "{ not json").unwrap();
    let part = root.join("storage").join("part").join("m1");
    std::fs::create_dir_all(&part).unwrap();
    std::fs::write(
        part.join("p.json"),
        format!("{{\"text\":\"{CANARY_PART}\"}}"),
    )
    .unwrap();
    std::fs::write(
        root.join("auth.json"),
        format!("{{\"k\":\"{CANARY_AUTH_JSON}\"}}"),
    )
    .unwrap();
}

#[test]
fn store_status_sessions_and_warnings_are_identical_cold_and_warm() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    mixed_home(&home);
    let env = ScanEnv::isolated(&home);
    let cache_path = dir.path().join("data").join("cache.db");
    std::fs::create_dir_all(cache_path.parent().unwrap()).unwrap();
    let registry = oc_registry();
    let cold = {
        let cache = MetadataCache::open(Some(&cache_path));
        registry.collect_snapshot_with_env(&env, Some(NOW), Some(&cache))
    };
    let cache = MetadataCache::open(Some(&cache_path));
    let warm = registry.collect_snapshot_with_env(&env, Some(NOW), Some(&cache));

    assert_eq!(sessions_json(&cold, &home), sessions_json(&warm, &home));
    assert_eq!(oc(&cold).stores, oc(&warm).stores);
    assert_eq!(cold.warnings, warm.warnings);
    // Positive controls: every store kind is present.
    assert_eq!(store(&cold, "opencode.db").status, recognized(FORMAT_V2));
    assert_eq!(
        store(&cold, "opencode-old.db").status,
        recognized(FORMAT_V1)
    );
    assert!(matches!(
        store(&cold, "opencode-foreign.db").status,
        StoreStatus::UnknownFormat { .. }
    ));
    assert_eq!(store(&cold, "storage").status, recognized(FORMAT_JSON));
    assert_eq!(unknown_format_warnings(&cold), 2, "{:?}", cold.warnings);
    assert!(cold.warnings.iter().any(|w| w.contains("broken.json")));
    assert!(ids(&cold).contains(&"opencode:default:ses-json"));
    assert!(ids(&cold).contains(&"opencode:default:ses-old"));
}

#[test]
fn json_storage_without_valid_files_is_unknown_and_empty_storage_is_recognized_empty() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let sess = data_dir(&home).join("storage").join("session").join("p");
    std::fs::create_dir_all(&sess).unwrap();
    let snap = scan(&home);
    assert_eq!(
        store(&snap, "storage").status,
        recognized_empty(FORMAT_JSON)
    );
    std::fs::write(sess.join("broken.json"), "[1, 2").unwrap();
    let snap = scan(&home);
    assert!(matches!(
        store(&snap, "storage").status,
        StoreStatus::UnknownFormat { .. }
    ));
    assert_eq!(unknown_format_warnings(&snap), 1);
}

#[test]
fn detect_and_watch_follow_the_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let root = data_dir(&home);
    std::fs::create_dir_all(&root).unwrap();
    let env = ScanEnv::isolated(&home);
    assert!(!OpenCodeAdapter.detect(&env).is_present(), "empty data dir");
    drop(v2_db(&root.join("opencode-local.db")));
    assert!(
        OpenCodeAdapter.detect(&env).is_present(),
        "channel database"
    );

    let ext = dir.path().join("ext").join("x.db");
    drop(v2_db(&ext));
    let env = ScanEnv::isolated(&home).with_var("OPENCODE_DB", ext.as_os_str());
    let watch = OpenCodeAdapter.watch_dirs_non_recursive(&env);
    assert!(watch.contains(&root), "{watch:?}");
    assert!(
        watch.contains(&ext.parent().unwrap().to_path_buf()),
        "{watch:?}"
    );
    assert!(OpenCodeAdapter.watch_roots(&env).is_empty());
    std::fs::create_dir_all(root.join("storage").join("session")).unwrap();
    std::fs::create_dir_all(root.join("storage").join("message")).unwrap();
    assert_eq!(
        OpenCodeAdapter.watch_roots(&env),
        vec![
            root.join("storage").join("session"),
            root.join("storage").join("message")
        ]
    );
    // Only the OpenCode DB location makes OpenCode present.
    let dir2 = tempfile::tempdir().unwrap();
    let home2 = dir2.path().join("home");
    std::fs::create_dir_all(&home2).unwrap();
    let env2 = ScanEnv::isolated(&home2).with_var("OPENCODE_DB", ext.as_os_str());
    assert!(OpenCodeAdapter.detect(&env2).is_present());
}

// ------------------------------------------------------------------------------------------
// Privacy: canaries in every channel (cold + warm, persistent cache)
// ------------------------------------------------------------------------------------------

#[test]
fn canaries_in_forbidden_tables_columns_and_files_never_reach_any_channel() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    mixed_home(&home);
    // v1+v2 database with migrated rows, plus an external OPENCODE_DB.
    let conn = v2_db(&data_dir(&home).join("opencode-mig.db"));
    conn.execute_batch(V1_SCHEMA).unwrap();
    add_v1(&conn, "ses-mig", "Synthetic mig", 30.0);
    add_v1_msg(&conn, "m-mig", "ses-mig", 31.0, v1_assistant(5, 5, 0));
    add_v2(&conn, &V2Session::new("ses-mig2", 30.0));
    drop(conn);
    let ext = dir.path().join("ext").join("work.db");
    let conn = v2_db(&ext);
    add_v2(&conn, &V2Session::new("ses-ext", 10.0));
    drop(conn);
    let env = layout::host_env(&home).with_var("OPENCODE_DB", ext.as_os_str());
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let (snap, channels) = collect_channels(&env, NOW, &data);
    for id in [
        "ses-msg", "ses-col", "ses-old", "ses-json", "ses-mig", "ses-mig2", "ses-ext",
    ] {
        session(&snap, id);
    }
    assert!(channels.cache_rows > 0, "positive control: cache persisted");
    assert_absent(&channels.named(), &[CANARY_PREFIX]);
}

// ------------------------------------------------------------------------------------------
// WAL probe (v2 database, all three states)
// ------------------------------------------------------------------------------------------

#[test]
fn v2_wal_probe_reads_committed_frames_or_refuses_without_touching_the_directory() {
    const MUTATION: &str = "DELETE FROM session_v2 WHERE id = 'ses-col'";
    let base = tempfile::tempdir().unwrap();
    let pristine = base.path().join("pristine");
    accounting_home(&pristine);
    let baseline = sessions_json(&scan(&pristine), &pristine);

    let exp_dir = tempfile::tempdir().unwrap();
    let exp_home = exp_dir.path().join("home");
    accounting_home(&exp_home);
    apply_checkpointed(&data_dir(&exp_home).join("opencode.db"), MUTATION);
    let exp_snap = scan(&exp_home);
    let expectation = sessions_json(&exp_snap, &exp_home);
    assert_ne!(
        expectation, baseline,
        "positive control: the mutation matters"
    );

    for state in WAL_STATES {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().join("home");
        accounting_home(&home);
        let db = data_dir(&home).join("opencode.db");
        set_wal_state(&db, state, MUTATION);
        let before = dir_inventory(&data_dir(&home));
        let snap = scan(&home);
        assert_eq!(
            dir_inventory(&data_dir(&home)),
            before,
            "{state:?}: directory inventory changed"
        );
        let result = sessions_json(&snap, &home);
        match state {
            WalState::NoSidecars | WalState::ActiveWal => {
                assert_eq!(result, expectation, "{state:?}");
                assert_eq!(snap.warnings, exp_snap.warnings, "{state:?}");
                assert_eq!(store(&snap, "opencode.db").status, recognized(FORMAT_V2));
            }
            WalState::MissingShm => {
                assert!(
                    snap.warnings.iter().any(|w| w.contains("no -shm index")),
                    "{:?}",
                    snap.warnings
                );
                assert!(snap.sessions.is_empty(), "stale main file must not be read");
                assert!(matches!(
                    store(&snap, "opencode.db").status,
                    StoreStatus::Unreadable { .. }
                ));
            }
        }
    }
}

// ------------------------------------------------------------------------------------------
// Static SQL check: closed JSON path list
// ------------------------------------------------------------------------------------------

/// Paths that may be extracted from `data` (v2 `session_message.data`, v1 `message.data`).
const DATA_EXTRACT_PATHS: [&str; 14] = [
    "$.tokens.input",
    "$.tokens.output",
    "$.tokens.reasoning",
    "$.tokens.cache.read",
    "$.tokens.cache.write",
    "$.cost",
    "$.model.id",
    "$.model.providerID",
    "$.time.created",
    "$.time.completed",
    "$.time.updated",
    "$.role",
    "$.modelID",
    "$.providerID",
];
/// Container paths whose JSON *type* may be checked (never extracted).
const DATA_TYPE_ONLY_PATHS: [&str; 4] = ["$", "$.tokens", "$.tokens.cache", "$.time"];
const MODEL_PATHS: [&str; 2] = ["$.id", "$.providerID"];

/// Names that must never appear in any SQL string of the adapter (tables and columns).
const FORBIDDEN_IN_SQL: [&str; 22] = [
    "session_part",
    "session_inbox",
    "session_asset",
    "instruction_",
    "blob",
    "codemode_repl_",
    "FROM event",
    "FROM kv",
    "artifact",
    "automation",
    "FROM todo",
    "FROM project",
    "account",
    "credential",
    "env_secret",
    "summary_diffs",
    "metadata",
    "revert",
    "permission",
    "share_url",
    "fork_boundary",
    "FROM part",
];

/// String literal contents of Rust source (comments skipped; escapes kept verbatim; raw
/// strings supported).
fn string_literals(src: &str) -> Vec<String> {
    let c: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let next = c.get(i + 1).copied();
        if c[i] == '/' && next == Some('/') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if c[i] == '/' && next == Some('*') {
            while i + 1 < c.len() && !(c[i] == '*' && c[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if c[i] == 'r'
            && (next == Some('"') || next == Some('#'))
            && (i == 0 || !(c[i - 1].is_alphanumeric() || c[i - 1] == '_'))
        {
            let mut j = i + 1;
            let mut hashes = 0;
            while j < c.len() && c[j] == '#' {
                hashes += 1;
                j += 1;
            }
            if c.get(j) != Some(&'"') {
                i += 1;
                continue;
            }
            j += 1;
            let start = j;
            while j < c.len()
                && !(c[j] == '"' && (0..hashes).all(|k| c.get(j + 1 + k) == Some(&'#')))
            {
                j += 1;
            }
            out.push(c[start..j.min(c.len())].iter().collect());
            i = j + 1 + hashes;
        } else if c[i] == '"' {
            let mut j = i + 1;
            let mut s = String::new();
            while j < c.len() && c[j] != '"' {
                if c[j] == '\\' {
                    s.push(c[j]);
                    j += 1;
                }
                if j < c.len() {
                    s.push(c[j]);
                }
                j += 1;
            }
            out.push(s);
            i = j + 1;
        } else if c[i] == '\'' {
            if c.get(i + 1) == Some(&'\\') {
                let mut j = i + 2;
                while j < c.len() && c[j] != '\'' {
                    j += 1;
                }
                i = j + 1;
            } else if c.get(i + 2) == Some(&'\'') {
                i += 3;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Byte offsets of whole-word `word` outside single-quoted SQL literals.
fn word_positions(sql: &str, word: &str) -> Vec<usize> {
    sql.match_indices(word)
        .map(|(p, _)| p)
        .filter(|&p| {
            let before = sql[..p].chars().next_back();
            let after = sql[p + word.len()..].chars().next();
            let in_quotes = sql[..p].matches('\'').count() % 2 == 1;
            !in_quotes
                && !before.is_some_and(|b| b.is_alphanumeric() || b == '_' || b == '.')
                && !after.is_some_and(|a| a.is_alphanumeric() || a == '_')
        })
        .collect()
}

/// Violations of the closed-path rule for the JSON column `col` in one SQL string.
fn json_rule_violations(sql: &str, col: &str, extract: &[&str], type_only: &[&str]) -> Vec<String> {
    let mut violations = Vec::new();
    // A literal that is exactly the column name is a schema-presence entry, not a statement.
    if sql == col {
        return violations;
    }
    for p in word_positions(sql, col) {
        let head = &sql[..p];
        let tail = &sql[p + col.len()..];
        if head.ends_with("json_valid(") && tail.starts_with(')') {
            continue;
        }
        let path = tail
            .strip_prefix(", '")
            .and_then(|rest| rest.find("')").map(|end| &rest[..end]));
        if head.ends_with("json_extract(") && path.is_some_and(|p| extract.contains(&p)) {
            continue;
        }
        if head.ends_with("json_type(")
            && path.is_some_and(|p| extract.contains(&p) || type_only.contains(&p))
        {
            continue;
        }
        let start = p.saturating_sub(20);
        let end = (p + col.len() + 40).min(sql.len());
        violations.push(format!("unapproved use of {col}: …{}…", &sql[start..end]));
    }
    violations
}

fn all_violations(sql: &str) -> Vec<String> {
    let mut v = json_rule_violations(sql, "data", &DATA_EXTRACT_PATHS, &DATA_TYPE_ONLY_PATHS);
    v.extend(json_rule_violations(sql, "model", &MODEL_PATHS, &[]));
    v
}

#[test]
fn every_sql_string_uses_only_the_closed_json_path_list() {
    // Negative controls for the checker itself.
    for bad in [
        "SELECT data FROM session_message",
        "SELECT json_extract(data, '$.content') FROM session_message",
        "SELECT json_extract(data, '$') FROM message",
        "SELECT json_extract(data, '$.tokens') FROM message",
        "SELECT json_each(data) FROM session_message",
        "SELECT model FROM session_v2",
        "SELECT json_extract(model, '$.variant') FROM session_v2",
        "SELECT length(data) FROM message",
    ] {
        assert!(!all_violations(bad).is_empty(), "checker missed: {bad}");
    }
    for good in [
        "SELECT CASE WHEN json_type(data, '$.tokens.input') = 'integer' THEN json_extract(data, '$.tokens.input') END FROM session_message WHERE json_valid(data)",
        "SELECT json_type(data, '$.tokens') FROM message",
        "CASE WHEN json_valid(model) THEN json_extract(model, '$.providerID') END",
        "SELECT '$.model.id' FROM x",
    ] {
        assert!(all_violations(good).is_empty(), "false positive: {good}");
    }
    let literals = string_literals("let a = \"x\"; // \"skip\"\nlet b = r#\"y\"#; let c = '\"';");
    assert_eq!(literals, vec!["x".to_string(), "y".to_string()]);

    // Only the adapter code itself (not its unit tests) is checked.
    let src = include_str!("../src/opencode.rs");
    let src = src.split("\n#[cfg(test)]\nmod tests").next().unwrap();
    assert!(
        src.contains("V2_MESSAGE_COLUMNS"),
        "positive control: adapter scanned"
    );
    let literals = string_literals(src);
    let with_data = literals
        .iter()
        .filter(|s| !word_positions(s, "data").is_empty())
        .count();
    let with_model = literals
        .iter()
        .filter(|s| !word_positions(s, "model").is_empty())
        .count();
    assert!(
        with_data >= 4,
        "positive control: the message statements were found"
    );
    assert!(
        with_model >= 1,
        "positive control: the session_v2.model statement was found"
    );
    let mut violations = Vec::new();
    for sql in &literals {
        violations.extend(all_violations(sql));
        let is_sql = ["SELECT", " FROM ", "WHERE", "json_", "CASE ", "PRAGMA"]
            .iter()
            .any(|k| sql.contains(k));
        if !is_sql {
            continue;
        }
        for word in FORBIDDEN_IN_SQL {
            if sql.contains(word) {
                violations.push(format!("forbidden name {word:?} in: {sql}"));
            }
        }
        if sql.contains("SELECT *") || sql.contains("SELECT * ") {
            violations.push(format!("SELECT * in: {sql}"));
        }
    }
    assert!(violations.is_empty(), "{violations:#?}");
}
