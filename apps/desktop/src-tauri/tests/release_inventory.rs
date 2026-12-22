//! Release inventory version match.
//!
//! Runs the inventory script embedded in `.github/workflows/release.yml` (job `inventory`,
//! step "Verify artifacts per channel and compute checksums") against SYNTHETIC installer
//! files. The version component of a file name must match the expected version with clear
//! boundaries: `10.1.0` or `0.1.0.1` must not pass for `0.1.0`.
//!
//! Unix only (needs `python3`, present on the Linux/macOS runners and dev machines).
#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const STEP: &str = "name: Verify artifacts per channel and compute checksums";

fn workflow() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.github/workflows/release.yml")
}

/// The Python heredoc of the inventory step, dedented.
fn inventory_script() -> String {
    let text = std::fs::read_to_string(workflow()).expect("release.yml readable");
    let step = text.find(STEP).expect("inventory step present");
    let rest = &text[step..];
    let start = rest.find("<<'PY'\n").expect("heredoc start") + "<<'PY'\n".len();
    let body = &rest[start..];
    let mut out = String::new();
    for line in body.lines() {
        if line.trim() == "PY" {
            return out;
        }
        out.push_str(line.strip_prefix("          ").unwrap_or(line.trim_start()));
        out.push('\n');
    }
    panic!("heredoc end not found");
}

/// Run the inventory with one artifact folder holding `files`; returns (exit ok, stdout+stderr).
fn run_inventory(version: &str, channel: &str, entry: &str, files: &[&str]) -> (bool, String) {
    let dir = tempfile::tempdir().unwrap();
    let matrix = format!(r#"{{"include": [{entry}]}}"#);
    let parsed: serde_like::Entry = serde_like::parse(entry);
    let folder = dir
        .path()
        .join("downloaded-artifacts")
        .join(format!("convoylens-{}", parsed.artifact_name));
    std::fs::create_dir_all(&folder).unwrap();
    for name in files {
        std::fs::write(folder.join(name), b"SYNTHETIC installer payload").unwrap();
    }
    let summary = dir.path().join("summary.md");
    let mut child = Command::new("python3")
        .arg("-")
        .current_dir(dir.path())
        .env_clear()
        .env("MATRIX", &matrix)
        .env("CHANNEL", channel)
        .env("VERSION", version)
        .env("GITHUB_STEP_SUMMARY", &summary)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("python3 available");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(inventory_script().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

/// Minimal extraction of `artifact_name` from the synthetic matrix entry (no JSON dependency).
mod serde_like {
    pub struct Entry {
        pub artifact_name: String,
    }
    pub fn parse(entry: &str) -> Entry {
        let key = r#""artifact_name": ""#;
        let start = entry.find(key).expect("artifact_name") + key.len();
        let end = entry[start..].find('"').expect("closing quote") + start;
        Entry {
            artifact_name: entry[start..end].to_string(),
        }
    }
}

const LINUX_DEB: &str =
    r#"{"artifact_name": "linux-x86_64", "arch": "x86_64", "expect": [".deb"]}"#;
const LINUX_RPM: &str =
    r#"{"artifact_name": "linux-x86_64", "arch": "x86_64", "expect": [".rpm"]}"#;
const WINDOWS_NSIS: &str =
    r#"{"artifact_name": "windows-x86_64", "arch": "x86_64", "expect": [".exe"]}"#;

#[test]
fn inventory_accepts_exact_version_components() {
    for (version, channel, entry, file) in [
        ("0.1.0", "stable", LINUX_DEB, "ConvoyLens_0.1.0_amd64.deb"),
        (
            "0.1.0",
            "stable",
            LINUX_RPM,
            "ConvoyLens-0.1.0-1.x86_64.rpm",
        ),
        (
            "0.1.0-rc.1",
            "prerelease",
            WINDOWS_NSIS,
            "ConvoyLens_0.1.0-rc.1_x64-setup.exe",
        ),
        (
            "0.1.0-rc.1",
            "prerelease",
            LINUX_RPM,
            "ConvoyLens-0.1.0-rc.1-1.x86_64.rpm",
        ),
    ] {
        let (ok, out) = run_inventory(version, channel, entry, &[file]);
        assert!(ok, "{file} must pass for {version}:\n{out}");
        assert!(out.contains("Inventory OK"), "{out}");
    }
}

#[test]
fn inventory_rejects_versions_that_only_contain_the_expected_one() {
    for (version, channel, entry, file) in [
        ("0.1.0", "stable", LINUX_DEB, "ConvoyLens_10.1.0_amd64.deb"),
        ("0.1.0", "stable", LINUX_DEB, "ConvoyLens_0.1.0.1_amd64.deb"),
        ("0.1.0", "stable", LINUX_DEB, "ConvoyLens_0.1.01_amd64.deb"),
        (
            "0.1.0",
            "stable",
            LINUX_RPM,
            "ConvoyLens-20.1.0-1.x86_64.rpm",
        ),
        (
            "0.1.0-rc.1",
            "prerelease",
            WINDOWS_NSIS,
            "ConvoyLens_10.1.0-rc.1_x64-setup.exe",
        ),
        // Another channel or another pre-release of the same version.
        (
            "0.1.0",
            "stable",
            LINUX_DEB,
            "ConvoyLens_0.1.0-1.0_amd64.deb",
        ),
        (
            "0.1.0",
            "stable",
            LINUX_DEB,
            "ConvoyLens_0.1.0-rc.1_amd64.deb",
        ),
        (
            "0.1.0",
            "stable",
            LINUX_RPM,
            "ConvoyLens-0.1.0-rc.1-1.x86_64.rpm",
        ),
        (
            "0.1.0-rc.1",
            "prerelease",
            WINDOWS_NSIS,
            "ConvoyLens_0.1.0-rc.2_x64-setup.exe",
        ),
        (
            "0.1.0-rc.1",
            "prerelease",
            WINDOWS_NSIS,
            "ConvoyLens_0.1.0-rc.10_x64-setup.exe",
        ),
        (
            "0.1.0-rc.1",
            "prerelease",
            WINDOWS_NSIS,
            "ConvoyLens_0.1.0_x64-setup.exe",
        ),
    ] {
        let (ok, out) = run_inventory(version, channel, entry, &[file]);
        assert!(!ok, "{file} must be rejected for {version}:\n{out}");
        assert!(out.contains("does not contain version"), "{file}: {out}");
    }
}
