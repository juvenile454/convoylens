//! Read-only adapters for Cline (`saoudrizwan.claude-dev`, classic tasks and the SDK-based
//! v4 layout) and Roo Code (`rooveterinaryinc.roo-cline`).
//!
//! **Locations** (pins `microsoft/vscode@eae627eb`, `VSCodium/vscodium@822731d0`,
//! `cline/cline@04dc845`, `RooCodeInc/Roo-Code@b867ec9`). Only the candidates of the scanned OS (`env.os()`):
//! * editor user roots `<config>/<nameShort>/User` for `Code`, `Cursor`, `Windsurf`,
//!   `VSCodium`, `Code - Insiders`, `Code - OSS`, `VSCodium - Insiders`:
//!   Linux `~/.config/…` plus `$XDG_CONFIG_HOME/…` plus Flatpak
//!   `~/.var/app/<id>/config/<nameShort>/User` (derived); macOS/Windows the platform
//!   config directory;
//! * remote/server roots `~/<serverDataFolderName>/data/User` on every OS;
//! * Cline v4 data: `~/.cline/data`, `CLINE_DIR` (→ `<value>/data`), `CLINE_DATA_DIR`,
//!   `CLINE_SESSION_DATA_DIR` (the `sessions` folder), `CLINE_DB_DATA_DIR` (the `db` folder);
//! * custom locations (`EditorUserRoot`; Cline also `DataRoot`, `AgentRoot`, `SqliteDir`;
//!   Roo Code `DataRoot` = a `roo-cline.customStoragePath` folder with `tasks/`).
//!
//! **Stores:** `<User>/globalStorage/<extension>/tasks/<id>/ui_messages.json` (classic tasks),
//! `<data>/tasks/<id>/ui_messages.json` (Cline legacy reader), `<data>/sessions/<id>/
//! *.messages.json` (Cline v4) and `<data>/db/sessions.db` (Cline v4
//! index).
//!
//! **Privacy:** `ui_messages.json` is streamed by a custom visitor: chat `text` values are
//! skipped with `IgnoredAny`; only `api_req_started` payloads are parsed into the numeric
//! allowlist `{tokensIn, tokensOut, cacheWrites, cacheReads, cost, cancelReason?}` (the
//! `request` prompt is skipped). `*.messages.json` is deserialized into allowlist structs
//! (`version`, `updated_at`, `agent`, `sessionId`; per message `id`, `role`, `ts`,
//! `modelInfo{id, provider}`, `metrics{…}`); `content[]`, `system_prompt` and `taskType` are
//! skipped. `sessions.db` is read with a fixed column projection of the `sessions` table only
//! (never `prompt`, `metadata_json`, `transcript_path`, `hook_path`, `messages_path`, `pid`, and
//! no other table or database). NEVER read: `api_conversation_history.json`,
//! `context_history.json`, `task_metadata.json`, `history_item.json`, `_index.json`,
//! `state/taskHistory.json`, `checkpoints/`, `settings/`, `secrets.json`,
//! `cline_mcp_settings.json`, `<id>.json` manifests, `<id>.compaction.json`, `hooks.jsonl`.

use crate::admit::{
    EntryKind, PhysicalId, Rejection, SchemaObject, admit_dir, admit_file, admit_sqlite, list_dir,
    physical_id, rejection_to_sqlite, schema_object, sqlite_error_category,
};
use crate::common::{
    Adapter, AdapterOutput, CollectContext, DbSignature, Presence, RawTimestamp, add_bucket,
    bucket_list, checked_record_cache, conservative_status, db_signature, file_mtime_epoch,
    is_safe_id_component, open_sqlite_readonly, parse_epoch_f64, parse_epoch_str,
    parse_raw_timestamp, sanitize_json_err, unknown_format_warning,
};
use crate::locations::{HostOs, LocationCandidate, Origin, Role, ScanEnv};
use convoylens_core::model::{CostScope, ModelUsage, Relation, Session, prefixed_id};
use convoylens_core::sources::{StoreReport, StoreStatus};
use rayon::prelude::*;
use rusqlite::Connection;
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub struct ClineAdapter;
pub struct RooCodeAdapter;

/// Editor products (`product.nameShort`) in priority order: today's four first, then
/// `Code - Insiders`, `Code - OSS`, `VSCodium - Insiders`.
pub const EDITOR_PRODUCTS: [&str; 7] = [
    "Code",
    "Cursor",
    "Windsurf",
    "VSCodium",
    "Code - Insiders",
    "Code - OSS",
    "VSCodium - Insiders",
];

/// Remote/server data folders `~/<serverDataFolderName>` (`.vscode-remote` is the
/// old default; `.cursor-server` is secondary). The user root is `<dir>/data/User`
/// (no `nameShort` folder). Home-relative on every OS.
pub const EDITOR_SERVER_DIRS: [&str; 7] = [
    ".vscode-server",
    ".vscode-server-insiders",
    ".vscode-server-oss",
    ".vscodium-server",
    ".vscodium-server-insiders",
    ".vscode-remote",
    ".cursor-server",
];

/// Flatpak application IDs and their `nameShort`. Linux only; the user root
/// `~/.var/app/<id>/config/<nameShort>/User` is a derivation.
pub const EDITOR_FLATPAKS: [(&str, &str); 5] = [
    ("com.visualstudio.code", "Code"),
    ("com.visualstudio.code.insiders", "Code - Insiders"),
    ("com.visualstudio.code.oss", "Code - OSS"),
    ("com.vscodium.codium", "VSCodium"),
    ("com.vscodium.codium-insiders", "VSCodium - Insiders"),
];

const CLINE_EXTENSION_ID: &str = "saoudrizwan.claude-dev";
const ROO_EXTENSION_ID: &str = "rooveterinaryinc.roo-cline";
const ENV_XDG_CONFIG_HOME: &str = "XDG_CONFIG_HOME";
const ENV_CLINE_DIR: &str = "CLINE_DIR";
const ENV_CLINE_DATA_DIR: &str = "CLINE_DATA_DIR";
const ENV_CLINE_SESSION_DATA_DIR: &str = "CLINE_SESSION_DATA_DIR";
const ENV_CLINE_DB_DATA_DIR: &str = "CLINE_DB_DATA_DIR";

const UI_MESSAGES: &str = "ui_messages.json";
/// Roo Code's task history index (`_index.json`): a known name, never read (it holds
/// `task` prompts and `completionResultSummary`).
const ROO_HISTORY_INDEX: &str = "_index.json";
const MESSAGES_SUFFIX: &str = ".messages.json";
const SESSIONS_DB: &str = "sessions.db";
/// Size limit for one Cline v4 `*.messages.json` file; larger files are skipped with a warning.
pub const MAX_MESSAGES_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// At most this many `sessions` rows are read from one `sessions.db`.
const MAX_DB_ROWS: usize = 100_000;
/// Longest model/provider/source string kept from a store.
const MAX_LABEL_LEN: usize = 200;

const TASKS_FORMAT: &str = "extension tasks (ui_messages.json)";
const TASKS_EXPECTED: &str = "tasks/<id>/ui_messages.json with an array of UI messages";
const SESSIONS_FORMAT: &str = "Cline v4 sessions (messages.json v1)";
const SESSIONS_EXPECTED: &str =
    "sessions/<id>/<id>.messages.json with version 1, sessionId and messages";
const DB_FORMAT: &str = "Cline v4 session index (sessions.db)";
const DB_EXPECTED: &str = "SQLite table sessions with a session_id column";
const NOTE_FLATPAK: &str = "Flatpak location (derived from the Flatpak XDG layout)";
const NOTE_LEGACY: &str = "Cline legacy tasks (read by Cline v4 as task history)";
const NOTE_ROO_CUSTOM: &str = "Roo Code custom storage path";

/// The two adapters sharing this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ext {
    Cline,
    Roo,
}

