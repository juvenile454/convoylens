//! `convoylens`: diagnostics, JSON export and scan timing on the ConvoyLens adapters.
//!
//! `--doctor` (the default) and `--bench` print aggregate metadata counts and timings only;
//! `--json` prints the serialized metadata-only `CollectionSnapshot` (no prompt or secret content).
//!
//! Scan home precedence: `--home` > `CONVOYLENS_HOME` > OS home directory. Agent environment
//! variables (e.g. `CODEX_HOME`) are honoured only for the OS home, never for an isolated home.
//! Data directory precedence (read-only use for the price catalog and the custom locations of
//! `settings.json`): `CONVOYLENS_DATA_DIR` >
//! isolated `<home>/Data/convoylens` (when `--home` / `CONVOYLENS_HOME` is set) > OS default.
//! The central `convoylens_core::paths` validation rejects overrides with symlink components or
//! overlapping monitored agent roots (e.g. `~/.claude`, `~`). Custom locations are loaded and
//! validated by `convoylens_adapters::locations::custom::bootstrap_custom_locations`, the
//! function the desktop start uses; nothing is ever written.

use convoylens_adapters::locations::custom::{
    bootstrap_custom_locations, custom_location_conflict_notice, env_with_custom,
};
use convoylens_adapters::{AdapterRegistry, MetadataCache, ScanEnv};
use convoylens_core::health::{
    doctor_report_with_home, environment_notes, sanitize_diagnostic_text,
};
use convoylens_core::paths::{
    DataDirResolution, ENV_HOME, absolutize_custom_home, price_catalog_path_in,
    resolve_data_dir_with_home,
};
use convoylens_core::prices::PriceCatalog;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
Usage: convoylens [--home <dir>] [--doctor | --json | --bench]

Reads the local session stores of AI coding agents. Read-only, metadata only.

Modes:
  --doctor        Per-adapter diagnostics table (default)
  --json          Metadata-only JSON snapshot
  --bench         Scan timing, cold and warm

Options:
  --home <dir>    Scan an isolated home instead of your own
  -h, --help      Show this help
  -V, --version   Show the version

Environment:
  CONVOYLENS_HOME      Isolated scan home (--home wins)
  CONVOYLENS_DATA_DIR  Absolute path of the ConvoyLens data directory";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Bench,
    Doctor,
    Json,
}

impl Mode {
    fn flag(self) -> &'static str {
        match self {
            Mode::Bench => "--bench",
            Mode::Doctor => "--doctor",
            Mode::Json => "--json",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CliArgs {
    home: Option<PathBuf>,
    mode: Mode,
    help: bool,
    version: bool,
}

fn parse_args(args: &[String]) -> Result<CliArgs, String> {
    let mut home: Option<PathBuf> = None;
    let mut mode: Option<Mode> = None;
    let mut help = false;
    let mut version = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--home" => {
                let Some(val) = args
                    .get(i + 1)
                    .filter(|v| !v.is_empty() && !v.starts_with('-'))
                else {
                    return Err("--home requires a directory path".to_string());
                };
                if home.is_some() {
                    return Err("--home may only be given once".to_string());
                }
                home = Some(PathBuf::from(val));
                i += 2;
            }
            flag @ ("--doctor" | "--json" | "--bench") => {
                let next = match flag {
                    "--json" => Mode::Json,
                    "--bench" => Mode::Bench,
                    _ => Mode::Doctor,
                };
                match mode {
                    Some(prev) if prev != next => {
                        return Err(format!(
                            "conflicting mode flags {} and {} (choose one)",
                            prev.flag(),
                            next.flag()
                        ));
                    }
                    Some(_) => return Err(format!("{flag} may only be given once")),
                    None => mode = Some(next),
                }
                i += 1;
            }
            "--help" | "-h" => {
                help = true;
                i += 1;
            }
            "--version" | "-V" => {
                version = true;
                i += 1;
            }
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    Ok(CliArgs {
        home,
        mode: mode.unwrap_or(Mode::Doctor),
        help,
        version,
    })
}

/// Replace the default panic hook: print only the sanitized source location
/// (`file:line:column`, home directory redacted) to stderr — NEVER the panic payload, which
/// could contain slices of parsed agent data (paths, identifiers, parser input).
fn install_sanitized_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let home = dirs::home_dir();
        match info.location() {
            Some(loc) => {
                let file = sanitize_diagnostic_text(loc.file(), home.as_deref());
                eprintln!(
                    "convoylens: internal error (panic) at {file}:{}:{}",
                    loc.line(),
                    loc.column()
                );
            }
            None => eprintln!("convoylens: internal error (panic) at an unknown location"),
        }
    }));
}

