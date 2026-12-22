//! SYNTHETIC Antigravity fixtures shared by `antigravity_portability.rs` and
//! `antigravity_sql_access.rs`.
//!
//! The databases follow the DDL of the Antigravity CLI/App `conversation_summaries.db` and
//! `conversations/*.db` closely enough for the adapter,
//! including every table and column it must never read; those carry canaries. Nothing here is
//! real agent data.
#![allow(dead_code)]

use crate::common::extended_set::{pb_push_bytes, pb_push_varint_field};
use rusqlite::{Connection, params};
use std::fs;
use std::path::{Path, PathBuf};

pub const NOW: f64 = 1_796_918_400.0;

pub const CANARY_PREFIX: &str = "CANARY_PORT_ANTIGRAVITY_";
pub const CANARY_PREVIEW: &str = "CANARY_PORT_ANTIGRAVITY_PREVIEW_COLUMN_01";
pub const CANARY_RAW_SUMMARY: &str = "CANARY_PORT_ANTIGRAVITY_RAW_SUMMARY_BLOB_02";
pub const CANARY_FTS: &str = "CANARY_PORT_ANTIGRAVITY_FTS_BODY_03";
pub const CANARY_BATTLE: &str = "CANARY_PORT_ANTIGRAVITY_BATTLE_ID_04";
pub const CANARY_GROUP: &str = "CANARY_PORT_ANTIGRAVITY_GROUP_ID_05";
pub const CANARY_STEPS: &str = "CANARY_PORT_ANTIGRAVITY_STEP_PAYLOAD_06";
pub const CANARY_EXECUTOR: &str = "CANARY_PORT_ANTIGRAVITY_EXECUTOR_METADATA_07";
pub const CANARY_TRAJECTORY: &str = "CANARY_PORT_ANTIGRAVITY_TRAJECTORY_META_08";
pub const CANARY_TRAJ_BLOB: &str = "CANARY_PORT_ANTIGRAVITY_TRAJECTORY_BLOB_09";
pub const CANARY_PARENT_REF: &str = "CANARY_PORT_ANTIGRAVITY_PARENT_REFERENCE_10";
pub const CANARY_BATTLE_INFO: &str = "CANARY_PORT_ANTIGRAVITY_BATTLE_MODE_INFO_11";
pub const CANARY_REQ_BLOB: &str = "CANARY_PORT_ANTIGRAVITY_REQUEST_SNAPSHOT_12";
pub const CANARY_META_OTHER: &str = "CANARY_PORT_ANTIGRAVITY_GEN_METADATA_OTHER_13";
pub const CANARY_HISTORY: &str = "CANARY_PORT_ANTIGRAVITY_HISTORY_JSONL_14";
pub const CANARY_OAUTH: &str = "CANARY_PORT_ANTIGRAVITY_OAUTH_TOKEN_15";
pub const CANARY_PLUGIN_TOKEN: &str = "CANARY_PORT_ANTIGRAVITY_PLUGIN_TOKEN_16";
pub const CANARY_ANNOTATION: &str = "CANARY_PORT_ANTIGRAVITY_ANNOTATION_TITLE_17";
pub const CANARY_CONTENT: &str = "CANARY_PORT_ANTIGRAVITY_TRANSCRIPT_CONTENT_18";
pub const CANARY_THINKING: &str = "CANARY_PORT_ANTIGRAVITY_TRANSCRIPT_THINKING_19";
pub const CANARY_ARTIFACT: &str = "CANARY_PORT_ANTIGRAVITY_BRAIN_ARTIFACT_20";
pub const CANARY_LEGACY_PB: &str = "CANARY_PORT_ANTIGRAVITY_LEGACY_PB_21";
pub const CANARY_IMPLICIT: &str = "CANARY_PORT_ANTIGRAVITY_IMPLICIT_PB_22";
pub const CANARY_SETTINGS: &str = "CANARY_PORT_ANTIGRAVITY_SETTINGS_23";
pub const CANARY_FULL_TRANSCRIPT: &str = "CANARY_PORT_ANTIGRAVITY_TRANSCRIPT_FULL_24";
pub const CANARY_APP_DATA_DIR: &str = "CANARY_PORT_ANTIGRAVITY_APP_DATA_DIR_VALUE_25";

