//! File admission and registry tests. All fixtures are SYNTHETIC.
#![cfg_attr(not(unix), allow(unused_imports, dead_code))]

mod common;

use common::kit::{WalState, pin_mtimes, sessions_json, set_wal_state, sidecar};
use convoylens_adapters::MetadataCache;
use convoylens_adapters::admit::{
    EntryKind, MAX_EXPLICIT_LOG_BYTES, Rejection, admit_dir, admit_explicit_file, admit_file,
    list_dir, open_admitted_sqlite, open_sqlite_readonly, walk_files,
};
use convoylens_adapters::aider::AiderAdapter;
use convoylens_adapters::common::{Adapter, AdapterOutput, CollectContext, Presence, db_signature};
use convoylens_adapters::hermes::HermesAdapter;
use convoylens_adapters::locations::{
    CustomLocation, EnvValueIssue, HostOs, LocationCandidate, Origin, Role, ScanEnv,
    refused_user_candidate,
};
use convoylens_adapters::registry::AdapterRegistry;
use convoylens_core::paths::conflicts_with_monitored_roots;
use convoylens_core::sources::{LocationStatus, StoreStatus};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::tempdir;

/// Source files that may touch the file system directly: the admission module itself, the
/// ConvoyLens metadata cache (its own data directory) and process liveness (`/proc`).
///
/// Limit of this test: the rules are keyed on the **file name** (relative to `src/`). Code in
/// an allowlisted file can do anything, and a new module only falls under the rules because
/// the scan is recursive over every `*.rs` below `src/`. Review those three files by hand.
const ALLOWED_RAW_IO: [&str; 3] = ["admit.rs", "cache.rs", "liveness.rs"];

/// Searched in comment- and string-free source with all whitespace removed.
const FORBIDDEN_RAW_IO: [&str; 9] = [
    "File::open",
    "OpenOptions",
    "fs::read(",
    "fs::read_to_string",
    "read_dir(",
    "Connection::open",
    "WalkDir",
    "walkdir::",
    "File::create",
];

/// Items of `std::fs` that may not be imported by name (or renamed) outside the allowlist.
const FORBIDDEN_FS_IMPORTS: [&str; 5] =
    ["File", "read", "read_dir", "read_to_string", "OpenOptions"];

/// Only `locations.rs` may read the process environment or OS directories.
const FORBIDDEN_ENV: [&str; 3] = ["std::env::var", "env::var_os", "dirs::"];

fn collect_rs(dir: &Path, base: &Path, out: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_rs(&path, base, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, std::fs::read_to_string(&path).unwrap()));
        }
    }
}

/// Every `*.rs` file below `src/` (recursive), as (path relative to `src/`, text).
fn adapter_sources() -> Vec<(String, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = Vec::new();
    collect_rs(&src, &src, &mut out);
    out.sort();
    out
}

/// Rust source split into code (comments removed, string/char literal contents removed) and
/// the contents of every string literal. A small lexer: line and nested block comments,
/// (byte) strings with escapes, raw strings `r#"…"#`, char literals vs. lifetimes.
fn lex(src: &str) -> (String, Vec<String>) {
    let c: Vec<char> = src.chars().collect();
    let is_ident = |ch: char| ch.is_alphanumeric() || ch == '_';
    let mut code = String::with_capacity(src.len());
    let mut strings = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let next = c.get(i + 1).copied();
        if c[i] == '/' && next == Some('/') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if c[i] == '/' && next == Some('*') {
            let mut depth = 0usize;
            while i < c.len() {
                if c[i] == '/' && c.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if c[i] == '*' && c.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            code.push(' ');
        } else if c[i] == 'r'
            && matches!(next, Some('"') | Some('#'))
            && (i == 0
                || !is_ident(c[i - 1])
                || (c[i - 1] == 'b' && (i < 2 || !is_ident(c[i - 2]))))
        {
            let mut j = i + 1;
            let mut hashes = 0;
            while c.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            if c.get(j) != Some(&'"') {
                code.push(c[i]);
                i += 1;
                continue;
            }
            j += 1;
            let start = j;
            loop {
                if j >= c.len() {
                    break;
                }
                if c[j] == '"' && (1..=hashes).all(|k| c.get(j + k) == Some(&'#')) {
                    break;
                }
                j += 1;
            }
            strings.push(c[start..j.min(c.len())].iter().collect());
            code.push_str("\"\"");
            i = j + 1 + hashes;
        } else if c[i] == '"' {
            let mut j = i + 1;
            let mut s = String::new();
            while j < c.len() && c[j] != '"' {
                if c[j] == '\\' {
                    j += 1;
                }
                if let Some(ch) = c.get(j) {
                    s.push(*ch);
                }
                j += 1;
            }
            strings.push(s);
            code.push_str("\"\"");
            i = j + 1;
        } else if c[i] == '\'' {
            if next == Some('\\') {
                let mut j = i + 2;
                while j < c.len() && c[j] != '\'' {
                    j += 1;
                }
                code.push_str("' '");
                i = j + 1;
            } else if c.get(i + 2) == Some(&'\'') {
                code.push_str("' '");
                i += 3;
            } else {
                code.push('\'');
                i += 1;
            }
        } else {
            code.push(c[i]);
            i += 1;
        }
    }
    (code, strings)
}

