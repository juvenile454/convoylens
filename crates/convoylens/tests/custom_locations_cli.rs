//! `convoylens` loads the custom locations of `settings.json` from the
//! resolved data directory (the isolated `<home>/Data/convoylens` for `--home`) read-only and
//! validates them with the desktop's function (`locations::custom::bootstrap_custom_locations`).
//! `--json` and `--doctor` see the configured sources, `--doctor` shows them redacted and
//! nothing is ever written. Every home, path and file below is SYNTHETIC.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

/// One SYNTHETIC Aider analytics event (metadata and counters only).
const AIDER_EVENT: &str = "{\"event\":\"message_send\",\"session_id\":\"SYNTHETIC_AIDER_SESSION\",\"properties\":{\"prompt_tokens\":42}}\n";

fn run(home: &Path, mode: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_convoylens"))
        .arg("--home")
        .arg(home)
        .arg(mode)
        .env_remove("CONVOYLENS_DATA_DIR")
        .env_remove("CONVOYLENS_HOME")
        .output()
        .expect("run convoylens");
    assert!(
        out.status.success(),
        "{mode}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Sorted file names of `dir` (the CLI must not create or change anything there).
fn inventory(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read(e.path()).unwrap_or_default(),
            )
        })
        .collect();
    out.sort();
    out
}

#[test]
fn cli_reads_custom_locations_read_only_and_redacted() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = home.join("Data").join("convoylens");
    std::fs::create_dir_all(&data).unwrap();
    // The configured log lives outside the home (no default location exists).
    let external = tmp.path().join("CANARY_EXTERNAL_PATH");
    std::fs::create_dir_all(&external).unwrap();
    let log = external.join("analytics.jsonl");
    std::fs::write(&log, AIDER_EVENT).unwrap();
    let invalid = tmp.path().join("CANARY_INVALID.txt");
    std::fs::write(&invalid, "SYNTHETIC").unwrap();
    let settings = serde_json::json!({
        "agent_locations": {
            "aider": [
                {"path": invalid, "role": "analytics_file"},
                {"path": log, "role": "analytics_file"}
            ]
        }
    });
    std::fs::write(data.join("settings.json"), settings.to_string()).unwrap();
    let before = inventory(&data);

    let json: serde_json::Value = serde_json::from_str(&run(&home, "--json")).unwrap();
    let ids: Vec<&str> = json["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert!(
        ids.iter().any(|id| id.contains("SYNTHETIC_AIDER_SESSION")),
        "{ids:?}"
    );
    let warnings = json["warnings"].to_string();
    assert!(
        warnings.contains("custom location for Aider ignored: unexpected file type"),
        "{warnings}"
    );

    let doctor = run(&home, "--doctor");
    let aider = doctor
        .lines()
        .find(|l| l.starts_with("Aider"))
        .expect("Aider row");
    assert!(!aider.contains("absent"), "{aider}");
    assert!(
        doctor.contains("custom location for Aider ignored"),
        "{doctor}"
    );

    // Neither the configured path nor the ignored one in shareable output.
    for text in [&doctor, &json.to_string()] {
        assert!(!text.contains("CANARY_EXTERNAL_PATH"), "{text}");
        assert!(!text.contains("CANARY_INVALID"), "{text}");
    }
    // Read-only: the data directory is byte-identical (no cache, no prices, no settings write).
    assert_eq!(inventory(&data), before);
}

/// A FIFO named `settings.json` in the data directory never blocks `--doctor`
/// or `--json` (it is refused before it is opened and treated like an unreadable file).
#[test]
fn cli_never_blocks_on_a_fifo_settings_file() {
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = home.join("Data").join("convoylens");
    std::fs::create_dir_all(&data).unwrap();
    let made = Command::new("mkfifo")
        .arg(data.join("settings.json"))
        .status();
    assert!(
        made.is_ok_and(|s| s.success()),
        "mkfifo is required for this test"
    );
    for mode in ["--doctor", "--json"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_convoylens"))
            .arg("--home")
            .arg(&home)
            .arg(mode)
            .env_remove("CONVOYLENS_DATA_DIR")
            .env_remove("CONVOYLENS_HOME")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("run convoylens");
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let status = status.unwrap_or_else(|| panic!("{mode} blocked on the FIFO settings.json"));
        assert!(status.success(), "{mode}: {status}");
    }
}

