//! Cross-platform read-only process liveness helpers.
//!
//! Uses direct `/proc` reads on Linux (zero signals, zero writes) with `sysinfo` fallback on
//! macOS/Windows. Never sends signals or modifies processes.

use crate::locations::HostOs;
use chrono::NaiveDateTime;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct OpenFileHolder {
    pub pid: u32,
    pub comm: String,
}

/// Consolidated read-only snapshot of a single PID's liveness metadata.
#[derive(Debug, Clone)]
pub struct PidInfo {
    pub pid: u32,
    pub alive: bool,
    pub comm: Option<String>,
    pub start_time: Option<String>,
}

/// Map `canonical_path -> Vec<OpenFileHolder>` for files under monitored roots held open by current user.
pub type OpenFileIndex = HashMap<PathBuf, Vec<OpenFileHolder>>;

struct CachedScan {
    at: Instant,
    roots: Vec<PathBuf>,
    map: OpenFileIndex,
}

static OPEN_FILES_CACHE: Mutex<Option<CachedScan>> = Mutex::new(None);
const CACHE_TTL_SECS: f64 = 4.0;

#[cfg(target_os = "linux")]
fn parse_linux_stat(stat_text: &str) -> Option<(char, String, Option<String>)> {
    let open = stat_text.find('(')?;
    let close = stat_text.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = stat_text[open + 1..close].to_string();
    let after_comm = &stat_text[close + 1..];
    let mut fields = after_comm.split_whitespace();
    let state = fields.next()?.chars().next()?;
    // After `)`, field 0 is state (field 3 overall), field 19 is starttime (field 22 overall).
    let start_time = fields.nth(18).map(str::to_string);
    Some((state, comm, start_time))
}

#[cfg(target_os = "linux")]
fn is_linux_state_dead(state: char) -> bool {
    matches!(state, 'Z' | 'X' | 'x')
}

/// Inspect liveness, process name, and start time for `pid` in a single OS lookup.
pub fn inspect_pid(pid: u32) -> Option<PidInfo> {
    if pid == 0 {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let (state, comm, start_time) = parse_linux_stat(&text)?;
        let alive = !is_linux_state_dead(state);
        Some(PidInfo {
            pid,
            alive,
            comm: (!comm.is_empty()).then_some(comm),
            start_time,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
        // `System::new` fails only where sysinfo cannot read processes at all: no information.
        let mut sys = System::new().ok()?;
        let target = Pid::from_u32(pid);
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[target]),
            true,
            ProcessRefreshKind::nothing(),
        );
        let proc = sys.process(target)?;
        let alive = !matches!(proc.status(), ProcessStatus::Zombie | ProcessStatus::Dead);
        let name = proc.name().to_string_lossy().into_owned();
        let start = proc.start_time();
        Some(PidInfo {
            pid,
            alive,
            comm: (!name.is_empty()).then_some(name),
            start_time: (start > 0).then(|| start.to_string()),
        })
    }
}

pub fn pid_alive(pid: u32) -> bool {
    inspect_pid(pid).is_some_and(|info| info.alive)
}

pub fn proc_comm(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        let trimmed = text.trim_end_matches('\n');
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }
    #[cfg(not(target_os = "linux"))]
    {
        inspect_pid(pid).and_then(|info| info.comm)
    }
}

/// Field 22 (starttime) of `/proc/<pid>/stat` on Linux; robust against `)` inside comm.
pub fn proc_start_time(pid: u32) -> Option<String> {
    inspect_pid(pid).and_then(|info| info.start_time)
}

// ---------------------------------------------------------------------------------------------
// Start-time comparison (PID reuse guard)
// ---------------------------------------------------------------------------------------------

/// Tolerance in seconds when a recorded start time is compared with the epoch seconds of the
/// running process, and when registry timestamps are checked against the process start.
pub const START_TIME_TOLERANCE_SECS: f64 = 2.0;

/// Plausible epoch range for recorded start times: 2000-01-01 ..= 2100-01-01 (UTC seconds).
const PLAUSIBLE_EPOCH_SECS: std::ops::RangeInclusive<f64> = 946_684_800.0..=4_102_444_800.0;

/// Clock ticks per second of `/proc/<pid>/stat` field 22. Linux exports process times to user
/// space in `USER_HZ`, which is 100 on every architecture ConvoyLens is built for (x86_64,
/// aarch64; `include/asm-generic/param.h`). Used only for the PID reuse heuristic, never for the
/// strict tick comparison.
#[cfg(target_os = "linux")]
const LINUX_USER_HZ: f64 = 100.0;