fn compact(code: &str) -> String {
    code.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Every `use` declaration of `code` (comment- and string-free), whitespace collapsed.
fn use_declarations(code: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = code.chars().collect();
    let mut i = 0;
    while i + 3 < chars.len() {
        let at_word = (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_'))
            && chars[i..i + 3] == ['u', 's', 'e']
            && chars[i + 3].is_whitespace();
        if at_word {
            let end = chars[i..]
                .iter()
                .position(|c| *c == ';')
                .map_or(chars.len(), |p| i + p);
            let decl: String = chars[i..end].iter().collect();
            out.push(decl.split_whitespace().collect::<Vec<_>>().join(" "));
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// Flatten a `use` declaration (comment- and string-free, as returned by
/// [`use_declarations`]) into its leaves: (path segments, alias). Groups are expanded, e.g.
/// `use std::{fs::{self as f, File}, io}` → `[std,fs,self] as f`, `[std,fs,File]`, `[std,io]`.
fn use_leaves(decl: &str) -> Vec<(Vec<String>, Option<String>)> {
    let mut tokens: Vec<String> = Vec::new();
    let chars: Vec<char> = decl.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_alphanumeric() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            tokens.push(chars[start..i].iter().collect());
            continue;
        }
        if c == ':' && chars.get(i + 1) == Some(&':') {
            tokens.push("::".into());
            i += 2;
            continue;
        }
        if matches!(c, '{' | '}' | ',' | '*') {
            tokens.push(c.to_string());
        }
        i += 1;
    }
    // Drop visibility and the `use` keyword itself.
    let start = tokens.iter().position(|t| t == "use").map_or(0, |p| p + 1);
    let tokens = &tokens[start..];

    fn tree(
        t: &[String],
        pos: &mut usize,
        prefix: Vec<String>,
        out: &mut Vec<(Vec<String>, Option<String>)>,
    ) {
        let mut path = prefix;
        loop {
            match t.get(*pos).map(String::as_str) {
                Some("::") => *pos += 1,
                Some("{") => {
                    *pos += 1;
                    while let Some(tok) = t.get(*pos) {
                        match tok.as_str() {
                            "}" => {
                                *pos += 1;
                                break;
                            }
                            "," => *pos += 1,
                            _ => {
                                let before = *pos;
                                tree(t, pos, path.clone(), out);
                                if *pos == before {
                                    *pos += 1;
                                }
                            }
                        }
                    }
                    return;
                }
                Some("*") => {
                    *pos += 1;
                    path.push("*".into());
                    out.push((path, None));
                    return;
                }
                Some(tok) if tok != "}" && tok != "," => {
                    path.push(tok.to_string());
                    *pos += 1;
                    if t.get(*pos).map(String::as_str) == Some("::") {
                        *pos += 1;
                        continue;
                    }
                    let alias = if t.get(*pos).map(String::as_str) == Some("as") {
                        *pos += 2;
                        t.get(*pos - 1).cloned()
                    } else {
                        None
                    };
                    out.push((path, alias));
                    return;
                }
                _ => return,
            }
        }
    }
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < tokens.len() {
        let before = pos;
        tree(tokens, &mut pos, Vec::new(), &mut out);
        if pos == before {
            pos += 1;
        }
    }
    out
}

/// `true` if a `use` declaration imports something forbidden from an `fs` module: a forbidden
/// item (renamed or not), a glob, or **any alias** below or of `fs` — `use std::fs as f`,
/// `use std::{fs as f}`, `use std::fs::{self as f}`, `use std::fs::{Metadata as M, …}` (grouped
/// aliases and `self` renames are evasions of the name-based rules).
fn imports_forbidden_fs_item(decl: &str) -> bool {
    use_leaves(decl).into_iter().any(|(path, alias)| {
        let Some(fs_at) = path.iter().position(|s| s == "fs") else {
            return false;
        };
        let rest = &path[fs_at + 1..];
        alias.is_some()
            || rest
                .first()
                .is_some_and(|item| item == "*" || FORBIDDEN_FS_IMPORTS.contains(&item.as_str()))
    })
}

/// Structural violations of one adapter source file (`name` relative to `src/`).
fn structure_violations(name: &str, text: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let (code, _) = lex(text);
    let flat = compact(&code);
    if !ALLOWED_RAW_IO.contains(&name) {
        for pat in FORBIDDEN_RAW_IO {
            if flat.contains(pat) {
                violations.push(format!("{name}: {pat}"));
            }
        }
        for decl in use_declarations(&code) {
            if imports_forbidden_fs_item(&decl) {
                violations.push(format!("{name}: {decl}"));
            }
        }
    }
    if name != "locations.rs" {
        for pat in FORBIDDEN_ENV {
            if flat.contains(pat) {
                violations.push(format!("{name}: {pat}"));
            }
        }
    }
    violations
}

#[test]
fn structure_lexer_and_import_rules_catch_evasions() {
    // Positive controls for the structural test itself.
    let (code, strings) = lex("let a = \"File::open\"; // File::open\n/* WalkDir */ x");
    assert!(!code.contains("File::open") && !code.contains("WalkDir"));
    assert_eq!(strings, vec!["File::open".to_string()]);
    assert!(compact(&lex("File ::\n open(p)").0).contains("File::open"));
    for decl in [
        "use std::fs::{File, Metadata};",
        "use std::fs::read_dir as rd;",
        "use std::{fs::read, io};",
        "use std::fs as f;",
        "use std::fs::*;",
        "use std::{io, fs::OpenOptions};",
        // `self` renames and grouped aliases.
        "use std::fs::{self as f};",
        "use std::fs::{ self  as  f , Metadata };",
        "use std::{io, fs::{self as f, Metadata}};",
        "use std::{fs as f, io};",
        "use std::fs::{Metadata, File as F};",
        "use std::{io::{self, Read}, fs::{read as r}};",
        "use ::std::fs as f;",
        "pub(crate) use std::fs::{self as filesystem};",
        "use std::fs::{Metadata as M};",
        "use std::{fs::{*}};",
    ] {
        let found = use_declarations(&lex(decl).0);
        assert_eq!(found.len(), 1, "{decl}");
        assert!(imports_forbidden_fs_item(&found[0]), "{decl}");
    }
    for decl in [
        "use std::fs;",
        "use std::fs::Metadata;",
        "use std::io::Read;",
        "use std::fs::{self};",
        "use std::fs::{self, Metadata};",
        "use std::{fs::Metadata, io::Read as _};",
        "use std::io::{self as stdio, Read};",
    ] {
        let found = use_declarations(&lex(decl).0);
        assert!(!imports_forbidden_fs_item(&found[0]), "{decl}");
    }
    let (code, _) = lex("let s = r#\"a \"quoted\" File::open\"#; let c = '\"'; fn f<'a>() {}");
    assert!(!code.contains("File::open"), "{code}");

    // Negative self-test of the whole structural check: synthetic evasive sources in a
    // non-allowlisted file are reported; the same text in `admit.rs` is allowed.
    for evasive in [
        "use std::fs::{self as f};\nfn x(p: &Path) { let _ = f::read_to_string(p); }",
        "use std::{io, fs::{self as filesystem}};",
        "fn x() { let _ = std::fs::File :: open(\"a\"); }",
        "fn x() { let _ = std::env::var(\"HOME\"); }",
    ] {
        assert!(
            !structure_violations("evasive_synthetic.rs", evasive).is_empty(),
            "not caught: {evasive}"
        );
    }
    assert!(
        structure_violations("admit.rs", "use std::fs::{File, OpenOptions};").is_empty(),
        "allowlisted file"
    );
    assert!(structure_violations("ok_synthetic.rs", "use std::fs::Metadata;").is_empty());
}

#[test]
fn structure_no_file_access_outside_the_admission_module() {
    let sources = adapter_sources();
    assert!(
        sources.iter().any(|(name, _)| name == "registry.rs"),
        "positive control: sources found"
    );
    let violations: Vec<String> = sources
        .iter()
        .flat_map(|(name, text)| structure_violations(name, text))
        .collect();
    assert!(
        violations.is_empty(),
        "direct file system / environment access outside admit.rs / locations.rs:\n{}",
        violations.join("\n")
    );
}

/// `cursor.rs` may only query a closed allowlist of SQL statements: every SQL
/// string literal, whitespace-normalized, must equal one entry of [`CURSOR_SQL_ALLOWLIST`].
/// Content projections are `value` of the two composer index keys in `ItemTable` (exact key
/// match, size-guarded) and the allowlisted `composerHeaders` columns (size-guarded, limited).
/// `cursorDiskKV` (conversation bubbles, `bubbleId:*` key ranges) is never queried. Static
/// check, as the SQL authorizer only sees tables and columns, not key ranges.
const CURSOR_SQL_ALLOWLIST: [&str; 11] = [
    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'ItemTable'",
    "SELECT value FROM ItemTable WHERE key = 'composer.composerData'",
    // Cursor ≥ 3 (experimental): Gen 0 size check, Gen 3 table detection and schema,
    // Gen 2 index (size checked before reading), Gen 3 closed projections and oversize count.
    "SELECT octet_length(value) FROM ItemTable WHERE key = 'composer.composerData'",
    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'composerHeaders'",
    "PRAGMA table_info(composerHeaders)",
    "SELECT octet_length(value) FROM ItemTable WHERE key = 'composer.composerHeaders'",
    "SELECT value FROM ItemTable WHERE key = 'composer.composerHeaders' AND octet_length(value) <= ?1",
    "SELECT composerId, createdAt, lastUpdatedAt, isArchived, isSubagent, workspaceId, value FROM composerHeaders WHERE ifnull(octet_length(value), 0) <= ?1 ORDER BY lastUpdatedAt DESC, composerId LIMIT ?2",
    "SELECT composerId, NULL AS createdAt, lastUpdatedAt, NULL AS isArchived, NULL AS isSubagent, NULL AS workspaceId, value FROM composerHeaders WHERE ifnull(octet_length(value), 0) <= ?1 ORDER BY lastUpdatedAt DESC, composerId LIMIT ?2",
    "SELECT composerId, NULL AS createdAt, NULL AS lastUpdatedAt, NULL AS isArchived, NULL AS isSubagent, NULL AS workspaceId, value FROM composerHeaders WHERE ifnull(octet_length(value), 0) <= ?1 ORDER BY composerId LIMIT ?2",
    "SELECT count(*) FROM composerHeaders WHERE octet_length(value) > ?1",
];

fn normalize_sql(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn cursor_queries_only_allowlisted_item_table_keys() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("cursor.rs"),
    )
    .unwrap();
    let (code, strings) = lex(&text);
    let lower_code = code.to_ascii_lowercase();
    assert!(!lower_code.contains("cursordiskkv") && !lower_code.contains("bubbleid"));
    let sql: Vec<String> = strings
        .iter()
        .filter(|s| {
            let l = s.to_ascii_lowercase();
            [
                "select", "pragma", "from", "where", "insert", "update", "delete", "attach",
            ]
            .iter()
            .any(|k| {
                l.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .any(|w| w == *k)
            })
        })
        .map(|s| normalize_sql(s))
        .collect();
    assert!(
        sql.iter()
            .any(|s| s == "SELECT value FROM ItemTable WHERE key = 'composer.composerData'"),
        "positive control: the only ItemTable projection was found: {sql:?}"
    );
    for query in &sql {
        assert!(
            CURSOR_SQL_ALLOWLIST.contains(&query.as_str()),
            "SQL outside the closed allowlist: {query}"
        );
    }
    // Self-test of the comparison: a widened projection or key range is not allowlisted.
    for evasion in [
        "SELECT value FROM ItemTable WHERE key = 'composer.composerData' OR 1",
        "SELECT key, value FROM ItemTable WHERE key = 'composer.composerData'",
        "SELECT value FROM ItemTable WHERE key LIKE 'composer.%'",
        // The Gen-2 key and the global database's tables.
        "SELECT value FROM ItemTable WHERE key = 'composer.composerHeaders' OR 1",
        "SELECT value FROM ItemTable WHERE key LIKE 'cursorAuth/%'",
        "SELECT value FROM ItemTable WHERE key > 'composer.'",
        "SELECT value FROM ItemTable WHERE key = 'composer.composerHeaders'",
        "SELECT * FROM ItemTable",
        "SELECT * FROM composerHeaders",
        "SELECT composerId, value, subagentTypeName FROM composerHeaders",
    ] {
        assert!(!CURSOR_SQL_ALLOWLIST.contains(&normalize_sql(evasion).as_str()));
    }
    // Positive control: the Gen-3 projection and the guarded Gen-2 read were found.
    for expected in [
        "SELECT composerId, createdAt, lastUpdatedAt, isArchived, isSubagent, workspaceId, value FROM composerHeaders WHERE ifnull(octet_length(value), 0) <= ?1 ORDER BY lastUpdatedAt DESC, composerId LIMIT ?2",
        "SELECT value FROM ItemTable WHERE key = 'composer.composerHeaders' AND octet_length(value) <= ?1",
    ] {
        assert!(
            sql.iter().any(|s| s == expected),
            "positive control: {expected}"
        );
    }
    // No statement in cursor.rs uses `SELECT *`, `LIKE` or `OR`.
    for query in &sql {
        let lower = query.to_ascii_lowercase();
        assert!(!lower.contains("select *"), "{query}");
        assert!(!lower.contains(" like "), "{query}");
        assert!(!lower.contains(" or "), "{query}");
    }
}

#[test]
fn admission_rejects_denylisted_names_and_escapes() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("agent");
    std::fs::create_dir_all(root.join("secrets")).unwrap();
    std::fs::write(root.join("auth.json"), b"{}").unwrap();
    std::fs::write(root.join(".env"), b"X=1").unwrap();
    std::fs::write(root.join("secrets").join("data.json"), b"{}").unwrap();
    std::fs::write(root.join("session.jsonl"), b"{}\n").unwrap();
    std::fs::write(dir.path().join("outside.jsonl"), b"{}\n").unwrap();

    assert_eq!(
        admit_file(&root, &root.join("auth.json")).unwrap_err(),
        Rejection::Denylisted
    );
    assert_eq!(
        admit_file(&root, &root.join(".env")).unwrap_err(),
        Rejection::Denylisted
    );
    assert_eq!(
        admit_file(&root, &root.join("secrets").join("data.json")).unwrap_err(),
        Rejection::Denylisted
    );
    assert_eq!(
        admit_file(&root, &dir.path().join("outside.jsonl")).unwrap_err(),
        Rejection::OutsideRoot
    );
    assert_eq!(
        admit_file(&root, &root.join("..").join("outside.jsonl")).unwrap_err(),
        Rejection::OutsideRoot
    );
    assert_eq!(
        admit_file(&root, &root.join("missing.jsonl")).unwrap_err(),
        Rejection::Missing
    );
    assert_eq!(
        admit_file(&root, &root).unwrap_err(),
        Rejection::NotRegularFile
    );
    assert!(admit_file(&root, &root.join("session.jsonl")).is_ok());

    // Enumeration never yields denylisted files or directories.
    let listed: Vec<PathBuf> = list_dir(&root, &root)
        .unwrap()
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    assert_eq!(listed, vec![root.join("session.jsonl")]);
    assert_eq!(
        walk_files(&root, &root, None),
        vec![root.join("session.jsonl")]
    );
}

#[cfg(unix)]
#[test]
fn admission_refuses_links_below_the_root_but_allows_a_linked_root() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    let real_root = dir.path().join("real-agent");
    std::fs::create_dir_all(real_root.join("sessions")).unwrap();
    std::fs::write(real_root.join("sessions").join("a.jsonl"), b"{}\n").unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("leak.jsonl"), b"{}\n").unwrap();

    // Linked root: allowed.
    let linked_root = dir.path().join("linked-agent");
    symlink(&real_root, &linked_root).unwrap();
    assert!(admit_file(&linked_root, &linked_root.join("sessions").join("a.jsonl")).is_ok());
    assert!(admit_dir(&linked_root, &linked_root).is_ok());

    // Symlinked file and directory below the root: refused, never enumerated.
    symlink(
        outside.join("leak.jsonl"),
        real_root.join("sessions").join("link.jsonl"),
    )
    .unwrap();
    symlink(&outside, real_root.join("sessions").join("linked-dir")).unwrap();
    assert_eq!(
        admit_file(&real_root, &real_root.join("sessions").join("link.jsonl")).unwrap_err(),
        Rejection::SymlinkBelowRoot
    );
    assert_eq!(
        admit_file(
            &real_root,
            &real_root
                .join("sessions")
                .join("linked-dir")
                .join("leak.jsonl")
        )
        .unwrap_err(),
        Rejection::SymlinkBelowRoot
    );
    assert_eq!(
        admit_dir(&real_root, &real_root.join("sessions").join("linked-dir")).unwrap_err(),
        Rejection::SymlinkBelowRoot
    );
    assert_eq!(
        walk_files(&real_root, &real_root, None),
        vec![real_root.join("sessions").join("a.jsonl")]
    );
    let listed = list_dir(&real_root, &real_root.join("sessions")).unwrap();
    assert_eq!(
        listed,
        vec![(real_root.join("sessions").join("a.jsonl"), EntryKind::File)]
    );

    // A single-file location may not be a link itself.
    let single = dir.path().join("analytics.jsonl");
    symlink(outside.join("leak.jsonl"), &single).unwrap();
    assert_eq!(
        admit_file(&single, &single).unwrap_err(),
        Rejection::SymlinkBelowRoot
    );
}

