//! Every file name docs/PRIVACY.md section 1 lists as never read is refused for
//! every explicit selection: the explicit-file admission (environment variables, custom
//! single-file locations) and the pick/load check of custom locations.
//!
//! All fixtures are SYNTHETIC and live in a fresh temporary directory.

use convoylens_adapters::admit::{Rejection, admit_explicit_file};
use convoylens_adapters::locations::custom::check_custom_location;
use convoylens_adapters::{Role, ScanEnv};
use std::path::Path;

/// The names added to the central denylist, with the agent that keeps them.
const ADDED_NAMES: [(&str, &str); 15] = [
    ("usage-scan-cache.json", "T3 Code"),
    ("data.sqlite", "Cursor agent host"),
    ("hooks.jsonl", "Cline v4"),
    ("SYNTHETIC-task.compaction.json", "Cline v4"),
    ("analytics.json", "Aider"),
    ("workspace.yaml", "GitHub Copilot CLI"),
    ("plan.md", "GitHub Copilot CLI"),
    ("session-store.db", "GitHub Copilot CLI"),
    ("thread_history_1.sqlite", "Codex"),
    ("turn_metadata_1.sqlite", "Codex"),
    ("goals_1.sqlite", "Codex"),
    ("memories_1.sqlite", "Codex"),
    ("memories_v2_1.sqlite", "Codex"),
    ("queue_1.sqlite", "Codex"),
    ("logs_2.sqlite", "Codex"),
];

/// A file that would pass every other check of its role: a real SQLite database for SQLite
/// names, a valid-looking JSONL line otherwise.
fn write_plausible(path: &Path) {
    let name = path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_ascii_lowercase();
    if name.ends_with(".db") || name.ends_with(".sqlite") {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch("CREATE TABLE synthetic (id TEXT);")
            .unwrap();
    } else {
        std::fs::write(
            path,
            "{\"event\": \"message_send\", \"properties\": {\"synthetic\": true}}\n",
        )
        .unwrap();
    }
}

#[test]
fn every_never_read_name_is_refused_for_explicit_selection() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let picked = dir.path().join("picked");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&picked).unwrap();
    let env = ScanEnv::isolated(&home);
    let denied = Rejection::Denylisted.reason();

    for (name, agent) in ADDED_NAMES {
        // Also the upper-case spelling: the comparison is case-insensitive.
        for spelled in [name.to_string(), name.to_ascii_uppercase()] {
            let file = picked.join(&spelled);
            write_plausible(&file);
            for role in [Role::AnalyticsFile, Role::SqliteFile] {
                assert_eq!(
                    admit_explicit_file(&file, role).unwrap_err(),
                    Rejection::Denylisted,
                    "{agent}: {spelled} admitted as {role:?}"
                );
            }
            let raw = file.to_string_lossy();
            for (adapter, role) in [
                ("aider", Role::AnalyticsFile),
                ("opencode", Role::SqliteFile),
            ] {
                assert_eq!(
                    check_custom_location(&env, adapter, role, &raw),
                    Err(denied),
                    "{agent}: {spelled} accepted as a custom {adapter} location"
                );
            }
            std::fs::remove_file(&file).unwrap();
        }
    }

    // Controls: the files the adapters do read stay selectable in the same folder.
    let log = picked.join("analytics.jsonl");
    write_plausible(&log);
    assert!(admit_explicit_file(&log, Role::AnalyticsFile).is_ok());
    assert!(
        check_custom_location(&env, "aider", Role::AnalyticsFile, &log.to_string_lossy()).is_ok()
    );
    for db_name in ["opencode.db", "state_5.sqlite"] {
        let db = picked.join(db_name);
        write_plausible(&db);
        assert!(
            admit_explicit_file(&db, Role::SqliteFile).is_ok(),
            "{db_name}"
        );
    }
    let db = picked.join("opencode.db");
    assert!(
        check_custom_location(&env, "opencode", Role::SqliteFile, &db.to_string_lossy()).is_ok()
    );
}
