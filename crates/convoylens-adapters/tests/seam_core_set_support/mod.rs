//! SYNTHETIC fixtures for the core-set seam test (`seam_core_set.rs`).
//!
//! One temporary directory holds a synthetic home plus sibling directories that stand in for
//! the locations named by environment variables. Every store, session ID, counter and canary in
//! here is invented; nothing is real agent data. The builders are condensed copies of the per-adapter
//! fixtures (`claude_portability.rs`, `codex_portability.rs`, `cli_portability.rs`,
//! `t3_portability.rs`); Hermes uses `hermes_support` directly.
#![allow(dead_code)]

use convoylens_adapters::ScanEnv;
use rusqlite::{Connection, params};
use ruzstd::encoding::{CompressionLevel, compress_to_vec};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Fixed scan time (same value as the per-adapter fixtures and `hermes_support::NOW`).
pub const NOW: f64 = 1_796_918_400.0;

/// Every seam canary starts with this prefix; none may reach any output channel.
pub const CANARY_PREFIX: &str = "CANARY_SEAM_W1_";
pub const CANARY_CLAUDE_PROMPT: &str = "CANARY_SEAM_W1_CLAUDE_LAST_PROMPT";
pub const CANARY_CLAUDE_CONTENT: &str = "CANARY_SEAM_W1_CLAUDE_CONTENT";
pub const CANARY_CLAUDE_PEER: &str = "CANARY_SEAM_W1_CLAUDE_PEER_TOKEN";
pub const CANARY_CLAUDE_SOCKET: &str = "CANARY_SEAM_W1_CLAUDE_SOCKET";
pub const CANARY_CLAUDE_KEY: &str = "CANARY_SEAM_W1_CLAUDE_KEY";
pub const CANARY_CODEX_TITLE: &str = "CANARY_SEAM_W1_CODEX_TITLE";
pub const CANARY_CODEX_FIRST: &str = "CANARY_SEAM_W1_CODEX_FIRST_MESSAGE";
pub const CANARY_CODEX_PREVIEW: &str = "CANARY_SEAM_W1_CODEX_PREVIEW";
pub const CANARY_CODEX_CONTENT: &str = "CANARY_SEAM_W1_CODEX_CONTENT";
pub const CANARY_CODEX_AUTH: &str = "CANARY_SEAM_W1_CODEX_AUTH";
pub const CANARY_GROK_CHAT: &str = "CANARY_SEAM_W1_GROK_CHAT";
pub const CANARY_GROK_SYSPROMPT: &str = "CANARY_SEAM_W1_GROK_SYSPROMPT";
pub const CANARY_GROK_SUMMARY: &str = "CANARY_SEAM_W1_GROK_SUMMARY";
pub const CANARY_COPILOT_MSG: &str = "CANARY_SEAM_W1_COPILOT_MESSAGE";
pub const CANARY_AIDER_USER: &str = "CANARY_SEAM_W1_AIDER_USER_ID";
pub const CANARY_T3_MESSAGE: &str = "CANARY_SEAM_W1_T3_MESSAGE";
pub const CANARY_T3_AUTH: &str = "CANARY_SEAM_W1_T3_AUTH";
pub const CANARY_T3_PAYLOAD_TITLE: &str = "CANARY_SEAM_W1_T3_PAYLOAD_TITLE";

/// The SYNTHETIC seam home: `<tmp>/home` plus one sibling directory per variable location.
pub struct SeamHome {
    pub dir: TempDir,
    pub home: PathBuf,
    /// `CLAUDE_CONFIG_DIR` (second Claude location).
    pub claude_cfg: PathBuf,
    /// `CODEX_HOME` (second Codex home).
    pub codex_home: PathBuf,
    /// `CODEX_SQLITE_HOME` (state database directory paired with `CODEX_HOME`).
    pub codex_sqlite: PathBuf,
    /// `GROK_HOME`.
    pub grok_home: PathBuf,
    /// `COPILOT_HOME`.
    pub copilot_home: PathBuf,
    /// `AIDER_ANALYTICS_LOG` (single file).
    pub aider_log: PathBuf,
    /// `T3CODE_HOME` (the store lives in `<base>/userdata`).
    pub t3_base: PathBuf,
}