#[cfg(unix)]
#[test]
fn admission_refuses_special_files() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fifo = root.join("pipe.jsonl");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo available on Unix test hosts");
    assert!(status.success());
    assert_eq!(
        admit_file(&root, &fifo).unwrap_err(),
        Rejection::NotRegularFile
    );
    assert!(walk_files(&root, &root, None).is_empty());
}

#[test]
fn explicit_files_need_matching_extension_header_and_no_link() {
    let dir = tempdir().unwrap();
    let not_db = dir.path().join("fake.db");
    std::fs::write(&not_db, b"definitely not sqlite").unwrap();
    assert_eq!(
        admit_explicit_file(&not_db, Role::SqliteFile).unwrap_err(),
        Rejection::BadHeader
    );
    let wrong_ext = dir.path().join("state.txt");
    std::fs::write(&wrong_ext, b"SQLite format 3\0").unwrap();
    assert_eq!(
        admit_explicit_file(&wrong_ext, Role::SqliteFile).unwrap_err(),
        Rejection::WrongExtension
    );
    let real_db = dir.path().join("real.sqlite");
    rusqlite::Connection::open(&real_db)
        .unwrap()
        .execute_batch("CREATE TABLE t(x);")
        .unwrap();
    assert!(admit_explicit_file(&real_db, Role::SqliteFile).is_ok());

    let log = dir.path().join("analytics.jsonl");
    std::fs::write(&log, b"{}\n").unwrap();
    assert!(admit_explicit_file(&log, Role::AnalyticsFile).is_ok());
    let denied = dir.path().join("auth.json");
    std::fs::write(&denied, b"{}").unwrap();
    assert_eq!(
        admit_explicit_file(&denied, Role::AnalyticsFile).unwrap_err(),
        Rejection::Denylisted
    );
    assert_eq!(
        admit_explicit_file(&log, Role::AgentRoot).unwrap_err(),
        Rejection::WrongExtension
    );
}