impl Ext {
    fn adapter_id(self) -> &'static str {
        match self {
            Self::Cline => "cline",
            Self::Roo => "roo-code",
        }
    }

    fn source(self) -> &'static str {
        match self {
            Self::Cline => "Cline",
            Self::Roo => "Roo Code",
        }
    }

    fn extension_id(self) -> &'static str {
        match self {
            Self::Cline => CLINE_EXTENSION_ID,
            Self::Roo => ROO_EXTENSION_ID,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Location candidates and store targets (pure)
// ---------------------------------------------------------------------------------------------

/// Editor user roots of the scanned OS in priority order (pure).
fn editor_user_roots(env: &ScanEnv, adapter_id: &str) -> Vec<LocationCandidate> {
    let home = env.home();
    let mut out = Vec::new();
    match env.os() {
        HostOs::Linux => {
            let config = home.join(".config");
            for product in EDITOR_PRODUCTS {
                out.push(LocationCandidate::at_default(
                    config.join(product).join("User"),
                    Role::EditorUserRoot,
                ));
            }
            if let Some(xdg) = env.var_path(ENV_XDG_CONFIG_HOME) {
                for product in EDITOR_PRODUCTS {
                    out.push(LocationCandidate::new(
                        xdg.join(product).join("User"),
                        Origin::env(ENV_XDG_CONFIG_HOME),
                        Role::EditorUserRoot,
                    ));
                }
            }
            for (app_id, product) in EDITOR_FLATPAKS {
                out.push(LocationCandidate::at_default(
                    flatpak_base(home)
                        .join(app_id)
                        .join("config")
                        .join(product)
                        .join("User"),
                    Role::EditorUserRoot,
                ));
            }
        }
        HostOs::Macos | HostOs::Windows => {
            for product in EDITOR_PRODUCTS {
                out.push(LocationCandidate::at_platform(
                    env.config_dir().join(product).join("User"),
                    Role::EditorUserRoot,
                ));
            }
        }
    }
    for dir in EDITOR_SERVER_DIRS {
        out.push(LocationCandidate::at_default(
            home.join(dir).join("data").join("User"),
            Role::EditorUserRoot,
        ));
    }
    out.extend(
        env.custom_candidates(adapter_id)
            .into_iter()
            .filter(|c| c.role == Role::EditorUserRoot),
    );
    out
}

fn flatpak_base(home: &Path) -> PathBuf {
    home.join(".var").join("app")
}

/// How a Cline v4 candidate maps to its stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum V4Layout {
    /// `<data>`: `sessions/`, `db/sessions.db`, `tasks/` below it.
    Data,
    /// `CLINE_DIR`: the data directory is `<value>/data`.
    ClineDir,
    /// `CLINE_SESSION_DATA_DIR`: the `sessions` folder itself.
    Sessions,
    /// `CLINE_DB_DATA_DIR`: the `db` folder itself.
    Db,
}

/// Cline v4 candidates in priority order (additive, the default always stays).
fn cline_v4_candidates(env: &ScanEnv) -> Vec<(LocationCandidate, V4Layout)> {
    let mut out = vec![(
        LocationCandidate::at_default(env.home().join(".cline").join("data"), Role::DataRoot),
        V4Layout::Data,
    )];
    for (name, role, layout) in [
        (ENV_CLINE_DIR, Role::AgentRoot, V4Layout::ClineDir),
        (ENV_CLINE_DATA_DIR, Role::DataRoot, V4Layout::Data),
        (
            ENV_CLINE_SESSION_DATA_DIR,
            Role::DataRoot,
            V4Layout::Sessions,
        ),
        (ENV_CLINE_DB_DATA_DIR, Role::SqliteDir, V4Layout::Db),
    ] {
        if let Some(c) = env.env_candidate(name, role) {
            out.push((c, layout));
        }
    }
    for c in env.custom_candidates(Ext::Cline.adapter_id()) {
        let layout = match c.role {
            Role::DataRoot => V4Layout::Data,
            Role::AgentRoot => V4Layout::ClineDir,
            Role::SqliteDir => V4Layout::Db,
            _ => continue,
        };
        out.push((c, layout));
    }
    out
}

/// Roo Code custom storage folders (`roo-cline.customStoragePath`): the setting itself is
/// never read (editor configuration); the user adds the folder as a custom `DataRoot` location.
/// Its layout is `<folder>/tasks/<id>/`.
fn roo_custom_storage(env: &ScanEnv) -> Vec<LocationCandidate> {
    env.custom_candidates(Ext::Roo.adapter_id())
        .into_iter()
        .filter(|c| c.role == Role::DataRoot)
        .collect()
}

fn candidates_for(env: &ScanEnv, ext: Ext) -> Vec<LocationCandidate> {
    let mut out = editor_user_roots(env, ext.adapter_id());
    match ext {
        Ext::Cline => out.extend(cline_v4_candidates(env).into_iter().map(|(c, _)| c)),
        Ext::Roo => out.extend(roo_custom_storage(env)),
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreKind {
    /// `<User>/globalStorage/<extension>/tasks`.
    EditorTasks,
    /// `<data>/tasks` (Cline legacy tasks next to the v4 data).
    LegacyTasks,
    /// `<data>/sessions` (Cline v4).
    Sessions,
    /// `<data>/db/sessions.db` (Cline v4).
    SessionsDb,
}

/// One store this adapter looks at: the authorized location root (admission root), the store
/// path, its origin and an optional note.
#[derive(Debug, Clone)]
struct StoreTarget {
    kind: StoreKind,
    root: PathBuf,
    path: PathBuf,
    origin: Origin,
    note: Option<&'static str>,
}

/// Every store target of `ext`, in candidate priority order. Lexically equal targets are
/// merged in `collect`; aliases only after admission.
fn store_targets(env: &ScanEnv, ext: Ext) -> Vec<StoreTarget> {
    let mut out = Vec::new();
    let flatpak = flatpak_base(env.home());
    for c in editor_user_roots(env, ext.adapter_id()) {
        let note =
            (c.origin == Origin::Default && c.path.starts_with(&flatpak)).then_some(NOTE_FLATPAK);
        out.push(StoreTarget {
            kind: StoreKind::EditorTasks,
            path: c
                .path
                .join("globalStorage")
                .join(ext.extension_id())
                .join("tasks"),
            root: c.path,
            origin: c.origin,
            note,
        });
    }
    if ext == Ext::Roo {
        for c in roo_custom_storage(env) {
            out.push(StoreTarget {
                kind: StoreKind::LegacyTasks,
                path: c.path.join("tasks"),
                root: c.path,
                origin: c.origin,
                note: Some(NOTE_ROO_CUSTOM),
            });
        }
    }
    if ext == Ext::Cline {
        for (c, layout) in cline_v4_candidates(env) {
            let data = match layout {
                V4Layout::Data => Some(c.path.clone()),
                V4Layout::ClineDir => Some(c.path.join("data")),
                V4Layout::Sessions | V4Layout::Db => None,
            };
            if let Some(data) = data {
                for (kind, path, note) in [
                    (StoreKind::Sessions, data.join("sessions"), None),
                    (
                        StoreKind::SessionsDb,
                        data.join("db").join(SESSIONS_DB),
                        None,
                    ),
                    (
                        StoreKind::LegacyTasks,
                        data.join("tasks"),
                        Some(NOTE_LEGACY),
                    ),
                ] {
                    out.push(StoreTarget {
                        kind,
                        root: c.path.clone(),
                        path,
                        origin: c.origin.clone(),
                        note,
                    });
                }
            } else if layout == V4Layout::Sessions {
                out.push(StoreTarget {
                    kind: StoreKind::Sessions,
                    root: c.path.clone(),
                    path: c.path.clone(),
                    origin: c.origin.clone(),
                    note: None,
                });
            } else {
                out.push(StoreTarget {
                    kind: StoreKind::SessionsDb,
                    root: c.path.clone(),
                    path: c.path.join(SESSIONS_DB),
                    origin: c.origin.clone(),
                    note: None,
                });
            }
        }
    }
    out
}

fn watch_roots_for(env: &ScanEnv, ext: Ext) -> Vec<PathBuf> {
    store_targets(env, ext)
        .into_iter()
        .filter(|t| t.kind != StoreKind::SessionsDb && t.path.is_dir())
        .map(|t| t.path)
        .collect()
}

fn watch_dirs_for(env: &ScanEnv, ext: Ext) -> Vec<PathBuf> {
    store_targets(env, ext)
        .into_iter()
        .filter(|t| t.kind == StoreKind::SessionsDb)
        .filter_map(|t| t.path.parent().map(Path::to_path_buf))
        .filter(|dir| dir.is_dir())
        .collect()
}

/// Cheap probe (stat only): an extension `tasks` folder, a v4 `sessions` folder, a
/// `sessions.db` or a legacy `tasks` folder. An entry that would be refused (link) still
/// counts; collect then reports it as `Rejected`.
fn detect_for(env: &ScanEnv, ext: Ext) -> Presence {
    store_targets(env, ext)
        .into_iter()
        .find(|t| std::fs::symlink_metadata(&t.path).is_ok())
        .map_or(Presence::Absent, |t| {
            Presence::indicators(Some(t.path.to_string_lossy().into_owned()))
        })
}

impl Adapter for ClineAdapter {
    fn id(&self) -> &'static str {
        Ext::Cline.adapter_id()
    }

    fn display_name(&self) -> &'static str {
        Ext::Cline.source()
    }

    fn accent_color(&self) -> &'static str {
        "#e8a85a"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        candidates_for(env, Ext::Cline)
    }

    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        watch_roots_for(env, Ext::Cline)
    }

    fn watch_dirs_non_recursive(&self, env: &ScanEnv) -> Vec<PathBuf> {
        watch_dirs_for(env, Ext::Cline)
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        detect_for(env, Ext::Cline)
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        collect_for(ctx, Ext::Cline)
    }
}

impl Adapter for RooCodeAdapter {
    fn id(&self) -> &'static str {
        Ext::Roo.adapter_id()
    }

    fn display_name(&self) -> &'static str {
        Ext::Roo.source()
    }

    fn accent_color(&self) -> &'static str {
        "#d978a6"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        candidates_for(env, Ext::Roo)
    }

    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        watch_roots_for(env, Ext::Roo)
    }

    fn detect(&self, env: &ScanEnv) -> Presence {
        detect_for(env, Ext::Roo)
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        collect_for(ctx, Ext::Roo)
    }
}

