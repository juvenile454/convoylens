//! SYNTHETIC fixtures for the extended-set seam test (`seam_extended_set.rs`).
//!
//! One temporary directory holds a synthetic home plus sibling directories that stand in for
//! the locations named by environment variables (`XDG_DATA_HOME`, `OPENCODE_DB`,
//! `GEMINI_CLI_HOME`, `CLINE_DIR`, `CODEX_HOME`). Every store, session ID, counter and canary
//! in here is invented; nothing is real agent data. Antigravity, Cursor and Cline v4 use the
//! shared fixture modules (`antigravity_support`, `cursor_support`, `common::cline_v4`) directly;
//! OpenCode and Gemini builders are condensed copies of the `opencode_portability` and
//! `gemini_portability` fixtures.
#![allow(dead_code)]

use convoylens_adapters::ScanEnv;
use rusqlite::{Connection, params};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Fixed scan time (same value as every per-adapter fixture).
pub const NOW: f64 = 1_796_918_400.0;

/// Every seam-owned canary starts with this prefix; none may reach any output channel.
pub const CANARY_PREFIX: &str = "CANARY_SEAM_W2_";
pub const CANARY_OC_V1_CONTENT: &str = "CANARY_SEAM_W2_OC_V1_MESSAGE_CONTENT";
pub const CANARY_OC_V1_PART: &str = "CANARY_SEAM_W2_OC_V1_PART";
pub const CANARY_OC_V2_CONTENT: &str = "CANARY_SEAM_W2_OC_V2_MESSAGE_CONTENT";
pub const CANARY_OC_V2_PART: &str = "CANARY_SEAM_W2_OC_V2_PART";
pub const CANARY_OC_AUTH: &str = "CANARY_SEAM_W2_OC_AUTH_JSON";
pub const CANARY_GEM_CONTENT: &str = "CANARY_SEAM_W2_GEMINI_CONTENT";
pub const CANARY_GEM_THOUGHT: &str = "CANARY_SEAM_W2_GEMINI_THOUGHT";
pub const CANARY_GEM_SUMMARY: &str = "CANARY_SEAM_W2_GEMINI_SUMMARY";
pub const CANARY_GEM_SUBMETA: &str = "CANARY_SEAM_W2_GEMINI_SUBAGENT_META";
pub const CANARY_GEM_OAUTH: &str = "CANARY_SEAM_W2_GEMINI_OAUTH";
pub const CANARY_GEM_PROJECTS: &str = "CANARY_SEAM_W2_GEMINI_PROJECTS";

/// The SYNTHETIC seam home: `<tmp>/home` plus one sibling per variable location.
pub struct SeamHome {
    pub dir: TempDir,
    pub home: PathBuf,
    /// `XDG_DATA_HOME` (OpenCode reads `<value>/opencode`).
    pub xdg_data: PathBuf,
    /// `XDG_CONFIG_HOME` (Linux editor user roots: Cursor, Cline, Roo Code).
    pub xdg_config: PathBuf,
    /// `OPENCODE_DB` (one absolute database file outside the home).
    pub opencode_db: PathBuf,
    /// `GEMINI_CLI_HOME` (a home replacement: `<value>/.gemini/tmp`).
    pub gemini_home: PathBuf,
    /// `CLINE_DIR` (Cline v4 data in `<value>/data`).
    pub cline_dir: PathBuf,
    /// `CODEX_HOME` (core set, coexistence across both sets).
    pub codex_home: PathBuf,
}

impl SeamHome {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        Self {
            xdg_data: dir.path().join("xdg-data"),
            xdg_config: dir.path().join("xdg-config"),
            opencode_db: dir.path().join("oc-ext").join("opencode-ext.db"),
            gemini_home: dir.path().join("gemini-home"),
            cline_dir: dir.path().join("cline-dir"),
            codex_home: dir.path().join("codex-home"),
            home,
            dir,
        }
    }

    /// `<XDG_DATA_HOME>/opencode`.
    pub fn xdg_opencode(&self) -> PathBuf {
        self.xdg_data.join("opencode")
    }

    /// `<GEMINI_CLI_HOME>/.gemini/tmp`.
    pub fn gemini_env_tmp(&self) -> PathBuf {
        self.gemini_home.join(".gemini").join("tmp")
    }

    /// `<CLINE_DIR>/data`.
    pub fn cline_env_data(&self) -> PathBuf {
        self.cline_dir.join("data")
    }

    /// A data directory for the persistent cache, outside the home and every agent location.
    pub fn data_dir(&self, name: &str) -> PathBuf {
        let dir = self.dir.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The isolated scan environment with every seam variable set.
    pub fn env(&self) -> ScanEnv {
        ScanEnv::isolated(&self.home)
            .with_var("XDG_DATA_HOME", self.xdg_data.as_os_str())
            .with_var("XDG_CONFIG_HOME", self.xdg_config.as_os_str())
            .with_var("OPENCODE_DB", self.opencode_db.as_os_str())
            .with_var("GEMINI_CLI_HOME", self.gemini_home.as_os_str())
            .with_var("CLINE_DIR", self.cline_dir.as_os_str())
            .with_var("CODEX_HOME", self.codex_home.as_os_str())
    }

    /// The same home without any variable (default locations only).
    pub fn plain_env(&self) -> ScanEnv {
        ScanEnv::isolated(&self.home)
    }

    /// Every directory tree the seam writes (for `pin_mtimes`).
    pub fn roots(&self) -> Vec<PathBuf> {
        vec![
            self.home.clone(),
            self.xdg_data.clone(),
            self.xdg_config.clone(),
            self.opencode_db.parent().unwrap().to_path_buf(),
            self.gemini_home.clone(),
            self.cline_dir.clone(),
            self.codex_home.clone(),
        ]
    }
}

