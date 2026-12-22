//! Read-only parallel adapter for Google Gemini CLI local session telemetry.
//!
//! Stores (`<gemini home>/.gemini/tmp/<project>/chats/…`):
//!
//! - `session-*.json`: legacy single-object `ConversationRecord` (≤ v0.38),
//! - `session-*.jsonl`: record stream (≥ v0.39) with header, message, `$set`, `$patch` and
//!   `$rewindTo` records,
//! - `<parent>/<id>.jsonl` (and, v0.37/0.38, `.json`): sub-agent sessions.
//!
//! Privacy by type: every record is deserialized into strict allowlist structs holding ids,
//! timestamps, the type tag, the model name and numeric token counters only. `content`,
//! `displayContent`, `thoughts[]`, `toolCalls`, `summary`, `memoryScratchpad`, `directories`,
//! `subagentMetadata` and the contents of `$patch`/`$set` are physically skipped (never
//! allocated, never retained, never cached). The credential and registry files next to the
//! chats (`oauth_creds.json`, `google_accounts.json`, `projects.json`, `.project_root`, …) are
//! never opened: the scan only lists `tmp/<project>/chats` and opens only the documented
//! session file names in it (see `scan_store`); every other name is never
//! opened, cached or turned into a session.
//!
//! Evidence: upstream `google-gemini/gemini-cli@35d7eb3` (v0.74.0).

use crate::admit::{
    AdmittedFile, EntryKind, PhysicalDedup, Rejection, admit_dir, admit_file, list_dir,
};
use crate::common::{
    Adapter, AdapterOutput, CollectContext, Presence, RawTimestamp, add_bucket, bucket_list,
    checked_record_cache, conservative_status, file_mtime_epoch, parse_raw_timestamp,
    read_jsonl_admitted, sanitize_json_err, unknown_format_warning,
};
use crate::locations::{HostOs, LocationCandidate, Origin, Role, ScanEnv};
use convoylens_core::model::{ModelUsage, Relation, Session, prefixed_id};
use convoylens_core::sources::{PathRef, StoreReport, StoreStatus};
use rayon::prelude::*;
use serde::de::value::MapAccessDeserializer;
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::BufReader;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

const SOURCE: &str = "Gemini CLI";
const ADAPTER_ID: &str = "gemini-cli";
const DEFAULT_PROFILE: &str = "default";
/// `GEMINI_CLI_HOME` replaces the *home*, not `.gemini` (`paths.ts` `homedir()`).
const ENV_HOME: &str = "GEMINI_CLI_HOME";
/// Store format label.
const FORMAT: &str = "gemini-cli chat json/jsonl";
const EXPECTED: &str = "chats/session-*.json with a messages array, or chats/**/*.jsonl records \
    (sessionId + projectHash header, or messages of type user/gemini/info/error/warning)";
/// Legacy `.json` sessions are parsed as one document; larger files are refused.
const MAX_JSON_BYTES: u64 = 256 * 1024 * 1024;
/// Upper bound for the messages retained (and cached) per file.
const MAX_MESSAGES: usize = 500_000;
/// Shape version of the cached [`GeminiFileState`]. The field is *required* when
/// deserializing, so cache entries written with a different shape never load.
const STATE_VERSION: u8 = 1;

pub struct GeminiCliAdapter;

impl GeminiCliAdapter {
    /// Location candidates in priority order: `~/.gemini/tmp`, the
    /// `GEMINI_CLI_HOME` variant, the macOS Seatbelt sandbox locations (`~/.cache/.gemini`,
    /// v0.61.0+, macOS only) and custom locations. Pure; physical aliases are skipped in
    /// `collect`, lexical duplicates here.
    fn roots(env: &ScanEnv) -> Vec<LocationCandidate> {
        let home = env.home();
        let var_home = env.var_path(ENV_HOME);
        let mut out = vec![LocationCandidate::at_default(
            home.join(".gemini").join("tmp"),
            Role::DataRoot,
        )];
        if let Some(h) = &var_home {
            out.push(LocationCandidate::new(
                h.join(".gemini").join("tmp"),
                Origin::env(ENV_HOME),
                Role::DataRoot,
            ));
        }
        if env.os() == HostOs::Macos {
            out.push(LocationCandidate::at_platform(
                home.join(".cache").join(".gemini").join("tmp"),
                Role::DataRoot,
            ));
            if let Some(h) = &var_home {
                out.push(LocationCandidate::new(
                    h.join(".cache").join(".gemini").join("tmp"),
                    Origin::env(ENV_HOME),
                    Role::DataRoot,
                ));
            }
        }
        out.extend(env.custom_candidates(ADAPTER_ID));
        let mut seen: HashSet<PathBuf> = HashSet::new();
        out.retain(|c| seen.insert(c.path.clone()));
        out
    }
}

/// `true` if `chats` below `<tmp>/<project>` exists as an admitted directory for at least one
/// project folder.
fn has_chats_dir(root: &Path) -> bool {
    list_dir(root, root).is_ok_and(|entries| {
        entries
            .iter()
            .filter(|(_, kind)| *kind == EntryKind::Dir)
            .any(|(proj, _)| admit_dir(root, &proj.join("chats")).is_ok())
    })
}