/// Result of comparing a start time recorded by an agent with the start time of the process
/// that currently holds the PID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartTimeMatch {
    /// The recorded value identifies the running process.
    Match,
    /// The recorded value was understood and describes a different process start.
    Mismatch,
    /// The comparison is not possible (missing, unparsable, implausible or ambiguous value).
    /// Never the result of a mere parse failure being treated as a different process.
    Unverifiable,
}

/// Compare a recorded process start (`recorded`, e.g. Claude Code's undocumented `procStart`)
/// with the start time of the running process (`actual`, [`PidInfo::start_time`]) under the
/// conventions of `os`. Pure apart from reading the local time zone (see
/// [`start_time_matches_with`] for the fully pure form).
///
/// - **Linux:** strict. Both values must be clock-tick counts (`/proc/<pid>/stat` field 22) and
///   equal; a non-numeric recorded value is `Unverifiable`.
/// - **macOS / Windows:** `actual` is epoch seconds (`sysinfo`). A plain number is read as epoch
///   seconds or milliseconds (implausible values are `Unverifiable`) and compared within
///   ±[`START_TIME_TOLERANCE_SECS`]. Text is parsed tolerantly as `ps -o lstart=` output
///   (English month/day names, variable whitespace), interpreted both as UTC and as local time;
///   only a single matching instant is a `Match`, everything else is `Unverifiable` (the text
///   carries no time zone, so a non-match never proves a different process).
pub fn start_time_matches(
    recorded: Option<&str>,
    actual: Option<&str>,
    os: HostOs,
) -> StartTimeMatch {
    start_time_matches_with(recorded, actual, os, local_instants)
}

/// [`start_time_matches`] with an explicit local-time resolver (`local` maps a wall-clock time
/// to every epoch second it can denote in the local time zone: none in a DST gap, two in a DST
/// fold). Fully pure.
pub fn start_time_matches_with<F>(
    recorded: Option<&str>,
    actual: Option<&str>,
    os: HostOs,
    local: F,
) -> StartTimeMatch
where
    F: Fn(NaiveDateTime) -> Vec<i64>,
{
    fn non_empty(s: Option<&str>) -> Option<&str> {
        s.map(str::trim).filter(|t| !t.is_empty())
    }
    let (Some(recorded), Some(actual)) = (non_empty(recorded), non_empty(actual)) else {
        return StartTimeMatch::Unverifiable;
    };
    match os {
        HostOs::Linux => match (parse_ticks(recorded), parse_ticks(actual)) {
            (Some(r), Some(a)) if r == a => StartTimeMatch::Match,
            (Some(_), Some(_)) => StartTimeMatch::Mismatch,
            _ => StartTimeMatch::Unverifiable,
        },
        HostOs::Macos | HostOs::Windows => {
            let Some(actual_s) = parse_plain_number(actual).and_then(plausible_epoch_secs) else {
                return StartTimeMatch::Unverifiable;
            };
            if let Some(number) = parse_plain_number(recorded) {
                return match plausible_epoch_secs(number) {
                    Some(rec) if (rec - actual_s).abs() <= START_TIME_TOLERANCE_SECS => {
                        StartTimeMatch::Match
                    }
                    Some(_) => StartTimeMatch::Mismatch,
                    None => StartTimeMatch::Unverifiable,
                };
            }
            let Some(naive) = parse_lstart(recorded) else {
                return StartTimeMatch::Unverifiable;
            };
            let mut hits: Vec<i64> = std::iter::once(naive.and_utc().timestamp())
                .chain(local(naive))
                .filter(|&t| (t as f64 - actual_s).abs() <= START_TIME_TOLERANCE_SECS)
                .collect();
            hits.sort_unstable();
            hits.dedup();
            if hits.len() == 1 {
                StartTimeMatch::Match
            } else {
                StartTimeMatch::Unverifiable
            }
        }
    }
}

/// Every epoch second a wall-clock time can denote in the local time zone of this process.
fn local_instants(naive: NaiveDateTime) -> Vec<i64> {
    use chrono::{Local, LocalResult, TimeZone};
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(dt) => vec![dt.timestamp()],
        LocalResult::Ambiguous(a, b) => vec![a.timestamp(), b.timestamp()],
        LocalResult::None => Vec::new(),
    }
}

