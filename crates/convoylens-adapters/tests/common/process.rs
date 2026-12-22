//! SYNTHETIC long-running child processes with a chosen process name, for liveness tests.
//!
//! The name comes from a small `/bin/sh` script named like the agent: the kernel sets the process
//! name (`comm`) from the executed script's file name. A symlink to or copy of `sleep` does not
//! work everywhere: multi-call coreutils (for example the Rust coreutils on Ubuntu 26.04) pick the
//! tool from the invoked name and exit at once for an unknown one. The script only loops over
//! one-second sleeps, so after `kill` at most one short `sleep` child outlives it.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Mutex, MutexGuard};

static SERIAL: Mutex<()> = Mutex::new(());

/// Serializes the tests of one test binary that start synthetic processes or judge liveness from
/// the process table: a process another test starts in parallel (for example an app-like
/// `language_server`) would otherwise count as ambient evidence. Hold the guard for the whole test.
pub fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// A running SYNTHETIC process named `name`, optionally holding `held` open as standard input.
/// Killed and reaped on drop.
pub struct FakeProcess(Child);

impl FakeProcess {
    /// Write the script `bin_dir/name` and start it.
    pub fn spawn(bin_dir: &Path, name: &str, held: Option<&Path>) -> Self {
        let script = write_script(bin_dir, name);
        let mut cmd = Command::new(&script);
        if let Some(held) = held {
            cmd.stdin(fs::File::open(held).expect("open the held file"));
        }
        let child = cmd.spawn().expect("start the synthetic process");
        wait_for_name(child.id(), name);
        Self(child)
    }

    pub fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for FakeProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn write_script(bin_dir: &Path, name: &str) -> PathBuf {
    fs::create_dir_all(bin_dir).expect("create the script folder");
    let script = bin_dir.join(name);
    fs::write(&script, "#!/bin/sh\nwhile :; do sleep 1; done\n").expect("write the script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("make it executable");
    script
}

/// Wait (bounded) until the kernel reports the process under its script name.
fn wait_for_name(pid: u32, name: &str) {
    let comm_path = format!("/proc/{pid}/comm");
    // The kernel keeps at most 15 bytes of the name.
    let expected = &name[..name.len().min(15)];
    for _ in 0..200 {
        if fs::read_to_string(&comm_path).is_ok_and(|c| c.trim_end() == expected) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the synthetic process never ran as `{name}`");
}
