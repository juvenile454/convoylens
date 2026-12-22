#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::ffi::OsStr;

/// WebKitGTK variable that turns the DMABUF renderer off (any value except `0` disables it).
#[cfg(target_os = "linux")]
const WEBKIT_DMABUF_VAR: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";

/// ConvoyLens opt-out: keep WebKitGTK's default (faster) DMABUF renderer, i.e. do not set
/// `WEBKIT_DISABLE_DMABUF_RENDERER` automatically. Any value except empty or `0` opts out.
#[cfg(target_os = "linux")]
const KEEP_DMABUF_VAR: &str = "CONVOYLENS_KEEP_DMABUF";

/// Decides whether ConvoyLens should set `WEBKIT_DISABLE_DMABUF_RENDERER=1` itself.
///
/// Pure function over the two current environment values (`None` = variable not set):
/// - `WEBKIT_DISABLE_DMABUF_RENDERER` already present (any value, even empty or `0`) -> the user
///   (or a launcher) decided, never touch it;
/// - `CONVOYLENS_KEEP_DMABUF` set to anything except empty or `0` -> opt-out, do not set it;
/// - otherwise -> set it.
///
/// Compiled on every OS so the decision logic is unit-tested everywhere; only Linux applies it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn should_disable_dmabuf(webkit_value: Option<&OsStr>, keep_value: Option<&OsStr>) -> bool {
    if webkit_value.is_some() {
        return false;
    }
    let keep = keep_value.is_some_and(|v| !v.is_empty() && v != OsStr::new("0"));
    !keep
}

/// Linux only: works around blank/white WebKitGTK windows with some NVIDIA/Wayland/X11 setups
/// (tauri-apps/tauri#9394, https://tauri.app/develop/debug/linux-graphics/). The side effect is
/// a slower, non-DMABUF rendering path, hence the opt-out `CONVOYLENS_KEEP_DMABUF=1`.
#[cfg(target_os = "linux")]
fn apply_webkit_workaround() {
    let webkit = std::env::var_os(WEBKIT_DMABUF_VAR);
    let keep = std::env::var_os(KEEP_DMABUF_VAR);
    if should_disable_dmabuf(webkit.as_deref(), keep.as_deref()) {
        // SAFETY: `std::env::set_var` is `unsafe` since Rust 2024 because it races with concurrent
        // environment access from other threads. This runs as the first statement of `main`,
        // before ConvoyLens, Tauri, GTK or WebKit have started any thread, so the process is
        // still single-threaded; WebKitGTK reads the variable later via `getenv` on first use.
        unsafe { std::env::set_var(WEBKIT_DMABUF_VAR, "1") };
    }
}

fn main() {
    // Must stay the very first statement: it is only sound while no other thread exists yet.
    #[cfg(target_os = "linux")]
    apply_webkit_workaround();

    convoylens_desktop_lib::run();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(value: &str) -> Option<&OsStr> {
        Some(OsStr::new(value))
    }

    #[test]
    fn sets_workaround_when_nothing_is_configured() {
        assert!(should_disable_dmabuf(None, None));
    }

    #[test]
    fn user_value_of_the_webkit_variable_is_never_overridden() {
        // Any present value wins, including `0` (user explicitly wants the DMABUF renderer),
        // an empty string and a non-boolean value.
        for value in ["1", "0", "", "yes"] {
            assert!(!should_disable_dmabuf(os(value), None), "value {value:?}");
            assert!(
                !should_disable_dmabuf(os(value), os("1")),
                "value {value:?}"
            );
        }
    }

    #[test]
    fn opt_out_keeps_the_default_renderer() {
        assert!(!should_disable_dmabuf(None, os("1")));
        assert!(!should_disable_dmabuf(None, os("true")));
    }

    #[test]
    fn empty_or_zero_opt_out_value_does_not_opt_out() {
        assert!(should_disable_dmabuf(None, os("")));
        assert!(should_disable_dmabuf(None, os("0")));
    }

    /// Child half of the subprocess tests below: a no-op unless the parent set the marker.
    /// It applies the real workaround in a fresh process and reports the resulting value.
    #[cfg(target_os = "linux")]
    #[test]
    fn subprocess_child_reports_webkit_variable() {
        if std::env::var_os("CONVOYLENS_TEST_DMABUF_CHILD").is_none() {
            return;
        }
        // The child is a dedicated process run with `--test-threads=1`; nothing else touches the
        // environment while the (internally `unsafe`) workaround runs.
        apply_webkit_workaround();
        match std::env::var(WEBKIT_DMABUF_VAR) {
            Ok(value) => println!("CHILD_RESULT={value}"),
            Err(_) => println!("CHILD_RESULT=<unset>"),
        }
    }

    /// Re-executes this test binary as a fresh process with a controlled environment and returns
    /// what `apply_webkit_workaround` left in `WEBKIT_DISABLE_DMABUF_RENDERER`.
    #[cfg(target_os = "linux")]
    fn run_child(webkit: Option<&str>, keep: Option<&str>) -> String {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "tests::subprocess_child_reports_webkit_variable",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("CONVOYLENS_TEST_DMABUF_CHILD", "1")
        .env_remove(WEBKIT_DMABUF_VAR)
        .env_remove(KEEP_DMABUF_VAR);
        if let Some(v) = webkit {
            cmd.env(WEBKIT_DMABUF_VAR, v);
        }
        if let Some(v) = keep {
            cmd.env(KEEP_DMABUF_VAR, v);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "child failed: {out:?}");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|l| {
                l.split_once("CHILD_RESULT=")
                    .map(|(_, v)| v.trim().to_owned())
            })
            .expect("child did not report a result")
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn subprocess_sets_unset_variable_but_keeps_user_value_and_opt_out() {
        assert_eq!(run_child(None, None), "1", "unset -> workaround applied");
        assert_eq!(
            run_child(None, Some("1")),
            "<unset>",
            "opt-out -> untouched"
        );
        assert_eq!(run_child(Some("0"), None), "0", "user value 0 kept");
        assert_eq!(run_child(Some("custom"), None), "custom", "user value kept");
        assert_eq!(
            run_child(Some("0"), Some("1")),
            "0",
            "user value kept with opt-out"
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_values_count_as_set() {
        use std::os::unix::ffi::OsStrExt;
        let invalid = OsStr::from_bytes(&[0x66, 0x6f, 0x80]);
        assert!(!should_disable_dmabuf(Some(invalid), None));
        assert!(!should_disable_dmabuf(None, Some(invalid)));
    }
}