/// A clock-tick count: ASCII digits only.
fn parse_ticks(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A plain non-negative decimal number (`123`, `123.45`), nothing else (no sign, exponent,
/// `inf`/`nan` or surrounding text).
fn parse_plain_number(text: &str) -> Option<f64> {
    let mut parts = text.splitn(2, '.');
    let int = parts.next()?;
    let frac = parts.next();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || frac.is_some_and(|f| !digits(f)) {
        return None;
    }
    text.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// Epoch seconds from a number holding plausible epoch seconds or milliseconds.
fn plausible_epoch_secs(number: f64) -> Option<f64> {
    if PLAUSIBLE_EPOCH_SECS.contains(&number) {
        Some(number)
    } else if PLAUSIBLE_EPOCH_SECS.contains(&(number / 1000.0)) {
        Some(number / 1000.0)
    } else {
        None
    }
}

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

const WEEKDAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];

/// Index of an English name given in full or as its three-letter abbreviation (any case).
fn english_name_index(token: &str, names: &[&str]) -> Option<usize> {
    let lower = token.to_ascii_lowercase();
    if lower.len() < 3 {
        return None;
    }
    names
        .iter()
        .position(|name| *name == lower || (lower.len() == 3 && name.starts_with(&lower)))
}

fn small_number(token: &str, max_len: usize) -> Option<u32> {
    (!token.is_empty() && token.len() <= max_len && token.bytes().all(|b| b.is_ascii_digit()))
        .then(|| token.parse().ok())
        .flatten()
}

/// Parse `ps -o lstart=` output under the C locale, e.g. `Tue Dec 16 20:45:03 2026`:
/// optional English weekday (must agree with the date), English month, day, `HH:MM:SS`, year;
/// any amount of whitespace between the fields. No time zone is part of the text.
fn parse_lstart(text: &str) -> Option<NaiveDateTime> {
    use chrono::{Datelike, NaiveDate};
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let (weekday, rest) = match tokens.as_slice() {
        [w, rest @ ..] if rest.len() == 4 => (Some(*w), rest),
        rest if rest.len() == 4 => (None, rest),
        _ => return None,
    };
    let month = english_name_index(rest[0], &MONTHS)? as u32 + 1;
    let day = small_number(rest[1], 2)?;
    let mut hms = rest[2].split(':');
    let hour = small_number(hms.next()?, 2)?;
    let minute = small_number(hms.next()?, 2)?;
    let second = small_number(hms.next()?, 2)?;
    if hms.next().is_some() {
        return None;
    }
    let year = small_number(rest[3], 4).filter(|_| rest[3].len() == 4)? as i32;
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    if let Some(w) = weekday {
        let index = english_name_index(w, &WEEKDAYS)?;
        if date.weekday().num_days_from_monday() as usize != index {
            return None;
        }
    }
    date.and_hms_opt(hour, minute, second)
}

/// `true` if registry timestamps prove that an entry was written before the process now holding
/// the PID started (PID reuse): the latest known stamp lies more than
/// [`START_TIME_TOLERANCE_SECS`] before `process_start`. Unknown stamps or an unknown start
/// prove nothing (`false`). Pure.
pub fn predates_process_start(stamps: &[Option<f64>], process_start: Option<f64>) -> bool {
    let valid = |t: &f64| t.is_finite() && *t > 0.0;
    let Some(start) = process_start.filter(valid) else {
        return false;
    };
    stamps
        .iter()
        .flatten()
        .copied()
        .filter(valid)
        .reduce(f64::max)
        .is_some_and(|latest| latest < start - START_TIME_TOLERANCE_SECS)
}

/// Start of the process described by `info` in epoch seconds, if known. Linux: boot time
/// (`/proc/stat` `btime`) plus the start tick count divided by `USER_HZ`; elsewhere the epoch
/// seconds reported by `sysinfo`. Only used for [`predates_process_start`].
pub fn start_epoch_secs(info: &PidInfo) -> Option<f64> {
    let start = info.start_time.as_deref()?.trim();
    #[cfg(target_os = "linux")]
    {
        let ticks = parse_ticks(start)? as f64;
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let btime = stat
            .lines()
            .find_map(|line| line.strip_prefix("btime "))?
            .trim()
            .parse::<u64>()
            .ok()? as f64;
        Some(btime + ticks / LINUX_USER_HZ)
    }
    #[cfg(not(target_os = "linux"))]
    {
        parse_plain_number(start).filter(|s| *s > 0.0)
    }
}

/// Upper bound on how many bytes of a process entrypoint (`argv` prefix) are ever read.
pub const ENTRYPOINT_PREFIX_LIMIT: usize = 256;
/// Upper bound on a Python module name accepted after `-m`.
const MAX_MODULE_NAME_LEN: usize = 64;

fn ascii_contains_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() || haystack.len() < needle_lower.len() {
        return false;
    }
    haystack
        .windows(needle_lower.len())
        .any(|w| w.eq_ignore_ascii_case(needle_lower))
}

/// Path basename after the last `/` or `\`.
fn basename_bytes(arg: &[u8]) -> &[u8] {
    match arg.iter().rposition(|&b| b == b'/' || b == b'\\') {
        Some(idx) => &arg[idx + 1..],
        None => arg,
    }
}

fn is_space_or_control(b: &u8) -> bool {
    b.is_ascii_whitespace() || b.is_ascii_control()
}

/// `argv[0]`: only the part before the first whitespace (processes that rewrite their title into
/// one space-separated string never expose anything beyond the first token), then its basename.
fn argv0_name(argv0: &[u8]) -> &[u8] {
    let end = argv0
        .iter()
        .position(is_space_or_control)
        .unwrap_or(argv0.len());
    basename_bytes(&argv0[..end])
}

/// A pure Python module name (`hermes_cli`, `pkg.module`): never a flag, never free text.
fn is_plain_module_name(token: &[u8]) -> bool {
    !token.is_empty()
        && token.len() <= MAX_MODULE_NAME_LEN
        && !token.starts_with(b"-")
        && token
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
}

/// Test whether the *entrypoint* of a NUL-separated `argv` prefix names `needle`
/// (ASCII case-insensitive substring). Pure function; at most [`ENTRYPOINT_PREFIX_LIMIT`] bytes
/// of `raw_cmdline_prefix` are considered.
///
/// Strictly inspects only:
/// - `argv[0]` (basename of its first whitespace-free token),
/// - `argv[1]` if it does not start with `'-'` and its basename contains no whitespace (script
///   path, e.g. `node /usr/local/bin/claude`),
/// - or, for `argv[1] == "-m"` (Python module invocation), `argv[2]` only if it is a pure module
///   name (no whitespace, not starting with `'-'`, <= 64 bytes).
///
/// Anything after another flag (`-p`, `-c`, `-e`, `--prompt`, ...) or after `argv[1]`
/// (`argv[2]` for `-m`) is never inspected, so inline prompts and CLI arguments are never tested.
pub fn argv_entrypoint_matches(raw_cmdline_prefix: &[u8], needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let needle_lower = needle.to_ascii_lowercase();
    let needle_lower = needle_lower.as_bytes();
    let bounded = &raw_cmdline_prefix[..raw_cmdline_prefix.len().min(ENTRYPOINT_PREFIX_LIMIT)];
    let mut args = bounded.split(|&b| b == 0);

    let Some(argv0) = args.next() else {
        return false;
    };
    if ascii_contains_ci(argv0_name(argv0), needle_lower) {
        return true;
    }

    let Some(argv1) = args.next() else {
        return false;
    };
    if argv1 == b"-m" {
        return args.next().is_some_and(|argv2| {
            is_plain_module_name(argv2) && ascii_contains_ci(argv2, needle_lower)
        });
    }
    if argv1.is_empty() || argv1.starts_with(b"-") {
        return false;
    }
    let script = basename_bytes(argv1);
    !script.iter().any(is_space_or_control) && ascii_contains_ci(script, needle_lower)
}

/// Test whether process `pid` runs an executable/entrypoint named like `needle`
/// (ASCII case-insensitive substring).
///
/// Inspects only the process name, the executable basename, and a bounded argv entrypoint
/// prefix; it never evaluates or retains CLI flags or prompt arguments. Order: process name
/// (`comm`), then the executable basename (`/proc/<pid>/exe` on Linux), and only if neither
/// matches, at most [`ENTRYPOINT_PREFIX_LIMIT`] bytes of the argument vector evaluated via
/// [`argv_entrypoint_matches`] (on Linux read directly from `/proc/<pid>/cmdline`). On
/// non-Linux platforms `sysinfo` reads the process argv transiently into its own process table
/// before the bounded prefix is taken; that table is dropped when this function returns. The
/// data is only tested and never returned or stored.
pub fn exec_name_matches(pid: u32, needle: &str) -> bool {
    if pid == 0 || needle.is_empty() {
        return false;
    }
    let needle_lower = needle.to_ascii_lowercase();
    if inspect_pid(pid)
        .and_then(|info| info.comm)
        .is_some_and(|comm| ascii_contains_ci(comm.as_bytes(), needle_lower.as_bytes()))
    {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        use std::io::Read;
        if let Ok(target) = std::fs::read_link(format!("/proc/{pid}/exe"))
            && strip_deleted_suffix(target)
                .file_name()
                .is_some_and(|name| {
                    ascii_contains_ci(name.as_encoded_bytes(), needle_lower.as_bytes())
                })
        {
            return true;
        }
        let Ok(file) = std::fs::File::open(format!("/proc/{pid}/cmdline")) else {
            return false;
        };
        let mut prefix = Vec::with_capacity(ENTRYPOINT_PREFIX_LIMIT);
        if file
            .take(ENTRYPOINT_PREFIX_LIMIT as u64)
            .read_to_end(&mut prefix)
            .is_err()
        {
            return false;
        }
        argv_entrypoint_matches(&prefix, needle)
    }
    #[cfg(not(target_os = "linux"))]
    {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
        let Ok(mut sys) = System::new() else {
            return false;
        };
        let target = Pid::from_u32(pid);
        // `sysinfo` loads the argument vector into its own process table on these platforms;
        // only `cmd[0..=2]` is copied into a bounded prefix and tested via the entrypoint rule.
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[target]),
            true,
            ProcessRefreshKind::nothing()
                .with_exe(UpdateKind::OnlyIfNotSet)
                .with_cmd(UpdateKind::OnlyIfNotSet),
        );
        let Some(proc) = sys.process(target) else {
            return false;
        };
        if proc
            .exe()
            .and_then(|exe| exe.file_name())
            .is_some_and(|name| ascii_contains_ci(name.as_encoded_bytes(), needle_lower.as_bytes()))
        {
            return true;
        }
        let mut prefix: Vec<u8> = Vec::with_capacity(ENTRYPOINT_PREFIX_LIMIT);
        for arg in proc.cmd().iter().take(3) {
            let bytes = arg.as_encoded_bytes();
            let room = ENTRYPOINT_PREFIX_LIMIT.saturating_sub(prefix.len());
            prefix.extend_from_slice(&bytes[..bytes.len().min(room)]);
            if prefix.len() >= ENTRYPOINT_PREFIX_LIMIT {
                break;
            }
            prefix.push(0);
        }
        argv_entrypoint_matches(&prefix, needle)
    }
}

