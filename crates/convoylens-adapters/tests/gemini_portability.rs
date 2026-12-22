//! Gemini CLI: locations (`GEMINI_CLI_HOME`, macOS sandbox), `.json`/`.jsonl` sessions with
//! every record type, sub-agents, thoughts in the output, store status.
//!
//! Every fixture in this file is SYNTHETIC (temporary homes, invented session IDs, canary
//! strings). Platform rules: candidate tables use an explicit `HostOs`; end-to-end tests
//! never compare exact path strings; symbolic links and inode-based rewrites are `#[cfg(unix)]`;
//! no test touches a network path.

mod common;

use common::kit::{assert_absent, collect_channels};
use convoylens_adapters::common::{Adapter, Presence};
use convoylens_adapters::gemini::GeminiCliAdapter;
use convoylens_adapters::locations::{CustomLocation, HostOs, Origin, Role, ScanEnv};
use convoylens_adapters::{AdapterRegistry, MetadataCache};
use convoylens_core::model::{CollectionSnapshot, Relation, Session};
use convoylens_core::sources::{StoreReport, StoreStatus};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

const NOW: f64 = 1_796_918_400.0;
const PREFIX: &str = "gemini-cli:default:";

const CANARY_CONTENT: &str = "CANARY_PORT_GEMINI_FORBIDDEN_CONTENT_01";
const CANARY_DISPLAY: &str = "CANARY_PORT_GEMINI_FORBIDDEN_DISPLAY_02";
const CANARY_THOUGHT: &str = "CANARY_PORT_GEMINI_FORBIDDEN_THOUGHT_03";
const CANARY_TOOL_ARGS: &str = "CANARY_PORT_GEMINI_FORBIDDEN_TOOLARGS_04";
const CANARY_TOOL_RESULT: &str = "CANARY_PORT_GEMINI_FORBIDDEN_TOOLRESULT_05";
const CANARY_PATCH: &str = "CANARY_PORT_GEMINI_FORBIDDEN_PATCH_06";
const CANARY_UPDATE: &str = "CANARY_PORT_GEMINI_FORBIDDEN_UPDATE_07";
const CANARY_SUMMARY: &str = "CANARY_PORT_GEMINI_FORBIDDEN_SUMMARY_08";
const CANARY_SCRATCH: &str = "CANARY_PORT_GEMINI_FORBIDDEN_SCRATCHPAD_09";
const CANARY_OAUTH: &str = "CANARY_PORT_GEMINI_FORBIDDEN_OAUTH_10";
const CANARY_PROJECTS: &str = "CANARY_PORT_GEMINI_FORBIDDEN_PROJECTS_11";
const CANARY_DIRS: &str = "CANARY_PORT_GEMINI_FORBIDDEN_DIRECTORIES_12";
const CANARY_SUBMETA: &str = "CANARY_PORT_GEMINI_FORBIDDEN_SUBAGENTMETA_13";
const CANARY_BROKEN: &str = "CANARY_PORT_GEMINI_FORBIDDEN_BROKENLINE_14";
const CANARY_TMPFILE: &str = "CANARY_PORT_GEMINI_FORBIDDEN_TMPFILE_15";
const CANARY_SET_MSG: &str = "CANARY_PORT_GEMINI_FORBIDDEN_SETMESSAGE_16";
const CANARIES: [&str; 16] = [
    CANARY_CONTENT,
    CANARY_DISPLAY,
    CANARY_THOUGHT,
    CANARY_TOOL_ARGS,
    CANARY_TOOL_RESULT,
    CANARY_PATCH,
    CANARY_UPDATE,
    CANARY_SUMMARY,
    CANARY_SCRATCH,
    CANARY_OAUTH,
    CANARY_PROJECTS,
    CANARY_DIRS,
    CANARY_SUBMETA,
    CANARY_BROKEN,
    CANARY_TMPFILE,
    CANARY_SET_MSG,
];

// ---------------------------------------------------------------------------------------------
// Fixture helpers
// ---------------------------------------------------------------------------------------------

fn setup() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    (dir, home)
}

fn tmp_dir(home: &Path) -> PathBuf {
    home.join(".gemini").join("tmp")
}

fn chats(tmp: &Path, project: &str) -> PathBuf {
    tmp.join(project).join("chats")
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// Write JSONL records (each terminated by a line feed).
fn write_lines(path: &Path, lines: &[String]) {
    let mut text = String::new();
    for l in lines {
        text.push_str(l);
        text.push('\n');
    }
    write(path, text);
}

/// Make the file at least `age` old (EOF grace period, cache keys).
fn age(path: &Path, age: Duration) {
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - age)
        .unwrap();
}

fn header(sid: &str, start: &str, updated: &str) -> String {
    serde_json::json!({
        "sessionId": sid,
        "projectHash": "0".repeat(64),
        "startTime": start,
        "lastUpdated": updated,
        "kind": "main",
        "summary": CANARY_SUMMARY,
        "directories": [CANARY_DIRS],
        "memoryScratchpad": {"workflowSummary": CANARY_SCRATCH}
    })
    .to_string()
}

fn user(id: &str, ts: &str) -> String {
    serde_json::json!({
        "id": id, "timestamp": ts, "type": "user",
        "content": [{"text": CANARY_CONTENT}], "displayContent": CANARY_DISPLAY
    })
    .to_string()
}

/// A `gemini` message; `tokens` = (input, output, cached, thoughts, tool, total).
fn gem(id: &str, ts: &str, model: &str, tokens: Option<[u64; 6]>) -> String {
    let mut v = serde_json::json!({
        "id": id, "timestamp": ts, "type": "gemini", "model": model,
        "content": CANARY_CONTENT,
        "thoughts": [{"subject": CANARY_THOUGHT, "description": CANARY_THOUGHT, "timestamp": ts}],
        "toolCalls": [{"id": "t1", "name": "x", "args": {"p": CANARY_TOOL_ARGS},
                       "result": [{"functionResponse": {"response": {"output": CANARY_TOOL_RESULT}}}]}]
    });
    if let Some([input, output, cached, thoughts, tool, total]) = tokens {
        v["tokens"] = serde_json::json!({
            "input": input, "output": output, "cached": cached,
            "thoughts": thoughts, "tool": tool, "total": total
        });
    }
    v.to_string()
}

/// Legacy `.json` document.
fn legacy_json(sid: Option<&str>, updated: &str, messages: Vec<serde_json::Value>) -> String {
    let mut v = serde_json::json!({
        "projectHash": "0".repeat(64),
        "startTime": "2026-12-10T10:00:00Z",
        "lastUpdated": updated,
        "summary": CANARY_SUMMARY,
        "messages": messages
    });
    if let Some(sid) = sid {
        v["sessionId"] = sid.into();
    }
    v.to_string()
}

fn legacy_msg(ts: &str, kind: &str, tokens: Option<serde_json::Value>) -> serde_json::Value {
    let mut v = serde_json::json!({
        "id": format!("m-{ts}"), "timestamp": ts, "type": kind, "model": "gemini-x",
        "content": CANARY_CONTENT
    });
    if let Some(t) = tokens {
        v["tokens"] = t;
    }
    v
}

fn gemini_registry() -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(GeminiCliAdapter));
    registry
}

fn scan(env: &ScanEnv) -> CollectionSnapshot {
    gemini_registry().collect_snapshot_with_env(env, Some(NOW), None)
}

fn scan_cached(env: &ScanEnv, cache: &MetadataCache) -> CollectionSnapshot {
    gemini_registry().collect_snapshot_with_env(env, Some(NOW), Some(cache))
}

fn stores(snap: &CollectionSnapshot) -> &[StoreReport] {
    &snap
        .adapters
        .iter()
        .find(|a| a.id == "gemini-cli")
        .expect("gemini-cli adapter result")
        .stores
}

fn session<'a>(snap: &'a CollectionSnapshot, sid: &str) -> &'a Session {
    let full = format!("{PREFIX}{sid}");
    snap.sessions
        .iter()
        .find(|s| s.id == full)
        .unwrap_or_else(|| {
            panic!(
                "session {full} missing; have {:?}; warnings {:?}",
                snap.sessions.iter().map(|s| &s.id).collect::<Vec<_>>(),
                snap.warnings
            )
        })
}