#[cfg(unix)]
#[test]
fn sqlite_open_refuses_linked_database_and_sidecars() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    let root = dir.path().join("agent");
    std::fs::create_dir_all(&root).unwrap();
    let outside = dir.path().join("outside.db");
    rusqlite::Connection::open(&outside)
        .unwrap()
        .execute_batch("CREATE TABLE t(x);")
        .unwrap();
    symlink(&outside, root.join("state.db")).unwrap();
    assert!(open_sqlite_readonly(&root, &root.join("state.db")).is_err());

    let db = root.join("real.db");
    std::fs::copy(&outside, &db).unwrap();
    assert!(open_sqlite_readonly(&root, &db).is_ok());
    symlink(dir.path().join("nowhere"), root.join("real.db-journal")).unwrap();
    assert!(open_sqlite_readonly(&root, &db).is_err());
}

/// An adapter that (wrongly) asks to watch the home and the file system root.
struct OverreachingSyntheticAdapter;

impl Adapter for OverreachingSyntheticAdapter {
    fn id(&self) -> &'static str {
        "overreaching-synthetic"
    }
    fn display_name(&self) -> &'static str {
        "Overreaching Synthetic"
    }
    fn accent_color(&self) -> &'static str {
        "#ffffff"
    }
    fn location_candidates(&self, env: &ScanEnv) -> Vec<LocationCandidate> {
        let mut out = vec![LocationCandidate::at_default(
            env.home().join(".synthetic"),
            Role::AgentRoot,
        )];
        out.extend(env.env_candidate("CODEX_HOME", Role::AgentRoot));
        out
    }
    fn watch_roots(&self, env: &ScanEnv) -> Vec<PathBuf> {
        let parent = env.home().parent().unwrap().to_path_buf();
        vec![
            env.home().to_path_buf(),
            parent,
            PathBuf::from("/"),
            env.home().join(".synthetic"),
            // Not inside one of this adapter's own locations: never watched.
            env.home().join(".claude"),
        ]
    }
    fn watch_dirs_non_recursive(&self, env: &ScanEnv) -> Vec<PathBuf> {
        vec![
            env.home().to_path_buf(),
            env.home().join(".synthetic").join("db"),
            // Outside every location of this adapter (sibling of its root): never watched.
            env.home().join(".synthetic-db"),
        ]
    }
    fn detect(&self, _env: &ScanEnv) -> Presence {
        Presence::Absent
    }
    fn collect(&self, _ctx: &CollectContext<'_>) -> AdapterOutput {
        AdapterOutput::default()
    }
}

#[test]
fn registry_never_watches_home_ancestors_or_root_and_protects_env_locations() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    // Watch targets must exist as admitted directories.
    for sub in [".synthetic/db", ".synthetic-db", ".claude"] {
        std::fs::create_dir_all(home.join(sub)).unwrap();
    }
    let external = dir.path().join("external-codex");
    let env = ScanEnv::isolated(&home).with_var("CODEX_HOME", external.as_os_str());

    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(OverreachingSyntheticAdapter));
    assert_eq!(registry.watch_roots(&env), vec![home.join(".synthetic")]);
    assert_eq!(
        registry.watch_dirs_non_recursive(&env),
        vec![home.join(".synthetic").join("db")]
    );

    let mut registry = AdapterRegistry::all();
    registry.register(Box::new(OverreachingSyntheticAdapter));

    let protected = registry.protected_roots(&env);
    assert!(
        protected.contains(&external),
        "env location must be protected"
    );
    assert!(protected.contains(&home.join(".synthetic")));
    assert!(protected.contains(&home.join(".claude")));

    let candidates = registry.location_candidates(&env);
    assert!(
        candidates
            .iter()
            .any(|(id, c)| *id == "overreaching-synthetic"
                && c.origin == Origin::env("CODEX_HOME")
                && c.path == external)
    );
}

#[test]
fn ignored_environment_values_become_name_only_warnings() {
    let dir = tempdir().unwrap();
    let env = ScanEnv::isolated(dir.path()).with_var("GROK_HOME", "relative/CANARY_ENV_VALUE");
    let snap = AdapterRegistry::all().collect_snapshot_with_env(&env, Some(1.0), None);
    assert!(
        snap.warnings
            .iter()
            .any(|w| w == "Environment variable GROK_HOME ignored: not an absolute path"),
        "{:?}",
        snap.warnings
    );
    assert!(!snap.warnings.iter().any(|w| w.contains("CANARY_ENV_VALUE")));
}