/// Check whether any live process owned by the current user (excluding ourselves) has a process
/// name matching `pred`.
pub fn any_process_matching<F: Fn(&str) -> bool>(pred: F) -> bool {
    let my_pid = std::process::id();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let my_uid = std::fs::metadata("/proc/self")
            .map(|m| m.uid())
            .unwrap_or(u32::MAX);
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return false;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if pid == my_pid {
                continue;
            }
            let Ok(meta) = std::fs::metadata(entry.path()) else {
                continue;
            };
            if meta.uid() != my_uid {
                continue;
            }
            if let Some(info) = inspect_pid(pid)
                && info.alive
                && info.comm.as_deref().is_some_and(&pred)
            {
                return true;
            }
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
        let Ok(mut sys) = System::new() else {
            return false;
        };
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        let self_pid = Pid::from_u32(my_pid);
        sys.processes().iter().any(|(&pid, proc)| {
            pid != self_pid
                && !matches!(proc.status(), ProcessStatus::Zombie | ProcessStatus::Dead)
                && pred(&proc.name().to_string_lossy())
        })
    }
}

/// Scan open file descriptors held by current user's processes beneath `roots` (cached 4s).
/// Returns empty on platforms without `/proc/<pid>/fd`.
pub fn open_files_under(roots: &[PathBuf]) -> OpenFileIndex {
    let mut resolved: Vec<PathBuf> = roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    resolved.sort();
    resolved.dedup();
    if resolved.is_empty() {
        return HashMap::new();
    }

    {
        let guard = OPEN_FILES_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref cached) = *guard
            && cached.roots == resolved
            && cached.at.elapsed().as_secs_f64() < CACHE_TTL_SECS
        {
            return cached.map.clone();
        }
    }

    let map = scan_open_files(&resolved);

    {
        let mut guard = OPEN_FILES_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(CachedScan {
            at: Instant::now(),
            roots: resolved,
            map: map.clone(),
        });
    }
    map
}