// ---------------------------------------------------------------------------------------------
// ui_messages.json (classic tasks): streaming visitor
// ---------------------------------------------------------------------------------------------

// Strict numeric allowlist for the `api_req_started` JSON blob: unknown fields (including the
// `request` prompt string) are skipped by serde and never stored in this struct.
#[derive(Deserialize)]
struct RawApiReqPayload {
    #[serde(rename = "tokensIn", default)]
    tokens_in: Option<u64>,
    #[serde(rename = "tokensOut", default)]
    tokens_out: Option<u64>,
    #[serde(rename = "cacheWrites", default)]
    cache_writes: Option<u64>,
    #[serde(rename = "cacheReads", default)]
    cache_reads: Option<u64>,
    #[serde(default)]
    cost: Option<f64>,
    #[serde(rename = "cancelReason", default)]
    cancel_reason: Option<serde::de::IgnoredAny>,
}

/// Parses a `"text"` string into the numeric allowlist only if it looks like a JSON object
/// (trimmed, starts with `'{'` and ends with `'}'`). Any other string (chat text, prompts) is
/// rejected immediately; unknown fields inside the object (including `request`) are skipped by
/// `RawApiReqPayload` without being retained.
fn parse_api_req_payload(text: &str) -> Option<RawApiReqPayload> {
    let trimmed = text.trim();
    if !(trimmed.starts_with('{') && trimmed.ends_with('}')) {
        return None;
    }
    serde_json::from_str::<RawApiReqPayload>(trimmed).ok()
}

/// Deserializes a `"text"` value that may contain an `api_req_started` payload directly into the
/// strict numeric allowlist `RawApiReqPayload`, immediately discarding any non-matching value.
/// Non-string values (numbers, objects, arrays) are drained via `IgnoredAny` and discarded.
struct ApiReqPayloadText(Option<RawApiReqPayload>);

impl<'de> Deserialize<'de> for ApiReqPayloadText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TextVisitor;
        impl<'de> Visitor<'de> for TextVisitor {
            type Value = Option<RawApiReqPayload>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("JSON string or null")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(parse_api_req_payload(v))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
                d.deserialize_any(self)
            }

            fn visit_bool<E: de::Error>(self, _v: bool) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_i64<E: de::Error>(self, _v: i64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_u64<E: de::Error>(self, _v: u64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_f64<E: de::Error>(self, _v: f64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(None)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(None)
            }
        }

        Ok(ApiReqPayloadText(
            deserializer.deserialize_any(TextVisitor)?,
        ))
    }
}

/// `say` discriminator: `true` only for the exact string `"api_req_started"`. Any other value
/// (other strings, numbers, booleans, null, objects, arrays) is tolerated and discarded via
/// `IgnoredAny` instead of failing the whole file; no string is ever copied or retained.
struct SayIsApiReqStarted(bool);

impl<'de> Deserialize<'de> for SayIsApiReqStarted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SayVisitor;

        impl<'de> Visitor<'de> for SayVisitor {
            type Value = bool;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<bool, E> {
                Ok(v == "api_req_started")
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<bool, E> {
                Ok(false)
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<bool, E> {
                Ok(false)
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<bool, E> {
                Ok(false)
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<bool, E> {
                Ok(false)
            }

            fn visit_unit<E: de::Error>(self) -> Result<bool, E> {
                Ok(false)
            }

            fn visit_none<E: de::Error>(self) -> Result<bool, E> {
                Ok(false)
            }

            fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<bool, D2::Error> {
                d.deserialize_any(SayVisitor)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(false)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(false)
            }
        }

        deserializer
            .deserialize_any(SayVisitor)
            .map(SayIsApiReqStarted)
    }
}

/// Strictly privacy-preserving `ui_messages.json` element: never retains chat text.
/// When `say` is already known to be != `"api_req_started"`, `"text"` is skipped via `IgnoredAny`
/// without allocating a single byte on the heap.
struct StreamedUiMessage {
    ts: Option<f64>,
    /// The element carries at least one key of the `ClineMessage` shape (`ts`, `type`, `say`,
    /// `ask`); used to recognize the file format.
    known_shape: bool,
    is_api_req_started: bool,
    payload: Option<RawApiReqPayload>,
}

enum MsgField {
    Ts,
    Say,
    Text,
    /// `type` / `ask`: shape markers, values skipped.
    Marker,
    Other,
}

impl<'de> Deserialize<'de> for MsgField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FieldVisitor;
        impl Visitor<'_> for FieldVisitor {
            type Value = MsgField;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("JSON object key")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(match v {
                    "ts" => MsgField::Ts,
                    "say" => MsgField::Say,
                    "text" => MsgField::Text,
                    "type" | "ask" => MsgField::Marker,
                    _ => MsgField::Other,
                })
            }
        }
        deserializer.deserialize_identifier(FieldVisitor)
    }
}

impl<'de> Deserialize<'de> for StreamedUiMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MsgVisitor;

        impl<'de> Visitor<'de> for MsgVisitor {
            type Value = StreamedUiMessage;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("Cline ui_messages.json entry object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut ts: Option<f64> = None;
                let mut known_shape = false;
                let mut say_seen = false;
                let mut is_api_req_started = false;
                let mut payload: Option<RawApiReqPayload> = None;

                while let Some(key) = map.next_key::<MsgField>()? {
                    match key {
                        MsgField::Ts => {
                            known_shape = true;
                            let raw: Option<RawTimestamp> = map.next_value()?;
                            ts = parse_raw_timestamp(raw.as_ref());
                        }
                        MsgField::Say => {
                            known_shape = true;
                            say_seen = true;
                            let SayIsApiReqStarted(started) = map.next_value()?;
                            is_api_req_started = started;
                            if !is_api_req_started {
                                payload = None;
                            }
                        }
                        MsgField::Text => {
                            if say_seen && !is_api_req_started {
                                let _: IgnoredAny = map.next_value()?;
                            } else {
                                // `say` is `api_req_started` or still unknown (out-of-order keys):
                                // only a `{...}` string is parsed into the numeric allowlist; any
                                // other value is discarded at once. A payload parsed before `say`
                                // is dropped again unless `say == "api_req_started"`.
                                let parsed: ApiReqPayloadText = map.next_value()?;
                                payload = parsed.0;
                            }
                        }
                        MsgField::Marker => {
                            known_shape = true;
                            let _: IgnoredAny = map.next_value()?;
                        }
                        MsgField::Other => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }

                if !is_api_req_started {
                    payload = None;
                }

                Ok(StreamedUiMessage {
                    ts,
                    known_shape,
                    is_api_req_started,
                    payload,
                })
            }
        }

        deserializer.deserialize_map(MsgVisitor)
    }
}

/// Strictly numeric cached state for a single Cline/Roo task (safe for `MetadataCache`).
///
/// `elements`/`recognized` have no serde default on purpose: cache entries written with
/// the other input semantics for Roo fail to deserialize and are parsed again.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ClineTaskState {
    /// Array elements in the file.
    elements: u64,
    /// Elements with a key of the `ClineMessage` shape.
    recognized: u64,
    started_at: Option<f64>,
    updated_at: Option<f64>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    has_input: bool,
    has_output: bool,
    has_cache_read: bool,
    has_cache_write: bool,
    cost_usd: f64,
    has_cost: bool,
    api_calls: u64,
    cancels: u64,
    last_context: Option<u64>,
    buckets: BTreeMap<i64, u64>,
    /// `api_req_started` payloads whose cache counters had no covering input and were dropped.
    /// No serde default: entries cached before this field existed summed
    /// those counters and are parsed again.
    cache_dropped: u64,
}

impl ClineTaskState {
    /// The file is a `ui_messages.json` array: empty, or with at least one element of the
    /// `ClineMessage` shape.
    fn is_recognized(&self) -> bool {
        self.elements == 0 || self.recognized > 0
    }
}

/// Normalized input of one `api_req_started` payload (contract: `input_tokens` includes the
/// cache tokens).
///
/// * Cline (classic): `tokensIn` excludes the cache → `tokensIn + cacheReads + cacheWrites`.
/// * Roo Code (`Roo-Code@b867ec9` `consolidateTokenUsage.ts` Z. 83–89, `Task.ts` Z. 2662):
///   `tokensIn` is the TOTAL input including the cache → `tokensIn`. Only when
///   `cacheReads + cacheWrites > tokensIn` (the older Roo semantics; the version
///   boundary is not documented) the cache is added as for Cline, so the
///   invariant cache ≤ input holds.
fn normalized_tokens_in(payload: &RawApiReqPayload, ext: Ext) -> Option<u64> {
    let direct = payload.tokens_in?;
    let cache = payload
        .cache_reads
        .unwrap_or(0)
        .saturating_add(payload.cache_writes.unwrap_or(0));
    Some(match ext {
        Ext::Roo if cache <= direct => direct,
        Ext::Cline | Ext::Roo => direct.saturating_add(cache),
    })
}

