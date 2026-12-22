//! SYNTHETIC Cursor fixtures shared by `cursor_portability.rs` and `cursor_sql_access.rs`.
//! Every place the adapter must never read carries a canary. Nothing here is real Cursor
//! data.
#![allow(dead_code)]

use convoylens_adapters::cursor::CursorAdapter;
use convoylens_adapters::locations::ScanEnv;
use convoylens_adapters::{AdapterRegistry, MetadataCache};
use convoylens_core::model::CollectionSnapshot;
use convoylens_core::sources::StoreReport;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const NOW: f64 = 1_796_918_400.0;

// Canaries in places that must never reach any output channel.
pub const CANARY_BUBBLE: &str = "CANARY_PORT_CURSOR_FORBIDDEN_BUBBLE_TEXT";
pub const CANARY_COMPOSER_DATA: &str = "CANARY_PORT_CURSOR_FORBIDDEN_COMPOSER_DATA";
pub const CANARY_BLOB_KEY: &str = "CANARY_PORT_CURSOR_FORBIDDEN_BLOB_ENCRYPTION_KEY";
pub const CANARY_ACCESS_TOKEN: &str = "CANARY_PORT_CURSOR_FORBIDDEN_ACCESS_TOKEN";
pub const CANARY_SECRET: &str = "CANARY_PORT_CURSOR_FORBIDDEN_SECRET_STORAGE";
pub const CANARY_PROMPTS: &str = "CANARY_PORT_CURSOR_FORBIDDEN_AI_PROMPTS";
pub const CANARY_MCP_OAUTH: &str = "CANARY_PORT_CURSOR_FORBIDDEN_MCP_OAUTH";
pub const CANARY_SUBTITLE: &str = "CANARY_PORT_CURSOR_FORBIDDEN_SUBTITLE";
pub const CANARY_REPO: &str = "CANARY_PORT_CURSOR_FORBIDDEN_TRACKED_REPO";
pub const CANARY_AGENT_LOCATION: &str = "CANARY_PORT_CURSOR_FORBIDDEN_AGENT_LOCATION";
pub const CANARY_PLAN: &str = "CANARY_PORT_CURSOR_FORBIDDEN_REFERENCED_PLAN";
pub const CANARY_DRAFT: &str = "CANARY_PORT_CURSOR_FORBIDDEN_DRAFT_TARGET";
pub const CANARY_SUBAGENT_TYPE: &str = "CANARY_PORT_CURSOR_FORBIDDEN_SUBAGENT_TYPE_NAME";
pub const CANARY_BACKUP: &str = "CANARY_PORT_CURSOR_FORBIDDEN_BACKUP_COPY";
pub const CANARY_SEARCH_DB: &str = "CANARY_PORT_CURSOR_FORBIDDEN_CONVERSATION_SEARCH";
pub const CANARY_AGENT_HOST: &str = "CANARY_PORT_CURSOR_FORBIDDEN_AGENT_HOST_DB";
pub const CANARY_OVERSIZED: &str = "CANARY_PORT_CURSOR_FORBIDDEN_OVERSIZED_HEADER";
pub const CANARY_WORKSPACE_EXTRA: &str = "CANARY_PORT_CURSOR_FORBIDDEN_WORKSPACE_ITEM";

pub fn all_canaries() -> Vec<&'static str> {
    vec![
        CANARY_BUBBLE,
        CANARY_COMPOSER_DATA,
        CANARY_BLOB_KEY,
        CANARY_ACCESS_TOKEN,
        CANARY_SECRET,
        CANARY_PROMPTS,
        CANARY_MCP_OAUTH,
        CANARY_SUBTITLE,
        CANARY_REPO,
        CANARY_AGENT_LOCATION,
        CANARY_PLAN,
        CANARY_DRAFT,
        CANARY_SUBAGENT_TYPE,
        CANARY_BACKUP,
        CANARY_SEARCH_DB,
        CANARY_AGENT_HOST,
        CANARY_OVERSIZED,
        CANARY_WORKSPACE_EXTRA,
    ]
}