fn main() -> ExitCode {
    install_sanitized_panic_hook();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_args(&raw) {
        Ok(cli) => cli,
        Err(msg) => {
            eprintln!("Error: {msg}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    if cli.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if cli.version {
        println!("convoylens {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    // Scan home precedence: --home > CONVOYLENS_HOME > OS home directory. The isolated home is
    // made absolute and must stay local in raw and absolute form (UNC/device/verbatim refused
    // before any file system access).
    let custom_home = match cli.home.or_else(|| {
        std::env::var_os(ENV_HOME)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }) {
        Some(h) => match absolutize_custom_home(&h) {
            Ok(abs) => Some(abs),
            Err(reason) => {
                eprintln!("Error: {reason}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };
    let Some(home) = custom_home.clone().or_else(dirs::home_dir) else {
        eprintln!("Error: unable to determine home directory; pass --home <dir>");
        return ExitCode::FAILURE;
    };

    // Data directory: never falls back to the real user home when an isolated home or an
    // explicit (even invalid) CONVOYLENS_DATA_DIR is configured.
    let data_dir = match resolve_data_dir_with_home(custom_home.as_deref()) {
        DataDirResolution::Resolved(dir) => Some(dir),
        DataDirResolution::InvalidOverride(reason) => {
            eprintln!("Error: invalid data directory configuration: {reason}");
            return ExitCode::FAILURE;
        }
        DataDirResolution::Unavailable => None,
    };

    let registry = AdapterRegistry::all();
    let base_env = if custom_home.is_some() {
        ScanEnv::isolated(&home)
    } else {
        ScanEnv::real(&home)
    };
    // The custom locations of `settings.json` in the resolved data
    // directory (the isolated one for `--home` / `CONVOYLENS_HOME`), read-only and validated by
    // the same function as the desktop start. The CLI never writes.
    let bootstrap = bootstrap_custom_locations(&registry, &base_env, data_dir.as_deref());
    // Like every other unsafe data directory: stop instead of reading settings or prices from
    // a folder that belongs to an agent.
    if bootstrap.data_dir_conflict {
        eprintln!(
            "Error: the data directory overlaps a monitored agent directory. Set CONVOYLENS_DATA_DIR to another absolute folder."
        );
        return ExitCode::FAILURE;
    }
    if bootstrap.custom_conflict {
        eprintln!(
            "Error: {}",
            custom_location_conflict_notice(&bootstrap.culprits)
        );
        return ExitCode::FAILURE;
    }
    let env = env_with_custom(&base_env, &bootstrap.validated.map);
    let location_warnings = bootstrap.validated.warnings;

    match cli.mode {
        Mode::Doctor => {
            let cache = MetadataCache::in_memory();
            let snap = registry.collect_snapshot_with_env(&env, None, Some(&cache));
            let catalog = match data_dir.as_deref() {
                Some(dir) => PriceCatalog::load(Some(price_catalog_path_in(dir)), BTreeMap::new()),
                None => PriceCatalog::in_memory(BTreeMap::new()),
            };
            // Load warnings name adapters and reasons only (never a path); custom locations
            // appear redacted like every external location.
            let mut notes = location_warnings;
            notes.extend(environment_notes(
                catalog.catalog_age_days(snap.collected_at),
            ));
            println!("{}", doctor_report_with_home(&snap, &notes, Some(&home)));
        }
        Mode::Json => {
            let cache = MetadataCache::in_memory();
            let mut snap = registry.collect_snapshot_with_env(&env, None, Some(&cache));
            // Load warnings first, like the desktop payload.
            snap.warnings.splice(0..0, location_warnings);
            // Hidden task labels stay hidden, like in the desktop export.
            if !bootstrap.settings.show_task_labels {
                for session in &mut snap.sessions {
                    session.task_label = None;
                }
            }
            // Shareable output: home as `~`, external locations as labels.
            let shareable = registry.shareable_snapshot_json(&snap, &env);
            match shareable.and_then(|value| serde_json::to_string_pretty(&value)) {
                Ok(text) => println!("{text}"),
                Err(err) => {
                    eprintln!("Error: failed to serialize snapshot: {err}");
                    return ExitCode::FAILURE;
                }
            }
        }
        Mode::Bench => {
            // Cold run (fresh empty in-memory cache)
            let cache = MetadataCache::in_memory();
            let cold = registry.collect_snapshot_with_env(&env, None, Some(&cache));
            // Warm run 1 & 2 (populated in-memory cache)
            let warm1 = registry.collect_snapshot_with_env(&env, None, Some(&cache));
            let warm2 = registry.collect_snapshot_with_env(&env, None, Some(&cache));

            println!("ConvoyLens {} scan benchmark", env!("CARGO_PKG_VERSION"));
            println!("Home: {}", home.display());
            println!(
                "Cold scan:  {:7.2} ms  ({} sessions, {} warnings)",
                cold.total_duration_ms,
                cold.sessions.len(),
                cold.warnings.len()
            );
            println!(
                "Warm scan 1:{:7.2} ms  (fingerprint match: {})",
                warm1.total_duration_ms,
                warm1.fingerprint == cold.fingerprint
            );
            println!(
                "Warm scan 2:{:7.2} ms  (fingerprint match: {})",
                warm2.total_duration_ms,
                warm2.fingerprint == cold.fingerprint
            );
            println!("\nPer-adapter breakdown (cold -> warm):");
            for (c, w) in cold.adapters.iter().zip(warm2.adapters.iter()) {
                println!(
                    "  {:<14} {:>8}  {:>5} sessions   cold {:7.2} ms  ->  warm {:6.2} ms",
                    c.display_name,
                    if c.detected { "detected" } else { "absent" },
                    c.session_count,
                    c.duration_ms,
                    w.duration_ms
                );
            }
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_modes_home_and_rejects_conflicts() {
        let cli = parse_args(&args(&["--home", "/synthetic/home", "--doctor"])).unwrap();
        assert_eq!(cli.mode, Mode::Doctor);
        assert_eq!(cli.home, Some(PathBuf::from("/synthetic/home")));

        assert_eq!(parse_args(&args(&[])).unwrap().mode, Mode::Doctor);
        assert_eq!(parse_args(&args(&["--bench"])).unwrap().mode, Mode::Bench);
        assert_eq!(parse_args(&args(&["--json"])).unwrap().mode, Mode::Json);
        assert!(parse_args(&args(&["--help"])).unwrap().help);
        assert!(parse_args(&args(&["--version"])).unwrap().version);
        assert!(parse_args(&args(&["-V"])).unwrap().version);

        let err = parse_args(&args(&["--doctor", "--json"])).unwrap_err();
        assert!(err.contains("conflicting"));
        assert!(parse_args(&args(&["--json", "--doctor"])).is_err());
        assert!(parse_args(&args(&["--json", "--json"])).is_err());
        assert!(parse_args(&args(&["--bench", "--doctor"])).is_err());
        assert!(parse_args(&args(&["--home"])).is_err());
        assert!(parse_args(&args(&["--home", "--json"])).is_err());
        assert!(parse_args(&args(&["--home", "-V"])).is_err());
        assert!(parse_args(&args(&["--home", "/a", "--home", "/b"])).is_err());
        assert!(parse_args(&args(&["--bogus"])).is_err());
    }
}
