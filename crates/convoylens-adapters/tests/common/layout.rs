//! OS-aware layout of the SYNTHETIC fixture homes.
//!
//! Extended-set adapters bind their location candidates to `env.os()`. Fixture builders therefore
//! place every store at the location the adapters look at **for the OS of the scan
//! environment**, derived from [`ScanEnv`] (`config_dir()`, `data_local_dir()`, `home()`), never
//! from a hard-coded Linux path. With `ScanEnv::isolated(home)` on a Linux host every helper
//! returns exactly the Linux layout the fixtures always used (`~/.config/<Product>/User`,
//! `~/.local/share/opencode`, `~/.gemini/…`), so Linux fixtures stay byte-identical.
//!
//! Usage:
//! - Default (host OS): `let env = layout::host_env(home);` — the same environment
//!   `AdapterRegistry::collect_snapshot(home, …)` and `ScanEnv::isolated(home)` scan.
//! - Simulated OS (pure tests): `ScanEnv::isolated(home).with_os(HostOs::Macos)`, build
//!   with that `env` and scan with the **same** `env`.
//!
//! Locations per OS:
//!
//! | Helper | Linux | macOS | Windows |
//! |---|---|---|---|
//! | [`editor_user_dir`] | `~/.config/<P>/User` | `~/Library/Application Support/<P>/User` | `%APPDATA%\<P>\User` |
//! | [`opencode_data_dir`] | `~/.local/share/opencode` | same (home-relative) | same |
//! | [`gemini_dir`] / [`gemini_tmp_dir`] / [`antigravity_dir`] | `~/.gemini/…` | same | same (`%USERPROFILE%\.gemini`) |
//! | [`cline_data_dir`] | `~/.cline/data` | same | same (`%USERPROFILE%\.cline\data`) |
//!
//! All data written with these paths is SYNTHETIC.

use convoylens_adapters::locations::ScanEnv;
use std::path::{Path, PathBuf};

/// Cline (VS Code extension id).
pub const CLINE_EXTENSION_ID: &str = "saoudrizwan.claude-dev";
/// Roo Code (VS Code extension id).
pub const ROO_EXTENSION_ID: &str = "rooveterinaryinc.roo-cline";
/// Editor product folder (`nameShort`) of VS Code.
pub const VSCODE: &str = "Code";
/// Editor product folder of Cursor.
pub const CURSOR: &str = "Cursor";

/// The scan environment fixtures target by default: `ScanEnv::isolated(home)` for the host OS
/// (what `AdapterRegistry::collect_snapshot(home, …)` scans).
pub fn host_env(home: &Path) -> ScanEnv {
    ScanEnv::isolated(home)
}

/// Editor user-data root `<config_dir>/<product>/User` (Cline, Roo Code, Cursor):
/// `~/.config/<P>/User` on Linux, `~/Library/Application Support/<P>/User` on macOS,
/// `%APPDATA%\<P>\User` on Windows.
pub fn editor_user_dir(env: &ScanEnv, product: &str) -> PathBuf {
    env.config_dir().join(product).join("User")
}

/// Cursor user-data root (`editor_user_dir(env, "Cursor")`).
pub fn cursor_user_dir(env: &ScanEnv) -> PathBuf {
    editor_user_dir(env, CURSOR)
}

/// Task directory of an editor extension:
/// `<editor_user_dir>/globalStorage/<extension_id>/tasks`.
pub fn extension_tasks_dir(env: &ScanEnv, product: &str, extension_id: &str) -> PathBuf {
    editor_user_dir(env, product)
        .join("globalStorage")
        .join(extension_id)
        .join("tasks")
}

/// Cline tasks in VS Code (`Code`).
pub fn cline_tasks_dir(env: &ScanEnv) -> PathBuf {
    extension_tasks_dir(env, VSCODE, CLINE_EXTENSION_ID)
}

/// Roo Code tasks in VS Code (`Code`).
pub fn roo_tasks_dir(env: &ScanEnv) -> PathBuf {
    extension_tasks_dir(env, VSCODE, ROO_EXTENSION_ID)
}

/// OpenCode data directory `~/.local/share/opencode`, home-relative on **every** OS (OpenCode
/// uses XDG paths everywhere; the old `Library/…`/`AppData/…` locations are dropped).
pub fn opencode_data_dir(env: &ScanEnv) -> PathBuf {
    env.home().join(".local").join("share").join("opencode")
}

/// `~/.gemini` (Gemini CLI and Antigravity), home-relative on every OS.
pub fn gemini_dir(env: &ScanEnv) -> PathBuf {
    env.home().join(".gemini")
}

/// Gemini CLI data root `~/.gemini/tmp`.
pub fn gemini_tmp_dir(env: &ScanEnv) -> PathBuf {
    gemini_dir(env).join("tmp")
}

/// Antigravity app base `~/.gemini/antigravity` (profile `default`).
pub fn antigravity_dir(env: &ScanEnv) -> PathBuf {
    gemini_dir(env).join("antigravity")
}

/// Cline v4 data directory `~/.cline/data`, home-relative on every OS.
pub fn cline_data_dir(env: &ScanEnv) -> PathBuf {
    env.home().join(".cline").join("data")
}

/// `path` relative to the scanned home (for tables of fixture files that are re-created in
/// several home copies). Panics if `path` is not below the home.
pub fn home_relative(env: &ScanEnv, path: &Path) -> PathBuf {
    path.strip_prefix(env.home())
        .unwrap_or_else(|_| panic!("{} is not below the scanned home", path.display()))
        .to_path_buf()
}