fn ids(snap: &CollectionSnapshot) -> Vec<String> {
    let mut v: Vec<String> = snap
        .sessions
        .iter()
        .map(|s| s.id.trim_start_matches(PREFIX).to_string())
        .collect();
    v.sort();
    v
}

fn unknown_format_warnings(snap: &CollectionSnapshot) -> Vec<&String> {
    snap.warnings
        .iter()
        .filter(|w| w.contains("format is not recognized"))
        .collect()
}

/// Everything a scan reports that must agree between a cold and a warm run.
fn view(snap: &CollectionSnapshot) -> String {
    let mut warnings = snap.warnings.clone();
    warnings.sort();
    format!(
        "{}\n{}\n{}",
        serde_json::to_string(&snap.sessions).unwrap(),
        serde_json::to_string(&stores(snap)).unwrap(),
        warnings.join("\n")
    )
}

fn assert_cold_equals_warm(env: &ScanEnv) {
    let cold = scan(env);
    let cache = MetadataCache::in_memory();
    let first = scan_cached(env, &cache);
    let warm = scan_cached(env, &cache);
    assert_eq!(view(&cold), view(&first), "cold vs first cached run");
    assert_eq!(view(&cold), view(&warm), "cold vs warm run");
}

fn status(snap: &CollectionSnapshot) -> StoreStatus {
    assert_eq!(stores(snap).len(), 1, "{:#?}", stores(snap));
    stores(snap)[0].status.clone()
}

fn is_recognized_with_note(report: &StoreReport) -> bool {
    matches!(report.status, StoreStatus::Recognized { .. }) && report.note.is_some()
}

// ---------------------------------------------------------------------------------------------
// Location candidates (pure)
// ---------------------------------------------------------------------------------------------

type Candidate = (PathBuf, Origin, Role);

fn candidates(env: &ScanEnv) -> Vec<Candidate> {
    GeminiCliAdapter
        .location_candidates(env)
        .into_iter()
        .map(|c| (c.path, c.origin, c.role))
        .collect()
}

#[test]
fn candidates_per_host_os_as_a_table() {
    let home = Path::new("/synthetic/home");
    let var_unix = Path::new("/synthetic/gem-home");
    let var_win = Path::new(r"C:\Synthetic\gem-home");
    let default = (
        home.join(".gemini").join("tmp"),
        Origin::Default,
        Role::DataRoot,
    );
    let env_tmp = |base: &Path| {
        (
            base.join(".gemini").join("tmp"),
            Origin::env("GEMINI_CLI_HOME"),
            Role::DataRoot,
        )
    };
    let sandbox = (
        home.join(".cache").join(".gemini").join("tmp"),
        Origin::PlatformDefault,
        Role::DataRoot,
    );
    let env_sandbox = |base: &Path| {
        (
            base.join(".cache").join(".gemini").join("tmp"),
            Origin::env("GEMINI_CLI_HOME"),
            Role::DataRoot,
        )
    };

    // (OS, variable value, expected candidates in priority order)
    let table: Vec<(HostOs, Option<&Path>, Vec<Candidate>)> = vec![
        (HostOs::Linux, None, vec![default.clone()]),
        (
            HostOs::Linux,
            Some(var_unix),
            vec![default.clone(), env_tmp(var_unix)],
        ),
        (HostOs::Windows, None, vec![default.clone()]),
        (
            HostOs::Windows,
            Some(var_win),
            vec![default.clone(), env_tmp(var_win)],
        ),
        (HostOs::Macos, None, vec![default.clone(), sandbox.clone()]),
        (
            HostOs::Macos,
            Some(var_unix),
            vec![
                default.clone(),
                env_tmp(var_unix),
                sandbox.clone(),
                env_sandbox(var_unix),
            ],
        ),
    ];
    for (os, var, expected) in table {
        let mut env = ScanEnv::isolated(home).with_os(os);
        if let Some(v) = var {
            env = env.with_var("GEMINI_CLI_HOME", v.as_os_str());
        }
        let found = candidates(&env);
        assert_eq!(found, expected, "{os:?} / {var:?}");
        if os != HostOs::Macos {
            assert!(
                found
                    .iter()
                    .all(|(p, _, _)| !p.to_string_lossy().contains(".cache")),
                "{os:?}: the Seatbelt sandbox location exists on macOS only"
            );
        }
    }
}

#[test]
fn gemini_cli_home_is_a_home_replacement_never_a_dot_gemini_replacement() {
    let home = Path::new("/synthetic/home");
    let env = ScanEnv::isolated(home)
        .with_os(HostOs::Linux)
        .with_var("GEMINI_CLI_HOME", "/synthetic/elsewhere");
    let found = candidates(&env);
    assert_eq!(
        found[1].0,
        Path::new("/synthetic/elsewhere/.gemini/tmp"),
        "the variable names the home: `.gemini/tmp` is appended"
    );
}

#[test]
fn variable_naming_the_home_yields_one_candidate_and_invalid_values_none() {
    let home = Path::new("/synthetic/home");
    // `GEMINI_CLI_HOME` = home: the same place as the default, listed once (lexical dedup).
    // Linux pinned: on a macOS host the sandbox location adds a second candidate.
    let same = ScanEnv::isolated(home)
        .with_os(HostOs::Linux)
        .with_var("GEMINI_CLI_HOME", home.as_os_str());
    assert_eq!(candidates(&same).len(), 1);
    let same_mac = ScanEnv::isolated(home)
        .with_os(HostOs::Macos)
        .with_var("GEMINI_CLI_HOME", home.as_os_str());
    assert_eq!(
        candidates(&same_mac).len(),
        2,
        "default + sandbox, no repeats"
    );

    // Relative / non-normalized values are dropped before any access.
    for bad in ["relative/gem", "/synthetic/../gem"] {
        let env = ScanEnv::isolated(home)
            .with_os(HostOs::Linux)
            .with_var("GEMINI_CLI_HOME", bad);
        assert_eq!(candidates(&env).len(), 1, "{bad}");
        assert_eq!(env.ignored_vars().len(), 1, "{bad}");
    }
}

#[test]
fn custom_locations_are_the_tmp_directory_itself() {
    let home = Path::new("/synthetic/home");
    let ext = PathBuf::from("/synthetic/custom-gemini-tmp");
    let env = ScanEnv::isolated(home)
        .with_os(HostOs::Linux)
        .with_custom(CustomLocation {
            adapter_id: "gemini-cli".to_string(),
            path: ext.clone(),
            role: Role::DataRoot,
        });
    let found = candidates(&env);
    assert_eq!(
        found.last().unwrap(),
        &(ext, Origin::Custom, Role::DataRoot)
    );
}

// ---------------------------------------------------------------------------------------------
// Formats
// ---------------------------------------------------------------------------------------------

#[test]
fn legacy_json_alone_is_read_and_the_store_is_recognized() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj-a");
    write(
        &c.join("session-2026-12-10T10-00-aaaaaaaa.json"),
        legacy_json(
            Some("json-1"),
            "2026-12-10T10:15:00Z",
            vec![
                legacy_msg("2026-12-10T10:00:00Z", "user", None),
                legacy_msg(
                    "2026-12-10T10:05:00Z",
                    "gemini",
                    Some(
                        serde_json::json!({"input": 500, "output": 40, "cached": 300,
                        "thoughts": 10, "total": 550}),
                    ),
                ),
            ],
        ),
    );
    let snap = scan(&ScanEnv::isolated(&home));
    let s = session(&snap, "json-1");
    assert_eq!(s.message_count, Some(2));
    assert_eq!(s.api_call_count, Some(1));
    assert_eq!(s.input_tokens, Some(500));
    assert_eq!(s.output_tokens, Some(50));
    assert_eq!(s.reasoning_tokens, Some(10));
    assert_eq!(s.cache_read_tokens, Some(300));
    assert_eq!(s.model.as_deref(), Some("gemini-x"));
    assert!(matches!(status(&snap), StoreStatus::Recognized { .. }));
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_cold_equals_warm(&ScanEnv::isolated(&home));
}