#[cfg(target_os = "linux")]
fn strip_deleted_suffix(path: PathBuf) -> PathBuf {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    if let Some(stripped) = bytes.strip_suffix(b" (deleted)") {
        PathBuf::from(OsStr::from_bytes(stripped))
    } else {
        path
    }
}

#[cfg(target_os = "linux")]
fn scan_open_files(roots: &[PathBuf]) -> OpenFileIndex {
    use std::os::unix::fs::MetadataExt;

    let mut found: OpenFileIndex = HashMap::new();
    let my_pid = std::process::id();
    let my_uid = std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(u32::MAX);
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return found;
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Ok(pid) = name_str.parse::<u32>() else {
            continue;
        };
        if pid == my_pid {
            continue;
        }
        let base = entry.path();
        let Ok(meta) = std::fs::metadata(&base) else {
            continue;
        };
        if meta.uid() != my_uid {
            continue;
        }
        let Ok(fds) = std::fs::read_dir(base.join("fd")) else {
            continue;
        };
        let mut comm: Option<String> = None;
        for fd in fds.flatten() {
            let Ok(target) = std::fs::read_link(fd.path()) else {
                continue;
            };
            if !target.is_absolute() {
                continue;
            }
            // `/proc/<pid>/fd/*` readlink already yields the kernel canonical dentry path;
            // only strip an optional `" (deleted)"` suffix. Never canonicalize unrelated FDs.
            let clean = strip_deleted_suffix(target);
            if !roots.iter().any(|r| clean.starts_with(r)) {
                continue;
            }
            let proc_name = comm
                .get_or_insert_with(|| proc_comm(pid).unwrap_or_default())
                .clone();
            let holders = found.entry(clean).or_default();
            if !holders.iter().any(|h| h.pid == pid) {
                holders.push(OpenFileHolder {
                    pid,
                    comm: proc_name,
                });
            }
        }
    }
    found
}