#[test]
fn every_adapter_reports_location_candidates_under_the_scanned_home() {
    let home = Path::new("/synthetic/home");
    let host = ScanEnv::isolated(home);
    // The host environment plus every simulated OS: candidates bound to
    // `env.os()` stay below the scanned home on every platform.
    let envs = [
        host.clone(),
        host.clone().with_os(HostOs::Linux),
        host.clone().with_os(HostOs::Macos),
        host.with_os(HostOs::Windows),
    ];
    let registry = AdapterRegistry::all();
    for env in &envs {
        for adapter in registry.adapters() {
            let candidates = adapter.location_candidates(env);
            assert!(!candidates.is_empty(), "{} has no candidates", adapter.id());
            for c in candidates {
                assert!(
                    c.path.starts_with(home),
                    "{}: {}",
                    adapter.id(),
                    c.path.display()
                );
                if env.os() == HostOs::Linux {
                    assert_eq!(c.origin, Origin::Default, "{}", adapter.id());
                } else {
                    // macOS/Windows: platform directories (`%LOCALAPPDATA%`, `%APPDATA%`,
                    // `~/Library/Application Support`) are `PlatformDefault`.
                    assert!(
                        matches!(c.origin, Origin::Default | Origin::PlatformDefault),
                        "{:?} {}: {:?}",
                        env.os(),
                        adapter.id(),
                        c.origin
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// All fixtures in this section are SYNTHETIC.
// ---------------------------------------------------------------------------------------------

const NOW: f64 = 1_796_918_400.0;

/// Run `f` on a helper thread and fail if it does not finish in time (an `open()` that blocks
/// on a FIFO would otherwise hang the test).
fn within<T: Send + 'static>(secs: u64, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(secs))
        .expect("operation blocked instead of failing fast")
}

fn sqlite_with_value(path: &Path, value: &str, wal: bool) {
    let conn = rusqlite::Connection::open(path).unwrap();
    if wal {
        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }
    conn.execute_batch("CREATE TABLE t (v TEXT);").unwrap();
    conn.execute("INSERT INTO t (v) VALUES (?1)", [value])
        .unwrap();
}

fn read_value(conn: &rusqlite::Connection) -> String {
    conn.query_row("SELECT v FROM t", [], |r| r.get(0)).unwrap()
}

/// After admission the file is replaced by a FIFO or a symlink; `open()` neither blocks
/// nor succeeds.
#[cfg(unix)]
#[test]
fn admitted_file_swapped_for_fifo_or_symlink_is_refused_at_open() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    let root = dir.path().join("agent");
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("s.jsonl");
    std::fs::write(&path, b"{}\n").unwrap();
    let admitted = admit_file(&root, &path).unwrap();
    assert!(admitted.open().is_ok(), "positive control");

    std::fs::remove_file(&path).unwrap();
    let status = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .expect("mkfifo available on Unix test hosts");
    assert!(status.success());
    let swapped = admitted.clone();
    let result = within(10, move || swapped.open().map(|_| ()).map_err(|e| e.kind()));
    assert!(result.is_err(), "FIFO must be refused");

    std::fs::remove_file(&path).unwrap();
    let outside = dir.path().join("outside.jsonl");
    std::fs::write(&outside, b"{}\n").unwrap();
    symlink(&outside, &path).unwrap();
    assert!(admitted.open().is_err(), "symlink must be refused");
}

/// A database header that cannot be read through the admitted handle refuses the open
/// (formerly it meant "not WAL" and SQLite then opened the path, following a swapped link).
#[cfg(unix)]
#[test]
fn unreadable_header_refuses_the_sqlite_open() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempdir().unwrap();
    let root = dir.path().join("agent");
    std::fs::create_dir_all(&root).unwrap();
    let db = root.join("state.db");
    sqlite_with_value(&db, "admitted", false);
    let other = dir.path().join("other.db");
    sqlite_with_value(&other, "foreign", false);

    let admitted = admit_file(&root, &db).unwrap();
    assert_eq!(
        read_value(&open_admitted_sqlite(&admitted).unwrap()),
        "admitted"
    );

    // Swap the admitted database for a link to another valid database.
    std::fs::remove_file(&db).unwrap();
    symlink(&other, &db).unwrap();
    let err = open_admitted_sqlite(&admitted).unwrap_err();
    assert!(err.to_string().contains("header cannot be read"), "{err}");

    // A regular database whose header cannot be read (no read permission).
    let locked = root.join("locked.db");
    sqlite_with_value(&locked, "locked", false);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&locked).is_err() {
        // (Skipped when the test runs with privileges that ignore file modes.)
        assert!(open_sqlite_readonly(&root, &locked).is_err());
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// The immutable URI must address exactly the admitted file. On Unix `\` is an ordinary
/// file-name byte: `a\b.db` and `a/b.db` are different files.
#[cfg(unix)]
#[test]
fn immutable_open_reads_the_selected_file_with_backslash_names() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("agent");
    std::fs::create_dir_all(root.join("a")).unwrap();
    let backslash = root.join("a\\b.db");
    let nested = root.join("a").join("b.db");
    sqlite_with_value(&backslash, "backslash-name", true);
    sqlite_with_value(&nested, "nested-file", true);
    for (path, expected) in [(&backslash, "backslash-name"), (&nested, "nested-file")] {
        // Checkpointed WAL databases without sidecars take the immutable URI path.
        let header = std::fs::read(path).unwrap();
        assert_eq!((header[18], header[19]), (2, 2));
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = path.as_os_str().to_os_string();
            sidecar.push(suffix);
            assert!(!Path::new(&sidecar).exists());
        }
        let conn = open_sqlite_readonly(&root, path).unwrap();
        assert_eq!(read_value(&conn), expected, "{}", path.display());
    }
}

/// Explicit file locations are refused when any directory of the absolute path is on the
/// directory denylist, or the file name is denylisted.
#[test]
fn explicit_files_in_denylisted_directories_are_refused() {
    let dir = tempdir().unwrap();
    for sub in ["secrets", ".ssh", "Credentials"] {
        let file = dir.path().join(sub).join("nested").join("analytics.jsonl");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"{}\n").unwrap();
        assert_eq!(
            admit_explicit_file(&file, Role::AnalyticsFile).unwrap_err(),
            Rejection::Denylisted,
            "{sub}"
        );
    }
    let env_named = dir.path().join(".env.analytics.jsonl");
    std::fs::write(&env_named, b"{}\n").unwrap();
    assert_eq!(
        admit_explicit_file(&env_named, Role::AnalyticsFile).unwrap_err(),
        Rejection::Denylisted
    );
    let ok = dir.path().join("logs").join("analytics.jsonl");
    std::fs::create_dir_all(ok.parent().unwrap()).unwrap();
    std::fs::write(&ok, b"{}\n").unwrap();
    assert!(
        admit_explicit_file(&ok, Role::AnalyticsFile).is_ok(),
        "positive control"
    );
}

/// A symlinked subdirectory inside a location is never watched, even though the adapter
/// proposes it (it probes with link-following `is_dir()`). A linked location root itself stays
/// watchable (root policy).
#[cfg(unix)]
#[test]
fn linked_subdirectory_of_a_location_is_never_watched() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join(".claude").join("sessions")).unwrap();
    let outside = dir.path().join("outside-projects");
    std::fs::create_dir_all(&outside).unwrap();
    symlink(&outside, home.join(".claude").join("projects")).unwrap();
    // Linked root: `~/.codex` -> elsewhere (allowed), with a real `sessions` below it.
    let codex_target = dir.path().join("codex-elsewhere");
    std::fs::create_dir_all(codex_target.join("sessions")).unwrap();
    symlink(&codex_target, home.join(".codex")).unwrap();

    let roots = AdapterRegistry::all().watch_roots(&ScanEnv::isolated(&home));
    assert!(
        roots.contains(&home.join(".claude").join("sessions")),
        "{roots:?}"
    );
    assert!(
        !roots.contains(&home.join(".claude").join("projects")),
        "{roots:?}"
    );
    assert!(
        roots.contains(&home.join(".codex").join("sessions")),
        "{roots:?}"
    );
}