#[test]
fn jsonl_alone_is_read_with_header_and_messages() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj-a");
    write_lines(
        &c.join("session-2026-12-10T10-00-bbbbbbbb.jsonl"),
        &[
            header("jl-1", "2026-12-10T10:00:00Z", "2026-12-10T10:00:00Z"),
            user("u1", "2026-12-10T10:00:10Z"),
            gem(
                "g1",
                "2026-12-10T10:00:20Z",
                "gemini-x",
                Some([1000, 100, 400, 20, 0, 1120]),
            ),
            r#"{"$set":{"lastUpdated":"2026-12-10T10:30:00Z"}}"#.to_string(),
        ],
    );
    let snap = scan(&ScanEnv::isolated(&home));
    let s = session(&snap, "jl-1");
    assert_eq!(s.message_count, Some(2));
    assert_eq!(s.api_call_count, Some(1));
    assert_eq!(s.input_tokens, Some(1000));
    assert_eq!(s.output_tokens, Some(120), "output 100 + thoughts 20");
    assert_eq!(s.reasoning_tokens, Some(20));
    assert_eq!(s.cache_read_tokens, Some(400));
    // `$set.lastUpdated` moved the end of the session.
    let ended = chrono_secs("2026-12-10T10:30:00Z");
    assert_eq!(s.updated_at, Some(ended));
    assert!(matches!(status(&snap), StoreStatus::Recognized { .. }));
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_cold_equals_warm(&ScanEnv::isolated(&home));
}

fn chrono_secs(ts: &str) -> f64 {
    chrono::DateTime::parse_from_rfc3339(ts)
        .unwrap()
        .timestamp() as f64
}

#[test]
fn a_session_id_missing_from_the_file_falls_back_to_the_file_stem() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "p");
    write(
        &c.join("session-no-id.json"),
        legacy_json(
            None,
            "2026-12-10T10:00:00Z",
            vec![legacy_msg("2026-12-10T10:00:00Z", "user", None)],
        ),
    );
    write_lines(
        &c.join("session-message-only.jsonl"),
        &[user("u1", "2026-12-10T10:00:10Z")],
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(ids(&snap), ["session-message-only", "session-no-id"]);
}

#[test]
fn project_folders_are_slugs_or_sha256_and_treated_alike() {
    let (_dir, home) = setup();
    let tmp = tmp_dir(&home);
    let hash = "9f".repeat(32);
    for (i, proj) in [hash.as_str(), "my-project", "my-project-1"]
        .iter()
        .enumerate()
    {
        write_lines(
            &chats(&tmp, proj).join(format!("session-x-{i}.jsonl")),
            &[header(
                &format!("p-{i}"),
                "2026-12-10T10:00:00Z",
                "2026-12-10T10:00:00Z",
            )],
        );
    }
    assert_eq!(ids(&scan(&ScanEnv::isolated(&home))), ["p-0", "p-1", "p-2"]);
}

// ---------------------------------------------------------------------------------------------
// Sub-agents
// ---------------------------------------------------------------------------------------------

fn subagent_header(sid: &str) -> String {
    serde_json::json!({
        "sessionId": sid, "projectHash": "0".repeat(64),
        "startTime": "2026-12-10T10:01:00Z", "lastUpdated": "2026-12-10T10:02:00Z",
        "kind": "subagent",
        "subagentMetadata": {"objective": CANARY_SUBMETA}
    })
    .to_string()
}

#[test]
fn subagents_link_to_a_found_parent_session_only() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    let parent_sid = "11111111-2222-3333-4444-555555555555";
    write_lines(
        &c.join("session-2026-12-10T10-00-11111111.jsonl"),
        &[
            header(parent_sid, "2026-12-10T10:00:00Z", "2026-12-10T10:00:00Z"),
            gem(
                "g1",
                "2026-12-10T10:00:20Z",
                "gemini-x",
                Some([1000, 100, 0, 0, 0, 1100]),
            ),
        ],
    );
    // Sub-agent with the parent folder and one without a matching main session.
    write_lines(
        &c.join(parent_sid).join("agent-a.jsonl"),
        &[
            subagent_header("agent-a"),
            gem(
                "sg1",
                "2026-12-10T10:01:20Z",
                "gemini-y",
                Some([50, 5, 0, 0, 0, 55]),
            ),
        ],
    );
    write_lines(
        &c.join("99999999-0000-0000-0000-000000000000")
            .join("agent-orphan.jsonl"),
        &[subagent_header("agent-orphan")],
    );
    // Legacy sub-agent (v0.37 and older): `kind: subagent` in the chats folder, no parent link.
    write(
        &c.join("session-legacy-sub.json"),
        serde_json::json!({
            "sessionId": "legacy-sub", "projectHash": "0", "startTime": "2026-12-10T09:00:00Z",
            "lastUpdated": "2026-12-10T09:05:00Z", "kind": "subagent",
            "messages": [{"id": "x", "type": "gemini", "timestamp": "2026-12-10T09:01:00Z",
                          "tokens": {"input": 7, "output": 3, "cached": 0, "total": 10}}]
        })
        .to_string(),
    );

    let snap = scan(&ScanEnv::isolated(&home));
    let main = session(&snap, parent_sid);
    assert_eq!(main.relation, None);
    assert_eq!(main.parent_id, None);
    assert_eq!(
        (main.input_tokens, main.output_tokens),
        (Some(1000), Some(100)),
        "no child sums in the parent"
    );
    let sub = session(&snap, "agent-a");
    assert_eq!(sub.relation, Some(Relation::Subagent));
    assert_eq!(sub.parent_id.as_deref(), Some(main.id.as_str()));
    assert_eq!((sub.input_tokens, sub.output_tokens), (Some(50), Some(5)));
    let orphan = session(&snap, "agent-orphan");
    assert_eq!(orphan.relation, Some(Relation::Subagent));
    assert_eq!(orphan.parent_id, None, "no main session with that id");
    let legacy = session(&snap, "legacy-sub");
    assert_eq!(legacy.relation, Some(Relation::Subagent));
    assert_eq!(legacy.parent_id, None);
    assert_eq!(snap.sessions.len(), 4);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_cold_equals_warm(&ScanEnv::isolated(&home));
}

#[test]
fn the_parent_folder_name_is_the_sanitized_session_id_and_must_be_unambiguous() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    // `sanitizeFilenamePart` replaces every character outside `[a-zA-Z0-9_-]` with `_`.
    write_lines(
        &c.join("session-1.jsonl"),
        &[header(
            "run.1",
            "2026-12-10T10:00:00Z",
            "2026-12-10T10:00:00Z",
        )],
    );
    write_lines(
        &c.join("run_1").join("child.jsonl"),
        &[subagent_header("child")],
    );
    // Two main sessions that sanitize to the same folder name: no link is better than a guess.
    write_lines(
        &c.join("session-2.jsonl"),
        &[header(
            "a.b",
            "2026-12-10T10:00:00Z",
            "2026-12-10T10:00:00Z",
        )],
    );
    write_lines(
        &c.join("session-3.jsonl"),
        &[header(
            "a_b",
            "2026-12-10T10:00:00Z",
            "2026-12-10T10:00:00Z",
        )],
    );
    write_lines(
        &c.join("a_b").join("child2.jsonl"),
        &[subagent_header("child2")],
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(
        session(&snap, "child").parent_id.as_deref(),
        Some(format!("{PREFIX}run.1").as_str())
    );
    assert_eq!(session(&snap, "child2").parent_id, None);
}

// ---------------------------------------------------------------------------------------------
// Migration pairs, duplicates and priority per session id
// ---------------------------------------------------------------------------------------------