impl Adapter for GeminiCliAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        SOURCE
    }

    fn accent_color(&self) -> &'static str {
        "#5ba4f5"
    }

    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        Self::roots(env)
    }

    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        Self::roots(env)
            .into_iter()
            .map(|c| c.path)
            .filter(|p| p.is_dir())
            .collect()
    }

    /// Indicators only from `tmp/` on (any entry, also a link or a file, so a refused `tmp`
    /// becomes a store status): `~/.gemini` alone exists for Antigravity as well.
    fn detect(&self, env: &ScanEnv) -> Presence {
        let mut first_present: Option<String> = None;
        for c in Self::roots(env) {
            if std::fs::symlink_metadata(&c.path).is_err() {
                continue;
            }
            let shown = PathRef::new(&c.path, env.home()).display_local();
            if has_chats_dir(&c.path) {
                return Presence::indicators(Some(format!("{shown}/*/chats")));
            }
            first_present.get_or_insert(shown);
        }
        match first_present {
            Some(detail) => Presence::indicators(Some(detail)),
            None => Presence::Absent,
        }
    }

    fn collect(&self, ctx: &CollectContext<'_>) -> AdapterOutput {
        let mut out = AdapterOutput::default();

        // 1. Locations: skip missing, report refused ones, read each physical `tmp` once.
        let mut dedup = PhysicalDedup::default();
        let mut stores: Vec<StoreScan> = Vec::new();
        for c in Self::roots(ctx.env) {
            match admit_dir(&c.path, &c.path) {
                Err(Rejection::Missing) => continue,
                Err(Rejection::Unreadable(_)) => {
                    out.stores.push(StoreReport::new(
                        &c.path,
                        ctx.home,
                        c.origin,
                        StoreStatus::Unreadable {
                            detail: "location cannot be inspected".to_string(),
                        },
                    ));
                    continue;
                }
                Err(r) => {
                    out.stores.push(StoreReport::new(
                        &c.path,
                        ctx.home,
                        c.origin,
                        StoreStatus::Rejected {
                            reason: r.reason().to_string(),
                        },
                    ));
                    continue;
                }
                Ok(()) => {}
            }
            if !dedup.first_visit(&c.path) {
                continue;
            }
            stores.push(scan_store(c));
        }

        // 2. Admission, then physical deduplication: a file
        //    reached twice (hard link, alias) is parsed once per run; a refused file never
        //    consumes the identity of an admitted one.
        let mut jobs: Vec<(usize, usize, Result<AdmittedFile, Rejection>)> = Vec::new();
        for (si, s) in stores.iter().enumerate() {
            for (fi, file) in s.files.iter().enumerate() {
                let admitted = admit_file(&s.candidate.path, &file.path);
                if let Ok(a) = &admitted
                    && !dedup.first_visit(a.path())
                {
                    continue;
                }
                jobs.push((si, fi, admitted));
            }
        }
        // Read every remaining session file once (parallel, incremental for JSONL).
        let results: Vec<(usize, usize, Read)> = jobs
            .into_par_iter()
            .map(|(si, fi, admitted)| (si, fi, read_file(admitted, &stores[si].files[fi], ctx)))
            .collect();
        let mut reads: Vec<Vec<Option<Read>>> = stores
            .iter()
            .map(|s| s.files.iter().map(|_| None).collect())
            .collect();
        for (si, fi, r) in results {
            reads[si][fi] = Some(r);
        }

        // 3. Store status first, then sessions from recognized files only.
        let mut candidates: Vec<Cand> = Vec::new();
        for (si, scan) in stores.iter().enumerate() {
            let mut tally = Tally {
                rejected_dirs: scan.rejected_dirs,
                ..Tally::default()
            };
            let mut file_warnings: Vec<String> = Vec::new();
            let mut parsed: Vec<Cand> = Vec::new();
            for (fi, file) in scan.files.iter().enumerate() {
                let Some(read) = reads[si][fi].take() else {
                    continue;
                };
                match read.outcome {
                    Outcome::Parsed(summary) => {
                        tally.recognized += 1;
                        if read.malformed > 0 {
                            file_warnings.push(format!(
                                "Gemini CLI skipped {} malformed record(s): {}",
                                read.malformed,
                                file.path.display()
                            ));
                        }
                        parsed.push(Cand {
                            sid: summary
                                .session_id
                                .clone()
                                .or_else(|| file_stem(&file.path))
                                .unwrap_or_default(),
                            path: file.path.clone(),
                            format: file.format,
                            nested_parent: file.nested_parent.clone(),
                            summary,
                        });
                    }
                    Outcome::NoSession => {}
                    Outcome::Unrecognized => {
                        tally.unknown += 1;
                        file_warnings.push(format!(
                            "Gemini CLI session file not recognized ({})",
                            file.path.display()
                        ));
                    }
                    Outcome::Rejected(r) => {
                        tally.rejected += 1;
                        tally.first_rejection.get_or_insert(r);
                        file_warnings.push(format!(
                            "Gemini CLI session not read ({}): {}",
                            file.path.display(),
                            r.reason()
                        ));
                    }
                    Outcome::Unreadable => {
                        tally.unreadable += 1;
                        if let Some(w) = read.warning {
                            file_warnings.push(format!("Gemini CLI {w}"));
                        }
                    }
                }
            }
            let store = store_report(scan, &tally, ctx.home);
            if matches!(store.status, StoreStatus::UnknownFormat { .. }) {
                // Exactly one warning for an unknown store, no per-file noise, no sessions.
                out.warnings
                    .push(unknown_format_warning(SOURCE, &store, EXPECTED));
            } else {
                out.warnings.extend(file_warnings);
                candidates.extend(parsed);
            }
            out.stores.push(store);
        }

        // 4. Priority per sessionId (JSONL over JSON, then newer `lastUpdated`, then path),
        //    never summing duplicates.
        let mut groups: BTreeMap<String, Vec<Cand>> = BTreeMap::new();
        for cand in candidates {
            if cand.sid.is_empty() {
                out.warnings.push(format!(
                    "Gemini CLI session missing ID: {}",
                    cand.path.display()
                ));
                continue;
            }
            groups.entry(cand.sid.clone()).or_default().push(cand);
        }
        let winners: Vec<Cand> = groups
            .into_values()
            .filter_map(|g| g.into_iter().max_by(Cand::priority))
            .collect();

        // 5. Parent links: the folder name must be the (sanitized) sessionId of exactly one
        //    found main session (`sanitizeFilenamePart` = `[^a-zA-Z0-9_-]` → `_`).
        let mut mains: HashMap<String, Vec<&str>> = HashMap::new();
        for w in winners.iter().filter(|w| !w.is_subagent()) {
            mains
                .entry(sanitize_filename_part(&w.sid))
                .or_default()
                .push(&w.sid);
        }

        for w in &winners {
            if w.summary.cache_inconsistent > 0 {
                out.warnings.push(format!(
                    "Gemini CLI: cached tokens exceed input tokens in {} message(s) (input \
                     smaller than the cache or missing), their cache counter is ignored: {}",
                    w.summary.cache_inconsistent,
                    w.path.display()
                ));
            }
            let parent = w
                .nested_parent
                .as_deref()
                .and_then(|dir| match mains.get(dir) {
                    Some(ids) if ids.len() == 1 && ids[0] != w.sid => {
                        Some(prefixed_id(SOURCE, DEFAULT_PROFILE, ids[0]))
                    }
                    _ => None,
                });
            out.sessions.push(build_row(w, parent, ctx));
        }
        out.sessions.sort_by(|a, b| {
            b.updated_at
                .unwrap_or(0.0)
                .total_cmp(&a.updated_at.unwrap_or(0.0))
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }
}

/// Upstream `sanitizeFilenamePart` (`packages/core/src/utils/fileUtils.ts` @35d7eb3).
fn sanitize_filename_part(part: &str) -> String {
    part.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn file_stem(path: &Path) -> Option<String> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
}

// ---------------------------------------------------------------------------------------------
// File discovery
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Json,
    Jsonl,
}

struct FoundFile {
    path: PathBuf,
    format: Format,
    /// Folder name below `chats/` for sub-agent files (`chats/<parent>/<id>.jsonl`).
    nested_parent: Option<String>,
}

struct StoreScan {
    candidate: LocationCandidate,
    files: Vec<FoundFile>,
    /// `chats` entries that exist but were refused (link, not a directory, denylisted).
    rejected_dirs: u64,
    /// The `tmp` directory itself could not be listed.
    unlistable: bool,
}

fn format_of(name: &str) -> Option<Format> {
    if name.ends_with(".jsonl") {
        Some(Format::Jsonl)
    } else if name.ends_with(".json") {
        Some(Format::Json)
    } else {
        None
    }
}

/// `true` for a non-empty output of upstream `sanitizeFilenamePart` (`[A-Za-z0-9_-]+`).
fn is_sanitized_part(part: &str) -> bool {
    !part.is_empty()
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The documented name of a sub-agent session file in `chats/<parent>/`.
///
/// Upstream names it `${sanitizeFilenamePart(sessionId)}` plus the extension, the session ID
/// being the executor's `agentId` (`chatRecordingService.ts`, `agents/local-executor.ts`):
/// - `.jsonl` (v0.39.0+): any sanitized ID (`[A-Za-z0-9_-]+`); the ID generator changed
///   between versions (`Math.random().toString(36).slice(2, 8)` at v0.39.0, `randomUUID()` at
///   v0.74.0 `35d7eb3`), the sanitizer did not.
/// - `.json` (v0.37.0–v0.38.x only): the ID was `Math.random().toString(36).slice(2, 8)`
///   (tags `v0.37.0`, `v0.38.0`, `v0.38.2`), i.e. 1–6 characters `[0-9a-z]`.
///
/// Every other name (credential or registry files such as `oauth_creds.json` or
/// `projects.json`, dotted names, longer `.json` stems) is never opened.
fn subagent_format(name: &str) -> Option<Format> {
    if let Some(stem) = name.strip_suffix(".jsonl") {
        return is_sanitized_part(stem).then_some(Format::Jsonl);
    }
    let stem = name.strip_suffix(".json")?;
    let base36 = (1..=6).contains(&stem.len())
        && stem
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase());
    base36.then_some(Format::Json)
}