/// `<config_dir>/Cursor/User` of `env` (same place as `common::layout::cursor_user_dir`).
pub fn user_dir(env: &ScanEnv) -> PathBuf {
    env.config_dir().join("Cursor").join("User")
}

pub fn global_dir(user: &Path) -> PathBuf {
    user.join("globalStorage")
}

pub fn global_db(user: &Path) -> PathBuf {
    global_dir(user).join("state.vscdb")
}

pub fn workspace_dir(user: &Path, id: &str) -> PathBuf {
    user.join("workspaceStorage").join(id)
}

/// Epoch milliseconds `secs_ago` before [`NOW`].
pub fn ms_ago(secs_ago: f64) -> i64 {
    ((NOW - secs_ago) * 1000.0) as i64
}

/// Open (create) a SYNTHETIC SQLite database, creating parent directories.
pub fn open_db(path: &Path) -> Connection {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    Connection::open(path).unwrap()
}

/// `ItemTable` / key-value table DDL.
pub fn create_item_table(conn: &Connection) {
    conn.execute_batch("CREATE TABLE ItemTable (key TEXT UNIQUE, value BLOB);")
        .unwrap();
}

pub fn put_item(conn: &Connection, key: &str, value: &[u8]) {
    conn.execute(
        "INSERT INTO ItemTable (key, value) VALUES (?1, ?2)",
        params![key, value],
    )
    .unwrap();
}

/// `composerHeaders` DDL of Cursor 3.24–3.26, including the columns the adapter must
/// never read (`recency`, `checkpointAt`, `subagentTypeName`).
pub fn create_header_table(conn: &Connection) {
    conn.execute_batch(
        "CREATE TABLE composerHeaders(composerId TEXT PRIMARY KEY, workspaceId TEXT, \
         createdAt INTEGER, lastUpdatedAt INTEGER, isArchived INTEGER, isSubagent INTEGER, \
         recency INTEGER, checkpointAt INTEGER, subagentTypeName TEXT, value TEXT); \
         CREATE INDEX ch_ws ON composerHeaders(workspaceId, isSubagent, isArchived, recency); \
         CREATE INDEX ch_recency ON composerHeaders(recency, composerId);",
    )
    .unwrap();
}

/// One row of the full Gen-3 table.
pub struct Gen3Row<'a> {
    pub id: &'a str,
    pub workspace_id: Option<&'a str>,
    pub created_ms: Option<i64>,
    pub updated_ms: Option<i64>,
    pub archived: bool,
    pub subagent: bool,
    pub value: Value,
}

pub fn insert_gen3(conn: &Connection, row: &Gen3Row<'_>) {
    conn.execute(
        "INSERT INTO composerHeaders (composerId, workspaceId, createdAt, lastUpdatedAt, \
         isArchived, isSubagent, recency, checkpointAt, subagentTypeName, value) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            row.id,
            row.workspace_id,
            row.created_ms,
            row.updated_ms,
            row.archived as i64,
            row.subagent as i64,
            row.updated_ms.unwrap_or(0),
            row.updated_ms.unwrap_or(0),
            if row.subagent {
                Some(CANARY_SUBAGENT_TYPE)
            } else {
                None
            },
            row.value.to_string(),
        ],
    )
    .unwrap();
}