#[test]
fn jsonl_beats_json_of_the_same_id_even_when_the_json_is_newer() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    write(
        &c.join("session-2026-12-10T10-00-cccccccc.json"),
        legacy_json(
            Some("pair-1"),
            "2026-12-10T12:00:00Z",
            vec![legacy_msg(
                "2026-12-10T12:00:00Z",
                "gemini",
                Some(serde_json::json!({"input": 9000, "output": 900, "cached": 0, "total": 9900})),
            )],
        ),
    );
    write_lines(
        &c.join("session-2026-12-10T10-00-cccccccc.jsonl"),
        &[
            header("pair-1", "2026-12-10T10:00:00Z", "2026-12-10T10:00:00Z"),
            gem(
                "g1",
                "2026-12-10T10:00:20Z",
                "gemini-x",
                Some([100, 10, 0, 0, 0, 110]),
            ),
        ],
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(snap.sessions.len(), 1, "one session, never a sum");
    let s = session(&snap, "pair-1");
    assert_eq!((s.input_tokens, s.output_tokens), (Some(100), Some(10)));
    assert!(s.path.ends_with(".jsonl"), "{}", s.path);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert_cold_equals_warm(&ScanEnv::isolated(&home));
}

#[test]
fn a_broken_or_empty_jsonl_never_displaces_a_valid_json() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    write(
        &c.join("session-ok.json"),
        legacy_json(
            Some("keep-1"),
            "2026-12-10T10:00:00Z",
            vec![legacy_msg(
                "2026-12-10T10:00:00Z",
                "gemini",
                Some(serde_json::json!({"input": 70, "output": 7, "cached": 0, "total": 77})),
            )],
        ),
    );
    // Same id is unknowable for garbage; the fresh (empty) file and the garbage file both sit
    // next to the valid JSON and must change nothing.
    write(&c.join("session-ok.jsonl"), "");
    write(
        &c.join("session-garbage.jsonl"),
        "{{ not json\nstill not json\n",
    );
    // A JSONL with only metadata updates carries no session record either.
    write_lines(
        &c.join("session-only-set.jsonl"),
        &[r#"{"$set":{"sessionId":"keep-1"}}"#.to_string()],
    );
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(ids(&snap), ["keep-1"]);
    let s = session(&snap, "keep-1");
    assert_eq!((s.input_tokens, s.output_tokens), (Some(70), Some(7)));
    assert!(s.path.ends_with("session-ok.json"));
    // The store is recognized (the JSON); the garbage file gets its own warning.
    assert!(
        is_recognized_with_note(&stores(&snap)[0]),
        "{:#?}",
        stores(&snap)
    );
    assert_eq!(
        snap.warnings
            .iter()
            .filter(|w| w.contains("session-garbage.jsonl"))
            .count(),
        1,
        "{:?}",
        snap.warnings
    );
    assert!(unknown_format_warnings(&snap).is_empty());
    assert_cold_equals_warm(&ScanEnv::isolated(&home));
}

#[test]
fn hash_and_slug_copies_of_one_session_are_one_session_the_newer_wins() {
    let (_dir, home) = setup();
    let tmp = tmp_dir(&home);
    let older = [
        header("dup-1", "2026-12-10T10:00:00Z", "2026-12-10T10:10:00Z"),
        gem(
            "g1",
            "2026-12-10T10:00:20Z",
            "gemini-x",
            Some([100, 10, 0, 0, 0, 110]),
        ),
    ];
    let newer = [
        header("dup-1", "2026-12-10T10:00:00Z", "2026-12-10T11:00:00Z"),
        gem(
            "g1",
            "2026-12-10T10:00:20Z",
            "gemini-x",
            Some([100, 10, 0, 0, 0, 110]),
        ),
        gem(
            "g2",
            "2026-12-10T11:00:00Z",
            "gemini-x",
            Some([200, 20, 0, 0, 0, 220]),
        ),
    ];
    // Upstream copies the hash folder into the slug folder: the slug copy kept growing.
    write_lines(
        &chats(&tmp, &"ab".repeat(32)).join("session-copy.jsonl"),
        &older,
    );
    write_lines(&chats(&tmp, "slug").join("session-copy.jsonl"), &newer);
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(snap.sessions.len(), 1);
    let s = session(&snap, "dup-1");
    assert_eq!((s.input_tokens, s.output_tokens), (Some(300), Some(30)));
    assert!(s.path.contains("slug"), "{}", s.path);
    assert_cold_equals_warm(&ScanEnv::isolated(&home));
}

// ---------------------------------------------------------------------------------------------
// JSONL semantics
// ---------------------------------------------------------------------------------------------

#[test]
fn duplicate_ids_rewind_and_patch_are_applied_before_summing() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    let ts = |s: &str| format!("2026-12-10T10:{s}Z");
    write_lines(
        &c.join("session-sem.jsonl"),
        &[
            header("sem-1", &ts("00:00"), &ts("00:00")),
            user("u1", &ts("00:10")),
            // The message is appended first without tokens, then again (same id) with them:
            // the last record wins and the tokens count once.
            gem("g1", &ts("00:20"), "gemini-x", None),
            gem(
                "g1",
                &ts("00:20"),
                "gemini-x",
                Some([100, 10, 50, 5, 0, 115]),
            ),
            user("u2", &ts("01:00")),
            gem(
                "g2",
                &ts("01:10"),
                "gemini-x",
                Some([200, 20, 100, 0, 4, 224]),
            ),
            user("u3", &ts("02:00")),
            gem(
                "g3",
                &ts("02:10"),
                "gemini-x",
                Some([300, 30, 0, 10, 0, 340]),
            ),
            serde_json::json!({"$patch": {"id": "g2", "content": CANARY_PATCH,
                "toolCalls": [{"id": "t1", "result": CANARY_TOOL_RESULT}],
                "updates": [{"id": "g1", "content": CANARY_UPDATE}],
                "removeIds": ["u1"]}})
            .to_string(),
            // Removes `u3` and everything after it (`g3`).
            r#"{"$rewindTo":"u3"}"#.to_string(),
        ],
    );
    let snap = scan(&ScanEnv::isolated(&home));
    let s = session(&snap, "sem-1");
    // Remaining list: g1, u2, g2.
    assert_eq!(s.message_count, Some(3));
    assert_eq!(s.api_call_count, Some(2));
    assert_eq!(
        s.input_tokens,
        Some(100 + 200 + 4),
        "g1 once; tool of g2 is input"
    );
    assert_eq!(s.output_tokens, Some(10 + 5 + 20));
    assert_eq!(s.cache_read_tokens, Some(150));
    assert_eq!(s.reasoning_tokens, Some(5));
    let usage = s.model_usage.as_ref().unwrap();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].input_tokens, s.input_tokens);
    assert_eq!(usage[0].output_tokens, s.output_tokens);
    let buckets: u64 = s.usage_buckets.as_ref().unwrap().iter().map(|b| b.1).sum();
    assert_eq!(
        buckets,
        115 + 224,
        "the buckets use the same deduplicated turns"
    );
    assert_cold_equals_warm(&ScanEnv::isolated(&home));
}

#[test]
fn a_set_checkpoint_replaces_the_history_and_a_replaced_message_keeps_its_slot() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    let ts = |s: &str| format!("2026-12-10T10:{s}Z");
    write_lines(
        &c.join("session-set.jsonl"),
        &[
            header("set-1", &ts("00:00"), &ts("00:00")),
            gem(
                "old",
                &ts("00:10"),
                "gemini-x",
                Some([9999, 999, 0, 0, 0, 10998]),
            ),
            // Deprecated full-history checkpoint: replaces the list.
            serde_json::json!({"$set": {"lastUpdated": ts("05:00"), "summary": CANARY_SUMMARY,
            "messages": [
                {"id": "n1", "type": "user", "timestamp": ts("01:00"), "content": CANARY_SET_MSG},
                {"id": "n2", "type": "gemini", "timestamp": ts("01:10"), "model": "gemini-x",
                 "content": CANARY_SET_MSG,
                 "tokens": {"input": 7, "output": 3, "cached": 0, "total": 10}}
            ]}})
            .to_string(),
        ],
    );
    // A replaced message stays at its first position: rewinding to it removes both.
    write_lines(
        &c.join("session-slot.jsonl"),
        &[
            header("slot-1", &ts("00:00"), &ts("00:00")),
            user("a", &ts("00:10")),
            gem("b", &ts("00:20"), "gemini-x", None),
            user("c", &ts("00:30")),
            gem("b", &ts("00:20"), "gemini-x", Some([40, 4, 0, 0, 0, 44])),
            r#"{"$rewindTo":"b"}"#.to_string(),
        ],
    );
    let snap = scan(&ScanEnv::isolated(&home));
    let s = session(&snap, "set-1");
    assert_eq!(s.message_count, Some(2));
    assert_eq!((s.input_tokens, s.output_tokens), (Some(7), Some(3)));
    assert_eq!(s.updated_at, Some(chrono_secs("2026-12-10T10:05:00Z")));
    let slot = session(&snap, "slot-1");
    assert_eq!(slot.message_count, Some(1), "only `a` is left");
    assert_eq!((slot.input_tokens, slot.output_tokens), (None, None));
}

