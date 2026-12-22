//! CLI isolation test: agent environment variables never affect an isolated home.
//! All fixtures are SYNTHETIC.

use std::path::Path;
use std::process::Command;

fn write_synthetic_opencode_store(data_home: &Path) {
    let session_dir = data_home
        .join("opencode")
        .join("storage")
        .join("session")
        .join("synthetic-project");
    std::fs::create_dir_all(&session_dir).unwrap();
    std::fs::write(
        session_dir.join("ses-synthetic.json"),
        r#"{"id":"ses-synthetic","title":"Synthetic session","time":{"created":1700000000000,"updated":1700000100000}}"#,
    )
    .unwrap();
}

fn run_cli_json(home: &Path, xdg_data_home: &Path) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_convoylens"))
        .args(["--home".as_ref(), home.as_os_str(), "--json".as_ref()])
        .env("XDG_DATA_HOME", xdg_data_home)
        .env_remove("CONVOYLENS_DATA_DIR")
        .env_remove("CONVOYLENS_HOME")
        .output()
        .expect("convoylens runs");
    assert!(
        out.status.success(),
        "convoylens failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("convoylens --json prints JSON")
}

fn opencode_sessions(snapshot: &serde_json::Value) -> usize {
    snapshot["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["source"] == "OpenCode")
        .count()
}

#[test]
fn isolated_home_ignores_agent_environment_variables() {
    let dir = tempfile::tempdir().unwrap();

    // The variable points to a valid synthetic store outside the isolated home.
    let xdg = dir.path().join("xdg-data");
    write_synthetic_opencode_store(&xdg);
    let empty_home = dir.path().join("empty-home");
    std::fs::create_dir_all(&empty_home).unwrap();
    let snap = run_cli_json(&empty_home, &xdg);
    assert_eq!(
        opencode_sessions(&snap),
        0,
        "isolated home must not read XDG_DATA_HOME"
    );
    assert!(snap["warnings"].as_array().unwrap().is_empty());

    // Positive control: the same store at the home's default location is found.
    let home = dir.path().join("home");
    write_synthetic_opencode_store(&home.join(".local").join("share"));
    let snap = run_cli_json(&home, &xdg);
    assert_eq!(opencode_sessions(&snap), 1);
}

/// A device-alias `--home` is refused before any file system access.
#[cfg(windows)]
#[test]
fn device_alias_home_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let device_home = format!(r"\\.\{}", dir.path().display());
    let out = Command::new(env!("CARGO_BIN_EXE_convoylens"))
        .args(["--home", device_home.as_str(), "--json"])
        .env_remove("CONVOYLENS_DATA_DIR")
        .env_remove("CONVOYLENS_HOME")
        .output()
        .expect("convoylens runs");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("local drive path"));
    assert!(out.stdout.is_empty());
}