/// A header `value` with every forbidden field carrying a canary.
pub fn header_value(id: &str, name: Option<&str>, updated_ms: i64, workspace: Value) -> Value {
    let mut v = json!({
        "type": "head",
        "composerId": id,
        "subtitle": CANARY_SUBTITLE,
        "createdAt": updated_ms - 600_000,
        "lastUpdatedAt": updated_ms,
        "conversationCheckpointLastUpdatedAt": updated_ms,
        "unifiedMode": "agent",
        "forceMode": "edit",
        "hasUnreadMessages": false,
        "contextUsagePercent": 12.5,
        "totalLinesAdded": 40,
        "totalLinesRemoved": 4,
        "isDraft": false,
        "isWorktree": false,
        "numSubComposers": 0,
        "referencedPlans": [CANARY_PLAN],
        "trackedGitRepos": [{"repoPath": CANARY_REPO, "branches": [CANARY_REPO]}],
        "workspaceIdentifier": workspace,
        "agentLocation": {"type": "local", "status": "active",
            "environment": {"id": "env-1", "uri": {"fsPath": CANARY_AGENT_LOCATION}}},
        "agentLocationHistory": [{"id": "h-1", "reason": "created",
            "location": CANARY_AGENT_LOCATION}],
        "draftTarget": {"environment": {"id": CANARY_DRAFT}, "type": "existing"},
        "isArchived": false
    });
    if let Some(name) = name {
        v["name"] = json!(name);
    }
    v
}

/// `workspaceIdentifier` with a folder path.
pub fn ws_with_path(id: &str, fs_path: &str) -> Value {
    json!({"id": id, "uri": {"fsPath": fs_path, "scheme": "file",
        "external": format!("file://{fs_path}")}})
}

/// `workspaceIdentifier` with only an id (cwd resolved via `workspace.json`).
pub fn ws_with_id(id: &str) -> Value {
    json!({"id": id})
}

/// The conversation key-value table with content and keys the adapter must never read:
/// `bubbleId:*` and `composerData:*` (with `blobEncryptionKey`).
pub fn add_conversation_table(conn: &Connection, composer_id: &str) {
    conn.execute_batch("CREATE TABLE cursorDiskKV (key TEXT UNIQUE, value BLOB);")
        .unwrap();
    let rows = [
        (
            format!("bubbleId:{composer_id}:b-1"),
            json!({"type": 1, "text": CANARY_BUBBLE, "tokenCount": {"inputTokens": 900, "outputTokens": 90},
                   "modelInfo": {"modelName": "synthetic-model"}})
            .to_string(),
        ),
        (
            format!("composerData:{composer_id}"),
            json!({"composerId": composer_id, "name": CANARY_COMPOSER_DATA,
                   "blobEncryptionKey": CANARY_BLOB_KEY, "contextTokensUsed": 12345,
                   "modelConfig": {"modelName": "synthetic-model"}})
            .to_string(),
        ),
        (
            "composer.composerHeaders.migratedToTable".to_string(),
            "true".to_string(),
        ),
    ];
    for (k, v) in rows {
        conn.execute(
            "INSERT INTO cursorDiskKV (key, value) VALUES (?1, ?2)",
            params![k, v.as_bytes()],
        )
        .unwrap();
    }
}

/// Global `ItemTable` keys that hold credentials or prompts.
pub fn add_secret_items(conn: &Connection) {
    put_item(
        conn,
        "cursorAuth/accessToken",
        CANARY_ACCESS_TOKEN.as_bytes(),
    );
    put_item(
        conn,
        "cursorAuth/refreshToken",
        CANARY_ACCESS_TOKEN.as_bytes(),
    );
    put_item(
        conn,
        "cursorAuth/cachedEmail",
        CANARY_ACCESS_TOKEN.as_bytes(),
    );
    put_item(
        conn,
        r#"secret://{"extensionId":"vscode.github-authentication","key":"github.auth"}"#,
        CANARY_SECRET.as_bytes(),
    );
    put_item(
        conn,
        "mcpOAuth.secret.synthetic",
        CANARY_MCP_OAUTH.as_bytes(),
    );
    put_item(conn, "aiService.prompts", CANARY_PROMPTS.as_bytes());
    put_item(conn, "composer.composerHeaders.version", b"2");
}

/// Gen 2 index (`{allComposers}`) under `composer.composerHeaders`.
pub fn gen2_index(entries: Vec<Value>) -> Vec<u8> {
    json!({ "allComposers": entries }).to_string().into_bytes()
}