// ---------------------------------------------------------------------------------------------
// File changes between scans
// ---------------------------------------------------------------------------------------------

fn long_header(sid: &str) -> String {
    // > 256 bytes, so the incremental reader can resume with a prefix hash.
    serde_json::json!({
        "sessionId": sid, "projectHash": "f".repeat(300),
        "startTime": "2026-12-10T10:00:00Z", "lastUpdated": "2026-12-10T10:00:00Z"
    })
    .to_string()
}

#[test]
fn resuming_by_appending_is_read_incrementally_and_equals_a_cold_scan() {
    let (_dir, home) = setup();
    let env = ScanEnv::isolated(&home);
    let path = chats(&tmp_dir(&home), "proj").join("session-grow.jsonl");
    let ts = |s: &str| format!("2026-12-10T10:{s}Z");
    write_lines(
        &path,
        &[
            long_header("grow-1"),
            gem(
                "g1",
                &ts("00:10"),
                "gemini-x",
                Some([100, 10, 0, 0, 0, 110]),
            ),
        ],
    );
    age(&path, Duration::from_secs(60));
    let cache = MetadataCache::in_memory();
    let first = scan_cached(&env, &cache);
    assert_eq!(session(&first, "grow-1").input_tokens, Some(100));

    // The same file grows: a new message, then a replacement of g1 with more tokens.
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str(&gem(
        "g2",
        &ts("01:10"),
        "gemini-x",
        Some([200, 20, 0, 0, 0, 220]),
    ));
    text.push('\n');
    text.push_str(&gem(
        "g1",
        &ts("00:10"),
        "gemini-x",
        Some([150, 15, 0, 0, 0, 165]),
    ));
    text.push('\n');
    fs::write(&path, text).unwrap();
    age(&path, Duration::from_secs(30));

    let warm = scan_cached(&env, &cache);
    let cold = scan(&env);
    assert_eq!(view(&warm), view(&cold), "incremental == cold");
    let s = session(&warm, "grow-1");
    assert_eq!((s.input_tokens, s.output_tokens), (Some(350), Some(35)));
    assert_eq!(s.message_count, Some(2));
}

#[test]
fn a_truncated_file_is_read_again_from_the_start() {
    let (_dir, home) = setup();
    let env = ScanEnv::isolated(&home);
    let path = chats(&tmp_dir(&home), "proj").join("session-cut.jsonl");
    let ts = |s: &str| format!("2026-12-10T10:{s}Z");
    write_lines(
        &path,
        &[
            long_header("cut-1"),
            gem(
                "g1",
                &ts("00:10"),
                "gemini-x",
                Some([100, 10, 0, 0, 0, 110]),
            ),
            gem(
                "g2",
                &ts("01:10"),
                "gemini-x",
                Some([200, 20, 0, 0, 0, 220]),
            ),
        ],
    );
    age(&path, Duration::from_secs(60));
    let cache = MetadataCache::in_memory();
    assert_eq!(
        session(&scan_cached(&env, &cache), "cut-1").input_tokens,
        Some(300)
    );

    // Same header (same prefix hash), but fewer records: the file shrank.
    write_lines(
        &path,
        &[
            long_header("cut-1"),
            gem(
                "g1",
                &ts("00:10"),
                "gemini-x",
                Some([100, 10, 0, 0, 0, 110]),
            ),
        ],
    );
    age(&path, Duration::from_secs(30));
    let warm = scan_cached(&env, &cache);
    assert_eq!(view(&warm), view(&scan(&env)));
    assert_eq!(session(&warm, "cut-1").input_tokens, Some(100));
}

/// Upstream rewrites an unreadable file through a temporary file and `rename`: a new
/// inode with different content.
#[cfg(unix)]
#[test]
fn a_rewrite_through_rename_is_read_in_full() {
    let (_dir, home) = setup();
    let env = ScanEnv::isolated(&home);
    let path = chats(&tmp_dir(&home), "proj").join("session-rw.jsonl");
    let ts = |s: &str| format!("2026-12-10T10:{s}Z");
    write_lines(
        &path,
        &[
            long_header("rw-1"),
            gem(
                "g1",
                &ts("00:10"),
                "gemini-x",
                Some([100, 10, 0, 0, 0, 110]),
            ),
        ],
    );
    age(&path, Duration::from_secs(60));
    let cache = MetadataCache::in_memory();
    assert_eq!(
        session(&scan_cached(&env, &cache), "rw-1").input_tokens,
        Some(100)
    );

    let tmp_file = path.with_file_name("session-rw.jsonl.tmp-4242");
    write_lines(
        &tmp_file,
        &[
            long_header("rw-1"),
            // Same size class, other numbers behind the identical prefix.
            gem(
                "g1",
                &ts("00:10"),
                "gemini-x",
                Some([500, 50, 0, 0, 0, 550]),
            ),
            gem(
                "g2",
                &ts("01:10"),
                "gemini-x",
                Some([500, 50, 0, 0, 0, 550]),
            ),
        ],
    );
    fs::rename(&tmp_file, &path).unwrap();
    age(&path, Duration::from_secs(30));
    let warm = scan_cached(&env, &cache);
    assert_eq!(view(&warm), view(&scan(&env)));
    assert_eq!(session(&warm, "rw-1").input_tokens, Some(1000));
}

#[test]
fn temporary_and_backup_files_are_ignored() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    write_lines(
        &c.join("session-real.jsonl"),
        &[header(
            "real-1",
            "2026-12-10T10:00:00Z",
            "2026-12-10T10:00:00Z",
        )],
    );
    for name in [
        "session-real.jsonl.tmp-4242",
        "session-real.jsonl.unreadable-1796900000000",
        "session-real.json.tmp-1",
        "session-real.jsonl.bak",
    ] {
        write(
            &c.join(name),
            format!(
                "{}\n{CANARY_TMPFILE}\n",
                header("ghost", "2026-12-10T10:00:00Z", "2026-12-10T10:00:00Z")
            ),
        );
    }
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(ids(&snap), ["real-1"]);
    assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    assert!(matches!(status(&snap), StoreStatus::Recognized { .. }));
    assert_eq!(stores(&snap)[0].note, None);
}

/// The last line without a line feed: deferred while the file is fresh, parsed once the EOF
/// grace period (10 s) has passed — cold and warm agree in both situations.
#[test]
fn a_last_line_without_line_feed_follows_the_eof_grace_period_cold_and_warm() {
    let (_dir, home) = setup();
    let env = ScanEnv::isolated(&home);
    let path = chats(&tmp_dir(&home), "proj").join("session-eof.jsonl");
    let ts = |s: &str| format!("2026-12-10T10:{s}Z");
    let mut text = String::new();
    text.push_str(&long_header("eof-1"));
    text.push('\n');
    text.push_str(&gem(
        "g1",
        &ts("00:10"),
        "gemini-x",
        Some([100, 10, 0, 0, 0, 110]),
    ));
    text.push('\n');
    // Complete JSON, but no line feed yet.
    text.push_str(&gem(
        "g2",
        &ts("01:10"),
        "gemini-x",
        Some([200, 20, 0, 0, 0, 220]),
    ));
    write(&path, text);
    age(&path, Duration::from_millis(7_000));

    let cache = MetadataCache::in_memory();
    let first = scan_cached(&env, &cache);
    let too_old = SystemTime::now()
        .duration_since(fs::metadata(&path).unwrap().modified().unwrap())
        .unwrap();
    assert!(
        too_old < Duration::from_secs(10),
        "precondition: inside the grace period"
    );
    assert_eq!(
        session(&first, "eof-1").input_tokens,
        Some(100),
        "fragment deferred"
    );
    assert_eq!(
        view(&first),
        view(&scan(&env)),
        "cold == warm inside the grace period"
    );
    assert_eq!(view(&first), view(&scan_cached(&env, &cache)));

    // Let the unchanged file pass the grace period.
    let elapsed = SystemTime::now()
        .duration_since(fs::metadata(&path).unwrap().modified().unwrap())
        .unwrap();
    if let Some(rest) = Duration::from_millis(10_800).checked_sub(elapsed) {
        std::thread::sleep(rest);
    }
    let warm = scan_cached(&env, &cache);
    let cold = scan(&env);
    assert_eq!(
        session(&cold, "eof-1").input_tokens,
        Some(300),
        "cold parses the fragment"
    );
    assert_eq!(
        view(&warm),
        view(&cold),
        "warm == cold after the grace period"
    );
}

