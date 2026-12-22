# Security Policy

## Reporting a vulnerability

Please report suspected vulnerabilities **privately** through
[GitHub Security Advisories](https://github.com/juvenile454/convoylens/security/advisories/new)
on `juvenile454/convoylens`. If the form is not available to you, write to
timosdevstudio@web.de. Do not open a public issue for an unfixed vulnerability.

Include the ConvoyLens version (shown in the **Sources & diagnostics** view), your
operating system, and the smallest steps that reproduce the problem. **Do not attach real agent
logs, prompts, tokens or unredacted diagnostics.** A synthetic reproduction is enough. Only the
latest `0.1.x` release is supported.

## What ConvoyLens is, and what it trusts

ConvoyLens is a local desktop app for a single user. It reads metadata that AI coding agents
already store in that user's home directory and shows it in a window. It has no server, no
account system and no telemetry.

**Trust boundary.** ConvoyLens trusts the operating system, the logged-in user's own files and the
Rust and npm dependencies pinned in its lockfiles. It treats the *contents* of monitored agent
files as untrusted input: they can be corrupt, truncated, oversized or malicious. A malformed
file must never crash a scan or leak the file's text. Many parse failures produce a sanitized
warning; invalid optional metadata may be skipped without one.

## Boundaries

| Boundary | What ConvoyLens does |
|---|---|
| **Read-only toward agents** | No LLM calls, no proxy, no instrumentation. ConvoyLens never writes, checkpoints or creates files in a monitored agent's directory. The one exception is SQLite's own reader protocol: for an active WAL database whose `-wal` and `-shm` files already exist, SQLite records a reader mark in that existing `-shm` file; the `.db` and `-wal` files stay unchanged. Adapters deserialize into typed allowlist structs of metadata and numeric counters. Prompts, message bodies, system prompts and credentials are never retained, stored, cached or exported. ConvoyLens does display the short session titles that agents generate themselves (and, for Claude Code subagents, optional, switchable task labels) so sessions stay identifiable. Such titles can hint at what a session was about. |
| **SQLite access** | Agent databases are opened with `SQLITE_OPEN_READ_ONLY`, `PRAGMA query_only = ON`. `busy_timeout = 500` applies to the regular read-only path, not to the `immutable=1` path. A WAL database whose `-wal` file is absent or empty, and that does not already have both a `-wal` and a `-shm` file, is opened directly with `mode=ro&immutable=1`, so no `-wal` or `-shm` file is created inside an agent's directory. For an active WAL database whose `-wal` and `-shm` files already exist, SQLite uses a regular read-only open and records a reader mark in the existing `-shm` shared-memory index (see the row above). A fallback from a failed regular open to `immutable=1` happens only if neither the `-wal` nor the rollback journal is non-empty. A non-empty `-wal` without a `-shm` index is refused with a warning rather than risking stale data or a new sidecar file. Reads through views, triggers, generated columns and virtual tables are refused, and on Unix databases or sidecars with more than one hard link are refused. SQLite errors are reported only as a fixed category, never as SQLite's own error text. |
| **File admission** | Agent files are opened only through one admission module: regular files only, no symbolic links or Windows reparse points below an agent location. Adapters look only for the files of their documented formats, and a central denylist of credential, configuration and conversation file names is refused for every location, including a file the user selects. Agent configuration files are never read. Locations come only from defaults, allowlisted environment variables and custom locations added through the backend's native dialog. On Windows, network and device paths and paths without a drive letter from variables or custom locations are refused before any file system access; Linux and macOS have no such path syntax. |
| **Process liveness** | Process checks compare a name with the process name, the executable basename and a bounded entrypoint prefix of at most 256 bytes (the basename of `argv[0]`, the basename of a non-option `argv[1]` without whitespace, or the module after `-m`). Nothing after that entrypoint is inspected and no argument text is kept; a positional first argument can be mistaken for an entrypoint. On macOS and Windows, `sysinfo` loads process arguments into a transient table before that bounded prefix is checked. |
| **Own writes** | Only the validated data directory (`settings.json`, `openrouter-prices.json`, `cache.db`, plus SQLite's `cache.db-wal`/`cache.db-shm` and short-lived atomic temporary files in that directory) and an export file chosen in the native save dialog. |
| **Data directory** | `CONVOYLENS_DATA_DIR` must be absolute, contain no user-owned symlink components (root-owned OS symlinks such as macOS `/var` → `/private/var` are permitted) and not overlap a monitored agent root, your home directory or `/`. With an invalid override the desktop app does not persist settings, the cache or the price catalog and keeps that state in memory without touching real user data; an explicitly chosen export is still written. `convoylens` stops with an error instead. |
| **Cache** | `cache.db` carries the SQLite `application_id` `CLC1`. ConvoyLens deletes or rebuilds it only when it is positively identified as its own cache and its schema version is not newer. Foreign databases, foreign non-SQLite files, symlinks and `CLC1`-stamped caches whose version is newer or cannot be determined, including corrupt ones, are never deleted; ConvoyLens then uses an in-memory cache. |
| **Export** | `export_view` opens the native save dialog in the Rust backend. The webview has no `dialog:allow-save` permission and cannot pass a free write path. The backend refuses a destination that is a symbolic link or whose immediate parent folder is one, checks the resolved destination against monitored agent directories and the ConvoyLens data directory, and writes through a temporary file in the destination folder with mode `0o600` on Unix. CSV cells are escaped against spreadsheet formula injection. |
| **Network** | One optional request, started by **Refresh Prices**: `https://openrouter.ai/api/v1/models`, HTTPS only, no redirects (`max_redirects(0)`), 20 s timeout, 8 MB response limit. Nothing is sent about your sessions. |
| **WebView** | The window runs with `"incognito": true` to minimize persistent WebView caches, under a restrictive Content Security Policy (`default-src 'self'`, no plugin objects, framing denied). The frontend uses no `localStorage` or `IndexedDB`. The capability set grants only `core:default` and revealing an item in the file manager. The OS WebView (WebKitGTK, WKWebView or WebView2) is a platform component outside ConvoyLens's guarantees. |
| **Diagnostics** | A custom panic hook in the desktop app and the CLI prints only `file:line:column` with the home path redacted, never the panic payload. Adapter panics become fixed, generic warnings. The doctor report, UI warnings, `source_health[].detail` and `convoylens --json` show home paths as `~` and search locations outside the home as an origin label such as `<outside home: CODEX_HOME>`. The doctor report also handles a Windows home in WSL notation. `convoylens --json` additionally contains session metadata such as working directories, where paths in other spellings or outside the home and the search locations are not redacted; on Windows, case is matched for ASCII letters only. |

ConvoyLens cannot promise that a diagnostics report contains nothing sensitive. File names,
project directory names and model identifiers can still appear. **Review a report before you
post it in a public issue.**

For the per-agent field lists and the canary test method, see [docs/PRIVACY.md](docs/PRIVACY.md).

## Dependency audit status

- Audit of version 0.1.0 (2026-12-22): `cargo audit` found no vulnerabilities
  and four warnings about unmaintained crates without a fixed upgrade: `chrono` (a direct
  dependency, used for timestamps; RUSTSEC-2026-0543) and `zbus_names`, `zvariant` and
  `zvariant_derive` (transitive, Linux desktop stack; RUSTSEC-2026-0370 to 0372). `npm audit`
  and `npm audit --omit=dev` in `apps/desktop` found 0 vulnerabilities.
- **CI:** the job `security-audit` runs `cargo audit` and `npm audit` (production dependencies and
  the full tree) on every push to `main`, every pull request and weekly.
- The third-party inventory is in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), the license
  texts are in [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt).

## Releases and signing

Tagged versions are built by GitHub Actions and published together with a `SHA256SUMS.txt` file.
Verify your download against it. The bundles are community builds:

- macOS bundles are **ad-hoc signed** (`signingIdentity: "-"`) and **not notarized** by Apple.
- Windows installers are **unsigned**.

Operating-system warnings on first launch are expected for these builds. Build from source if you
prefer to verify the code yourself.

## Scope

In scope:

- Any path by which ConvoyLens writes outside its validated data directory or a user-selected
  export file, or modifies a monitored agent's files.
- Bypasses of the symlink, monitored-root or data-directory checks.
- Opening a denylisted file, a file through a link below an agent location, or a network path
  that came from an environment variable or a custom location. (Local links, junctions, mapped
  drives and mounts that point to a network share cannot be detected and are a documented
  limit; see [docs/PRIVACY.md](docs/PRIVACY.md#4-network).)
- Prompt text, message bodies, system prompts, credentials or other forbidden fields reaching
  `cache.db`, an export, a diagnostics report, a warning or the UI.
- Network access beyond the single price refresh, or weakening of its HTTPS and redirect limits.
- Webview capability or IPC problems that let the UI read or write files it should not.
- Crashes or unbounded resource use triggered by crafted agent files.
- Problems in the release workflow or its checksums.

Out of scope:

- Vulnerabilities in the monitored agents themselves, in Tauri, in the OS WebView or in other
  third-party code that ConvoyLens does not make worse (report those upstream).
- Attacks that already require control of the user's account or the ability to edit the user's
  own agent files, beyond the crash and leak cases listed above. This includes a concurrently
  running process of the same user that swaps folders between ConvoyLens's check and its read.
- Expected Gatekeeper or SmartScreen warnings for community builds.
- Cost and token figures that differ from a provider's invoice. They are estimates unless the
  agent recorded them.