impl Default for SeamHome {
    fn default() -> Self {
        Self::new()
    }
}

pub fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// Epoch milliseconds `age` seconds before [`NOW`].
pub fn ms(age: f64) -> i64 {
    ((NOW - age) * 1000.0) as i64
}

/// RFC 3339 timestamp `age` seconds before [`NOW`].
pub fn rfc3339(age: f64) -> String {
    chrono::DateTime::from_timestamp((NOW - age) as i64, 0)
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

// ---------------------------------------------------------------------------------------------
// OpenCode: v1 `session`/`message` and v2 `session_v2`/`session_message`
// ---------------------------------------------------------------------------------------------

/// Recorded OpenCode message counters: (input without cache, output without reasoning,
/// reasoning, cache read, cache write, cost).
pub type OcTokens = (u64, u64, u64, u64, u64, f64);

/// One OpenCode session row with at most one assistant message.
pub struct OcSession {
    pub id: &'static str,
    pub parent: Option<&'static str>,
    pub age: f64,
    pub tokens: Option<OcTokens>,
}

pub fn oc(id: &'static str, age: f64, tokens: Option<OcTokens>) -> OcSession {
    OcSession {
        id,
        parent: None,
        age,
        tokens,
    }
}

fn oc_tokens_json(t: OcTokens) -> serde_json::Value {
    json!({"input": t.0, "output": t.1, "reasoning": t.2, "cache": {"read": t.3, "write": t.4}})
}

/// OpenCode 1.x database (`session` + `message` + forbidden `part`).
pub fn oc_v1_db(path: &Path, sessions: &[OcSession]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE session (
            id TEXT PRIMARY KEY, parent_id TEXT, title TEXT, directory TEXT,
            version TEXT, time_created INTEGER, time_updated INTEGER,
            summary_additions INTEGER, summary_deletions INTEGER, summary_files INTEGER
         );
         CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
         CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, data TEXT);",
    )
    .unwrap();
    for s in sessions {
        conn.execute(
            "INSERT INTO session VALUES (?1, ?2, 'Synthetic: OpenCode v1', '/synthetic/seam-w2',
               '1.3.0', ?3, ?4, 3, 1, 1)",
            params![s.id, s.parent, ms(s.age + 600.0), ms(s.age)],
        )
        .unwrap();
        if let Some(t) = s.tokens {
            let data = json!({
                "role": "assistant", "providerID": "openai", "modelID": "gpt-seam-v1",
                "cost": t.5, "content": CANARY_OC_V1_CONTENT, "tokens": oc_tokens_json(t),
                "time": {"created": ms(s.age + 30.0), "completed": ms(s.age + 10.0)}
            })
            .to_string();
            let mid = format!("{}-m1", s.id);
            conn.execute(
                "INSERT INTO message VALUES (?1, ?2, ?3, ?4)",
                params![mid, s.id, ms(s.age + 30.0), data],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO part VALUES (?1, ?2, ?3)",
                params![format!("{}-p1", s.id), mid, CANARY_OC_V1_PART],
            )
            .unwrap();
        }
    }
}