/// Session files of one `tmp` location (positive name patterns only):
/// - `<proj>/chats/session-*.json[l]` (`SESSION_FILE_PREFIX`, exact extension),
/// - `<proj>/chats/<parent>/<id>.json[l]` with `<parent>` a sanitized session ID and `<id>`
///   per [`subagent_format`].
///
/// Only these two levels are listed; `*.tmp-<pid>` and `*.unreadable-<ms>` never match
/// the exact extensions. Project folders are a slug (≥ v0.29.0) or a SHA-256 (older) and are
/// treated alike.
fn scan_store(candidate: LocationCandidate) -> StoreScan {
    let root = candidate.path.clone();
    let mut scan = StoreScan {
        candidate,
        files: Vec::new(),
        rejected_dirs: 0,
        unlistable: false,
    };
    let Ok(projects) = list_dir(&root, &root) else {
        scan.unlistable = true;
        return scan;
    };
    for (proj, kind) in projects {
        if kind != EntryKind::Dir {
            continue;
        }
        let chats = proj.join("chats");
        match admit_dir(&root, &chats) {
            Ok(()) => {}
            Err(Rejection::Missing) => continue,
            Err(_) => {
                scan.rejected_dirs += 1;
                continue;
            }
        }
        let Ok(entries) = list_dir(&root, &chats) else {
            scan.rejected_dirs += 1;
            continue;
        };
        for (path, kind) in entries {
            let Some(name) = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            match kind {
                EntryKind::File => {
                    if name.starts_with("session-")
                        && let Some(format) = format_of(&name)
                    {
                        scan.files.push(FoundFile {
                            path,
                            format,
                            nested_parent: None,
                        });
                    }
                }
                EntryKind::Dir => {
                    // `chats/<sanitized parent session ID>/` only.
                    if !is_sanitized_part(&name) {
                        continue;
                    }
                    let Ok(nested) = list_dir(&root, &path) else {
                        scan.rejected_dirs += 1;
                        continue;
                    };
                    for (npath, nkind) in nested {
                        let Some(nname) = npath.file_name().and_then(|n| n.to_str()) else {
                            continue;
                        };
                        if nkind == EntryKind::File
                            && let Some(format) = subagent_format(nname)
                        {
                            scan.files.push(FoundFile {
                                path: npath.clone(),
                                format,
                                nested_parent: Some(name.clone()),
                            });
                        }
                    }
                }
            }
        }
    }
    scan.files.sort_by(|a, b| a.path.cmp(&b.path));
    scan
}

// ---------------------------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------------------------

enum Outcome {
    /// At least one recognized record: yields a session.
    Parsed(Box<Summary>),
    /// Known shape without a session record (empty file, only `$set`/`$patch`/rewind lines).
    NoSession,
    /// Content present, but no recognized record (malformed or unknown shape).
    Unrecognized,
    Rejected(Rejection),
    /// I/O error or size limit (not cached).
    Unreadable,
}

struct Read {
    outcome: Outcome,
    /// Malformed lines in the (cached) state — identical for cold and warm scans.
    malformed: u64,
    warning: Option<String>,
}

impl Read {
    fn of(outcome: Outcome) -> Self {
        Self {
            outcome,
            malformed: 0,
            warning: None,
        }
    }

    fn failed(warning: String) -> Self {
        Self {
            outcome: Outcome::Unreadable,
            malformed: 0,
            warning: Some(warning),
        }
    }

    fn from_state(state: &GeminiFileState, path: &Path) -> Self {
        if state.overflow {
            return Self::failed(format!(
                "session exceeds the {MAX_MESSAGES} record limit and was skipped: {}",
                path.display()
            ));
        }
        let outcome = if state.recognized > 0 {
            Outcome::Parsed(Box::new(summarize(state)))
        } else if state.malformed > 0 || state.unknown > 0 {
            Outcome::Unrecognized
        } else {
            Outcome::NoSession
        };
        Self {
            outcome,
            malformed: state.malformed,
            warning: None,
        }
    }
}

fn read_file(
    admission: Result<AdmittedFile, Rejection>,
    file: &FoundFile,
    ctx: &CollectContext<'_>,
) -> Read {
    let admitted = match admission {
        Ok(a) => a,
        // Vanished between listing and reading: nothing to report.
        Err(Rejection::Missing) => return Read::of(Outcome::NoSession),
        Err(r) => return Read::of(Outcome::Rejected(r)),
    };
    match file.format {
        Format::Jsonl => {
            let res = read_jsonl_admitted(
                ADAPTER_ID,
                &admitted,
                ctx.cache,
                GeminiFileState::fresh,
                |_| true,
                |state, line| state.apply_line(line),
            );
            match res.io_warning {
                Some(w) => Read::failed(w),
                None => Read::from_state(&res.state, &file.path),
            }
        }
        Format::Json => {
            if admitted.is_empty() {
                return Read::of(Outcome::NoSession);
            }
            if admitted.len() > MAX_JSON_BYTES {
                return Read::failed(format!(
                    "session exceeds the {} MiB size limit and was skipped: {}",
                    MAX_JSON_BYTES / (1024 * 1024),
                    file.path.display()
                ));
            }
            if let Some(cached) = ctx.cache.and_then(|c| {
                c.get_file_cached::<GeminiFileState>(ADAPTER_ID, &file.path, admitted.metadata())
            }) && cached.v == STATE_VERSION
            {
                return Read::from_state(&cached, &file.path);
            }
            let handle = match admitted.open() {
                Ok(h) => h,
                Err(e) => {
                    return Read::failed(format!(
                        "session unreadable ({}): {}",
                        file.path.display(),
                        e.kind()
                    ));
                }
            };
            let fd_meta = handle
                .metadata()
                .unwrap_or_else(|_| admitted.metadata().clone());
            let mut state = GeminiFileState::fresh();
            match serde_json::from_reader::<_, ObjSlot<RawLegacy>>(BufReader::with_capacity(
                32 * 1024,
                handle,
            )) {
                Ok(ObjSlot::Obj(doc)) => state.apply_legacy(doc),
                // Valid JSON, but not an object: unknown, not malformed.
                Ok(_) => state.unknown += 1,
                Err(e) => match e.classify() {
                    serde_json::error::Category::Io => {
                        return Read::failed(format!(
                            "session unreadable ({}): {}",
                            file.path.display(),
                            sanitize_json_err(&e)
                        ));
                    }
                    serde_json::error::Category::Data => state.unknown += 1,
                    _ => state.malformed += 1,
                },
            }
            if let Some(c) = ctx.cache {
                c.put_file_cached(ADAPTER_ID, &file.path, &fd_meta, &state);
            }
            Read::from_state(&state, &file.path)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Strict typed allowlist (never `serde_json::Value`)
// ---------------------------------------------------------------------------------------------

/// A JSON string, a value of another type, or absent. Used wherever upstream checks
/// `isStringProperty` (a wrong type must not fail the whole line).
#[derive(Debug, Default, Clone, PartialEq)]
enum StrSlot {
    #[default]
    Absent,
    Str(String),
    Other,
}

impl<'de> Deserialize<'de> for StrSlot {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrSlot;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_str<E>(self, v: &str) -> Result<StrSlot, E> {
                Ok(StrSlot::Str(v.to_owned()))
            }
            fn visit_string<E>(self, v: String) -> Result<StrSlot, E> {
                Ok(StrSlot::Str(v))
            }
            fn visit_bool<E>(self, _: bool) -> Result<StrSlot, E> {
                Ok(StrSlot::Other)
            }
            fn visit_i64<E>(self, _: i64) -> Result<StrSlot, E> {
                Ok(StrSlot::Other)
            }
            fn visit_u64<E>(self, _: u64) -> Result<StrSlot, E> {
                Ok(StrSlot::Other)
            }
            fn visit_f64<E>(self, _: f64) -> Result<StrSlot, E> {
                Ok(StrSlot::Other)
            }
            fn visit_unit<E>(self) -> Result<StrSlot, E> {
                Ok(StrSlot::Other)
            }
            fn visit_none<E>(self) -> Result<StrSlot, E> {
                Ok(StrSlot::Other)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<StrSlot, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(StrSlot::Other)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<StrSlot, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(StrSlot::Other)
            }
        }
        d.deserialize_any(V)
    }
}

impl StrSlot {
    fn into_option(self) -> Option<String> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }
}