/// `conversation_summaries.db` (CLI/app DDL, `ddl-lokal.md`); `app_data_dir` can be left out
/// to mimic older databases without that column.
const SUMMARIES_SCHEMA: &str = "
CREATE TABLE conversation_parents (conversation_id TEXT PRIMARY KEY, parent_id TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE `conversation_summaries` (`conversation_id` text,`title` text NOT NULL DEFAULT \"\",
  `preview` text NOT NULL DEFAULT \"\",`step_count` integer NOT NULL DEFAULT 0,
  `last_modified_time` datetime NOT NULL,`workspace_uris` text NOT NULL,
  `status` text NOT NULL DEFAULT \"\",`source` text NOT NULL DEFAULT \"\",
  `project_id` text NOT NULL DEFAULT \"\",`agent_name` text NOT NULL DEFAULT \"\",
  `parent_conversation_id` text NOT NULL DEFAULT \"\",`nesting_depth` integer NOT NULL DEFAULT 0,
  `battle_id` text NOT NULL DEFAULT \"\",`winning_conversation_id` text NOT NULL DEFAULT \"\",
  `not_fully_idle` numeric NOT NULL DEFAULT false,`killed` numeric NOT NULL DEFAULT false,
  `last_user_input_time` datetime NOT NULL,`last_user_input_step_index` integer NOT NULL DEFAULT -1,
  `app_data_dir` text NOT NULL DEFAULT \"\",`raw_summary` blob,`group_id` text NOT NULL DEFAULT \"\",
  PRIMARY KEY (`conversation_id`));
CREATE TABLE conversations_fts (conversation_id TEXT, chunk_index INTEGER, title TEXT,
  workspace TEXT, project TEXT, user_body TEXT, agent_body TEXT);
CREATE TABLE search_schema_version (version INTEGER PRIMARY KEY);
";

/// One `conversation_summaries` row (everything else is a default or a canary).
#[derive(Clone)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub step_count: i64,
    pub last_modified: String,
    pub source: String,
    pub agent_name: String,
    pub parent: String,
    pub app_data_dir: String,
    pub running: bool,
    pub killed: bool,
}

impl Row {
    /// An idle row last modified `age` seconds before [`NOW`].
    pub fn new(id: &str, title: &str, age: f64) -> Self {
        Self {
            id: id.to_string(),
            title: title.to_string(),
            step_count: 5,
            last_modified: iso(NOW - age),
            source: String::new(),
            agent_name: String::new(),
            parent: String::new(),
            app_data_dir: String::new(),
            running: false,
            killed: false,
        }
    }

    pub fn steps(mut self, n: i64) -> Self {
        self.step_count = n;
        self
    }

    pub fn parent(mut self, parent: &str) -> Self {
        self.parent = parent.to_string();
        self
    }

    pub fn app_data_dir(mut self, dir: &str) -> Self {
        self.app_data_dir = dir.to_string();
        self
    }

    pub fn source(mut self, source: &str) -> Self {
        self.source = source.to_string();
        self
    }

    pub fn running(mut self) -> Self {
        self.running = true;
        self
    }
}

pub fn iso(epoch: f64) -> String {
    chrono::DateTime::from_timestamp(epoch as i64, 0)
        .unwrap()
        .format("%Y-%m-%d %H:%M:%S+00:00")
        .to_string()
}

/// `<base>/conversation_summaries.db` with `rows`; every forbidden column and table carries a
/// canary. Returns the database path.
pub fn write_summaries(base: &Path, rows: &[Row]) -> PathBuf {
    write_summaries_with(base, rows, true)
}

