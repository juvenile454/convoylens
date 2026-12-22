//! Home detection through the public core API (SYNTHETIC paths, pure string checks).
//!
//! Host-independent cases only; the Windows-only rules (ASCII case, WSL alias of a drive home)
//! are unit-tested with explicit conventions in `model.rs`/`health.rs`.

use convoylens_core::model::{derive_project_from_cwd, is_non_project_dir, strip_home_prefix};
use std::path::Path;

/// `/mnt/<drive>/Users/<user>` (WSL view of a Windows home) is a home, not a project.
#[test]
fn wsl_view_of_a_windows_home_is_not_a_project() {
    let home = Path::new("/home/alice");
    for path in [
        "/mnt/c/Users/alice",
        "/mnt/c/Users/alice/",
        "/mnt/d/users/Bob",
        "/mnt/c/Windows/Temp/build",
    ] {
        assert!(is_non_project_dir(path, Some(home)), "{path}");
        assert_eq!(derive_project_from_cwd(path, Some(home)), None, "{path}");
    }
    assert_eq!(
        derive_project_from_cwd("/mnt/c/Users/alice/Projects/app", Some(home)).as_deref(),
        Some("app")
    );
    assert_eq!(
        derive_project_from_cwd(r"C:\Users\alice\Projects\äpp", Some(home)).as_deref(),
        Some("äpp")
    );
}

/// The public prefix helper keeps path boundaries and never matches a sibling.
#[test]
fn strip_home_prefix_keeps_boundaries() {
    let home = Path::new("/home/alice");
    assert_eq!(strip_home_prefix("/home/alice", home), Some(""));
    assert_eq!(strip_home_prefix("/home/alice/p", home), Some("/p"));
    assert_eq!(strip_home_prefix("/home/alice2/p", home), None);
    assert_eq!(strip_home_prefix("/home/ali", home), None);
    assert_eq!(strip_home_prefix("/x", Path::new("/")), None);
    assert_eq!(strip_home_prefix("ä", Path::new("/ä/ö")), None);
}