fn lenient_str<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(StrSlot::deserialize(d)?.into_option())
}

/// A JSON object (parsed into `T`), a value of another type, or absent. Arrays are never
/// read positionally into a struct.
#[derive(Debug, Default)]
enum ObjSlot<T> {
    #[default]
    Absent,
    Obj(T),
    Other,
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for ObjSlot<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = ObjSlot<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_str<E>(self, _: &str) -> Result<ObjSlot<T>, E> {
                Ok(ObjSlot::Other)
            }
            fn visit_bool<E>(self, _: bool) -> Result<ObjSlot<T>, E> {
                Ok(ObjSlot::Other)
            }
            fn visit_i64<E>(self, _: i64) -> Result<ObjSlot<T>, E> {
                Ok(ObjSlot::Other)
            }
            fn visit_u64<E>(self, _: u64) -> Result<ObjSlot<T>, E> {
                Ok(ObjSlot::Other)
            }
            fn visit_f64<E>(self, _: f64) -> Result<ObjSlot<T>, E> {
                Ok(ObjSlot::Other)
            }
            fn visit_unit<E>(self) -> Result<ObjSlot<T>, E> {
                Ok(ObjSlot::Other)
            }
            fn visit_none<E>(self) -> Result<ObjSlot<T>, E> {
                Ok(ObjSlot::Other)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<ObjSlot<T>, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(ObjSlot::Other)
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<ObjSlot<T>, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(ObjSlot::Obj)
            }
        }
        d.deserialize_any(V(PhantomData))
    }
}

/// A non-negative whole number (integer or integral float), else `None`.
fn lenient_u64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Option<u64>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("any JSON value")
        }
        fn visit_u64<E>(self, v: u64) -> Result<Option<u64>, E> {
            Ok(Some(v))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Option<u64>, E> {
            Ok(u64::try_from(v).ok())
        }
        fn visit_f64<E>(self, v: f64) -> Result<Option<u64>, E> {
            Ok((v.is_finite() && v >= 0.0 && v.fract() == 0.0 && v < 1.8e19).then_some(v as u64))
        }
        fn visit_str<E>(self, _: &str) -> Result<Option<u64>, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Option<u64>, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Option<u64>, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Option<u64>, E> {
            Ok(None)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Option<u64>, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Option<u64>, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    d.deserialize_any(V)
}

/// Strings of an array (`removeIds`, `orderIds`); other element types are skipped like
/// upstream (`typeof id !== 'string'`), a non-array yields `None`.
fn lenient_ids<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<String>>, D::Error> {
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Option<Vec<String>>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("any JSON value")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Option<Vec<String>>, A::Error> {
            let mut ids = Vec::new();
            while let Some(slot) = seq.next_element::<StrSlot>()? {
                if let StrSlot::Str(s) = slot {
                    ids.push(s);
                }
            }
            Ok(Some(ids))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Option<Vec<String>>, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_str<E>(self, _: &str) -> Result<Option<Vec<String>>, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Option<Vec<String>>, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Option<Vec<String>>, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Option<Vec<String>>, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Option<Vec<String>>, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Option<Vec<String>>, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Option<Vec<String>>, E> {
            Ok(None)
        }
    }
    d.deserialize_any(V)
}

/// The `messages` array of a legacy document, a header or a `$set` checkpoint.
#[derive(Debug, Default)]
enum MsgList {
    #[default]
    Absent,
    List(Vec<RawMessage>),
    Other,
}

impl<'de> Deserialize<'de> for MsgList {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = MsgList;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<MsgList, A::Error> {
                let mut list = Vec::new();
                while let Some(slot) = seq.next_element::<ObjSlot<RawMessage>>()? {
                    if let ObjSlot::Obj(m) = slot {
                        list.push(m);
                    }
                }
                Ok(MsgList::List(list))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<MsgList, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(MsgList::Other)
            }
            fn visit_str<E>(self, _: &str) -> Result<MsgList, E> {
                Ok(MsgList::Other)
            }
            fn visit_bool<E>(self, _: bool) -> Result<MsgList, E> {
                Ok(MsgList::Other)
            }
            fn visit_i64<E>(self, _: i64) -> Result<MsgList, E> {
                Ok(MsgList::Other)
            }
            fn visit_u64<E>(self, _: u64) -> Result<MsgList, E> {
                Ok(MsgList::Other)
            }
            fn visit_f64<E>(self, _: f64) -> Result<MsgList, E> {
                Ok(MsgList::Other)
            }
            fn visit_unit<E>(self) -> Result<MsgList, E> {
                Ok(MsgList::Other)
            }
            fn visit_none<E>(self) -> Result<MsgList, E> {
                Ok(MsgList::Other)
            }
        }
        d.deserialize_any(V)
    }
}

/// `tokens` of a message. `thoughts` is a number here (on message level it is an array with
/// content and is not declared, hence skipped).
#[derive(Debug, Default, Deserialize)]
struct RawTokens {
    #[serde(default, deserialize_with = "lenient_u64")]
    input: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    output: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    cached: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    thoughts: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    tool: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    total: Option<u64>,
}

/// A message record. Never `content`, `displayContent`, `toolCalls`, `thoughts`.
#[derive(Debug, Default, Deserialize)]
struct RawMessage {
    #[serde(default)]
    id: StrSlot,
    #[serde(default)]
    timestamp: Option<RawTimestamp>,
    #[serde(rename = "type", default, deserialize_with = "lenient_str")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "lenient_str")]
    model: Option<String>,
    #[serde(default)]
    tokens: ObjSlot<RawTokens>,
}

/// `$patch`: only the ids. Never `content`, `toolCalls[].result`, `updates[].content` —
/// `updates[]` can only carry `content` and `toolCalls[].result` upstream (`MessagePatch`,
/// `applySinglePatch`), never tokens, so it is not declared at all.
#[derive(Debug, Default, Deserialize)]
struct RawPatch {
    #[serde(rename = "removeIds", default, deserialize_with = "lenient_ids")]
    remove_ids: Option<Vec<String>>,
    #[serde(rename = "orderIds", default, deserialize_with = "lenient_ids")]
    order_ids: Option<Vec<String>>,
}