/// OpenCode 2.x database (`session_v2` + `session_message` + forbidden `session_part`).
/// The `session_v2` token columns stay at their `DEFAULT 0`; counters come from the message.
pub fn oc_v2_db(path: &Path, sessions: &[OcSession]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE session_v2 (id text PRIMARY KEY, parent_id text, title text,
           directory text, version text, agent text, cost real DEFAULT 0 NOT NULL,
           tokens_input integer DEFAULT 0 NOT NULL, tokens_output integer DEFAULT 0 NOT NULL,
           tokens_reasoning integer DEFAULT 0 NOT NULL, tokens_cache_read integer DEFAULT 0 NOT NULL,
           tokens_cache_write integer DEFAULT 0 NOT NULL,
           model text, time_created integer NOT NULL, time_updated integer NOT NULL);
         CREATE TABLE session_message (id text PRIMARY KEY, session_id text NOT NULL,
           type text NOT NULL, time_created integer NOT NULL, data text NOT NULL);
         CREATE TABLE session_part (message_id text, session_id text, data text);",
    )
    .unwrap();
    for s in sessions {
        conn.execute(
            "INSERT INTO session_v2 (id, parent_id, title, directory, version, agent, model,
               time_created, time_updated)
             VALUES (?1, ?2, 'Synthetic: OpenCode v2', '/synthetic/seam-w2', '2.5.1', 'build',
               '{\"id\":\"claude-seam-v2\",\"providerID\":\"anthropic\"}', ?3, ?4)",
            params![s.id, s.parent, ms(s.age + 600.0), ms(s.age)],
        )
        .unwrap();
        if let Some(t) = s.tokens {
            let mid = format!("{}-m1", s.id);
            let data = json!({
                "content": [{"type": "text", "text": CANARY_OC_V2_CONTENT}],
                "cost": t.5, "tokens": oc_tokens_json(t),
                "model": {"id": "claude-seam-v2", "providerID": "anthropic"},
                "time": {"created": ms(s.age + 30.0), "completed": ms(s.age + 10.0)}
            })
            .to_string();
            conn.execute(
                "INSERT INTO session_message VALUES (?1, ?2, 'assistant', ?3, ?4)",
                params![mid, s.id, ms(s.age + 30.0), data],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO session_part VALUES (?1, ?2, ?3)",
                params![mid, s.id, json!({"text": CANARY_OC_V2_PART}).to_string()],
            )
            .unwrap();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Gemini CLI: legacy JSON, JSONL with header, sub-agent JSONL
// ---------------------------------------------------------------------------------------------

/// `<tmp>/<project>/chats`.
pub fn gemini_chats(tmp: &Path, project: &str) -> PathBuf {
    tmp.join(project).join("chats")
}

pub fn gemini_header(sid: &str, kind: &str, start_age: f64, updated_age: f64) -> String {
    let mut v = json!({
        "sessionId": sid, "projectHash": "0".repeat(64),
        "startTime": rfc3339(start_age), "lastUpdated": rfc3339(updated_age), "kind": kind,
        "summary": CANARY_GEM_SUMMARY, "directories": [CANARY_GEM_SUMMARY]
    });
    if kind == "subagent" {
        v["subagentMetadata"] = json!({"objective": CANARY_GEM_SUBMETA});
    }
    v.to_string()
}

pub fn gemini_user(id: &str, age: f64) -> String {
    json!({"id": id, "timestamp": rfc3339(age), "type": "user",
           "content": [{"text": CANARY_GEM_CONTENT}], "displayContent": CANARY_GEM_CONTENT})
    .to_string()
}

/// A `gemini` message; `tokens` = (input, output, cached, thoughts, tool, total).
pub fn gemini_reply(id: &str, age: f64, model: &str, tokens: [u64; 6]) -> String {
    let [input, output, cached, thoughts, tool, total] = tokens;
    json!({
        "id": id, "timestamp": rfc3339(age), "type": "gemini", "model": model,
        "content": CANARY_GEM_CONTENT,
        "thoughts": [{"subject": CANARY_GEM_THOUGHT, "description": CANARY_GEM_THOUGHT}],
        "tokens": {"input": input, "output": output, "cached": cached, "thoughts": thoughts,
                   "tool": tool, "total": total}
    })
    .to_string()
}

/// JSONL records, each terminated by a line feed.
pub fn jsonl_lines(path: &Path, lines: &[String]) {
    let mut text = String::new();
    for l in lines {
        text.push_str(l);
        text.push('\n');
    }
    write(path, text);
}

/// Legacy whole-file `session-*.json` document (one user + one gemini message).
pub fn gemini_legacy_json(sid: &str, age: f64, tokens: [u64; 6]) -> String {
    let [input, output, cached, thoughts, tool, total] = tokens;
    json!({
        "sessionId": sid, "projectHash": "0".repeat(64),
        "startTime": rfc3339(age + 300.0), "lastUpdated": rfc3339(age),
        "summary": CANARY_GEM_SUMMARY,
        "messages": [
            {"id": "u1", "timestamp": rfc3339(age + 60.0), "type": "user", "content": CANARY_GEM_CONTENT},
            {"id": "g1", "timestamp": rfc3339(age), "type": "gemini", "model": "gemini-seam-json",
             "content": CANARY_GEM_CONTENT,
             "tokens": {"input": input, "output": output, "cached": cached, "thoughts": thoughts,
                        "tool": tool, "total": total}}
        ]
    })
    .to_string()
}

/// Files next to the chats that must never be opened.
pub fn gemini_forbidden_files(gemini_dir: &Path) {
    write(&gemini_dir.join("oauth_creds.json"), CANARY_GEM_OAUTH);
    write(&gemini_dir.join("google_accounts.json"), CANARY_GEM_OAUTH);
    write(&gemini_dir.join("projects.json"), CANARY_GEM_PROJECTS);
    write(
        &gemini_dir.join("tmp").join("proj").join(".project_root"),
        CANARY_GEM_PROJECTS,
    );
}