/// Streams a top-level JSON array directly into `ClineTaskState` without buffering messages.
struct StreamedTaskArray {
    ext: Ext,
}

impl<'de> de::DeserializeSeed<'de> for StreamedTaskArray {
    type Value = ClineTaskState;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct ArrayVisitor {
            ext: Ext,
        }

        impl<'de> Visitor<'de> for ArrayVisitor {
            type Value = ClineTaskState;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("array of Cline ui_messages")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut st = ClineTaskState::default();
                while let Some(msg) = seq.next_element::<StreamedUiMessage>()? {
                    st.elements = st.elements.saturating_add(1);
                    if msg.known_shape {
                        st.recognized = st.recognized.saturating_add(1);
                    }
                    if let Some(t) = msg.ts {
                        st.started_at = Some(st.started_at.map_or(t, |s| s.min(t)));
                        st.updated_at = Some(st.updated_at.map_or(t, |u| u.max(t)));
                    }
                    if !msg.is_api_req_started {
                        continue;
                    }
                    st.api_calls = st.api_calls.saturating_add(1);
                    let Some(payload) = msg.payload else {
                        continue;
                    };
                    if payload.cancel_reason.is_some() {
                        st.cancels = st.cancels.saturating_add(1);
                    }

                    // Honest accounting: only report counters present in the payload; the cache
                    // is kept per record only when the input covers it.
                    let norm_in = normalized_tokens_in(&payload, self.ext);
                    let checked =
                        checked_record_cache(norm_in, payload.cache_reads, payload.cache_writes);
                    if checked.dropped {
                        st.cache_dropped = st.cache_dropped.saturating_add(1);
                    }
                    if let Some(ni) = norm_in {
                        st.has_input = true;
                        st.input_tokens = st.input_tokens.saturating_add(ni);
                    }
                    if let Some(o) = payload.tokens_out {
                        st.has_output = true;
                        st.output_tokens = st.output_tokens.saturating_add(o);
                    }
                    if let Some(cr) = checked.cache_read {
                        st.has_cache_read = true;
                        st.cache_read_tokens = st.cache_read_tokens.saturating_add(cr);
                    }
                    if let Some(cw) = checked.cache_write {
                        st.has_cache_write = true;
                        st.cache_write_tokens = st.cache_write_tokens.saturating_add(cw);
                    }
                    let turn_total = norm_in
                        .unwrap_or(0)
                        .saturating_add(payload.tokens_out.unwrap_or(0));
                    if turn_total > 0 {
                        st.last_context = Some(turn_total);
                        add_bucket(&mut st.buckets, msg.ts, turn_total);
                    }
                    if let Some(c) = payload.cost.filter(|f| f.is_finite() && *f >= 0.0) {
                        st.cost_usd += c;
                        st.has_cost = true;
                    }
                }
                Ok(st)
            }
        }

        deserializer.deserialize_seq(ArrayVisitor { ext: self.ext })
    }
}

/// Result of reading one `ui_messages.json`.
enum UiOutcome {
    Parsed(ClineTaskState),
    /// Not valid JSON / not an array (sanitized serde category, no content).
    Malformed(String),
    /// I/O error (no content).
    Unreadable(String),
}

fn read_ui_messages(
    ctx: &CollectContext<'_>,
    ext: Ext,
    admitted: &crate::admit::AdmittedFile,
) -> UiOutcome {
    let path = admitted.path();
    if let Some(cached) = ctx.cache.and_then(|c| {
        c.get_file_cached::<ClineTaskState>(ext.adapter_id(), path, admitted.metadata())
    }) {
        return UiOutcome::Parsed(cached);
    }
    let file = match admitted.open() {
        Ok(f) => f,
        Err(e) => return UiOutcome::Unreadable(e.to_string()),
    };
    let fd_meta = file.metadata().ok();
    let reader = BufReader::with_capacity(32 * 1024, file);
    let mut de = serde_json::Deserializer::from_reader(reader);
    let parsed = de::DeserializeSeed::deserialize(StreamedTaskArray { ext }, &mut de)
        .and_then(|st| de.end().map(|()| st));
    match parsed {
        Ok(st) => {
            if let (Some(c), Some(meta)) = (ctx.cache, fd_meta.as_ref()) {
                c.put_file_cached(ext.adapter_id(), path, meta, &st);
            }
            UiOutcome::Parsed(st)
        }
        Err(e) if e.is_io() => UiOutcome::Unreadable(sanitize_json_err(&e)),
        Err(e) => UiOutcome::Malformed(sanitize_json_err(&e)),
    }
}

fn task_session(ext: Ext, task_id: &str, ui_path: &Path, st: &ClineTaskState, now: f64) -> Session {
    let source = ext.source();
    let mut row = Session::new(
        prefixed_id(source, "default", task_id),
        source,
        "default",
        ui_path.to_string_lossy(),
    );
    row.channel = Some("ide".to_string());
    row.started_at = st.started_at;
    row.updated_at = st.updated_at.or_else(|| file_mtime_epoch(ui_path));

    if st.api_calls > 0 {
        row.api_call_count = Some(st.api_calls);
    }
    if st.cancels > 0 {
        row.cancel_count = Some(st.cancels);
    }
    if st.has_input {
        row.input_tokens = Some(st.input_tokens);
    }
    if st.has_output {
        row.output_tokens = Some(st.output_tokens);
    }
    if st.has_cache_read {
        row.cache_read_tokens = Some(st.cache_read_tokens);
    }
    if st.has_cache_write {
        row.cache_write_tokens = Some(st.cache_write_tokens);
    }
    if st.has_input || st.has_output {
        row.context_tokens = st.last_context;
        row.usage_buckets = bucket_list(&st.buckets);
    }
    if st.has_cost {
        row.cost_usd = Some(st.cost_usd);
        row.cost_kind = Some("recorded".to_string());
        row.cost_scope = Some(CostScope::Own);
    }

    let (status, ev) = conservative_status(row.updated_at, now, false, false);
    row.status = status;
    row.evidence = ev;
    row
}

// ---------------------------------------------------------------------------------------------
// Cline v4 `<id>.messages.json`
// ---------------------------------------------------------------------------------------------

/// A JSON number, or `None` for any other value (drained without retaining it).
struct Num(Option<f64>);

impl<'de> Deserialize<'de> for Num {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NumVisitor;
        impl<'de> Visitor<'de> for NumVisitor {
            type Value = Option<f64>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(Some(v as f64))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(Some(v as f64))
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(v.is_finite().then_some(v))
            }

            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
                d.deserialize_any(NumVisitor)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(None)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(None)
            }
        }
        deserializer.deserialize_any(NumVisitor).map(Num)
    }
}

impl Num {
    /// A non-negative integer counter (`None` for negative, fractional or absent values).
    fn count(&self) -> Option<u64> {
        self.0
            .filter(|v| *v >= 0.0 && v.fract() == 0.0 && *v <= 9_007_199_254_740_992.0)
            .map(|v| v as u64)
    }
}

/// A short JSON string (≤ [`MAX_LABEL_LEN`] bytes), or `None` for longer strings and any other
/// value. Used only for identifiers and labels of the allowlist (never message content).
struct Label(Option<String>);

impl<'de> Deserialize<'de> for Label {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct LabelVisitor;
        impl<'de> Visitor<'de> for LabelVisitor {
            type Value = Option<String>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok((!v.is_empty() && v.len() <= MAX_LABEL_LEN).then(|| v.to_string()))
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
                d.deserialize_any(LabelVisitor)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(None)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(None)
            }
        }
        deserializer.deserialize_any(LabelVisitor).map(Label)
    }
}

/// `modelInfo` allowlist: only `id` is read (`provider`, `family` and unknown keys are
/// skipped; a session has no provider field).
#[derive(Deserialize)]
struct RawV4ModelInfo {
    #[serde(default)]
    id: Option<Label>,
}

/// `metrics` allowlist. `reasoningTokenCount` is written next to them by the SDK runtime
/// (`agent-runtime.ts` `usageDelta`) when the provider reports reasoning separately.
#[derive(Deserialize)]
struct RawV4Metrics {
    #[serde(rename = "inputTokens", default)]
    input_tokens: Option<Num>,
    #[serde(rename = "outputTokens", default)]
    output_tokens: Option<Num>,
    #[serde(rename = "cacheReadTokens", default)]
    cache_read_tokens: Option<Num>,
    #[serde(rename = "cacheWriteTokens", default)]
    cache_write_tokens: Option<Num>,
    #[serde(rename = "reasoningTokenCount", default)]
    reasoning_token_count: Option<Num>,
    #[serde(default)]
    cost: Option<Num>,
}

/// One stored message: allowlist only; `content[]` and every other key are skipped.
#[derive(Deserialize)]
struct RawV4Message {
    #[serde(default)]
    id: Option<Label>,
    #[serde(default)]
    role: Option<Label>,
    #[serde(default)]
    ts: Option<RawTimestamp>,
    #[serde(rename = "modelInfo", default)]
    model_info: Option<RawV4ModelInfo>,
    #[serde(default)]
    metrics: Option<RawV4Metrics>,
}