// ---------------------------------------------------------------------------------------------
// Counter rules
// ---------------------------------------------------------------------------------------------

#[test]
fn counter_rules_thoughts_tool_zero_objects_and_cache_write() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    // The synthetic golden turn plus `tool`; a second turn of zeros and a third without tokens.
    write(
        &c.join("session-rules.json"),
        legacy_json(
            Some("rules-1"),
            "2026-12-10T10:15:00Z",
            vec![
                legacy_msg("2026-12-10T10:00:00Z", "user", None),
                legacy_msg(
                    "2026-12-10T10:05:00Z",
                    "gemini",
                    Some(
                        serde_json::json!({"input": 6000, "output": 900, "cached": 4000,
                        "thoughts": 250, "tool": 100, "total": 7250}),
                    ),
                ),
                legacy_msg(
                    "2026-12-10T10:06:00Z",
                    "gemini",
                    Some(serde_json::json!({"input": 0, "output": 0, "cached": 0,
                        "thoughts": 0, "tool": 0, "total": 0})),
                ),
                legacy_msg("2026-12-10T10:07:00Z", "gemini", None),
            ],
        ),
    );
    // Only zeros: nothing was reported.
    write(
        &c.join("session-zero.json"),
        legacy_json(
            Some("zero-1"),
            "2026-12-10T10:15:00Z",
            vec![legacy_msg(
                "2026-12-10T10:05:00Z",
                "gemini",
                Some(serde_json::json!({"input": 0, "output": 0, "cached": 0, "total": 0})),
            )],
        ),
    );
    // Single zeros next to real numbers stay numbers.
    write(
        &c.join("session-single-zero.json"),
        legacy_json(
            Some("single-zero-1"),
            "2026-12-10T10:15:00Z",
            vec![legacy_msg(
                "2026-12-10T10:05:00Z",
                "gemini",
                Some(serde_json::json!({"input": 10, "output": 0, "cached": 0, "total": 10})),
            )],
        ),
    );
    let snap = scan(&ScanEnv::isolated(&home));

    let s = session(&snap, "rules-1");
    assert_eq!(s.input_tokens, Some(6100), "input 6000 + tool 100");
    assert_eq!(s.output_tokens, Some(1150), "output 900 + thoughts 250");
    assert_eq!(s.reasoning_tokens, Some(250));
    assert_eq!(s.cache_read_tokens, Some(4000));
    assert_eq!(s.cache_write_tokens, None, "the file has no such field");
    assert_eq!(s.cost_usd, None);
    assert_eq!(s.context_tokens, Some(7250));
    assert_eq!(s.message_count, Some(4));
    assert_eq!(s.api_call_count, Some(3));
    let usage = &s.model_usage.as_ref().unwrap()[0];
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens
        ),
        (Some(6100), Some(1150), Some(4000))
    );
    assert_eq!(usage.cache_write_tokens, None);
    assert_eq!(usage.reasoning_tokens, Some(250));
    assert_eq!(usage.cost_usd, None);
    let buckets: u64 = s.usage_buckets.as_ref().unwrap().iter().map(|b| b.1).sum();
    assert_eq!(buckets, 7250);
    // Honest accounting: input + cache never inverted, own total = input + output.
    assert!(s.cache_read_tokens.unwrap() <= s.input_tokens.unwrap());

    let z = session(&snap, "zero-1");
    assert_eq!(z.input_tokens, None);
    assert_eq!(z.output_tokens, None);
    assert_eq!(z.cache_read_tokens, None);
    assert_eq!(z.reasoning_tokens, None);
    assert_eq!(z.cache_write_tokens, None);
    assert_eq!(z.model_usage, None);
    assert_eq!(z.usage_buckets, None);
    assert_eq!(z.message_count, Some(1), "the message itself still counts");

    let sz = session(&snap, "single-zero-1");
    assert_eq!((sz.input_tokens, sz.output_tokens), (Some(10), Some(0)));
    assert_eq!(sz.cache_read_tokens, Some(0));
    assert_cold_equals_warm(&ScanEnv::isolated(&home));
}

#[test]
fn cached_above_input_is_reported_not_silently_corrected() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    write_lines(
        &c.join("session-bad-cache.jsonl"),
        &[
            header("cache-1", "2026-12-10T10:00:00Z", "2026-12-10T10:00:00Z"),
            gem(
                "g1",
                "2026-12-10T10:00:20Z",
                "gemini-x",
                Some([100, 10, 40, 0, 0, 110]),
            ),
            gem(
                "g2",
                "2026-12-10T10:01:20Z",
                "gemini-x",
                Some([5, 1, 90, 0, 0, 6]),
            ),
        ],
    );
    let snap = scan(&ScanEnv::isolated(&home));
    let s = session(&snap, "cache-1");
    assert_eq!(
        s.input_tokens,
        Some(105),
        "input is not raised to the cache value"
    );
    assert_eq!(
        s.cache_read_tokens,
        Some(40),
        "the inconsistent counter is dropped"
    );
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("cached tokens exceed input tokens in 1 message")),
        "{:?}",
        snap.warnings
    );
    assert!(
        !snap
            .warnings
            .iter()
            .any(|w| w.contains("violated contract")),
        "{:?}",
        snap.warnings
    );
}

// ---------------------------------------------------------------------------------------------
// Store status
// ---------------------------------------------------------------------------------------------