impl SeamHome {
    /// `HERMES_HOME` points at the default `~/.hermes` (deduplication case).
    pub fn hermes_root(&self) -> PathBuf {
        self.home.join(".hermes")
    }

    pub fn t3_userdata(&self) -> PathBuf {
        self.t3_base.join("userdata")
    }

    /// A data directory for the persistent cache, outside the home and every agent location.
    pub fn data_dir(&self, name: &str) -> PathBuf {
        let dir = self.dir.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The isolated scan environment with every core-set variable set.
    pub fn env(&self) -> ScanEnv {
        ScanEnv::isolated(&self.home)
            .with_var("CLAUDE_CONFIG_DIR", self.claude_cfg.as_os_str())
            .with_var("CODEX_HOME", self.codex_home.as_os_str())
            .with_var("CODEX_SQLITE_HOME", self.codex_sqlite.as_os_str())
            .with_var("GROK_HOME", self.grok_home.as_os_str())
            .with_var("COPILOT_HOME", self.copilot_home.as_os_str())
            .with_var("AIDER_ANALYTICS_LOG", self.aider_log.as_os_str())
            .with_var("HERMES_HOME", self.hermes_root().as_os_str())
            .with_var("T3CODE_HOME", self.t3_base.as_os_str())
    }

    /// The same home without any variable (default locations only).
    pub fn plain_env(&self) -> ScanEnv {
        ScanEnv::isolated(&self.home)
    }
}

pub fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn jsonl(lines: &[serde_json::Value]) -> String {
    lines.iter().map(|l| format!("{l}\n")).collect()
}

fn iso(epoch: f64) -> String {
    chrono::DateTime::from_timestamp(epoch as i64, 0)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// ---------------------------------------------------------------------------------------------
// Claude Code
// ---------------------------------------------------------------------------------------------

/// Usage of one assistant turn: (input, output, cache read, cache creation) as Claude records it
/// (input without cache).
pub type ClaudeUsage = (u64, u64, u64, u64);

fn claude_transcript(session_id: &str, ts: f64, usage: ClaudeUsage) -> String {
    let (input, output, cache_read, cache_write) = usage;
    jsonl(&[
        json!({"timestamp": ts - 20.0, "type": "last-prompt", "sessionId": session_id,
               "lastPrompt": CANARY_CLAUDE_PROMPT}),
        json!({"timestamp": ts - 10.0, "type": "user", "sessionId": session_id,
               "cwd": "/synthetic/seam-project",
               "message": {"role": "user", "content": CANARY_CLAUDE_CONTENT}}),
        json!({"timestamp": ts, "type": "assistant", "sessionId": session_id,
               "requestId": format!("req-{session_id}"),
               "message": {"id": format!("msg-{session_id}"), "model": "claude-synthetic-1",
                           "stop_reason": "end_turn",
                           "content": [{"type": "text", "text": CANARY_CLAUDE_CONTENT}],
                           "usage": {"input_tokens": input, "output_tokens": output,
                                     "cache_read_input_tokens": cache_read,
                                     "cache_creation_input_tokens": cache_write}}}),
    ])
}

/// `<root>/projects/<project>/<sid>.jsonl`.
pub fn claude_session(root: &Path, project: &str, sid: &str, ts: f64, usage: ClaudeUsage) {
    write(
        &root
            .join("projects")
            .join(project)
            .join(format!("{sid}.jsonl")),
        claude_transcript(sid, ts, usage),
    );
}

/// `<root>/projects/<project>/<parent>/subagents/<agent>.jsonl` (a child session).
pub fn claude_subagent(
    root: &Path,
    project: &str,
    parent: &str,
    agent: &str,
    ts: f64,
    usage: ClaudeUsage,
) {
    write(
        &root
            .join("projects")
            .join(project)
            .join(parent)
            .join("subagents")
            .join(format!("{agent}.jsonl")),
        claude_transcript(parent, ts, usage),
    );
}

/// Registry folder with forbidden fields and a forbidden `.key` file; the PID is not alive.
pub fn claude_dead_registry(root: &Path) {
    let dir = root.join("sessions");
    write(&dir.join("4000000.key"), CANARY_CLAUDE_KEY);
    write(
        &dir.join("4000000.json"),
        json!({"pid": 4_000_000u64, "sessionId": "cl-dead", "status": "idle",
               "procStart": "123", "peerToken": CANARY_CLAUDE_PEER,
               "messagingSocketPath": CANARY_CLAUDE_SOCKET})
        .to_string(),
    );
}

// ---------------------------------------------------------------------------------------------
// Codex
// ---------------------------------------------------------------------------------------------

/// Cumulative Codex usage as recorded: input includes cached input, output includes reasoning.
#[derive(Clone, Copy)]
pub struct CodexUsage {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub reasoning: u64,
}

pub fn codex_rollout(id: &str, at: f64, model: Option<&str>, usage: CodexUsage) -> String {
    let mut lines = vec![json!({
        "timestamp": at - 30.0, "type": "session_meta",
        "payload": {"id": id, "cwd": "/synthetic/seam-project", "cli_version": "0.166.0"}
    })];
    if let Some(model) = model {
        lines.push(json!({
            "timestamp": at - 20.0, "type": "turn_context",
            "payload": {"turn_id": "t1", "model": model, "model_context_window": 200000}
        }));
    }
    lines.push(json!({
        "timestamp": at - 10.0, "type": "response_item",
        "payload": {"content": CANARY_CODEX_CONTENT}
    }));
    let total = json!({
        "input_tokens": usage.input, "cached_input_tokens": usage.cached,
        "output_tokens": usage.output, "reasoning_output_tokens": usage.reasoning,
        "total_tokens": usage.input + usage.output
    });
    lines.push(json!({
        "timestamp": at, "type": "event_msg",
        "payload": {"type": "token_count",
                    "info": {"total_token_usage": total, "last_token_usage": total}}
    }));
    lines.push(json!({"timestamp": at + 1.0, "type": "event_msg",
                      "payload": {"type": "task_complete"}}));
    jsonl(&lines)
}

pub fn zst(text: &str) -> Vec<u8> {
    compress_to_vec(text.as_bytes(), CompressionLevel::Fastest)
}

pub struct CodexThread {
    pub id: &'static str,
    pub updated: i64,
    pub model: Option<&'static str>,
    pub tokens: i64,
}

pub fn codex_thread(id: &'static str, updated: i64) -> CodexThread {
    CodexThread {
        id,
        updated,
        model: None,
        tokens: 0,
    }
}

/// `state_<N>.sqlite` with the Codex `threads` layout (subset); canaries in the three
/// prompt-derived columns.
pub fn codex_state_db(path: &Path, threads: &[CodexThread]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE threads (
            id TEXT PRIMARY KEY, rollout_path TEXT, created_at INTEGER, updated_at INTEGER,
            model TEXT, tokens_used INTEGER NOT NULL DEFAULT 0,
            archived INTEGER NOT NULL DEFAULT 0, name TEXT, cwd TEXT,
            title TEXT NOT NULL DEFAULT '', first_user_message TEXT NOT NULL DEFAULT '',
            preview TEXT NOT NULL DEFAULT ''
        );",
    )
    .unwrap();
    for t in threads {
        conn.execute(
            "INSERT INTO threads (id, rollout_path, created_at, updated_at, model, tokens_used,
                archived, name, cwd, title, first_user_message, preview)
             VALUES (?1, NULL, ?2, ?2, ?3, ?4, 0, NULL, '/synthetic/seam-project', ?5, ?6, ?7)",
            params![
                t.id,
                t.updated,
                t.model,
                t.tokens,
                CANARY_CODEX_TITLE,
                CANARY_CODEX_FIRST,
                CANARY_CODEX_PREVIEW,
            ],
        )
        .unwrap();
    }
}