/// Reports user-supplied UNC locations only: one from a variable (`Env`) and one custom
/// location. No home-derived UNC candidate: a `Default` UNC location would be probed like a
/// local path and could contact a share on a Windows host (no test touches a
/// network path); the `Default` case is covered by the pure check below.
struct UncSyntheticAdapter;

impl Adapter for UncSyntheticAdapter {
    fn id(&self) -> &'static str {
        "unc-synthetic"
    }
    fn display_name(&self) -> &'static str {
        "UNC Synthetic"
    }
    fn accent_color(&self) -> &'static str {
        "#ffffff"
    }
    fn location_candidates(&self, _env: &ScanEnv) -> Vec<LocationCandidate> {
        vec![
            LocationCandidate::new(
                PathBuf::from(r"\\srv-synthetic.invalid\share\codex"),
                Origin::env("CODEX_HOME"),
                Role::AgentRoot,
            ),
            LocationCandidate::new(
                PathBuf::from(r"\\srv-synthetic.invalid\share\custom"),
                Origin::Custom,
                Role::AgentRoot,
            ),
        ]
    }
    fn watch_roots(&self, _env: &ScanEnv) -> Vec<PathBuf> {
        vec![PathBuf::from(r"\\srv-synthetic.invalid\share\codex")]
    }
    fn detect(&self, _env: &ScanEnv) -> Presence {
        Presence::Absent
    }
    fn collect(&self, _ctx: &CollectContext<'_>) -> AdapterOutput {
        AdapterOutput::default()
    }
}

/// UNC paths are refused only for `Env`/`Custom` origins, by a pure
/// function, before deduplication, `compare_forms`, `PathRef::new` or any existence probe.
/// Home-derived locations keep today's behaviour (checked purely, never probed here).
#[test]
fn unc_locations_are_refused_only_from_variables_and_custom_locations() {
    let os = HostOs::Windows;
    let unc = PathBuf::from(r"\\srv-synthetic.invalid\share\x");
    let candidate = |origin: Origin| LocationCandidate::new(unc.clone(), origin, Role::AgentRoot);
    // Pure classification (no file system access at all).
    assert_eq!(
        refused_user_candidate(&candidate(Origin::Default), os),
        None
    );
    assert_eq!(
        refused_user_candidate(&candidate(Origin::PlatformDefault), os),
        None
    );
    for origin in [Origin::env("CODEX_HOME"), Origin::Custom] {
        assert_eq!(
            refused_user_candidate(&candidate(origin), os),
            Some(EnvValueIssue::NetworkPath)
        );
    }

    // Through the registry: both user-supplied UNC locations are reported as rejected (they
    // are partitioned off before any file system access), and never become watch targets or
    // external roots.
    let dir = tempdir().unwrap();
    let env = ScanEnv::isolated(dir.path()).with_os(os);
    let reports = AdapterRegistry::location_reports(&UncSyntheticAdapter, &env);
    assert_eq!(reports.len(), 2, "{reports:?}");
    for report in &reports {
        assert_eq!(
            report.status,
            LocationStatus::Rejected {
                reason: "network paths are not scanned".into()
            },
            "{report:?}"
        );
    }
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(UncSyntheticAdapter));
    assert!(registry.location_candidates(&env).is_empty());
    assert!(registry.watch_roots(&env).is_empty());
    assert!(registry.external_roots(&env).is_empty());
}

/// Custom locations must be absolute, local and normalized; otherwise they are dropped
/// before any file system access and named (adapter id only) in a warning — never silently.
#[test]
fn invalid_custom_locations_become_adapter_only_warnings() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let custom = |adapter: &str, path: PathBuf| CustomLocation {
        adapter_id: adapter.into(),
        path,
        role: Role::AgentRoot,
    };
    for (os, raw, issue) in [
        (
            HostOs::Windows,
            r"\\srv-synthetic.invalid\share\CANARY_CUSTOM_VALUE",
            EnvValueIssue::NetworkPath,
        ),
        (
            HostOs::Windows,
            r"C:\x\CANARY_CUSTOM_VALUE\..\y",
            EnvValueIssue::NotNormalized,
        ),
        (
            HostOs::Linux,
            "/x/./CANARY_CUSTOM_VALUE",
            EnvValueIssue::NotNormalized,
        ),
        (
            HostOs::Linux,
            "relative/CANARY_CUSTOM_VALUE",
            EnvValueIssue::NotAbsolute,
        ),
    ] {
        let env = ScanEnv::isolated(&home)
            .with_os(os)
            .with_custom(custom("custom-synthetic", PathBuf::from(raw)));
        assert!(
            env.custom_candidates("custom-synthetic").is_empty(),
            "{raw}"
        );
        assert_eq!(
            env.ignored_custom(),
            vec![("custom-synthetic", issue)],
            "{raw}"
        );
    }
    // End to end (local path conventions of the host, no network value): the warning names the
    // adapter id only, never the value.
    let env = ScanEnv::isolated(&home).with_custom(custom(
        "custom-synthetic",
        home.join("CANARY_CUSTOM_VALUE").join("..").join("x"),
    ));
    let snap = AdapterRegistry::empty().collect_snapshot_with_env(&env, Some(NOW), None);
    assert_eq!(
        snap.warnings,
        vec![
            "Custom location for custom-synthetic ignored: not a normalized path (contains . or ..)"
                .to_string()
        ]
    );
    // Positive control: a valid custom location is kept and not warned about.
    let ok = ScanEnv::isolated(&home).with_custom(custom("custom-synthetic", home.join("ok")));
    assert_eq!(ok.custom_candidates("custom-synthetic").len(), 1);
    assert!(ok.ignored_custom().is_empty());
}

/// A single-file location outside the home whose parent directory is proposed as watch target.
struct FileLocationAdapter {
    file: PathBuf,
}

impl Adapter for FileLocationAdapter {
    fn id(&self) -> &'static str {
        "file-location-synthetic"
    }
    fn display_name(&self) -> &'static str {
        "File Location Synthetic"
    }
    fn accent_color(&self) -> &'static str {
        "#ffffff"
    }
    fn location_candidates(&self, _env: &ScanEnv) -> Vec<LocationCandidate> {
        vec![LocationCandidate::new(
            self.file.clone(),
            Origin::Custom,
            Role::AnalyticsFile,
        )]
    }
    fn watch_roots(&self, _env: &ScanEnv) -> Vec<PathBuf> {
        vec![self.file.parent().unwrap().to_path_buf()]
    }
    fn watch_dirs_non_recursive(&self, _env: &ScanEnv) -> Vec<PathBuf> {
        vec![self.file.parent().unwrap().to_path_buf()]
    }
    fn detect(&self, _env: &ScanEnv) -> Presence {
        Presence::Absent
    }
    fn collect(&self, _ctx: &CollectContext<'_>) -> AdapterOutput {
        AdapterOutput::default()
    }
}