pub fn write_summaries_with(base: &Path, rows: &[Row], with_app_data_dir: bool) -> PathBuf {
    fs::create_dir_all(base).unwrap();
    let db = base.join("conversation_summaries.db");
    let conn = Connection::open(&db).unwrap();
    let schema = if with_app_data_dir {
        SUMMARIES_SCHEMA.to_string()
    } else {
        SUMMARIES_SCHEMA.replace("`app_data_dir` text NOT NULL DEFAULT \"\",", "")
    };
    conn.execute_batch(&schema).unwrap();
    for r in rows {
        let ws = format!("[\"file:///synthetic/{}\"]", r.id);
        if with_app_data_dir {
            conn.execute(
                "INSERT INTO conversation_summaries (conversation_id, title, preview, step_count,
                    last_modified_time, workspace_uris, status, source, agent_name,
                    parent_conversation_id, battle_id, winning_conversation_id, not_fully_idle,
                    killed, last_user_input_time, app_data_dir, raw_summary, group_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?5, ?15, ?16, ?17)",
                params![
                    r.id,
                    r.title,
                    CANARY_PREVIEW,
                    r.step_count,
                    r.last_modified,
                    ws,
                    if r.running { "CASCADE_RUN_STATUS_RUNNING" } else { "CASCADE_RUN_STATUS_IDLE" },
                    r.source,
                    r.agent_name,
                    r.parent,
                    CANARY_BATTLE,
                    r.id,
                    i64::from(r.running),
                    i64::from(r.killed),
                    r.app_data_dir,
                    CANARY_RAW_SUMMARY.as_bytes(),
                    CANARY_GROUP,
                ],
            )
            .unwrap();
        } else {
            conn.execute(
                "INSERT INTO conversation_summaries (conversation_id, title, preview, step_count,
                    last_modified_time, workspace_uris, status, source, agent_name,
                    parent_conversation_id, battle_id, winning_conversation_id, not_fully_idle,
                    killed, last_user_input_time, raw_summary, group_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?5, ?15, ?16)",
                params![
                    r.id,
                    r.title,
                    CANARY_PREVIEW,
                    r.step_count,
                    r.last_modified,
                    ws,
                    if r.running { "CASCADE_RUN_STATUS_RUNNING" } else { "CASCADE_RUN_STATUS_IDLE" },
                    r.source,
                    r.agent_name,
                    r.parent,
                    CANARY_BATTLE,
                    r.id,
                    i64::from(r.running),
                    i64::from(r.killed),
                    CANARY_RAW_SUMMARY.as_bytes(),
                    CANARY_GROUP,
                ],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO conversations_fts VALUES (?1, 0, ?2, '', '', ?3, ?3)",
            params![r.id, r.title, CANARY_FTS],
        )
        .unwrap();
    }
    db
}

/// A protobuf `gen_metadata` response row naming `model` (field 1 -> 19), with a canary in the
/// sub-field 20 next to it.
pub fn response_blob(model: &str) -> Vec<u8> {
    let mut inner = Vec::new();
    pb_push_varint_field(&mut inner, 3, 1535);
    pb_push_bytes(&mut inner, 19, model.as_bytes());
    pb_push_bytes(&mut inner, 20, CANARY_META_OTHER.as_bytes());
    let mut top = Vec::new();
    // Field 2 stands for `message_prompts`/`system_prompt` neighbours (never decoded).
    pb_push_bytes(&mut top, 2, b"\x26\x27");
    pb_push_bytes(&mut top, 1, &inner);
    top
}