#[test]
fn unknown_format_reports_one_warning_and_no_sessions_cold_and_warm() {
    let (dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    // Valid JSON of another shape (a future format), a legacy file without `messages`, a
    // truncated document and lines that are not JSON at all.
    write_lines(
        &c.join("session-future.jsonl"),
        &[
            r#"{"v":2,"event":"started"}"#.to_string(),
            r#"{"v":2,"event":"stopped"}"#.to_string(),
        ],
    );
    write(
        &c.join("session-nomsgs.json"),
        r#"{"sessionId":"x","turns":[]}"#,
    );
    write(
        &c.join("session-cut.json"),
        r#"{"sessionId":"x","messages":[{"id""#,
    );
    write(
        &c.join("session-lines.jsonl"),
        format!("not json at all {CANARY_BROKEN}\n{{{{\n"),
    );
    let env = ScanEnv::isolated(&home);

    let check = |snap: &CollectionSnapshot, label: &str| {
        assert!(snap.sessions.is_empty(), "{label}: {:?}", snap.sessions);
        assert!(
            matches!(status(snap), StoreStatus::UnknownFormat { .. }),
            "{label}: {:#?}",
            stores(snap)
        );
        assert_eq!(
            unknown_format_warnings(snap).len(),
            1,
            "{label}: {:?}",
            snap.warnings
        );
        assert_eq!(
            snap.warnings
                .iter()
                .filter(|w| w.contains("Gemini CLI"))
                .count(),
            1,
            "{label}: one warning, no per-file noise: {:?}",
            snap.warnings
        );
        let adapter = snap.adapters.iter().find(|a| a.id == "gemini-cli").unwrap();
        assert!(
            !adapter.detected,
            "{label}: an unknown store is not detected"
        );
        assert!(
            !snap.warnings.join("\n").contains(CANARY_BROKEN),
            "{label}: {:?}",
            snap.warnings
        );
    };
    let cold = scan(&env);
    check(&cold, "cold");

    // Warm from a persistent cache: a cache hit reports no malformed lines — the status still
    // matches because the classification is part of the cached state.
    let cache_path = dir.path().join("cache.db");
    let registry = gemini_registry();
    let first = {
        let cache = MetadataCache::open(Some(&cache_path));
        registry.collect_snapshot_with_env(&env, Some(NOW), Some(&cache))
    };
    check(&first, "first cached run");
    let cache = MetadataCache::open(Some(&cache_path));
    let warm = registry.collect_snapshot_with_env(&env, Some(NOW), Some(&cache));
    check(&warm, "warm (reopened persistent cache)");
    assert_eq!(view(&cold), view(&warm));
    let again = registry.collect_snapshot_with_env(&env, Some(NOW), Some(&cache));
    assert_eq!(view(&cold), view(&again));
}

#[test]
fn recognized_empty_absent_and_the_detect_probe() {
    let (_dir, home) = setup();
    let env = ScanEnv::isolated(&home);

    // `~/.gemini` alone (Antigravity creates it): no indicators, no store.
    fs::create_dir_all(home.join(".gemini").join("antigravity")).unwrap();
    assert_eq!(GeminiCliAdapter.detect(&env), Presence::Absent);
    let snap = scan(&env);
    assert!(stores(&snap).is_empty());
    assert!(!snap.adapters[0].detected);

    // `tmp` without session files: indicators, recognized but empty.
    fs::create_dir_all(tmp_dir(&home)).unwrap();
    assert_eq!(
        GeminiCliAdapter.detect(&env),
        Presence::indicators(Some("~/.gemini/tmp".to_string()))
    );
    let snap = scan(&env);
    assert!(matches!(status(&snap), StoreStatus::RecognizedEmpty { .. }));
    assert!(snap.sessions.is_empty() && snap.warnings.is_empty());

    // A project folder with an empty `chats`, a blank session file and other files only.
    let c = chats(&tmp_dir(&home), "proj");
    write(&c.join("session-blank.jsonl"), "");
    write(&c.join("notes.txt"), "not a session");
    write(
        &tmp_dir(&home).join("proj").join("projects.json"),
        CANARY_PROJECTS,
    );
    assert_eq!(
        GeminiCliAdapter.detect(&env),
        Presence::indicators(Some("~/.gemini/tmp/*/chats".to_string()))
    );
    let snap = scan(&env);
    assert!(
        matches!(status(&snap), StoreStatus::RecognizedEmpty { .. }),
        "{:#?}",
        stores(&snap)
    );
    assert!(
        snap.sessions.is_empty() && snap.warnings.is_empty(),
        "{:?}",
        snap.warnings
    );
    assert!(
        snap.adapters[0].detected,
        "a recognized store counts as detected"
    );

    // The watch root appears with `tmp`.
    assert_eq!(gemini_registry().watch_roots(&env), vec![tmp_dir(&home)]);
}

#[test]
fn a_mixed_store_stays_recognized_and_names_the_unreadable_file() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    write_lines(
        &c.join("session-good.jsonl"),
        &[header(
            "good-1",
            "2026-12-10T10:00:00Z",
            "2026-12-10T10:00:00Z",
        )],
    );
    write(&c.join("session-future.jsonl"), "{\"v\":3}\n");
    let snap = scan(&ScanEnv::isolated(&home));
    assert_eq!(ids(&snap), ["good-1"]);
    assert!(
        is_recognized_with_note(&stores(&snap)[0]),
        "{:#?}",
        stores(&snap)
    );
    assert!(unknown_format_warnings(&snap).is_empty());
    assert_eq!(
        snap.warnings
            .iter()
            .filter(|w| w.contains("session-future.jsonl") && w.contains("not recognized"))
            .count(),
        1,
        "{:?}",
        snap.warnings
    );
}

#[test]
fn malformed_lines_inside_a_recognized_file_are_counted_the_same_cold_and_warm() {
    let (_dir, home) = setup();
    let c = chats(&tmp_dir(&home), "proj");
    write_lines(
        &c.join("session-m.jsonl"),
        &[
            header("m-1", "2026-12-10T10:00:00Z", "2026-12-10T10:00:00Z"),
            "{ broken".to_string(),
            gem(
                "g1",
                "2026-12-10T10:00:20Z",
                "gemini-x",
                Some([10, 1, 0, 0, 0, 11]),
            ),
            r#"{"type":"future-record","x":1}"#.to_string(),
        ],
    );
    let env = ScanEnv::isolated(&home);
    let snap = scan(&env);
    assert_eq!(session(&snap, "m-1").input_tokens, Some(10));
    assert_eq!(
        snap.warnings
            .iter()
            .filter(|w| w.contains("skipped 1 malformed record(s)"))
            .count(),
        1,
        "unknown record types are skipped silently, broken lines counted: {:?}",
        snap.warnings
    );
    assert_cold_equals_warm(&env);
}

#[test]
fn a_tmp_location_that_is_a_file_is_rejected_with_a_visible_reason() {
    let (_dir, home) = setup();
    write(&tmp_dir(&home), "not a directory");
    let env = ScanEnv::isolated(&home);
    assert!(GeminiCliAdapter.detect(&env).is_present());
    let snap = scan(&env);
    assert!(snap.sessions.is_empty());
    assert!(
        matches!(status(&snap), StoreStatus::Rejected { .. }),
        "{:#?}",
        stores(&snap)
    );
    assert!(!snap.adapters[0].detected);
}

#[cfg(unix)]
#[test]
fn a_linked_chats_folder_is_rejected_not_followed() {
    let (dir, home) = setup();
    let elsewhere = dir.path().join("elsewhere-chats");
    write_lines(
        &elsewhere.join("session-linked.jsonl"),
        &[header(
            "linked-1",
            "2026-12-10T10:00:00Z",
            "2026-12-10T10:00:00Z",
        )],
    );
    let proj = tmp_dir(&home).join("proj");
    fs::create_dir_all(&proj).unwrap();
    std::os::unix::fs::symlink(&elsewhere, proj.join("chats")).unwrap();
    let snap = scan(&ScanEnv::isolated(&home));
    assert!(snap.sessions.is_empty(), "{:?}", ids(&snap));
    assert!(
        matches!(status(&snap), StoreStatus::Rejected { .. }),
        "{:#?}",
        stores(&snap)
    );
}

// ---------------------------------------------------------------------------------------------
// GEMINI_CLI_HOME, the macOS sandbox and custom locations (end to end)
// ---------------------------------------------------------------------------------------------

fn one_session_file(tmp: &Path, sid: &str) {
    write_lines(
        &chats(tmp, "proj").join(format!("session-{sid}.jsonl")),
        &[
            header(sid, "2026-12-10T10:00:00Z", "2026-12-10T10:00:00Z"),
            gem(
                "g1",
                "2026-12-10T10:00:20Z",
                "gemini-x",
                Some([10, 1, 0, 0, 0, 11]),
            ),
        ],
    );
}

#[test]
fn gemini_cli_home_adds_a_second_location_and_ids_are_not_summed() {
    let (dir, home) = setup();
    let ghome = dir.path().join("gem-home");
    one_session_file(&tmp_dir(&home), "in-default");
    one_session_file(&tmp_dir(&ghome), "in-var");
    // The same session in both places: one session.
    one_session_file(&tmp_dir(&home), "in-both");
    one_session_file(&tmp_dir(&ghome), "in-both");
    let env = ScanEnv::isolated(&home).with_var("GEMINI_CLI_HOME", ghome.as_os_str());
    let snap = scan(&env);
    assert_eq!(ids(&snap), ["in-both", "in-default", "in-var"]);
    assert_eq!(
        session(&snap, "in-both").input_tokens,
        Some(10),
        "never summed"
    );
    let stores = stores(&snap);
    assert_eq!(stores.len(), 2);
    assert_eq!(stores[0].origin, Origin::Default);
    assert_eq!(stores[1].origin, Origin::env("GEMINI_CLI_HOME"));
    assert!(stores.iter().all(|s| s.status.is_recognized()));
    assert_cold_equals_warm(&env);
}