/// A single-file location protects only the file, never its parent directory; the parent
/// may only be watched non-recursively.
#[test]
fn single_file_location_does_not_protect_its_parent() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let logs = dir.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let file = logs.join("analytics.jsonl");
    std::fs::write(&file, b"{}\n").unwrap();
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(FileLocationAdapter { file: file.clone() }));
    let env = ScanEnv::isolated(&home);

    let protected = registry.protected_roots(&env);
    assert!(protected.contains(&file));
    assert!(!protected.contains(&logs), "{protected:?}");
    assert!(!conflicts_with_monitored_roots(
        &logs.join("convoylens"),
        &protected
    ));
    assert!(conflicts_with_monitored_roots(&file, &protected));
    assert!(
        conflicts_with_monitored_roots(&logs, &protected),
        "ancestor of the file"
    );

    assert_eq!(registry.watch_dirs_non_recursive(&env), vec![logs.clone()]);
    assert!(registry.watch_roots(&env).is_empty(), "never recursively");
}

fn aider_line(session: &str) -> String {
    format!(
        "{}\n",
        serde_json::json!({
            "event": "message_send",
            "time": NOW - 300.0,
            "session_id": session,
            "properties": {"model": "synthetic-model", "prompt_tokens": 10, "completion_tokens": 5}
        })
    )
}

/// An Aider analytics log rejected by explicit-file admission (here: sparse file above the
/// size limit) is reported as a `Rejected` store and is neither parsed nor cached.
#[test]
fn oversized_aider_analytics_log_is_rejected_unparsed_and_uncached() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let big = home.join(".aider").join("analytics.jsonl");
    let small = home.join(".config").join("aider").join("analytics.jsonl");
    for (path, session) in [(&big, "big-1"), (&small, "small-1")] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, aider_line(session)).unwrap();
    }
    std::fs::OpenOptions::new()
        .write(true)
        .open(&big)
        .unwrap()
        .set_len(MAX_EXPLICIT_LOG_BYTES + 1)
        .unwrap();

    let cache = MetadataCache::open(Some(&dir.path().join("cache.db")));
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(AiderAdapter));
    let snap = registry.collect_snapshot(&home, Some(NOW), Some(&cache));

    let ids: Vec<&str> = snap.sessions.iter().map(|s| s.id.as_str()).collect();
    assert!(
        ids.contains(&"aider:default:small-1"),
        "positive control: {ids:?}"
    );
    assert!(
        !ids.contains(&"aider:default:big-1"),
        "rejected file was parsed"
    );
    let stores = &snap.adapters[0].stores;
    // The refused log is `Rejected`, the log that was read is `Recognized`.
    assert_eq!(
        stores.iter().map(|s| s.status.clone()).collect::<Vec<_>>(),
        vec![
            StoreStatus::Rejected {
                reason: "file exceeds the size limit".into()
            },
            StoreStatus::Recognized {
                format: "Aider analytics log (JSONL)".into()
            },
        ],
        "{stores:?}"
    );
    assert!(snap.adapters[0].detected, "sessions were read");
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("Aider analytics log not read (file exceeds the size limit)")),
        "{:?}",
        snap.warnings
    );
    let key = |p: &Path| p.to_string_lossy().into_owned();
    assert!(
        cache
            .get::<serde_json::Value>("aider", &key(&big))
            .is_none()
    );
    assert!(
        cache
            .get::<serde_json::Value>("aider", &key(&small))
            .is_some()
    );
}

/// A warm scan after a sidecar (`-journal`) was replaced by a symlink must not be served
/// from the in-process SQLite cache.
#[cfg(unix)]
#[test]
fn warm_scan_after_journal_symlink_never_serves_the_cache() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    common::core_set::create_synthetic_core_set_home(&home, 1_750_000_000.0);
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(HermesAdapter));
    let db = home.join(".hermes").join("state.db");
    let from_db = |snap: &convoylens_core::model::CollectionSnapshot| {
        snap.sessions
            .iter()
            .filter(|s| Path::new(&s.path) == db)
            .count()
    };

    let cold = registry.collect_snapshot(&home, Some(1_750_000_000.0), None);
    assert!(from_db(&cold) > 0, "positive control: database read");
    let warm = registry.collect_snapshot(&home, Some(1_750_000_000.0), None);
    assert_eq!(
        from_db(&warm),
        from_db(&cold),
        "positive control: cache hit"
    );

    let journal = home.join(".hermes").join("state.db-journal");
    std::os::unix::fs::symlink(dir.path().join("nowhere"), &journal).unwrap();
    let swapped = registry.collect_snapshot(&home, Some(1_750_000_000.0), None);
    assert_eq!(from_db(&swapped), 0, "cache served a rejected database");
    assert!(
        swapped
            .warnings
            .iter()
            .any(|w| w.contains("SQLite sidecar")),
        "{:?}",
        swapped.warnings
    );

    std::fs::remove_file(&journal).unwrap();
    let healed = registry.collect_snapshot(&home, Some(1_750_000_000.0), None);
    assert_eq!(from_db(&healed), from_db(&cold));
}

// ---------------------------------------------------------------------------------------------
// All fixtures in this section are SYNTHETIC.
// ---------------------------------------------------------------------------------------------

/// Deletes one Hermes session so the WAL part changes the adapter output.
const HERMES_WAL_MUTATION: &str =
    "DELETE FROM sessions WHERE rowid = (SELECT MIN(rowid) FROM sessions)";

fn hermes_only() -> AdapterRegistry {
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(HermesAdapter));
    registry
}

/// A synthetic core-set home whose Hermes database is in `state` (mtimes pinned).
fn hermes_wal_home(base: &Path, name: &str, state: WalState) -> PathBuf {
    let home = base.join(name);
    common::core_set::create_synthetic_core_set_home(&home, NOW);
    set_wal_state(
        &home.join(".hermes").join("state.db"),
        state,
        HERMES_WAL_MUTATION,
    );
    pin_mtimes(&home, NOW);
    home
}

fn sessions_from(snap: &convoylens_core::model::CollectionSnapshot, db: &Path) -> usize {
    snap.sessions
        .iter()
        .filter(|s| Path::new(&s.path) == db)
        .count()
}

/// The cache signature covers `-shm` presence and `-journal` presence/size. A warm scan
/// after `-shm` vanished (active WAL) or a non-empty `-journal` appeared is not a cache hit:
/// it equals a cold scan of an identical home (other path, so no cache entry) — a refusal.
#[test]
fn warm_scan_after_shm_vanishes_or_journal_appears_is_not_served_from_cache() {
    let dir = tempdir().unwrap();
    let registry = hermes_only();
    let scan = |home: &Path| registry.collect_snapshot(home, Some(NOW), None);
    for (case, state, change, refusal) in [
        (
            "journal-appears",
            WalState::NoSidecars,
            "-journal",
            "with a rollback journal",
        ),
        ("shm-gone", WalState::ActiveWal, "-shm", "no -shm index"),
    ] {
        let apply = |home: &Path| {
            let db = home.join(".hermes").join("state.db");
            if change == "-shm" {
                std::fs::remove_file(sidecar(&db, "-shm")).unwrap();
            } else {
                std::fs::write(sidecar(&db, "-journal"), b"synthetic journal bytes").unwrap();
            }
        };
        let home = hermes_wal_home(dir.path(), case, state);
        let db = home.join(".hermes").join("state.db");
        let cold = scan(&home);
        assert!(sessions_from(&cold, &db) > 0, "{case}: positive control");
        let warm = scan(&home);
        assert_eq!(
            sessions_json(&warm, &home),
            sessions_json(&cold, &home),
            "{case}: positive control (warm = cold)"
        );

        apply(&home);
        let after = scan(&home);
        let twin = hermes_wal_home(dir.path(), &format!("{case}-twin"), state);
        apply(&twin);
        let twin_cold = scan(&twin);

        assert!(
            twin_cold.warnings.iter().any(|w| w.contains(refusal)),
            "{case}: a cold scan refuses: {:?}",
            twin_cold.warnings
        );
        assert_eq!(sessions_from(&after, &db), 0, "{case}: cache was served");
        assert_eq!(
            sessions_json(&after, &home),
            sessions_json(&twin_cold, &twin),
            "{case}: warm result differs from a cold scan"
        );
        assert_eq!(after.warnings, twin_cold.warnings, "{case}");
    }
}