/// `$set`: scalar header fields and the deprecated full checkpoint. Never `summary`,
/// `memoryScratchpad`, `directories`, `subagentMetadata`.
#[derive(Debug, Default, Deserialize)]
struct RawSet {
    #[serde(rename = "sessionId", default, deserialize_with = "lenient_str")]
    session_id: Option<String>,
    #[serde(rename = "startTime", default)]
    start_time: Option<RawTimestamp>,
    #[serde(rename = "lastUpdated", default)]
    last_updated: Option<RawTimestamp>,
    #[serde(default, deserialize_with = "lenient_str")]
    kind: Option<String>,
    #[serde(default)]
    messages: MsgList,
}

/// One JSONL line: header, message, `$set`, `$patch` or `$rewindTo`.
#[derive(Debug, Default, Deserialize)]
struct RawRecord {
    #[serde(rename = "$rewindTo", default)]
    rewind_to: StrSlot,
    #[serde(rename = "$patch", default)]
    patch: ObjSlot<RawPatch>,
    #[serde(rename = "$set", default)]
    set: ObjSlot<RawSet>,
    // Message fields.
    #[serde(default)]
    id: StrSlot,
    #[serde(default)]
    timestamp: Option<RawTimestamp>,
    #[serde(rename = "type", default, deserialize_with = "lenient_str")]
    msg_type: Option<String>,
    #[serde(default, deserialize_with = "lenient_str")]
    model: Option<String>,
    #[serde(default)]
    tokens: ObjSlot<RawTokens>,
    // Header fields.
    #[serde(rename = "sessionId", default, deserialize_with = "lenient_str")]
    session_id: Option<String>,
    #[serde(rename = "projectHash", default, deserialize_with = "lenient_str")]
    project_hash: Option<String>,
    #[serde(rename = "startTime", default)]
    start_time: Option<RawTimestamp>,
    #[serde(rename = "lastUpdated", default)]
    last_updated: Option<RawTimestamp>,
    #[serde(default, deserialize_with = "lenient_str")]
    kind: Option<String>,
    #[serde(default)]
    messages: MsgList,
}

/// Legacy `session-*.json`: one `ConversationRecord` (messages array required).
#[derive(Debug, Default, Deserialize)]
struct RawLegacy {
    #[serde(rename = "sessionId", default, deserialize_with = "lenient_str")]
    session_id: Option<String>,
    #[serde(rename = "startTime", default)]
    start_time: Option<RawTimestamp>,
    #[serde(rename = "lastUpdated", default)]
    last_updated: Option<RawTimestamp>,
    #[serde(default, deserialize_with = "lenient_str")]
    kind: Option<String>,
    #[serde(default)]
    messages: MsgList,
}

// ---------------------------------------------------------------------------------------------
// Cached per-file state: ids, numbers, timestamps, the type tag and the format classification.
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum MsgKind {
    #[serde(rename = "u")]
    User,
    #[serde(rename = "g")]
    Gemini,
    #[serde(rename = "i")]
    Info,
    #[serde(rename = "e")]
    Error,
    #[serde(rename = "w")]
    Warning,
    /// A record with an `id` but another (or no) type tag: kept for ordering (`$rewindTo`),
    /// never enough to recognize a file.
    #[serde(rename = "o")]
    Other,
}

impl MsgKind {
    fn from_tag(tag: Option<&str>) -> Self {
        match tag {
            Some("user") => Self::User,
            Some("gemini") => Self::Gemini,
            Some("info") => Self::Info,
            Some("error") => Self::Error,
            Some("warning") => Self::Warning,
            _ => Self::Other,
        }
    }