#[test]
fn gemini_cli_home_equal_to_the_home_is_read_once() {
    let (_dir, home) = setup();
    one_session_file(&tmp_dir(&home), "once");
    let env = ScanEnv::isolated(&home).with_var("GEMINI_CLI_HOME", home.as_os_str());
    let snap = scan(&env);
    assert_eq!(ids(&snap), ["once"]);
    assert_eq!(stores(&snap).len(), 1, "{:#?}", stores(&snap));
}

#[cfg(unix)]
#[test]
fn an_alias_of_the_home_is_read_once_by_physical_identity() {
    let (dir, home) = setup();
    one_session_file(&tmp_dir(&home), "aliased");
    let alias = dir.path().join("home-alias");
    std::os::unix::fs::symlink(&home, &alias).unwrap();
    let env = ScanEnv::isolated(&home).with_var("GEMINI_CLI_HOME", alias.as_os_str());
    let snap = scan(&env);
    assert_eq!(ids(&snap), ["aliased"]);
    assert_eq!(stores(&snap).len(), 1, "{:#?}", stores(&snap));
}

// Simulated macOS needs Unix-form native paths (the temporary home), so Unix hosts only.
#[cfg(unix)]
#[test]
fn the_seatbelt_sandbox_location_exists_on_macos_only() {
    let (dir, home) = setup();
    let ghome = dir.path().join("gem-home");
    let sandbox = home.join(".cache").join(".gemini").join("tmp");
    let env_sandbox = ghome.join(".cache").join(".gemini").join("tmp");
    one_session_file(&sandbox, "sandboxed");
    one_session_file(&env_sandbox, "sandboxed-env");
    let base = ScanEnv::isolated(&home).with_var("GEMINI_CLI_HOME", ghome.as_os_str());

    let mac = scan(&base.clone().with_os(HostOs::Macos));
    assert_eq!(ids(&mac), ["sandboxed", "sandboxed-env"]);
    let origins: Vec<_> = stores(&mac).iter().map(|s| s.origin.clone()).collect();
    assert_eq!(
        origins,
        vec![Origin::PlatformDefault, Origin::env("GEMINI_CLI_HOME")]
    );
    assert_eq!(
        mac.adapters[0]
            .locations
            .iter()
            .filter(|l| l.path.display_local() == "~/.cache/.gemini/tmp")
            .count(),
        1,
        "the location report lists the sandbox location under the home"
    );

    for os in [HostOs::Linux, HostOs::Windows] {
        let snap = scan(&base.clone().with_os(os));
        assert!(snap.sessions.is_empty(), "{os:?}: {:?}", ids(&snap));
        assert!(stores(&snap).is_empty(), "{os:?}");
    }
}

#[test]
fn a_custom_location_is_the_tmp_directory_itself() {
    let (dir, home) = setup();
    let custom_tmp = dir.path().join("custom-gemini-tmp");
    one_session_file(&custom_tmp, "custom-1");
    let env = ScanEnv::isolated(&home).with_custom(CustomLocation {
        adapter_id: "gemini-cli".to_string(),
        path: custom_tmp.clone(),
        role: Role::DataRoot,
    });
    let snap = scan(&env);
    assert_eq!(ids(&snap), ["custom-1"]);
    assert_eq!(stores(&snap)[0].origin, Origin::Custom);
}

// ---------------------------------------------------------------------------------------------
// Privacy canaries (every channel, cold and warm)
// ---------------------------------------------------------------------------------------------

#[test]
fn no_forbidden_content_reaches_any_output_channel() {
    let (dir, home) = setup();
    let gem_dir = home.join(".gemini");
    let tmp = tmp_dir(&home);
    let c = chats(&tmp, "proj");
    let ts = |s: &str| format!("2026-12-10T10:{s}Z");

    // Credential and registry files next to the chats: never read.
    for name in [
        "oauth_creds.json",
        "google_accounts.json",
        "mcp-oauth-tokens.json",
        "a2a-oauth-tokens.json",
        "settings.json",
    ] {
        write(
            &gem_dir.join(name),
            format!(r#"{{"token":"{CANARY_OAUTH}"}}"#),
        );
    }
    write(&gem_dir.join("projects.json"), CANARY_PROJECTS);
    write(&tmp.join("proj").join(".project_root"), CANARY_PROJECTS);
    write(&tmp.join("proj").join("logs.json"), CANARY_PROJECTS);
    write(&c.join("oauth_creds.json"), CANARY_OAUTH);
    write(&c.join("session-ghost.jsonl.tmp-1"), CANARY_TMPFILE);

    // Legacy JSON with content everywhere.
    write(
        &c.join("session-legacy.json"),
        serde_json::json!({
            "sessionId": "canary-json", "projectHash": "0", "startTime": ts("00:00"),
            "lastUpdated": ts("10:00"), "summary": CANARY_SUMMARY,
            "directories": [CANARY_DIRS],
            "messages": [
                {"id": "a", "type": "user", "timestamp": ts("00:10"),
                 "content": CANARY_CONTENT, "displayContent": CANARY_DISPLAY},
                {"id": "b", "type": "gemini", "timestamp": ts("00:20"), "model": "gemini-x",
                 "content": CANARY_CONTENT,
                 "thoughts": [{"subject": CANARY_THOUGHT, "description": CANARY_THOUGHT}],
                 "toolCalls": [{"id": "t", "args": {"x": CANARY_TOOL_ARGS},
                                "result": CANARY_TOOL_RESULT}],
                 "tokens": {"input": 10, "output": 2, "cached": 1, "thoughts": 3, "total": 15}}
            ]
        })
        .to_string(),
    );

    // JSONL with every record type and content in every forbidden place.
    write_lines(
        &c.join("session-stream.jsonl"),
        &[
            header("canary-jsonl", &ts("00:00"), &ts("00:00")),
            user("u1", &ts("00:10")),
            gem(
                "g1",
                &ts("00:20"),
                "gemini-x",
                Some([100, 10, 40, 5, 0, 115]),
            ),
            serde_json::json!({"$patch": {
                "id": "g1", "content": CANARY_PATCH,
                "toolCalls": [{"id": "t1", "result": CANARY_TOOL_RESULT}],
                "updates": [{"id": "u1", "content": CANARY_UPDATE}],
                "removeIds": [], "orderIds": ["u1", "g1"]}})
            .to_string(),
            serde_json::json!({"$set": {
                "summary": CANARY_SUMMARY, "memoryScratchpad": {"workflowSummary": CANARY_SCRATCH},
                "directories": [CANARY_DIRS], "subagentMetadata": {"objective": CANARY_SUBMETA},
                "lastUpdated": ts("30:00")}})
            .to_string(),
            format!("{{ broken line {CANARY_BROKEN}"),
        ],
    );
    write_lines(
        &c.join("11111111-aaaa").join("agent-1.jsonl"),
        &[subagent_header("agent-1")],
    );

    // An unknown-format store (second location) carrying canaries in its lines.
    let unknown_home = dir.path().join("unknown-gem-home");
    write(
        &chats(&tmp_dir(&unknown_home), "proj").join("session-x.jsonl"),
        format!("{{\"v\":9,\"content\":\"{CANARY_CONTENT}\"}}\n{CANARY_BROKEN}\n"),
    );

    let env = ScanEnv::isolated(&home).with_var("GEMINI_CLI_HOME", unknown_home.as_os_str());
    let data_dir = dir.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let (snap, channels) = collect_channels(&env, NOW, &data_dir);

    assert_eq!(
        ids(&snap),
        ["agent-1", "canary-json", "canary-jsonl"],
        "the fixture produced sessions: {:?}",
        snap.warnings
    );
    assert!(channels.cache_rows > 0, "the cache was written");
    assert_absent(&channels.named(), &CANARIES);
    // The unknown location is reported (without its content).
    assert!(
        stores(&snap)
            .iter()
            .any(|s| matches!(s.status, StoreStatus::UnknownFormat { .. })),
        "{:#?}",
        stores(&snap)
    );
}