#[cfg(not(target_os = "linux"))]
fn scan_open_files(_roots: &[PathBuf]) -> OpenFileIndex {
    HashMap::new()
}

#[cfg(test)]
mod tests {
    //! Synthetic argv fixtures only (no real process command lines).
    use super::*;

    #[test]
    fn entrypoint_script_path_ignores_prompt_flags() {
        let raw = b"node\0/usr/local/bin/claude\0-p\0CANARY_SECRET_PROMPT\0";
        assert!(argv_entrypoint_matches(raw, "claude"));
        assert!(argv_entrypoint_matches(raw, "CLAUDE"));
        assert!(argv_entrypoint_matches(raw, "node"));
        assert!(!argv_entrypoint_matches(raw, "canary"));
        assert!(!argv_entrypoint_matches(raw, "secret"));
        assert!(!argv_entrypoint_matches(raw, "prompt"));
        // Only the basename of the script path is inspected, never its directories.
        assert!(!argv_entrypoint_matches(raw, "local"));
    }

    #[test]
    fn entrypoint_python_module_only_inspects_module_name() {
        let raw = b"python3\0-m\0hermes_cli\0--prompt\0CANARY_SECRET\0";
        assert!(argv_entrypoint_matches(raw, "hermes"));
        assert!(!argv_entrypoint_matches(raw, "canary"));
        assert!(!argv_entrypoint_matches(raw, "prompt"));
        // `-m` followed by free text, a flag or an over-long token is never a module name.
        assert!(!argv_entrypoint_matches(
            b"python3\0-m\0hermes CANARY\0",
            "hermes"
        ));
        assert!(!argv_entrypoint_matches(
            b"python3\0-m\0--hermes\0",
            "hermes"
        ));
        let long_module = format!("python3\0-m\0hermes{}\0", "x".repeat(64));
        assert!(!argv_entrypoint_matches(long_module.as_bytes(), "hermes"));
    }

    #[test]
    fn entrypoint_never_inspects_inline_shell_or_eval_arguments() {
        assert!(!argv_entrypoint_matches(
            b"bash\0-c\0claude --secret CANARY\0",
            "claude"
        ));
        assert!(!argv_entrypoint_matches(
            b"node\0-e\0require('claude')\0",
            "claude"
        ));
        assert!(!argv_entrypoint_matches(
            b"python3\0-c\0import hermes_cli\0",
            "hermes"
        ));
        // Arguments after the script path are never inspected.
        assert!(!argv_entrypoint_matches(
            b"node\0/opt/app/main.js\0claude\0",
            "claude"
        ));
        // A free-text positional first argument (e.g. an inline prompt) is never matched.
        assert!(!argv_entrypoint_matches(
            b"someagent\0fix the claude bug\0",
            "claude"
        ));
        assert!(!argv_entrypoint_matches(
            b"someagent\0see /tmp/claude notes\0",
            "claude"
        ));
        // Rewritten single-string process titles only expose their first token.
        assert!(argv_entrypoint_matches(
            b"claude --resume CANARY\0",
            "claude"
        ));
        assert!(!argv_entrypoint_matches(
            b"claude --resume CANARY\0",
            "canary"
        ));
        // Windows-style paths use the basename after the last backslash.
        assert!(argv_entrypoint_matches(
            b"C:\\nodejs\\node.exe\0C:\\tools\\claude.js\0",
            "claude"
        ));
    }

    #[test]
    fn entrypoint_is_bounded_to_prefix_limit() {
        let mut raw = vec![b'a'; ENTRYPOINT_PREFIX_LIMIT];
        raw.extend_from_slice(b"claude\0");
        assert!(!argv_entrypoint_matches(&raw, "claude"));
        assert!(!argv_entrypoint_matches(b"", "claude"));
        assert!(!argv_entrypoint_matches(b"claude\0", ""));
    }