/// A newer `state_<N>.sqlite` whose layout ConvoyLens does not know (no `id` column).
pub fn codex_incompatible_db(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("CREATE TABLE threads (thread_ref TEXT, stamp INTEGER, title TEXT);")
        .unwrap();
    conn.execute(
        "INSERT INTO threads VALUES ('t', 1, ?1)",
        params![CANARY_CODEX_TITLE],
    )
    .unwrap();
}

// ---------------------------------------------------------------------------------------------
// Grok, Copilot CLI, Aider
// ---------------------------------------------------------------------------------------------

/// `<root>/sessions/<encoded cwd>/<sid>/updates.jsonl` with one completed turn (Grok: input
/// includes cache, reasoning inside output; cache read = input / 2).
pub fn grok_session(root: &Path, sid: &str, at: f64, input: u64, output: u64) -> PathBuf {
    let dir = root
        .join("sessions")
        .join("%2Fsynthetic%2Fseam-project")
        .join(sid);
    write(
        &dir.join("updates.jsonl"),
        jsonl(&[json!({
            "timestamp": at,
            "params": {"sessionId": sid, "update": {
                "sessionUpdate": "turn_completed",
                "_meta": {"modelId": "synthetic-grok"},
                "usage": {"inputTokens": input, "outputTokens": output,
                          "cachedReadTokens": input / 2, "totalTokens": input + output}}}
        })]),
    );
    dir
}