/// File-level allowlist; `taskType`, `system_prompt` and unknown keys are skipped.
/// Field order in the file does not matter.
#[derive(Deserialize)]
struct RawV4File {
    #[serde(default)]
    version: Option<Num>,
    #[serde(default)]
    updated_at: Option<RawTimestamp>,
    #[serde(default)]
    agent: Option<Label>,
    #[serde(rename = "sessionId", default)]
    session_id: Option<Label>,
    #[serde(default)]
    messages: Option<Vec<RawV4Message>>,
}

/// Token counters; `None` = not reported (never 0).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Counters {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    reasoning: Option<u64>,
    cost: Option<f64>,
}

fn add_opt(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.saturating_add(y)),
        (x, None) => x,
        (None, y) => y,
    }
}

impl Counters {
    fn add(&mut self, other: &Counters) {
        self.input = add_opt(self.input, other.input);
        self.output = add_opt(self.output, other.output);
        self.cache_read = add_opt(self.cache_read, other.cache_read);
        self.cache_write = add_opt(self.cache_write, other.cache_write);
        self.reasoning = add_opt(self.reasoning, other.reasoning);
        self.cost = match (self.cost, other.cost) {
            (Some(x), Some(y)) => Some(x + y),
            (x, None) => x,
            (None, y) => y,
        };
    }

    /// Normalized counters of one `metrics` object (Cline v4, `cline@04dc845`) and whether its
    /// cache counters were dropped by the per-record check:
    /// * `inputTokens` is the total input **including** cache reads and writes: the SDK gateway
    ///   prices `inputTokens - cacheReadTokens - cacheWriteTokens` as fresh input
    ///   (`sdk/packages/llms/src/providers/ai-sdk.ts` Z. 1096–1099) and takes the provider's
    ///   total (`inputTokens.total`, Z. 1187); a registered handler reports the "Total number
    ///   of input tokens" (`stream.ts` Z. 70). → `input = inputTokens`. If the cache exceeds it
    ///   (a provider reporting fresh input only) the cache is added, so cache ≤ input holds.
    ///   Without `inputTokens` the cache is not comparable and is dropped (never summed).
    /// * `outputTokens` **excludes** reasoning: the gateway strips `reasoningTokenCount` out of
    ///   it (`ai-sdk.ts` Z. 1278–1290) and the runtime stores it separately (`agent-runtime.ts`
    ///   Z. 491). → `output = outputTokens + reasoningTokenCount`, `reasoning` as the subset.
    fn from_metrics(m: &RawV4Metrics) -> (Self, bool) {
        let count = |n: &Option<Num>| n.as_ref().and_then(Num::count);
        let cache_read = count(&m.cache_read_tokens);
        let cache_write = count(&m.cache_write_tokens);
        let reasoning = count(&m.reasoning_token_count);
        let cache = cache_read
            .unwrap_or(0)
            .saturating_add(cache_write.unwrap_or(0));
        let input = count(&m.input_tokens).map(|i| {
            if cache > i {
                i.saturating_add(cache)
            } else {
                i
            }
        });
        let checked = checked_record_cache(input, cache_read, cache_write);
        let output = count(&m.output_tokens).map(|o| o.saturating_add(reasoning.unwrap_or(0)));
        let cost = m
            .cost
            .as_ref()
            .and_then(|c| c.0)
            .filter(|c| c.is_finite() && *c >= 0.0);
        (
            Self {
                input,
                output,
                cache_read: checked.cache_read,
                cache_write: checked.cache_write,
                reasoning,
                cost,
            },
            checked.dropped,
        )
    }

    fn is_empty(&self) -> bool {
        *self == Counters::default()
    }
}

/// Format class of one `*.messages.json` (cached, so warm and cold scans agree).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum V4Format {
    /// `version` 1 with `sessionId` and `messages`.
    Recognized,
    /// Another `version` (an incompatible change).
    UnknownVersion,
    /// A required field is missing or has the wrong type.
    MissingFields,
}

/// Cached numeric/metadata state of one Cline v4 `*.messages.json` (never content).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct V4FileState {
    format: V4Format,
    session_id: Option<String>,
    /// `lead`, `subagent` or `teammate` (other values are dropped).
    agent: Option<String>,
    file_updated_at: Option<f64>,
    first_ts: Option<f64>,
    last_ts: Option<f64>,
    message_count: u64,
    model: Option<String>,
    totals: Counters,
    last_context: Option<u64>,
    by_model: BTreeMap<String, Counters>,
    buckets: BTreeMap<i64, u64>,
    /// Messages whose cache counters had no covering input and were dropped.
    /// No serde default: older cached states summed them and are parsed again.
    cache_dropped: u64,
}

impl V4FileState {
    fn unrecognized(format: V4Format) -> Self {
        Self {
            format,
            session_id: None,
            agent: None,
            file_updated_at: None,
            first_ts: None,
            last_ts: None,
            message_count: 0,
            model: None,
            totals: Counters::default(),
            last_context: None,
            by_model: BTreeMap::new(),
            buckets: BTreeMap::new(),
            cache_dropped: 0,
        }
    }
}

/// Build the state from the parsed allowlist. `metrics` sits on the terminal assistant message
/// of a turn; a message ID that occurs more than once counts once (the last copy wins).
fn v4_state(raw: RawV4File) -> V4FileState {
    let version = raw.version.as_ref().and_then(Num::count);
    let session_id = raw
        .session_id
        .and_then(|l| l.0)
        .filter(|id| is_safe_id_component(id));
    let Some(messages) = raw.messages else {
        return V4FileState::unrecognized(V4Format::MissingFields);
    };
    match version {
        Some(1) => {}
        Some(_) => return V4FileState::unrecognized(V4Format::UnknownVersion),
        None => return V4FileState::unrecognized(V4Format::MissingFields),
    }
    let Some(session_id) = session_id else {
        return V4FileState::unrecognized(V4Format::MissingFields);
    };

    // Deduplicate by message ID; messages without an ID are unique.
    let mut order: Vec<RawV4Message> = Vec::with_capacity(messages.len());
    let mut by_id: HashMap<String, usize> = HashMap::new();
    for msg in messages {
        let id = msg.id.as_ref().and_then(|l| l.0.clone());
        match id.and_then(|id| by_id.get(&id).copied().map(|i| (i, id))) {
            Some((i, _)) => order[i] = msg,
            None => {
                if let Some(id) = msg.id.as_ref().and_then(|l| l.0.clone()) {
                    by_id.insert(id, order.len());
                }
                order.push(msg);
            }
        }
    }

    let mut st = V4FileState::unrecognized(V4Format::Recognized);
    st.session_id = Some(session_id);
    st.agent = raw
        .agent
        .and_then(|l| l.0)
        .filter(|a| matches!(a.as_str(), "lead" | "subagent" | "teammate"));
    st.file_updated_at = parse_raw_timestamp(raw.updated_at.as_ref());
    st.message_count = order.len() as u64;
    for msg in &order {
        let ts = parse_raw_timestamp(msg.ts.as_ref());
        if let Some(t) = ts {
            st.first_ts = Some(st.first_ts.map_or(t, |s| s.min(t)));
            st.last_ts = Some(st.last_ts.map_or(t, |u| u.max(t)));
        }
        let is_assistant = msg
            .role
            .as_ref()
            .and_then(|l| l.0.as_deref())
            .is_some_and(|r| r == "assistant");
        let model = msg
            .model_info
            .as_ref()
            .and_then(|m| m.id.as_ref().and_then(|l| l.0.clone()));
        if is_assistant && let Some(ref model) = model {
            st.model = Some(model.clone());
        }
        let Some(metrics) = msg.metrics.as_ref() else {
            continue;
        };
        let (counters, dropped) = Counters::from_metrics(metrics);
        if dropped {
            st.cache_dropped = st.cache_dropped.saturating_add(1);
        }
        if counters.is_empty() {
            continue;
        }
        st.totals.add(&counters);
        if let Some(model) = model.or_else(|| st.model.clone()) {
            st.by_model.entry(model).or_default().add(&counters);
        }
        let turn = counters
            .input
            .unwrap_or(0)
            .saturating_add(counters.output.unwrap_or(0));
        if turn > 0 {
            st.last_context = Some(turn);
            add_bucket(&mut st.buckets, ts, turn);
        }
    }
    st
}

enum V4Outcome {
    Parsed(Box<V4FileState>),
    TooLarge,
    Malformed(String),
    Unreadable(String),
}