    fn is_known(self) -> bool {
        self != Self::Other
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredTokens {
    #[serde(rename = "i", default, skip_serializing_if = "Option::is_none")]
    input: Option<u64>,
    #[serde(rename = "o", default, skip_serializing_if = "Option::is_none")]
    output: Option<u64>,
    #[serde(rename = "c", default, skip_serializing_if = "Option::is_none")]
    cached: Option<u64>,
    #[serde(rename = "t", default, skip_serializing_if = "Option::is_none")]
    thoughts: Option<u64>,
    #[serde(rename = "u", default, skip_serializing_if = "Option::is_none")]
    tool: Option<u64>,
    #[serde(rename = "a", default, skip_serializing_if = "Option::is_none")]
    total: Option<u64>,
}

impl StoredTokens {
    /// Upstream writes a missing API value as `0` (`?? 0`), so an object whose fields are
    /// all `0` or absent carries no information: it counts as "not reported" (`None`), never
    /// as a measured zero. A single `0` next to real numbers stays a number.
    fn reported(&self) -> bool {
        [
            self.input,
            self.output,
            self.cached,
            self.thoughts,
            self.tool,
            self.total,
        ]
        .into_iter()
        .any(|v| v.is_some_and(|n| n > 0))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredMsg {
    #[serde(rename = "i", default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(rename = "t", default, skip_serializing_if = "Option::is_none")]
    ts: Option<f64>,
    #[serde(rename = "k")]
    kind: MsgKind,
    /// Index into [`GeminiFileState::models`].
    #[serde(rename = "m", default, skip_serializing_if = "Option::is_none")]
    model: Option<u32>,
    #[serde(rename = "n", default, skip_serializing_if = "Option::is_none")]
    tokens: Option<StoredTokens>,
}

/// State of one session file. Holds only ids, numbers, timestamps, the type tag, model names
/// and the format classification (counters) — never text. The classification lives in the
/// state, so a warm scan (cache hit, `malformed == 0` from the reader) reports exactly the
/// same store status as a cold one.
#[derive(Debug, Serialize, Deserialize)]
struct GeminiFileState {
    /// Required on load: older cache shapes lack it and are discarded.
    v: u8,
    /// Valid headers and messages with a known `type`; a legacy `.json` with a `messages` array.
    #[serde(default)]
    recognized: u64,
    /// Valid JSON of no known record shape.
    #[serde(default)]
    unknown: u64,
    /// Lines (or documents) that are not valid JSON.
    #[serde(default)]
    malformed: u64,
    #[serde(default)]
    overflow: bool,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    started_at: Option<f64>,
    #[serde(default)]
    updated_at: Option<f64>,
    #[serde(default)]
    models: Vec<String>,
    #[serde(default)]
    msgs: Vec<StoredMsg>,
    /// Lookup `id → position`, rebuilt on demand (not serialized).
    #[serde(skip)]
    index: Option<HashMap<String, usize>>,
}

impl GeminiFileState {
    fn fresh() -> Self {
        Self {
            v: STATE_VERSION,
            recognized: 0,
            unknown: 0,
            malformed: 0,
            overflow: false,
            session_id: None,
            kind: None,
            started_at: None,
            updated_at: None,
            models: Vec::new(),
            msgs: Vec::new(),
            index: None,
        }
    }

    fn intern(&mut self, model: &str) -> u32 {
        if let Some(i) = self.models.iter().position(|m| m == model) {
            return i as u32;
        }
        self.models.push(model.to_string());
        (self.models.len() - 1) as u32
    }

    fn index(&mut self) -> &mut HashMap<String, usize> {
        if self.index.is_none() {
            let mut map = HashMap::with_capacity(self.msgs.len());
            for (i, m) in self.msgs.iter().enumerate() {
                if let Some(id) = &m.id {
                    map.insert(id.clone(), i);
                }
            }
            self.index = Some(map);
        }
        self.index.get_or_insert_with(HashMap::new)
    }

    /// Insert a message; the same `id` again replaces the earlier record **in place** (upstream
    /// keeps messages in a JS `Map`, whose `set` on an existing key keeps the first position;
    /// the last record wins). Messages without `id` are appended (legacy documents).
    fn apply_message(&mut self, raw: RawMessage) {
        let kind = MsgKind::from_tag(raw.kind.as_deref());
        if kind.is_known() {
            self.recognized += 1;
        }
        let model = raw.model.filter(|m| !m.is_empty()).map(|m| self.intern(&m));
        let tokens = match raw.tokens {
            ObjSlot::Obj(t) => Some(StoredTokens {
                input: t.input,
                output: t.output,
                cached: t.cached,
                thoughts: t.thoughts,
                tool: t.tool,
                total: t.total,
            }),
            _ => None,
        };
        let id = raw.id.into_option();
        let msg = StoredMsg {
            id: id.clone(),
            ts: parse_raw_timestamp(raw.timestamp.as_ref()),
            kind,
            model,
            tokens,
        };
        if let Some(id) = &id {
            let existing = self.index().get(id).copied();
            if let Some(pos) = existing {
                self.msgs[pos] = msg;
                return;
            }
        }
        if self.msgs.len() >= MAX_MESSAGES {
            self.overflow = true;
            return;
        }
        let pos = self.msgs.len();
        self.msgs.push(msg);
        if let Some(id) = id {
            self.index().insert(id, pos);
        }
    }

    /// `$rewindTo`: removes the message and every later one in list order; an unknown id
    /// clears the history (upstream `processLine`).
    fn rewind(&mut self, id: &str) {
        match self.index().get(id).copied() {
            Some(pos) => self.msgs.truncate(pos),
            None => self.msgs.clear(),
        }
        self.index = None;
    }

    fn apply_patch(&mut self, patch: RawPatch) {
        if let Some(ids) = patch.remove_ids
            && !ids.is_empty()
        {
            let gone: HashSet<&str> = ids.iter().map(String::as_str).collect();
            self.msgs
                .retain(|m| m.id.as_deref().is_none_or(|id| !gone.contains(id)));
            self.index = None;
        }
        if let Some(order) = patch.order_ids {
            // Upstream: entries named in `orderIds` (and present) move behind the others, in
            // the given order; each id only once.
            let (taken, ordered_ids) = {
                let present: HashSet<&str> =
                    self.msgs.iter().filter_map(|m| m.id.as_deref()).collect();
                let mut taken: HashSet<String> = HashSet::new();
                let mut ordered_ids: Vec<String> = Vec::new();
                for id in order {
                    if present.contains(id.as_str()) && taken.insert(id.clone()) {
                        ordered_ids.push(id);
                    }
                }
                (taken, ordered_ids)
            };
            let mut by_id: HashMap<String, StoredMsg> = HashMap::new();
            let mut rest: Vec<StoredMsg> = Vec::with_capacity(self.msgs.len());
            for m in std::mem::take(&mut self.msgs) {
                match &m.id {
                    Some(id) if taken.contains(id) => {
                        by_id.insert(id.clone(), m);
                    }
                    _ => rest.push(m),
                }
            }
            for id in ordered_ids {
                if let Some(m) = by_id.remove(&id) {
                    rest.push(m);
                }
            }
            self.msgs = rest;
            self.index = None;
        }
    }

    fn apply_header_fields(
        &mut self,
        session_id: Option<String>,
        start: Option<&RawTimestamp>,
        updated: Option<&RawTimestamp>,
        kind: Option<String>,
    ) {
        if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
            self.session_id = Some(sid);
        }
        if let Some(t) = parse_raw_timestamp(start) {
            self.started_at = Some(t);
        }
        if let Some(t) = parse_raw_timestamp(updated) {
            self.updated_at = Some(t);
        }
        if let Some(k) = kind {
            self.kind = Some(k);
        }
    }

    fn apply_message_list(&mut self, list: Vec<RawMessage>, require_id: bool) {
        for m in list {
            if require_id && !matches!(m.id, StrSlot::Str(_)) {
                continue;
            }
            self.apply_message(m);
        }
    }

    /// One JSONL line, in the upstream order of `processLine`: `$rewindTo`, `$patch`,
    /// message, `$set`, header. Anything else is skipped silently; invalid JSON is counted.
    fn apply_line(&mut self, line: &[u8]) -> Result<(), ()> {
        if line.first() != Some(&b'{') {
            // Valid JSON that is not an object has no record shape; anything else is broken.
            return if serde_json::from_slice::<IgnoredAny>(line).is_ok() {
                self.unknown += 1;
                Ok(())
            } else {
                self.malformed += 1;
                Err(())
            };
        }
        let rec: RawRecord = match serde_json::from_slice(line) {
            Ok(r) => r,
            Err(e) => {
                if e.classify() == serde_json::error::Category::Data {
                    self.unknown += 1;
                    return Ok(());
                }
                self.malformed += 1;
                return Err(());
            }
        };
        let RawRecord {
            rewind_to,
            patch,
            set,
            id,
            timestamp,
            msg_type,
            model,
            tokens,
            session_id,
            project_hash,
            start_time,
            last_updated,
            kind,
            messages,
        } = rec;
        if let StrSlot::Str(target) = rewind_to {
            self.rewind(&target);
            return Ok(());
        }
        let patch_present = !matches!(patch, ObjSlot::Absent);
        if let ObjSlot::Obj(p) = patch {
            self.apply_patch(p);
            return Ok(());
        }
        if matches!(id, StrSlot::Str(_)) && !patch_present {
            self.apply_message(RawMessage {
                id,
                timestamp,
                kind: msg_type,
                model,
                tokens,
            });
            return Ok(());
        }
        if let ObjSlot::Obj(s) = set {
            // `$set.messages` is a stale full-history checkpoint: it replaces the list.
            if let MsgList::List(list) = s.messages {
                self.msgs.clear();
                self.index = None;
                self.apply_message_list(list, true);
            }
            self.apply_header_fields(
                s.session_id,
                s.start_time.as_ref(),
                s.last_updated.as_ref(),
                s.kind,
            );
            return Ok(());
        }
        if session_id.is_some() && project_hash.is_some() {
            self.recognized += 1;
            self.apply_header_fields(session_id, start_time.as_ref(), last_updated.as_ref(), kind);
            if let MsgList::List(list) = messages {
                self.apply_message_list(list, true);
            }
            return Ok(());
        }
        self.unknown += 1;
        Ok(())
    }

    /// A legacy `session-*.json` document: recognized iff it has a `messages` array.
    fn apply_legacy(&mut self, doc: RawLegacy) {
        match doc.messages {
            MsgList::List(list) => {
                self.recognized += 1;
                self.apply_header_fields(
                    doc.session_id,
                    doc.start_time.as_ref(),
                    doc.last_updated.as_ref(),
                    doc.kind,
                );
                self.apply_message_list(list, false);
            }
            _ => self.unknown += 1,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Counters from the deduplicated message list
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default)]
struct ModelAcc {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    reasoning: Option<u64>,
}

fn add_opt(slot: &mut Option<u64>, v: Option<u64>) {
    if let Some(v) = v {
        *slot = Some(slot.unwrap_or(0).saturating_add(v));
    }
}

#[derive(Debug, Default)]
struct Summary {
    session_id: Option<String>,
    kind: Option<String>,
    started_at: Option<f64>,
    updated_at: Option<f64>,
    model: Option<String>,
    message_count: u64,
    api_calls: u64,
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    reasoning: Option<u64>,
    context: Option<u64>,
    buckets: BTreeMap<i64, u64>,
    by_model: BTreeMap<String, ModelAcc>,
    /// Messages whose `cached` exceeded `input` (their cache counter is ignored).
    cache_inconsistent: u64,
}

/// Counter rules:
/// - `input_tokens = input + tool` (`input` includes `cached`; `tool` is a separate part
///   of `total = prompt + tool + thoughts + candidates`, so it belongs to the input),
/// - `output_tokens = output + thoughts` (thoughts are not part of `candidatesTokenCount`;
///   counted once here, `reasoning_tokens = thoughts` stays informational),
/// - `cache_read = cached`, `cache_write` is never reported (`None`),
/// - a `tokens` object without any non-zero field is "not reported" ([`StoredTokens::reported`]),
/// - `cached > input` or `cached` without `input` is not corrected: the cache counter of that
///   message is dropped (`common::checked_record_cache`) and one warning names the file.
fn summarize(st: &GeminiFileState) -> Summary {
    let mut s = Summary {
        session_id: st.session_id.clone().filter(|v| !v.is_empty()),
        kind: st.kind.clone(),
        started_at: st.started_at,
        updated_at: st.updated_at,
        message_count: st.msgs.len() as u64,
        ..Summary::default()
    };
    let mut model: Option<&str> = None;
    for m in &st.msgs {
        if let Some(t) = m.ts {
            s.updated_at = Some(s.updated_at.map_or(t, |u| u.max(t)));
            s.started_at = Some(s.started_at.map_or(t, |v| v.min(t)));
        }
        if let Some(name) = m.model.and_then(|i| st.models.get(i as usize)) {
            model = Some(name.as_str());
        }
        if m.kind == MsgKind::Gemini {
            s.api_calls += 1;
        }
        let Some(tok) = m.tokens.as_ref().filter(|t| t.reported()) else {
            continue;
        };
        // Per-record cache check before summing: `cached ⊂ input`,
        // so a cache without a covering input (smaller or missing) is dropped, never summed.
        let checked = checked_record_cache(tok.input, tok.cached, None);
        if checked.dropped {
            s.cache_inconsistent += 1;
        }
        let cached = checked.cache_read;
        let input = tok.input.map(|i| i.saturating_add(tok.tool.unwrap_or(0)));
        let output = tok
            .output
            .map(|o| o.saturating_add(tok.thoughts.unwrap_or(0)));
        add_opt(&mut s.input, input);
        add_opt(&mut s.output, output);
        add_opt(&mut s.cache_read, cached);
        if tok.thoughts.is_some_and(|t| t > 0) {
            add_opt(&mut s.reasoning, tok.thoughts);
        }
        if input.is_some() || output.is_some() {
            // The API's own `total` (prompt + tool + thoughts + candidates) is the turn size;
            // without it the sum of the parts.
            let parts = input.unwrap_or(0).saturating_add(output.unwrap_or(0));
            let turn = tok
                .total
                .filter(|t| *t > 0)
                .or((parts > 0).then_some(parts));
            s.context = turn;
            add_bucket(&mut s.buckets, m.ts.or(s.updated_at), turn.unwrap_or(0));
            let entry = s
                .by_model
                .entry(model.unwrap_or("unknown").to_string())
                .or_default();
            add_opt(&mut entry.input, input);
            add_opt(&mut entry.output, output);
            add_opt(&mut entry.cache_read, cached);
            if tok.thoughts.is_some_and(|t| t > 0) {
                add_opt(&mut entry.reasoning, tok.thoughts);
            }
        }
    }
    s.model = model.map(str::to_string);
    s
}

// ---------------------------------------------------------------------------------------------
// Stores and sessions
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Tally {
    recognized: u64,
    unknown: u64,
    unreadable: u64,
    rejected: u64,
    rejected_dirs: u64,
    first_rejection: Option<Rejection>,
}

/// One status per `tmp` location, decided before any session is built.
fn store_report(scan: &StoreScan, t: &Tally, home: &Path) -> StoreReport {
    let status = if scan.unlistable {
        StoreStatus::Unreadable {
            detail: "directory cannot be listed".to_string(),
        }
    } else if t.recognized > 0 {
        StoreStatus::Recognized {
            format: FORMAT.to_string(),
        }
    } else if t.unknown > 0 {
        StoreStatus::UnknownFormat {
            expected: EXPECTED.to_string(),
        }
    } else if t.unreadable > 0 {
        StoreStatus::Unreadable {
            detail: "session files cannot be read".to_string(),
        }
    } else if t.rejected > 0 || t.rejected_dirs > 0 {
        StoreStatus::Rejected {
            reason: t
                .first_rejection
                .map_or(
                    "symbolic link or reparse point below the agent location",
                    |r| r.reason(),
                )
                .to_string(),
        }
    } else {
        StoreStatus::RecognizedEmpty {
            format: FORMAT.to_string(),
        }
    };
    let report = StoreReport::new(
        &scan.candidate.path,
        home,
        scan.candidate.origin.clone(),
        status,
    );
    let refused = t.unknown + t.unreadable + t.rejected + t.rejected_dirs;
    if t.recognized > 0 && refused > 0 {
        report.with_note(format!(
            "{refused} file(s) or folder(s) not read or not recognized"
        ))
    } else {
        report
    }
}

struct Cand {
    sid: String,
    path: PathBuf,
    format: Format,
    nested_parent: Option<String>,
    summary: Box<Summary>,
}

impl Cand {
    fn is_subagent(&self) -> bool {
        self.nested_parent.is_some() || self.summary.kind.as_deref() == Some("subagent")
    }

    /// Priority per `sessionId` (greater wins): a valid JSONL beats a JSON (resuming a `.json`
    /// writes a full `.jsonl` copy next to it), then the newer `lastUpdated` (hash/slug
    /// copies), then the smaller path.
    fn priority(a: &Cand, b: &Cand) -> std::cmp::Ordering {
        let rank = |c: &Cand| u8::from(c.format == Format::Jsonl);
        let upd = |c: &Cand| c.summary.updated_at.unwrap_or(f64::NEG_INFINITY);
        rank(a)
            .cmp(&rank(b))
            .then_with(|| upd(a).total_cmp(&upd(b)))
            .then_with(|| b.path.cmp(&a.path))
    }
}

fn build_row(w: &Cand, parent: Option<String>, ctx: &CollectContext<'_>) -> Session {
    let st = &w.summary;
    let mut row = Session::new(
        prefixed_id(SOURCE, DEFAULT_PROFILE, &w.sid),
        SOURCE,
        DEFAULT_PROFILE,
        w.path.to_string_lossy(),
    );
    row.started_at = st.started_at;
    row.updated_at = st.updated_at.or_else(|| file_mtime_epoch(&w.path));
    row.channel = Some("cli".to_string());
    row.model = st.model.clone();
    if w.is_subagent() {
        row.relation = Some(Relation::Subagent);
        row.parent_id = parent;
    }
    if st.message_count > 0 {
        row.message_count = Some(st.message_count);
    }
    if st.api_calls > 0 {
        row.api_call_count = Some(st.api_calls);
    }
    row.input_tokens = st.input;
    row.output_tokens = st.output;
    row.cache_read_tokens = st.cache_read;
    // Honest accounting: Gemini CLI does not record cache write tokens -> leave as None!
    row.cache_write_tokens = None;
    row.reasoning_tokens = st.reasoning;
    if st.input.is_some() || st.output.is_some() {
        row.context_tokens = st.context;
        row.usage_buckets = bucket_list(&st.buckets);
        if !st.by_model.is_empty() {
            row.mixed_model = st.by_model.len() > 1;
            row.model_usage = Some(
                st.by_model
                    .iter()
                    .map(|(m, a)| ModelUsage {
                        model: m.clone(),
                        input_tokens: a.input,
                        output_tokens: a.output,
                        cache_read_tokens: a.cache_read,
                        cache_write_tokens: None,
                        reasoning_tokens: a.reasoning,
                        ..ModelUsage::default()
                    })
                    .collect(),
            );
        }
    }
    let (status, ev) = conservative_status(row.updated_at, ctx.now, false, false);
    row.status = status;
    row.evidence = ev;
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(state: &mut GeminiFileState, input: &[&str]) {
        for l in input {
            let _ = state.apply_line(l.as_bytes());
        }
    }

    fn ids(state: &GeminiFileState) -> Vec<String> {
        state
            .msgs
            .iter()
            .map(|m| m.id.clone().unwrap_or_default())
            .collect()
    }

    // SYNTHETIC records.
    const HEADER: &str = r#"{"sessionId":"s1","projectHash":"p","startTime":"2026-12-10T10:00:00Z","lastUpdated":"2026-12-10T10:00:00Z","kind":"main"}"#;

    fn msg(id: &str, kind: &str) -> String {
        format!(
            r#"{{"id":"{id}","timestamp":"2026-12-10T10:00:00Z","type":"{kind}","content":"x"}}"#
        )
    }

    #[test]
    fn replaced_message_keeps_its_first_position_and_last_record_wins() {
        let mut st = GeminiFileState::fresh();
        let a = msg("a", "user");
        let b = msg("b", "gemini");
        let b2 =
            r#"{"id":"b","type":"gemini","tokens":{"input":10,"output":2,"cached":0,"total":12}}"#;
        let c = msg("c", "user");
        feed(&mut st, &[HEADER, &a, &b, &c, b2]);
        assert_eq!(ids(&st), ["a", "b", "c"]);
        assert_eq!(st.msgs[1].tokens.as_ref().unwrap().input, Some(10));
        // Rewind to the replaced message removes it and everything after it in list order.
        feed(&mut st, &[r#"{"$rewindTo":"b"}"#]);
        assert_eq!(ids(&st), ["a"]);
    }

    #[test]
    fn rewind_to_unknown_id_clears_like_upstream() {
        let mut st = GeminiFileState::fresh();
        feed(&mut st, &[&msg("a", "user"), r#"{"$rewindTo":"zzz"}"#]);
        assert!(st.msgs.is_empty());
    }

    #[test]
    fn patch_removes_and_orders_but_ignores_content_and_updates() {
        let mut st = GeminiFileState::fresh();
        feed(
            &mut st,
            &[
                &msg("a", "user"),
                &msg("b", "gemini"),
                &msg("c", "gemini"),
                r#"{"$patch":{"id":"b","content":"CANARY","updates":[{"id":"c","content":"CANARY","tokens":{"input":999}}],"removeIds":["a",7,null],"orderIds":["c","b","c","nope"]}}"#,
            ],
        );
        assert_eq!(ids(&st), ["c", "b"]);
        assert!(st.msgs.iter().all(|m| m.tokens.is_none()));
        assert_eq!(st.malformed, 0);
    }

    #[test]
    fn set_messages_replaces_history_and_header_fields_update() {
        let mut st = GeminiFileState::fresh();
        feed(
            &mut st,
            &[
                HEADER,
                &msg("old", "user"),
                r#"{"$set":{"lastUpdated":"2026-12-11T10:00:00Z","summary":"CANARY","messages":[{"id":"n1","type":"user","content":"CANARY"},{"id":"n2","type":"gemini"},{"type":"gemini"}]}}"#,
            ],
        );
        assert_eq!(ids(&st), ["n1", "n2"]);
        assert_eq!(st.recognized, 4, "header + old + two checkpoint messages");
        assert!(st.updated_at.unwrap() > st.started_at.unwrap());
    }

    #[test]
    fn record_classification_follows_upstream_order() {
        let mut st = GeminiFileState::fresh();
        feed(
            &mut st,
            &[
                // `$patch` present but not an object: neither a patch nor a message.
                r#"{"id":"a","type":"user","$patch":null}"#,
                // Unknown type tag: kept for ordering, does not recognize the file.
                r#"{"id":"x","type":"mystery"}"#,
                r#"{"foo":1}"#,
                // Never read positionally as a struct.
                r#"["$rewindTo"]"#,
                "not json",
            ],
        );
        assert_eq!(ids(&st), ["x"]);
        assert_eq!(st.recognized, 0);
        assert_eq!(st.unknown, 3);
        assert_eq!(st.malformed, 1);
        assert!(matches!(
            Read::from_state(&st, Path::new("x")).outcome,
            Outcome::Unrecognized
        ));
    }

    #[test]
    fn tokens_follow_the_counter_rules() {
        let mut st = GeminiFileState::fresh();
        feed(
            &mut st,
            &[
                HEADER,
                r#"{"id":"1","timestamp":"2026-12-10T10:01:00Z","type":"gemini","model":"m1","thoughts":["CANARY"],"tokens":{"input":100,"output":20,"cached":40,"thoughts":7,"tool":3,"total":130}}"#,
                // All zero: not reported.
                r#"{"id":"2","timestamp":"2026-12-10T10:02:00Z","type":"gemini","model":"m1","tokens":{"input":0,"output":0,"cached":0,"thoughts":0,"tool":0,"total":0}}"#,
                // Single zeros next to real numbers stay numbers.
                r#"{"id":"3","timestamp":"2026-12-10T10:03:00Z","type":"gemini","model":"m1","tokens":{"input":10,"output":0,"cached":0,"total":10}}"#,
                // cached > input: cache dropped, warning counter.
                r#"{"id":"4","timestamp":"2026-12-10T10:04:00Z","type":"gemini","model":"m2","tokens":{"input":5,"output":1,"cached":9,"total":6}}"#,
                r#"{"id":"5","type":"gemini","tokens":null}"#,
            ],
        );
        let s = summarize(&st);
        assert_eq!(s.input, Some(103 + 10 + 5));
        assert_eq!(s.output, Some(27 + 1));
        assert_eq!(s.cache_read, Some(40));
        assert_eq!(s.reasoning, Some(7));
        assert_eq!(s.cache_inconsistent, 1);
        assert_eq!(s.api_calls, 5);
        assert_eq!(s.message_count, 5);
        assert_eq!(s.by_model.len(), 2);
    }

    #[test]
    fn all_zero_tokens_yield_no_counters() {
        let mut st = GeminiFileState::fresh();
        feed(
            &mut st,
            &[
                HEADER,
                r#"{"id":"1","type":"gemini","tokens":{"input":0,"output":0,"cached":0,"thoughts":0,"tool":0,"total":0}}"#,
            ],
        );
        let s = summarize(&st);
        assert_eq!(
            (s.input, s.output, s.cache_read, s.reasoning),
            (None, None, None, None)
        );
        assert!(s.buckets.is_empty());
    }

    #[test]
    fn old_cache_shape_is_rejected_by_the_required_version_field() {
        // Shape of the earlier `CachedGeminiSession`.
        let old = r#"{"session_id":"x","message_count":2,"api_calls":1,"input_tokens":6000}"#;
        assert!(serde_json::from_str::<GeminiFileState>(old).is_err());
        let fresh = serde_json::to_string(&GeminiFileState::fresh()).unwrap();
        assert!(serde_json::from_str::<GeminiFileState>(&fresh).is_ok());
    }

    #[test]
    fn sanitize_matches_upstream_rule() {
        assert_eq!(sanitize_filename_part("ab-C_9"), "ab-C_9");
        assert_eq!(sanitize_filename_part("a.b/c d"), "a_b_c_d");
    }
}