/// `<base>/conversations/<id>.db` (conversation DDL of `ddl-lokal.md`). `models` become the
/// small response rows `idx` 1.. (the last one is the newest); a request snapshot with a
/// canary and a spoofed small request row (top field 3) follow with the highest `idx`, so the
/// adapter has to skip them to find the newest response. Returns the database path.
pub fn write_conversation_db(base: &Path, id: &str, models: &[&str]) -> PathBuf {
    let dir = base.join("conversations");
    fs::create_dir_all(&dir).unwrap();
    let db = dir.join(format!("{id}.db"));
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE `battle_mode_infos` (`idx` integer,`data` blob,PRIMARY KEY (`idx`));
         CREATE TABLE `executor_metadata` (`idx` integer,`data` blob,PRIMARY KEY (`idx`));
         CREATE TABLE `gen_metadata` (`idx` integer,`data` blob,`size` integer NOT NULL DEFAULT 0,PRIMARY KEY (`idx`));
         CREATE TABLE `parent_references` (`idx` integer,`data` blob,PRIMARY KEY (`idx`));
         CREATE TABLE `steps` (`idx` integer,`step_type` integer NOT NULL DEFAULT 0,`status` integer NOT NULL DEFAULT 0,
            `has_subtrajectory` numeric NOT NULL DEFAULT false,`metadata` blob,`error_details` blob,`permissions` blob,
            `task_details` blob,`render_info` blob,`step_payload` blob,`step_format` integer NOT NULL DEFAULT 0,PRIMARY KEY (`idx`));
         CREATE TABLE `trajectory_meta` (`trajectory_id` text,`cascade_id` text,`trajectory_type` integer,`source` integer,PRIMARY KEY (`trajectory_id`));
         CREATE TABLE `trajectory_metadata_blob` (`id` text DEFAULT \"main\",`data` blob,PRIMARY KEY (`id`));",
    )
    .unwrap();
    for (i, model) in models.iter().enumerate() {
        let blob = response_blob(model);
        conn.execute(
            "INSERT INTO gen_metadata VALUES (?1, ?2, ?3)",
            params![(i + 1) as i64, &blob, blob.len() as i64],
        )
        .unwrap();
    }
    let next = models.len() as i64 + 1;
    // Large request snapshot (top field 3, prompt canary): never decoded.
    let mut big = CANARY_REQ_BLOB.as_bytes().to_vec();
    big.resize(20_000, b'p');
    let mut request = Vec::new();
    pb_push_bytes(&mut request, 3, b"config");
    pb_push_bytes(&mut request, 1, &big);
    conn.execute(
        "INSERT INTO gen_metadata VALUES (?1, ?2, ?3)",
        params![next, &request, request.len() as i64],
    )
    .unwrap();
    // Small spoofed request row: carries a model-looking canary but also top field 3.
    let mut spoof = response_blob(CANARY_REQ_BLOB);
    pb_push_bytes(&mut spoof, 3, b"request-config");
    conn.execute(
        "INSERT INTO gen_metadata VALUES (?1, ?2, ?3)",
        params![next + 1, &spoof, spoof.len() as i64],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO steps (idx, step_payload, metadata) VALUES (0, ?1, ?1)",
        params![CANARY_STEPS.as_bytes()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO executor_metadata VALUES (0, ?1)",
        params![CANARY_EXECUTOR.as_bytes()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO trajectory_meta VALUES (?1, ?2, 1, 17)",
        params![CANARY_TRAJECTORY, id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO trajectory_metadata_blob VALUES ('main', ?1)",
        params![CANARY_TRAJ_BLOB.as_bytes()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO parent_references VALUES (0, ?1)",
        params![CANARY_PARENT_REF.as_bytes()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO battle_mode_infos VALUES (0, ?1)",
        params![CANARY_BATTLE_INFO.as_bytes()],
    )
    .unwrap();
    db
}

/// One `PLANNER_RESPONSE` transcript step.
pub struct Step {
    pub index: u64,
    pub input: u64,
    pub cache_read: u64,
    pub output: u64,
    pub age: f64,
}

pub fn step(index: u64, input: u64, cache_read: u64, output: u64, age: f64) -> Step {
    Step {
        index,
        input,
        cache_read,
        output,
        age,
    }
}

/// `<base>/brain/<id>/.system_generated/logs/transcript.jsonl` with `steps` plus one
/// `USER_INPUT`; `content`/`thinking` carry canaries. Returns the transcript path.
pub fn write_transcript(base: &Path, id: &str, steps: &[Step]) -> PathBuf {
    let logs = base
        .join("brain")
        .join(id)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&logs).unwrap();
    let mut text = String::new();
    let first_age = steps.iter().map(|s| s.age).fold(0.0, f64::max) + 30.0;
    text.push_str(
        &serde_json::json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": iso(NOW - first_age).replace(' ', "T"),
            "content": CANARY_CONTENT,
        })
        .to_string(),
    );
    text.push('\n');
    for s in steps {
        text.push_str(
            &serde_json::json!({
                "step_index": s.index,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": iso(NOW - s.age).replace(' ', "T"),
                "input_tokens": s.input,
                "cache_read_tokens": s.cache_read,
                "output_tokens": s.output,
                "content": CANARY_CONTENT,
                "thinking": CANARY_THINKING,
                "tool_calls": [{"name": "x", "args": CANARY_CONTENT}],
            })
            .to_string(),
        );
        text.push('\n');
    }
    let path = logs.join("transcript.jsonl");
    fs::write(&path, text).unwrap();
    // Content-only siblings the adapter must never open.
    fs::write(logs.join("transcript_full.jsonl"), CANARY_FULL_TRANSCRIPT).unwrap();
    let step_dir = base
        .join("brain")
        .join(id)
        .join(".system_generated")
        .join("steps")
        .join("0");
    fs::create_dir_all(&step_dir).unwrap();
    fs::write(step_dir.join("content.md"), CANARY_ARTIFACT).unwrap();
    path
}

/// A brain folder with markdown artifacts only (no transcript).
pub fn write_artifact_only_brain(base: &Path, id: &str) {
    let dir = base.join("brain").join(id);
    fs::create_dir_all(dir.join(".user_uploaded")).unwrap();
    fs::create_dir_all(dir.join("messages")).unwrap();
    fs::write(dir.join("task.md"), CANARY_ARTIFACT).unwrap();
    fs::write(dir.join("walkthrough.md"), CANARY_ARTIFACT).unwrap();
    fs::write(dir.join(".user_uploaded").join("u.txt"), CANARY_ARTIFACT).unwrap();
    fs::write(dir.join("messages").join("m.json"), CANARY_ARTIFACT).unwrap();
}

/// Files of a base that must never be opened (credentials, prompts, configuration, titles).
pub fn write_forbidden_files(base: &Path, id: &str) {
    fs::create_dir_all(base).unwrap();
    fs::write(base.join("history.jsonl"), CANARY_HISTORY).unwrap();
    fs::write(base.join("antigravity-oauth-token"), CANARY_OAUTH).unwrap();
    fs::write(base.join("settings.json"), CANARY_SETTINGS).unwrap();
    fs::write(base.join("keybindings.json"), CANARY_SETTINGS).unwrap();
    fs::write(base.join("installation_id"), CANARY_SETTINGS).unwrap();
    fs::create_dir_all(base.join("plugin_data").join("p1")).unwrap();
    fs::write(
        base.join("plugin_data").join("p1").join("token.json"),
        CANARY_PLUGIN_TOKEN,
    )
    .unwrap();
    fs::create_dir_all(base.join("annotations")).unwrap();
    fs::write(
        base.join("annotations").join(format!("{id}.pbtxt")),
        format!("title: \"{CANARY_ANNOTATION}\"\n"),
    )
    .unwrap();
    fs::create_dir_all(base.join("implicit")).unwrap();
    fs::write(
        base.join("implicit").join(format!("{id}.pb")),
        CANARY_IMPLICIT,
    )
    .unwrap();
    fs::create_dir_all(base.join("cache")).unwrap();
    fs::write(
        base.join("cache").join("last_conversations.json"),
        CANARY_SETTINGS,
    )
    .unwrap();
    fs::create_dir_all(base.join("log")).unwrap();
    fs::write(base.join("log").join("cli-1.log"), CANARY_SETTINGS).unwrap();
}

/// `<base>/presence/<id>.lock` (empty lock file).
pub fn write_presence_lock(base: &Path, id: &str) -> PathBuf {
    let dir = base.join("presence");
    fs::create_dir_all(&dir).unwrap();
    let lock = dir.join(format!("{id}.lock"));
    fs::write(&lock, b"").unwrap();
    lock
}

/// The three bases of a home.
pub fn app_base(home: &Path) -> PathBuf {
    home.join(".gemini").join("antigravity")
}

pub fn cli_base(home: &Path) -> PathBuf {
    home.join(".gemini").join("antigravity-cli")
}

pub fn ide_base(home: &Path) -> PathBuf {
    home.join(".gemini").join("antigravity-ide")
}