/// Forbidden Grok files next to a session (never read).
pub fn grok_forbidden_files(session_dir: &Path) {
    write(&session_dir.join("chat_history.jsonl"), CANARY_GROK_CHAT);
    write(
        &session_dir.join("system_prompt.txt"),
        CANARY_GROK_SYSPROMPT,
    );
    write(
        &session_dir.join("prompt_context.json"),
        CANARY_GROK_SYSPROMPT,
    );
    write(
        &session_dir.join("summary.json"),
        json!({"current_model_id": "synthetic-grok", "num_messages": 1,
               "session_summary": CANARY_GROK_SUMMARY, "last_recap": CANARY_GROK_SUMMARY,
               "last_turn_summary": CANARY_GROK_SUMMARY})
        .to_string(),
    );
}

pub fn cop_start(sid: &str, at: f64) -> serde_json::Value {
    json!({"type": "session.start", "timestamp": at, "data": {
        "sessionId": sid, "copilotVersion": "1.0.0", "selectedModel": "synthetic-model",
        "context": {"cwd": "/synthetic/seam-project", "branch": "main"}}})
}

pub fn cop_usage(at: f64, input: u64, output: u64) -> serde_json::Value {
    json!({"type": "assistant.usage", "timestamp": at, "data": {
        "model": "synthetic-model", "inputTokens": input, "outputTokens": output}})
}

/// `session.shutdown` with one model `(input, output, cache read, cache write)`.
pub fn cop_shutdown(at: f64, usage: (u64, u64, u64, u64)) -> serde_json::Value {
    let (i, o, cr, cw) = usage;
    json!({"type": "session.shutdown", "timestamp": at, "data": {
        "shutdownType": "routine", "currentModel": "synthetic-model",
        "modelMetrics": {"synthetic-model": {
            "requests": {"count": 2, "cost": 1},
            "usage": {"inputTokens": i, "outputTokens": o, "cacheReadTokens": cr,
                      "cacheWriteTokens": cw, "reasoningTokens": 5}}}}})
}

pub fn cop_message(at: f64) -> serde_json::Value {
    json!({"type": "user.message", "timestamp": at, "data": {"content": CANARY_COPILOT_MSG}})
}

pub fn cop_session(root: &Path, sid: &str, events: &[serde_json::Value]) {
    write(
        &root.join("session-state").join(sid).join("events.jsonl"),
        jsonl(events),
    );
}

/// One `message_send` line in the shape the Aider adapter attributes to a session.
pub fn aider_line(sid: &str, at: f64, prompt: u64, completion: u64) -> serde_json::Value {
    json!({"event": "message_send", "time": at, "session_id": sid,
           "user_id": CANARY_AIDER_USER,
           "properties": {"model": "synthetic-model", "prompt_tokens": prompt,
                          "completion_tokens": completion, "cost": 0.01}})
}