fn read_messages_file(
    ctx: &CollectContext<'_>,
    admitted: &crate::admit::AdmittedFile,
) -> V4Outcome {
    let path = admitted.path();
    if admitted.len() > MAX_MESSAGES_FILE_BYTES {
        return V4Outcome::TooLarge;
    }
    if let Some(cached) = ctx.cache.and_then(|c| {
        c.get_file_cached::<V4FileState>(Ext::Cline.adapter_id(), path, admitted.metadata())
    }) {
        return V4Outcome::Parsed(Box::new(cached));
    }
    let file = match admitted.open() {
        Ok(f) => f,
        Err(e) => return V4Outcome::Unreadable(e.to_string()),
    };
    let fd_meta = file.metadata().ok();
    if fd_meta
        .as_ref()
        .is_some_and(|m| m.len() > MAX_MESSAGES_FILE_BYTES)
    {
        return V4Outcome::TooLarge;
    }
    let reader = BufReader::with_capacity(
        64 * 1024,
        file.take(MAX_MESSAGES_FILE_BYTES.saturating_add(1)),
    );
    match serde_json::from_reader::<_, RawV4File>(reader) {
        Ok(raw) => {
            let st = v4_state(raw);
            if let (Some(c), Some(meta)) = (ctx.cache, fd_meta.as_ref()) {
                c.put_file_cached(Ext::Cline.adapter_id(), path, meta, &st);
            }
            V4Outcome::Parsed(Box::new(st))
        }
        Err(e) if e.is_io() => V4Outcome::Unreadable(sanitize_json_err(&e)),
        Err(e) => V4Outcome::Malformed(sanitize_json_err(&e)),
    }
}

// ---------------------------------------------------------------------------------------------
// Cline v4 `sessions.db`
// ---------------------------------------------------------------------------------------------

/// The only columns ever read from `sessions` (missing ones are projected as `NULL`).
///
/// A subset of the Cline allowlist: `provider` and `is_subagent` have no session field and are
/// not read; the subagent relation comes from `parent_session_id`.
pub const SESSIONS_DB_COLUMNS: [&str; 10] = [
    "session_id",
    "source",
    "started_at",
    "ended_at",
    "status",
    "model",
    "cwd",
    "workspace_root",
    "parent_session_id",
    "updated_at",
];

/// Terminal session statuses (`cline@04dc845` `sdk/packages/shared/src/session/records.ts`
/// Z. 13–21: `completed`, `failed`, `cancelled` end a session; `idle`, `running`, `pending`
/// do not).
const TERMINAL_STATUSES: [&str; 3] = ["completed", "failed", "cancelled"];
const KNOWN_STATUSES: [&str; 6] = [
    "idle",
    "running",
    "pending",
    "completed",
    "failed",
    "cancelled",
];

#[derive(Debug, Clone)]
struct DbRow {
    session_id: String,
    source: Option<String>,
    started_at: Option<f64>,
    ended_at: Option<f64>,
    status: Option<String>,
    model: Option<String>,
    cwd: Option<String>,
    workspace_root: Option<String>,
    parent_session_id: Option<String>,
    updated_at: Option<f64>,
}

impl DbRow {
    fn is_terminal(&self) -> bool {
        self.status
            .as_deref()
            .is_some_and(|s| TERMINAL_STATUSES.contains(&s))
    }
}

#[derive(Debug)]
enum DbContent {
    /// No `sessions` table or no `session_id` column.
    Unknown,
    Rows(Vec<DbRow>),
}

struct CachedDb {
    sig: DbSignature,
    content: Arc<DbContent>,
}

fn db_cache() -> &'static Mutex<HashMap<PathBuf, CachedDb>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedDb>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn sql_text(v: rusqlite::types::ValueRef<'_>) -> Option<String> {
    match v {
        rusqlite::types::ValueRef::Text(t) => std::str::from_utf8(t)
            .ok()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .map(str::to_string),
        _ => None,
    }
}

fn sql_label(v: rusqlite::types::ValueRef<'_>) -> Option<String> {
    sql_text(v).filter(|s| s.len() <= MAX_LABEL_LEN)
}

fn sql_time(v: rusqlite::types::ValueRef<'_>) -> Option<f64> {
    match v {
        rusqlite::types::ValueRef::Integer(i) => parse_epoch_f64(i as f64),
        rusqlite::types::ValueRef::Real(f) => parse_epoch_f64(f),
        rusqlite::types::ValueRef::Text(t) => std::str::from_utf8(t).ok().and_then(parse_epoch_str),
        _ => None,
    }
}