/// SQLite opens `-shm` for writing even for a read-only database. A `-shm` that is a hard
/// link to a file outside the store is refused — on the open path and on the cache path
/// (`db_signature`) — and the foreign file stays byte-identical. Hard-linked databases and
/// `-wal` files are refused as well.
#[cfg(unix)]
#[test]
fn hard_linked_sqlite_files_are_refused_and_foreign_files_stay_untouched() {
    let dir = tempdir().unwrap();
    let registry = hermes_only();
    let scan = |home: &Path| registry.collect_snapshot(home, Some(NOW), None);
    let home = hermes_wal_home(dir.path(), "home", WalState::ActiveWal);
    let root = home.join(".hermes");
    let db = root.join("state.db");
    let shm = sidecar(&db, "-shm");
    let cold = scan(&home);
    assert!(
        sessions_from(&cold, &db) > 0,
        "positive control: store read"
    );
    assert_eq!(
        sessions_from(&scan(&home), &db),
        sessions_from(&cold, &db),
        "positive control: warm scan (cache hit)"
    );

    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let control = outside.join("control.bin");
    // A foreign file with arbitrary content: through the link SQLite would treat it as a stale
    // wal-index and rebuild (overwrite) it.
    let original_shm = std::fs::read(&shm).unwrap();
    let foreign: Vec<u8> = b"SYNTHETIC-FOREIGN-CONTROL-FILE\n"
        .iter()
        .copied()
        .cycle()
        .take(original_shm.len())
        .collect();
    std::fs::write(&control, &foreign).unwrap();
    std::fs::remove_file(&shm).unwrap();
    std::fs::hard_link(&control, &shm).unwrap();
    let before = std::fs::read(&control).unwrap();

    assert_eq!(db_signature(&root, &db).unwrap_err(), Rejection::HardLinked);
    let err = open_sqlite_readonly(&root, &db).unwrap_err();
    assert!(err.to_string().contains("hard link"), "{err}");
    let linked = scan(&home);
    assert_eq!(
        sessions_from(&linked, &db),
        0,
        "cache served a refused store"
    );
    assert!(
        linked.warnings.iter().any(|w| w.contains("hard link")),
        "{:?}",
        linked.warnings
    );
    assert_eq!(
        std::fs::read(&control).unwrap(),
        before,
        "foreign file was written"
    );

    // Healed: a regular `-shm` again (positive control for the refusal above).
    std::fs::remove_file(&shm).unwrap();
    std::fs::write(&shm, &original_shm).unwrap();
    assert!(sessions_from(&scan(&home), &db) > 0);

    // A hard-linked database or `-wal` is refused too.
    for (target, alias) in [
        (db.clone(), "db-alias"),
        (sidecar(&db, "-wal"), "wal-alias"),
    ] {
        let alias = outside.join(alias);
        std::fs::hard_link(&target, &alias).unwrap();
        assert_eq!(
            db_signature(&root, &db).unwrap_err(),
            Rejection::HardLinked,
            "{}",
            alias.display()
        );
        assert!(open_sqlite_readonly(&root, &db).is_err());
        std::fs::remove_file(&alias).unwrap();
        assert!(db_signature(&root, &db).is_ok());
    }
}

/// Regression guard: SQLite receives `canonicalize(root)` + the admitted rest and refuses
/// links (`SQLITE_OPEN_NOFOLLOW`). A linked **root** stays allowed (root policy): databases
/// below it open in every mode — rollback (regular open), checkpointed WAL (immutable URI),
/// active WAL (regular open with sidecars) and as an explicit single-file location.
#[cfg(unix)]
#[test]
fn sqlite_below_a_linked_root_still_opens() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    let real = dir.path().join("real-agent");
    std::fs::create_dir_all(&real).unwrap();
    let linked = dir.path().join("linked-agent");
    symlink(&real, &linked).unwrap();
    sqlite_with_value(&real.join("rollback.db"), "rollback", false);
    sqlite_with_value(&real.join("checkpointed.db"), "checkpointed", true);
    let active = real.join("active.db");
    sqlite_with_value(&active, "base", true);
    set_wal_state(
        &active,
        WalState::ActiveWal,
        "UPDATE t SET v = 'active-wal'",
    );
    for suffix in ["-wal", "-shm"] {
        assert!(!sidecar(&real.join("checkpointed.db"), suffix).exists());
        assert!(sidecar(&active, suffix).exists());
    }

    for (name, expected) in [
        ("rollback.db", "rollback"),
        ("checkpointed.db", "checkpointed"),
        ("active.db", "active-wal"),
    ] {
        let conn = open_sqlite_readonly(&linked, &linked.join(name))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(read_value(&conn), expected, "{name}");
    }
    let explicit = admit_explicit_file(&linked.join("rollback.db"), Role::SqliteFile).unwrap();
    assert_eq!(
        read_value(&open_admitted_sqlite(&explicit).unwrap()),
        "rollback"
    );
    // Control: a link *below* the root is still refused.
    symlink(real.join("rollback.db"), real.join("link.db")).unwrap();
    assert!(open_sqlite_readonly(&linked, &linked.join("link.db")).is_err());
}

/// Aider reports a status per log: a read error is `Unreadable`, a refusal is
/// `Rejected`, a log that was read and understood is `Recognized`.
#[cfg(unix)]
#[test]
fn aider_reports_a_status_per_log() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let locked = home.join(".aider").join("analytics.jsonl");
    let readable = home.join(".config").join("aider").join("analytics.jsonl");
    for (path, session) in [(&locked, "locked-1"), (&readable, "readable-1")] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, aider_line(session)).unwrap();
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Privileges that ignore file modes (root) cannot build the unreadable case.
    let unreadable = std::fs::File::open(&locked).is_err();
    let mut registry = AdapterRegistry::empty();
    registry.register(Box::new(AiderAdapter));
    let snap = registry.collect_snapshot(&home, Some(NOW), None);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();

    let ids: Vec<&str> = snap.sessions.iter().map(|s| s.id.as_str()).collect();
    assert!(ids.contains(&"aider:default:readable-1"), "{ids:?}");
    let statuses: Vec<StoreStatus> = snap.adapters[0]
        .stores
        .iter()
        .map(|s| s.status.clone())
        .collect();
    // The log that was read is `Recognized` (positive status from the format probe).
    let recognized = StoreStatus::Recognized {
        format: "Aider analytics log (JSONL)".into(),
    };
    assert!(statuses.contains(&recognized), "{statuses:?}");
    if !unreadable {
        return;
    }
    assert!(!ids.contains(&"aider:default:locked-1"));
    assert_eq!(
        statuses,
        vec![
            StoreStatus::Unreadable {
                detail: "analytics log could not be read".into()
            },
            recognized
        ]
    );
}