pub fn aider_log(path: &Path, lines: &[serde_json::Value]) {
    write(path, jsonl(lines));
}

// ---------------------------------------------------------------------------------------------
// T3 Code
// ---------------------------------------------------------------------------------------------

const T3_V1_SCHEMA: &str = "
CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT NOT NULL,
  workspace_root TEXT NOT NULL, scripts_json TEXT NOT NULL, created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL, deleted_at TEXT);
CREATE TABLE projection_threads (thread_id TEXT PRIMARY KEY, project_id TEXT NOT NULL,
  title TEXT NOT NULL, branch TEXT, worktree_path TEXT, latest_turn_id TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, deleted_at TEXT,
  model_selection_json TEXT, archived_at TEXT, latest_user_message_at TEXT);
CREATE TABLE projection_thread_messages (message_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL,
  role TEXT NOT NULL, text TEXT NOT NULL);
CREATE TABLE auth_pairing_links (id TEXT PRIMARY KEY, credential TEXT NOT NULL);
";

const T3_V2_SCHEMA: &str = "
CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL, title TEXT NOT NULL, default_provider TEXT NOT NULL,
  runtime_mode TEXT NOT NULL, interaction_mode TEXT NOT NULL, active_provider_thread_id TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, archived_at TEXT, deleted_at TEXT,
  payload_json TEXT NOT NULL, provider_instance_id TEXT, fork_run_ids_json TEXT);
CREATE TABLE orchestration_v2_projection_runs (run_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL,
  ordinal INTEGER NOT NULL, provider TEXT NOT NULL, provider_thread_id TEXT, status TEXT NOT NULL,
  requested_at TEXT NOT NULL, completed_at TEXT, payload_json TEXT NOT NULL,
  provider_instance_id TEXT);
CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT PRIMARY KEY,
  thread_id TEXT, owner_node_id TEXT, provider TEXT NOT NULL, provider_session_id TEXT,
  status TEXT NOT NULL, first_run_ordinal INTEGER, last_run_ordinal INTEGER,
  updated_at TEXT NOT NULL, payload_json TEXT NOT NULL, driver TEXT, provider_instance_id TEXT);