fn read_sessions_db(conn: &Connection) -> rusqlite::Result<DbContent> {
    // Resolved like SQLite resolves names (case-insensitive); a view or virtual table named
    // `sessions` is an unknown format.
    if schema_object(conn, "sessions")? != SchemaObject::Table {
        return Ok(DbContent::Unknown);
    }
    // Column names are case-insensitive in SQLite as well.
    let cols: HashSet<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(\"sessions\")")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        rows.flatten().map(|c| c.to_ascii_lowercase()).collect()
    };
    if !cols.contains("session_id") {
        return Ok(DbContent::Unknown);
    }
    let projection = SESSIONS_DB_COLUMNS
        .iter()
        .map(|&c| {
            if cols.contains(c) {
                format!("{} AS {}", quote_ident(c), quote_ident(c))
            } else {
                format!("NULL AS {}", quote_ident(c))
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("SELECT {projection} FROM \"sessions\" LIMIT {MAX_DB_ROWS}");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let Some(session_id) = sql_label(r.get_ref(0)?).filter(|id| is_safe_id_component(id))
        else {
            continue;
        };
        out.push(DbRow {
            session_id,
            source: sql_label(r.get_ref(1)?).filter(|s| {
                s.len() <= 32
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            }),
            started_at: sql_time(r.get_ref(2)?),
            ended_at: sql_time(r.get_ref(3)?),
            status: sql_label(r.get_ref(4)?).filter(|s| KNOWN_STATUSES.contains(&s.as_str())),
            model: sql_label(r.get_ref(5)?),
            cwd: sql_text(r.get_ref(6)?),
            workspace_root: sql_text(r.get_ref(7)?),
            parent_session_id: sql_label(r.get_ref(8)?).filter(|id| is_safe_id_component(id)),
            updated_at: sql_time(r.get_ref(9)?),
        });
    }
    Ok(DbContent::Rows(out))
}

/// Load `sessions.db` (admission first: the signature admits the database and its sidecars).
fn load_sessions_db(root: &Path, db: &Path) -> rusqlite::Result<Arc<DbContent>> {
    let sig_before = db_signature(root, db).map_err(rejection_to_sqlite)?;
    let hit = {
        let guard = db_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(db)
            .filter(|c| c.sig == sig_before)
            .map(|c| Arc::clone(&c.content))
    };
    if let Some(hit) = hit {
        return Ok(hit);
    }
    let conn = open_sqlite_readonly(root, db)?;
    let content = Arc::new(read_sessions_db(&conn)?);
    drop(conn);
    if db_signature(root, db).as_ref() == Ok(&sig_before) {
        let mut guard = db_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(
            db.to_path_buf(),
            CachedDb {
                sig: sig_before,
                content: Arc::clone(&content),
            },
        );
    }
    Ok(content)
}

fn is_not_a_database(exc: &rusqlite::Error) -> bool {
    matches!(exc, rusqlite::Error::SqliteFailure(e, _) if e.code == rusqlite::ErrorCode::NotADatabase)
}

// ---------------------------------------------------------------------------------------------
// Collection
// ---------------------------------------------------------------------------------------------

/// Per-store evidence for the store status, settled before any session is built.
#[derive(Default)]
struct Evidence {
    /// Directory stores only (`None` for `sessions.db` and rejected stores, whose status is
    /// final when reported).
    kind: Option<StoreKind>,
    /// Data files of the store's layout (`ui_messages.json`, `*.messages.json`).
    data_files: usize,
    /// Entries of another layout (task folders without `ui_messages.json`, foreign files).
    other: usize,
    recognized: bool,
    unreadable: bool,
    too_large: bool,
}

/// One data file to parse.
struct Job {
    store: usize,
    ext_kind: StoreKind,
    admitted: crate::admit::AdmittedFile,
    /// Task ID (classic) or the session folder name (v4).
    folder: String,
}

enum Parsed {
    Ui(UiOutcome),
    V4(V4Outcome),
}

fn collect_for(ctx: &CollectContext<'_>, ext: Ext) -> AdapterOutput {
    let source = ext.source();
    let mut out = AdapterOutput::default();
    let mut evidence: Vec<Evidence> = Vec::new();
    let mut jobs: Vec<Job> = Vec::new();
    // Physical identity → job index; aliases (hard links, the same file via another location)
    // share the parse result of the first visit (admission first, then dedup).
    let mut seen_files: HashMap<PhysicalId, usize> = HashMap::new();
    let mut aliases: Vec<(usize, usize)> = Vec::new();
    let mut seen_dbs: HashSet<PhysicalId> = HashSet::new();
    let mut db_rows: Vec<(usize, PathBuf, DbRow)> = Vec::new();

    let mut register = |store: usize,
                        kind: StoreKind,
                        admitted: crate::admit::AdmittedFile,
                        folder: String,
                        jobs: &mut Vec<Job>,
                        aliases: &mut Vec<(usize, usize)>| {
        match physical_id(admitted.path()) {
            Some(id) => match seen_files.get(&id) {
                Some(&job) => aliases.push((store, job)),
                None => {
                    seen_files.insert(id, jobs.len());
                    jobs.push(Job {
                        store,
                        ext_kind: kind,
                        admitted,
                        folder,
                    });
                }
            },
            None => jobs.push(Job {
                store,
                ext_kind: kind,
                admitted,
                folder,
            }),
        }
    };

    // Admission before deduplication: only targets with the same
    // admission root *and* the same path are merged up front (the same path
    // can be refused below a default root and admitted as an explicit environment root);
    // aliases are dropped after admission by physical identity, so a refused alias (e.g. a
    // default folder that is a link) never displaces an admitted store.
    let mut seen_targets: HashSet<(PathBuf, PathBuf)> = HashSet::new();
    let mut seen_dirs: HashSet<PhysicalId> = HashSet::new();
    for target in store_targets(ctx.env, ext) {
        if !seen_targets.insert((target.root.clone(), target.path.clone())) {
            continue;
        }
        let report = |status: StoreStatus| {
            let r = StoreReport::new(&target.path, ctx.home, target.origin.clone(), status);
            match target.note {
                Some(note) => r.with_note(note),
                None => r,
            }
        };
        match target.kind {
            StoreKind::EditorTasks | StoreKind::LegacyTasks | StoreKind::Sessions => {
                match admit_dir(&target.root, &target.path) {
                    Ok(()) => {}
                    Err(Rejection::Missing) => continue,
                    Err(rejection) => {
                        out.stores.push(report(StoreStatus::Rejected {
                            reason: rejection.reason().to_string(),
                        }));
                        evidence.push(Evidence::default());
                        continue;
                    }
                }
                if let Some(id) = physical_id(&target.path)
                    && !seen_dirs.insert(id)
                {
                    continue;
                }
                let store = out.stores.len();
                let format = if target.kind == StoreKind::Sessions {
                    SESSIONS_FORMAT
                } else {
                    TASKS_FORMAT
                };
                out.stores.push(report(StoreStatus::RecognizedEmpty {
                    format: format.to_string(),
                }));
                let mut ev = Evidence {
                    kind: Some(target.kind),
                    ..Evidence::default()
                };
                let entries = match list_dir(&target.root, &target.path) {
                    Ok(entries) => entries,
                    Err(_) => {
                        ev.unreadable = true;
                        evidence.push(ev);
                        continue;
                    }
                };
                for (entry, kind) in entries {
                    let name = entry
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string();
                    if kind == EntryKind::File {
                        if !(target.kind != StoreKind::Sessions && name == ROO_HISTORY_INDEX) {
                            ev.other += 1;
                        }
                        continue;
                    }
                    if !is_safe_id_component(&name) {
                        ev.other += 1;
                        continue;
                    }
                    if target.kind == StoreKind::Sessions {
                        // `sessions/<id>/*.messages.json`: the root session and its
                        // subagent/team sessions. Manifests and other files are skipped.
                        let Ok(files) = list_dir(&target.root, &entry) else {
                            ev.unreadable = true;
                            continue;
                        };
                        for (file, fkind) in files {
                            let is_messages = fkind == EntryKind::File
                                && file
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .is_some_and(|n| n.ends_with(MESSAGES_SUFFIX));
                            if !is_messages {
                                continue;
                            }
                            ev.data_files += 1;
                            match admit_file(&target.root, &file) {
                                Ok(admitted) => register(
                                    store,
                                    target.kind,
                                    admitted,
                                    name.clone(),
                                    &mut jobs,
                                    &mut aliases,
                                ),
                                Err(rejection) => {
                                    ev.unreadable = true;
                                    out.warnings.push(format!(
                                        "{source} session file not read ({}): {rejection}",
                                        file.display()
                                    ));
                                }
                            }
                        }
                    } else {
                        let ui = entry.join(UI_MESSAGES);
                        match admit_file(&target.root, &ui) {
                            Ok(admitted) => {
                                ev.data_files += 1;
                                register(
                                    store,
                                    target.kind,
                                    admitted,
                                    name.clone(),
                                    &mut jobs,
                                    &mut aliases,
                                );
                            }
                            Err(Rejection::Missing) => ev.other += 1,
                            Err(rejection) => {
                                ev.data_files += 1;
                                ev.unreadable = true;
                                out.warnings.push(format!(
                                    "{source} task not read ({}): {rejection}",
                                    ui.display()
                                ));
                            }
                        }
                    }
                }
                evidence.push(ev);
            }
            StoreKind::SessionsDb => {
                if std::fs::symlink_metadata(&target.path).is_err() {
                    continue;
                }
                // Admission first: a rejected database is never opened or deduplicated.
                if let Err(rejection) = admit_sqlite(&target.root, &target.path) {
                    out.warnings.push(format!(
                        "{source} session index not read ({}): {rejection}",
                        target.path.display()
                    ));
                    out.stores.push(report(StoreStatus::Rejected {
                        reason: rejection.reason().to_string(),
                    }));
                    evidence.push(Evidence::default());
                    continue;
                }
                if let Some(id) = physical_id(&target.path)
                    && !seen_dbs.insert(id)
                {
                    continue;
                }
                let store = out.stores.len();
                match load_sessions_db(&target.root, &target.path) {
                    Ok(content) => match content.as_ref() {
                        DbContent::Unknown => {
                            let r = report(StoreStatus::UnknownFormat {
                                expected: DB_EXPECTED.to_string(),
                            });
                            out.warnings
                                .push(unknown_format_warning(source, &r, DB_EXPECTED));
                            out.stores.push(r);
                        }
                        DbContent::Rows(rows) => {
                            let format = DB_FORMAT.to_string();
                            out.stores.push(report(if rows.is_empty() {
                                StoreStatus::RecognizedEmpty { format }
                            } else {
                                StoreStatus::Recognized { format }
                            }));
                            db_rows.extend(
                                rows.iter().map(|r| (store, target.path.clone(), r.clone())),
                            );
                        }
                    },
                    Err(exc) if is_not_a_database(&exc) => {
                        let r = report(StoreStatus::UnknownFormat {
                            expected: DB_EXPECTED.to_string(),
                        });
                        out.warnings
                            .push(unknown_format_warning(source, &r, DB_EXPECTED));
                        out.stores.push(r);
                    }
                    Err(exc) => {
                        let category = sqlite_error_category(&exc);
                        out.warnings.push(format!(
                            "{source} session index unreadable ({}): {category}",
                            target.path.display()
                        ));
                        out.stores.push(report(StoreStatus::Unreadable {
                            detail: category.to_string(),
                        }));
                    }
                }
                evidence.push(Evidence::default());
            }
        }
    }

    // Parse every data file once (in parallel).
    let parsed: Vec<Parsed> = jobs
        .par_iter()
        .map(|job| match job.ext_kind {
            StoreKind::Sessions => Parsed::V4(read_messages_file(ctx, &job.admitted)),
            _ => Parsed::Ui(read_ui_messages(ctx, ext, &job.admitted)),
        })
        .collect();

    // Store evidence from the (possibly cached) parse results, never from warnings.
    let outcome_evidence = |p: &Parsed, ev: &mut Evidence| match p {
        Parsed::Ui(UiOutcome::Parsed(st)) if st.is_recognized() => ev.recognized = true,
        Parsed::V4(V4Outcome::Parsed(st)) if st.format == V4Format::Recognized => {
            ev.recognized = true
        }
        Parsed::Ui(UiOutcome::Unreadable(_)) | Parsed::V4(V4Outcome::Unreadable(_)) => {
            ev.unreadable = true
        }
        Parsed::V4(V4Outcome::TooLarge) => ev.too_large = true,
        _ => {}
    };
    for (job, p) in jobs.iter().zip(&parsed) {
        outcome_evidence(p, &mut evidence[job.store]);
    }
    for &(store, job) in &aliases {
        outcome_evidence(&parsed[job], &mut evidence[store]);
    }

    // One status per store, settled before any session is built. Positive
    // evidence wins over read problems, which win over an unknown layout.
    let mut unknown_store = vec![false; out.stores.len()];
    for (i, (store, ev)) in out.stores.iter_mut().zip(&evidence).enumerate() {
        let Some(kind) = ev.kind else {
            continue; // Rejected / sessions.db statuses are final.
        };
        let is_sessions = kind == StoreKind::Sessions;
        let (format, expected) = if is_sessions {
            (SESSIONS_FORMAT, SESSIONS_EXPECTED)
        } else {
            (TASKS_FORMAT, TASKS_EXPECTED)
        };
        store.status = if ev.recognized {
            StoreStatus::Recognized {
                format: format.to_string(),
            }
        } else if ev.unreadable {
            StoreStatus::Unreadable {
                detail: "data files could not be read".to_string(),
            }
        } else if ev.too_large {
            StoreStatus::Unreadable {
                detail: "data files exceed the size limit".to_string(),
            }
        } else if ev.data_files > 0 || (!is_sessions && ev.other > 0) {
            unknown_store[i] = true;
            StoreStatus::UnknownFormat {
                expected: expected.to_string(),
            }
        } else {
            StoreStatus::RecognizedEmpty {
                format: format.to_string(),
            }
        };
        if unknown_store[i] {
            out.warnings
                .push(unknown_format_warning(source, &*store, expected));
        }
    }

    // Classic tasks (editor globalStorage and `<data>/tasks`), deduplicated by task ID: newer
    // `updated_at`, then the smaller path key; never summed.
    let mut tasks: HashMap<String, Session> = HashMap::new();
    let mut v4_files: Vec<(PathBuf, String, V4FileState)> = Vec::new();
    for (job, p) in jobs.iter().zip(parsed) {
        let path = job.admitted.path();
        let in_unknown_store = unknown_store[job.store];
        match p {
            Parsed::Ui(UiOutcome::Parsed(st)) => {
                if !st.is_recognized() {
                    if !in_unknown_store {
                        out.warnings.push(format!(
                            "{source} task skipped (not a list of UI messages): {}",
                            path.display()
                        ));
                    }
                    continue;
                }
                if st.cache_dropped > 0 {
                    out.warnings
                        .push(cache_dropped_warning(source, st.cache_dropped, path));
                }
                let row = task_session(ext, &job.folder, path, &st, ctx.now);
                match tasks.get(&row.id) {
                    Some(old) if !prefer(&row, old) => {}
                    _ => {
                        tasks.insert(row.id.clone(), row);
                    }
                }
            }
            Parsed::Ui(UiOutcome::Malformed(e)) => {
                if !in_unknown_store {
                    out.warnings
                        .push(format!("{source} task malformed ({}): {e}", path.display()));
                }
            }
            Parsed::Ui(UiOutcome::Unreadable(e)) => out.warnings.push(format!(
                "{source} task unreadable ({}): {e}",
                path.display()
            )),
            Parsed::V4(V4Outcome::Parsed(st)) => {
                if st.format == V4Format::Recognized {
                    if st.cache_dropped > 0 {
                        out.warnings
                            .push(cache_dropped_warning(source, st.cache_dropped, path));
                    }
                    v4_files.push((path.to_path_buf(), job.folder.clone(), *st));
                } else if !in_unknown_store {
                    out.warnings.push(format!(
                        "{source} session file skipped (unsupported format{}): {}",
                        if st.format == V4Format::UnknownVersion {
                            " version"
                        } else {
                            ""
                        },
                        path.display()
                    ));
                }
            }
            Parsed::V4(V4Outcome::TooLarge) => out.warnings.push(format!(
                "{source} session file skipped (larger than {} MiB): {}",
                MAX_MESSAGES_FILE_BYTES / (1024 * 1024),
                path.display()
            )),
            Parsed::V4(V4Outcome::Malformed(e)) => {
                if !in_unknown_store {
                    out.warnings.push(format!(
                        "{source} session file malformed ({}): {e}",
                        path.display()
                    ));
                }
            }
            Parsed::V4(V4Outcome::Unreadable(e)) => out.warnings.push(format!(
                "{source} session file unreadable ({}): {e}",
                path.display()
            )),
        }
    }

    let v4 = build_v4_sessions(v4_files, db_rows, ctx.now);
    // A v4 session wins over a legacy task with the same ID (newer format first).
    for row in v4 {
        tasks.insert(row.id.clone(), row);
    }
    out.sessions = tasks.into_values().collect();
    out.sessions.sort_by(|a, b| {
        b.updated_at
            .unwrap_or(0.0)
            .total_cmp(&a.updated_at.unwrap_or(0.0))
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// One content-free warning per file whose records reported cache counters without a covering
/// input (`common::checked_record_cache`).
fn cache_dropped_warning(source: &str, records: u64, path: &Path) -> String {
    format!(
        "{source}: cache counters of {records} record(s) without a covering input were ignored: {}",
        path.display()
    )
}

/// `true` if `candidate` should replace `existing` (same ID): newer `updated_at`, then the
/// smaller path key.
fn prefer(candidate: &Session, existing: &Session) -> bool {
    match candidate
        .updated_at
        .unwrap_or(0.0)
        .total_cmp(&existing.updated_at.unwrap_or(0.0))
    {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => candidate.path < existing.path,
    }
}

fn file_time(st: &V4FileState) -> Option<f64> {
    [st.file_updated_at, st.last_ts]
        .into_iter()
        .flatten()
        .reduce(f64::max)
}

/// Merge Cline v4 message files and index rows by session ID. Counters come only from the
/// message files; times, model/provider, `cwd` and the parent come from `sessions.db`, else
/// from the message file. Parents are linked only to session IDs that exist; no child sums.
fn build_v4_sessions(
    files: Vec<(PathBuf, String, V4FileState)>,
    rows: Vec<(usize, PathBuf, DbRow)>,
    now: f64,
) -> Vec<Session> {
    let source = Ext::Cline.source();
    // Same session in several files / databases: newer time, then the smaller path.
    let mut by_file: BTreeMap<String, (PathBuf, String, V4FileState)> = BTreeMap::new();
    for (path, folder, st) in files {
        let Some(id) = st.session_id.clone() else {
            continue;
        };
        let replace = by_file.get(&id).is_none_or(|(old_path, _, old)| {
            match file_time(&st)
                .unwrap_or(0.0)
                .total_cmp(&file_time(old).unwrap_or(0.0))
            {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => path < *old_path,
            }
        });
        if replace {
            by_file.insert(id, (path, folder, st));
        }
    }
    let mut by_row: BTreeMap<String, (PathBuf, DbRow)> = BTreeMap::new();
    for (_, db, row) in rows {
        let t = |r: &DbRow| r.updated_at.or(r.started_at).unwrap_or(0.0);
        let replace = by_row.get(&row.session_id).is_none_or(|(old_db, old)| {
            match t(&row).total_cmp(&t(old)) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => db < *old_db,
            }
        });
        if replace {
            by_row.insert(row.session_id.clone(), (db, row));
        }
    }
    let ids: std::collections::BTreeSet<String> =
        by_file.keys().chain(by_row.keys()).cloned().collect();

    let mut out = Vec::with_capacity(ids.len());
    for id in &ids {
        let file = by_file.get(id);
        let row = by_row.get(id).map(|(_, r)| r);
        let path = file
            .map(|(p, _, _)| p.clone())
            .or_else(|| by_row.get(id).map(|(db, _)| db.clone()))
            .unwrap_or_default();
        let mut s = Session::new(
            prefixed_id(source, "default", id),
            source,
            "default",
            path.to_string_lossy(),
        );
        let st = file.map(|(_, _, st)| st);

        s.channel = row.and_then(|r| r.source.clone());
        s.model = row
            .and_then(|r| r.model.clone())
            .or_else(|| st.and_then(|st| st.model.clone()));
        s.cwd = row.and_then(|r| r.cwd.clone().or_else(|| r.workspace_root.clone()));
        s.started_at = row
            .and_then(|r| r.started_at)
            .or_else(|| st.and_then(|st| st.first_ts));
        s.updated_at = [
            row.and_then(|r| r.updated_at),
            row.filter(|r| r.is_terminal()).and_then(|r| r.ended_at),
            st.and_then(file_time),
        ]
        .into_iter()
        .flatten()
        .reduce(f64::max)
        .or_else(|| file.and_then(|(p, _, _)| file_mtime_epoch(p)));
        let completed = row.is_some_and(DbRow::is_terminal);
        if completed {
            s.ended_at = row.and_then(|r| r.ended_at);
        }

        // Parent: `parent_session_id`, else the root folder of a subagent/team file; only
        // when that session exists.
        let parent = row
            .and_then(|r| r.parent_session_id.clone())
            .or_else(|| file.and_then(|(_, folder, _)| (folder != id).then(|| folder.clone())))
            .filter(|p| p != id && ids.contains(p));
        if let Some(p) = parent {
            s.parent_id = Some(prefixed_id(source, "default", &p));
            s.relation = Some(Relation::Subagent);
        }

        if let Some(st) = st {
            if st.message_count > 0 {
                s.message_count = Some(st.message_count);
            }
            let c = &st.totals;
            s.input_tokens = c.input;
            s.output_tokens = c.output;
            s.cache_read_tokens = c.cache_read;
            s.cache_write_tokens = c.cache_write;
            s.reasoning_tokens = c.reasoning;
            if let Some(cost) = c.cost {
                s.cost_usd = Some(cost);
                s.cost_kind = Some("recorded".to_string());
                s.cost_scope = Some(CostScope::Own);
            }
            if c.input.is_some() || c.output.is_some() {
                s.context_tokens = st.last_context;
                s.usage_buckets = bucket_list(&st.buckets);
            }
            if !st.by_model.is_empty() {
                s.mixed_model = st.by_model.len() > 1;
                s.model_usage = Some(
                    st.by_model
                        .iter()
                        .map(|(model, c)| ModelUsage {
                            model: model.clone(),
                            input_tokens: c.input,
                            output_tokens: c.output,
                            cache_read_tokens: c.cache_read,
                            cache_write_tokens: c.cache_write,
                            reasoning_tokens: c.reasoning,
                            api_call_count: None,
                            cost_usd: c.cost,
                            cost_kind: c.cost.map(|_| "recorded".to_string()),
                        })
                        .collect(),
                );
            }
        }

        let (status, ev) = conservative_status(s.updated_at, now, false, completed);
        s.status = status;
        s.evidence = ev;
        out.push(s);
    }
    out
}