/// The data directory overlaps an agent location (static, from a variable or custom): the CLI
/// stops like for any other unsafe data directory and never names a path.
#[test]
fn cli_stops_when_the_data_directory_overlaps_an_agent_location() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let shared = tmp.path().join("CANARY_SHARED_PATH");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&shared).unwrap();
    let assert_refused = |out: std::process::Output, reason: &str| {
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(1), "{err}");
        assert!(out.stdout.is_empty(), "no report next to the error");
        assert!(err.contains(reason), "{err}");
        assert!(!err.contains("CANARY_SHARED_PATH"), "{err}");
    };

    for mode in ["--doctor", "--json", "--bench"] {
        let out = Command::new(env!("CARGO_BIN_EXE_convoylens"))
            .arg(mode)
            .env("HOME", &home)
            .env("CODEX_HOME", &shared)
            .env("CONVOYLENS_DATA_DIR", &shared)
            .env_remove("CONVOYLENS_HOME")
            .output()
            .unwrap();
        assert_refused(out, "overlaps a monitored agent directory");
    }

    // The same with a custom location from the settings file in that directory.
    std::fs::create_dir_all(shared.join("sessions")).unwrap();
    let settings = serde_json::json!({
        "agent_locations": {"codex": [{"path": shared, "role": "agent_root"}]}
    });
    std::fs::write(shared.join("settings.json"), settings.to_string()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_convoylens"))
        .arg("--home")
        .arg(&home)
        // The temporary folder may lie inside an agent folder of the real home.
        .env("HOME", &home)
        .env("CONVOYLENS_DATA_DIR", &shared)
        .env_remove("CONVOYLENS_HOME")
        .output()
        .unwrap();
    assert_refused(out, "overlaps a custom location of Codex");
}

/// `show_task_labels: false` hides the labels in `--json` like in the desktop export.
#[test]
fn cli_json_respects_hidden_task_labels() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let project = home.join(".claude/projects/-synthetic-demo");
    let parent = "00000000-0000-4000-8000-000000000001";
    let subagents = project.join(parent).join("subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    let line = |extra: serde_json::Value| {
        let mut v = serde_json::json!({
            "type": "assistant", "sessionId": parent, "cwd": "/synthetic/demo",
            "timestamp": "2026-01-02T03:04:05.000Z", "requestId": "r1",
            "message": {"id": "m1", "model": "synthetic-model",
                        "usage": {"input_tokens": 10, "output_tokens": 5}}
        });
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        format!("{v}\n")
    };
    std::fs::write(
        project.join(format!("{parent}.jsonl")),
        line(serde_json::json!({})),
    )
    .unwrap();
    std::fs::write(
        subagents.join("agent-a1.jsonl"),
        line(serde_json::json!({"agentId": "a1", "isSidechain": true})),
    )
    .unwrap();
    std::fs::write(
        subagents.join("agent-a1.meta.json"),
        r#"{"agentType":"synthetic","description":"SYNTHETIC_TASK_LABEL"}"#,
    )
    .unwrap();
    assert!(run(&home, "--json").contains("SYNTHETIC_TASK_LABEL"));

    let data = home.join("Data").join("convoylens");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"show_task_labels": false}"#).unwrap();
    let hidden = run(&home, "--json");
    assert!(!hidden.contains("SYNTHETIC_TASK_LABEL"), "{hidden}");
    assert!(hidden.contains("agent-a1") || hidden.contains("a1"));
}