CREATE TABLE orchestration_v2_projection_provider_turns (provider_turn_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, provider_thread_id TEXT NOT NULL, node_id TEXT NOT NULL,
  run_attempt_id TEXT, ordinal INTEGER NOT NULL, status TEXT NOT NULL, started_at TEXT,
  completed_at TEXT, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_legacy_imports (thread_id TEXT PRIMARY KEY,
  source_updated_at TEXT NOT NULL, shell_imported_at TEXT NOT NULL, transcript_imported_at TEXT,
  imported_message_count INTEGER NOT NULL DEFAULT 0, last_error TEXT);
CREATE TABLE orchestration_v2_projection_messages (message_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL, role TEXT NOT NULL, payload_json TEXT NOT NULL, search_text TEXT);
CREATE TABLE auth_sessions (session_id TEXT PRIMARY KEY, subject TEXT NOT NULL,
  client_user_agent TEXT);
";

fn t3_project(conn: &Connection) {
    conn.execute(
        "INSERT INTO projection_projects VALUES ('p1', 'seam-project', '/synthetic/seam-project', '[]', ?1, ?1, NULL)",
        params![iso(NOW - 9000.0)],
    )
    .unwrap();
}

/// A complete `statev2.sqlite` (WAL mode, checkpointed): thread `t3-wrap` wraps Codex
/// `cx-env` and Claude `cl-env` (two provider threads, strong references) and has one complete
/// usage turn; thread `t3-kid` is its lineage child with its own usage turn.
pub fn t3_statev2(db: &Path) {
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = Connection::open(db).unwrap();
    let _: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
        .unwrap();
    conn.execute_batch(T3_V1_SCHEMA).unwrap();
    conn.execute_batch(T3_V2_SCHEMA).unwrap();
    t3_project(&conn);
    let t = |d: f64| iso(NOW - d);
    let thread = |id: &str, title: &str, age: f64, payload: serde_json::Value| {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (?1, 'p1', ?2, 'codex', 'full-access', 'default', NULL, ?3, ?4, NULL, NULL, ?5, 'codex', NULL)",
            params![id, title, t(age + 1000.0), t(age), payload.to_string()],
        )
        .unwrap();
    };
    thread(
        "t3-wrap",
        "Synthetic: seam wrapper thread",
        600.0,
        json!({"title": CANARY_T3_PAYLOAD_TITLE,
               "modelSelection": {"instanceId": "codex", "model": "gpt-seam"},
               "lineage": {"parentThreadId": null}}),
    );
    thread(
        "t3-kid",
        "Synthetic: seam child thread",
        650.0,
        json!({"modelSelection": {"instanceId": "codex", "model": "gpt-seam"},
               "lineage": {"parentThreadId": "t3-wrap"}}),
    );
    let provider_thread = |pt: &str, tid: &str, age: f64, driver: &str, native: &str| {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?1, ?2, NULL, ?3, NULL, 'idle', 1, 1, ?4, ?5, ?3, ?3)",
            params![
                pt,
                tid,
                driver,
                t(age),
                json!({"nativeThreadRef": {"driver": driver, "nativeId": native,
                                           "strength": "strong"}})
                .to_string()
            ],
        )
        .unwrap();
    };
    provider_thread("pt-cx", "t3-wrap", 700.0, "codex", "cx-env");
    provider_thread("pt-cl", "t3-wrap", 650.0, "claudeAgent", "cl-env");
    conn.execute(
        "INSERT INTO orchestration_v2_projection_runs VALUES ('run-1', 't3-wrap', 1, 'codex', NULL, 'completed', ?1, ?1, '{}', NULL)",
        params![t(700.0)],
    )
    .unwrap();
    let turn = |id: &str, tid: &str, usage: serde_json::Value| {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_provider_turns VALUES (?1, ?2, 'pt-cx', 'node-1', NULL, 1, 'completed', NULL, NULL, ?3)",
            params![id, tid, json!({"turnTokenUsage": usage}).to_string()],
        )
        .unwrap();
    };
    turn(
        "turn-w",
        "t3-wrap",
        json!({"usageStatus": "complete", "inputTokens": 2000, "outputTokens": 400,
               "cachedInputTokens": 800, "cacheCreationTokens": 100, "reasoningTokens": 60}),
    );
    turn(
        "turn-k",
        "t3-kid",
        json!({"usageStatus": "complete", "inputTokens": 300, "outputTokens": 30}),
    );
    conn.execute_batch(&format!(
        "INSERT INTO orchestration_v2_projection_messages VALUES ('m1', 't3-wrap', 'user', '{{\"text\":\"{msg}\"}}', '{msg}');
         INSERT INTO auth_sessions VALUES ('s1', 'u', '{auth}');",
        msg = CANARY_T3_MESSAGE,
        auth = CANARY_T3_AUTH,
    ))
    .unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
}

/// A stale V1 `state.sqlite` next to the complete V2 store (left behind by the migration):
/// its never-migrated thread must not be shown.
pub fn t3_stale_v1(db: &Path) {
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = Connection::open(db).unwrap();
    conn.execute_batch(T3_V1_SCHEMA).unwrap();
    t3_project(&conn);
    conn.execute(
        "INSERT INTO projection_threads VALUES ('t3-v1-only', 'p1', 'Synthetic: never migrated', NULL, NULL, NULL, ?1, ?1, NULL, NULL, NULL, ?1)",
        params![iso(NOW - 5000.0)],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO projection_thread_messages VALUES ('m1', 't3-v1-only', 'user', ?1)",
        params![CANARY_T3_MESSAGE],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO auth_pairing_links VALUES ('a1', ?1)",
        params![CANARY_T3_AUTH],
    )
    .unwrap();
}