/// A Gen-0 workspace (`workspace.json` + `state.vscdb` with `composer.composerData`).
pub fn write_workspace(user: &Path, id: &str, folder_uri: Option<&str>, composers: Option<Value>) {
    let dir = workspace_dir(user, id);
    std::fs::create_dir_all(&dir).unwrap();
    if let Some(folder) = folder_uri {
        std::fs::write(
            dir.join("workspace.json"),
            json!({ "folder": folder }).to_string(),
        )
        .unwrap();
    }
    let conn = open_db(&dir.join("state.vscdb"));
    create_item_table(&conn);
    if let Some(c) = composers {
        put_item(&conn, "composer.composerData", c.to_string().as_bytes());
    }
    put_item(
        &conn,
        "workbench.panel.aichat.view.aichat.chatdata",
        CANARY_WORKSPACE_EXTRA.as_bytes(),
    );
}

/// Gen-0 composer entry.
pub fn gen0_entry(id: &str, name: &str, updated_ms: i64) -> Value {
    json!({
        "composerId": id, "name": name, "createdAt": updated_ms - 1_000_000,
        "lastUpdatedAt": updated_ms, "unifiedMode": "chat", "forceMode": "edit",
        "totalLinesAdded": 1, "totalLinesRemoved": 1
    })
}

/// Stores the adapter must never open, each carrying a canary: `state.vscdb.backup` (a full
/// Gen-3 copy), `conversation-search.db` and `anysphere.cursor-agent-host/data.sqlite`.
pub fn add_never_opened_files(user: &Path) {
    let backup = global_dir(user).join("state.vscdb.backup");
    let conn = open_db(&backup);
    create_header_table(&conn);
    insert_gen3(
        &conn,
        &Gen3Row {
            id: "backup-only",
            workspace_id: None,
            created_ms: Some(ms_ago(9000.0)),
            updated_ms: Some(ms_ago(8000.0)),
            archived: false,
            subagent: false,
            value: header_value(
                "backup-only",
                Some(CANARY_BACKUP),
                ms_ago(8000.0),
                json!({}),
            ),
        },
    );
    drop(conn);
    let search = open_db(&global_dir(user).join("conversation-search.db"));
    search
        .execute_batch("CREATE TABLE docs (body TEXT);")
        .unwrap();
    search
        .execute("INSERT INTO docs VALUES (?1)", [CANARY_SEARCH_DB])
        .unwrap();
    drop(search);
    let host = open_db(
        &global_dir(user)
            .join("anysphere.cursor-agent-host")
            .join("data.sqlite"),
    );
    host.execute_batch("CREATE TABLE kv (k TEXT, v TEXT);")
        .unwrap();
    host.execute("INSERT INTO kv VALUES ('x', ?1)", [CANARY_AGENT_HOST])
        .unwrap();
}

/// A registry with only the Cursor adapter.
pub fn cursor_registry() -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(CursorAdapter));
    registry
}

/// Scan `env` with only the Cursor adapter (optional cache).
pub fn scan(env: &ScanEnv, cache: Option<&MetadataCache>) -> CollectionSnapshot {
    cursor_registry().collect_snapshot_with_env(env, Some(NOW), cache)
}

/// Store reports of the Cursor adapter in `snap`.
pub fn stores(snap: &CollectionSnapshot) -> Vec<StoreReport> {
    snap.adapters
        .iter()
        .find(|a| a.id == "cursor")
        .map(|a| a.stores.clone())
        .unwrap_or_default()
}

/// The store whose path ends with `suffix` (`/`-separated, home-relative display).
pub fn store_ending(snap: &CollectionSnapshot, suffix: &str) -> StoreReport {
    stores(snap)
        .into_iter()
        .find(|s| s.path.display_local().replace('\\', "/").ends_with(suffix))
        .unwrap_or_else(|| panic!("no store ending in {suffix}: {:#?}", stores(snap)))
}