    #[test]
    fn exec_name_matches_rejects_invalid_and_unknown_names() {
        assert!(!exec_name_matches(0, "claude"));
        assert!(!exec_name_matches(std::process::id(), ""));
        assert!(!exec_name_matches(
            std::process::id(),
            "CANARY_NOT_A_PROCESS_NAME"
        ));
    }

    // -----------------------------------------------------------------------------------------
    // Start-time comparison (SYNTHETIC values only; explicit `HostOs`)
    // -----------------------------------------------------------------------------------------

    use StartTimeMatch::{Match, Mismatch, Unverifiable};

    /// 2026-12-16 20:45:03 UTC, a Wednesday.
    fn t0() -> i64 {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 16)
            .unwrap()
            .and_hms_opt(20, 45, 3)
            .unwrap()
            .and_utc()
            .timestamp()
    }

    fn no_local(_: NaiveDateTime) -> Vec<i64> {
        Vec::new()
    }

    fn check(recorded: Option<&str>, actual: i64, os: HostOs) -> StartTimeMatch {
        start_time_matches_with(recorded, Some(&actual.to_string()), os, no_local)
    }

    #[test]
    fn linux_start_ticks_stay_strict() {
        let os = HostOs::Linux;
        for (recorded, actual, expected) in [
            (Some("123456"), Some("123456"), Match),
            (Some(" 123456\n"), Some("123456"), Match),
            (Some("123456"), Some("123457"), Mismatch),
            (Some("123457"), Some("123456"), Mismatch),
            // Not a tick count: never a mismatch from a parse failure.
            (
                Some("Wed Dec 16 20:45:03 2026"),
                Some("123456"),
                Unverifiable,
            ),
            (Some("123456.0"), Some("123456"), Unverifiable),
            (Some("-123456"), Some("123456"), Unverifiable),
            (Some("CANARY garbage"), Some("123456"), Unverifiable),
            (Some(""), Some("123456"), Unverifiable),
            (None, Some("123456"), Unverifiable),
            (Some("123456"), None, Unverifiable),
            (Some("123456"), Some("x"), Unverifiable),
        ] {
            assert_eq!(
                start_time_matches(recorded, actual, os),
                expected,
                "{recorded:?} vs {actual:?}"
            );
        }
    }

    #[test]
    fn macos_lstart_matches_within_two_seconds() {
        let os = HostOs::Macos;
        let lstart = Some("Wed Dec 16 20:45:03 2026");
        for (delta, expected) in [
            (0, Match),
            (1, Match),
            (2, Match),
            (-2, Match),
            (3, Unverifiable),
            (-3, Unverifiable),
            (86_400, Unverifiable),
        ] {
            assert_eq!(check(lstart, t0() + delta, os), expected, "delta {delta}");
        }
    }

    #[test]
    fn macos_lstart_is_parsed_tolerantly() {
        let os = HostOs::Macos;
        for text in [
            "Wed Dec 16 20:45:03 2026",
            "Wed Dec 16 20:45:03 2026\n",
            "  Wed  Dec   16    20:45:03\t2026  ",
            "wed DEC 16 20:45:03 2026",
            "Wednesday December 16 20:45:03 2026",
            "Dec 16 20:45:03 2026",
            "Wed Dec 16 20:45:3 2026",
        ] {
            assert_eq!(check(Some(text), t0(), os), Match, "{text:?}");
        }
        // Single-digit days as printed by `%e` (space padded).
        let early = chrono::NaiveDate::from_ymd_opt(2026, 12, 6)
            .unwrap()
            .and_hms_opt(8, 5, 9)
            .unwrap()
            .and_utc()
            .timestamp();
        assert_eq!(check(Some("Sun Dec  6 08:05:09 2026"), early, os), Match);
    }

    #[test]
    fn macos_lstart_garbage_is_unverifiable_never_mismatch() {
        let os = HostOs::Macos;
        for text in [
            "Thu Dec 16 20:45:03 2026", // weekday disagrees with the date
            "Mi Dez 16 20:45:03 2026",  // not English
            "Wed Dec 32 20:45:03 2026", // no such day
            "Wed Feb 30 20:45:03 2026", // no such date
            "Wed Dec 16 25:45:03 2026", // no such hour
            "Wed Dec 16 20:45 2026",    // no seconds
            "Wed Dec 16 20:45:03:01 2026",
            "Wed Dec 16 20:45:03 26", // two-digit year
            "Wed Dec 16 20:45:03 2026 UTC",
            "Wed Dec 16 2026",
            "CANARY_CORE_SET_GARBAGE",
            "-1797431103",
            "1.797e9",
        ] {
            assert_eq!(check(Some(text), t0(), os), Unverifiable, "{text:?}");
        }
        assert_eq!(check(None, t0(), os), Unverifiable);
        assert_eq!(
            start_time_matches_with(Some("Wed Dec 16 20:45:03 2026"), None, os, no_local),
            Unverifiable
        );
        assert_eq!(
            start_time_matches_with(Some("Wed Dec 16 20:45:03 2026"), Some("0"), os, no_local),
            Unverifiable,
            "implausible process start"
        );
    }

    #[test]
    fn macos_lstart_checks_utc_and_local_time_and_needs_a_unique_hit() {
        let os = HostOs::Macos;
        let actual = t0().to_string();
        // Local time zone UTC+01:00: the wall clock shows 21:45:03.
        let plus_one = |n: NaiveDateTime| vec![n.and_utc().timestamp() - 3600];
        assert_eq!(
            start_time_matches_with(
                Some("Wed Dec 16 21:45:03 2026"),
                Some(&actual),
                os,
                plus_one
            ),
            Match
        );
        // The same text without that local zone matches nothing.
        assert_eq!(
            start_time_matches_with(
                Some("Wed Dec 16 21:45:03 2026"),
                Some(&actual),
                os,
                no_local
            ),
            Unverifiable
        );
        // Local zone equal to UTC: one instant, a unique hit.
        let utc_local = |n: NaiveDateTime| vec![n.and_utc().timestamp()];
        assert_eq!(
            start_time_matches_with(
                Some("Wed Dec 16 20:45:03 2026"),
                Some(&actual),
                os,
                utc_local
            ),
            Match
        );
        // Two different instants within the tolerance: not unique.
        let near = |n: NaiveDateTime| vec![n.and_utc().timestamp() + 1];
        assert_eq!(
            start_time_matches_with(Some("Wed Dec 16 20:45:03 2026"), Some(&actual), os, near),
            Unverifiable
        );
        // DST fold: two local instants, only one of them matches.
        let fold = |n: NaiveDateTime| {
            let t = n.and_utc().timestamp();
            vec![t - 3600, t - 7200]
        };
        assert_eq!(
            start_time_matches_with(Some("Wed Dec 16 21:45:03 2026"), Some(&actual), os, fold),
            Match
        );
    }

    #[test]
    fn plain_numbers_are_seconds_or_milliseconds() {
        for os in [HostOs::Macos, HostOs::Windows] {
            let t = t0();
            for (recorded, expected) in [
                (t.to_string(), Match),
                ((t + 2).to_string(), Match),
                ((t - 2).to_string(), Match),
                ((t + 3).to_string(), Mismatch),
                ((t - 3600).to_string(), Mismatch),
                (format!("{t}.5"), Match),
                (format!("{t}000"), Match),
                (format!("{t}999"), Match),
                (format!("{}000", t + 3), Mismatch),
                // Implausible: neither seconds nor milliseconds since 2000..2100.
                ("12345".to_string(), Unverifiable),
                ("99999999999999999999".to_string(), Unverifiable),
                ("0".to_string(), Unverifiable),
            ] {
                assert_eq!(check(Some(&recorded), t, os), expected, "{os:?} {recorded}");
            }
        }
    }

    #[test]
    fn pid_reuse_is_detected_from_registry_timestamps() {
        let start = Some(t0() as f64);
        let t = t0() as f64;
        // Registry written well before the running process started: PID reuse.
        assert!(predates_process_start(&[Some(t - 3600.0), None], start));
        assert!(predates_process_start(&[Some(t - 2.5)], start));
        // Within the tolerance or after the start: no proof.
        assert!(!predates_process_start(&[Some(t - 2.0)], start));
        assert!(!predates_process_start(&[Some(t + 0.5)], start));
        // The latest known stamp decides (`updatedAt` after the start).
        assert!(!predates_process_start(
            &[Some(t - 3600.0), Some(t + 60.0)],
            start
        ));
        // Unknown stamps or unknown start prove nothing.
        assert!(!predates_process_start(&[None, None], start));
        assert!(!predates_process_start(&[Some(f64::NAN)], start));
        assert!(!predates_process_start(&[Some(t - 3600.0)], None));
        assert!(!predates_process_start(&[Some(t - 3600.0)], Some(0.0)));
    }

    #[test]
    fn start_epoch_of_this_process_is_plausible() {
        let info = inspect_pid(std::process::id()).expect("own process is inspectable");
        let start = start_epoch_secs(&info).expect("own start time is known");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        assert!(start <= now + START_TIME_TOLERANCE_SECS, "{start} > {now}");
        assert!(
            now - start < 86_400.0,
            "test process started {start}, now {now}"
        );
    }
}
