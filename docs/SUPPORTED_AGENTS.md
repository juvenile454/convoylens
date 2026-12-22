# Supported agents: locations, formats and setup

Where ConvoyLens looks for each of its 13 built-in adapters, which on-disk formats it reads and what each format is based on.

- [What each adapter reads](#what-each-adapter-reads)
- [Where ConvoyLens looks](#where-convoylens-looks)
- [Formats and evidence](#formats-and-evidence)
- [Custom locations](#custom-locations)
- [Aider setup](#aider-setup)
- [Known limitations](#known-limitations)

## What each adapter reads

An agent without data on your machine is listed as "Not detected" in **Sources** and costs almost nothing.

| Agent / harness | Tokens | Cache split | Subagents / chains | Live detection | Costs |
|---|:---:|:---:|---|---|---|
| **Hermes** | Yes | Yes | Chains, subagents, forks, crons | Turn leases + delegation PIDs | Recorded |
| **Codex CLI** | Yes | Yes | Subagents | Open rollout file (Linux) | OpenRouter estimate |
| **Claude Code** | Yes | Yes | Nested subagents | Registry PID + process start time | Client estimate (tree) |
| **Grok Build** | Yes | Yes | Task completion links | Registry PID + open file (Linux) | OpenRouter estimate |
| **T3 Code** | Yes (T3 Code ≥ 0.1.0) | Yes (T3 Code ≥ 0.1.0) | Parent threads (T3 Code ≥ 0.1.0), cross-source `wraps` links | `t3code` server PID | OpenRouter estimate |
| **OpenCode** | Yes | Yes | Subagent sessions | — | Recorded |
| **Gemini CLI** | Yes | Cache reads | Subagent sessions | — | OpenRouter estimate |
| **Cursor** *(experimental)* | — | — | Composer sessions, subagent flag, line diffs | — | — |
| **Cline** | Yes | Yes | Subagents (Cline v4) | — | Recorded |
| **Roo Code** *(legacy)* | Yes | Yes | — | — | Recorded |
| **Aider** *(no sessions with upstream logs; see [Aider setup](#aider-setup))* | Yes, if events carry a session ID | Yes, if logged | — | — | Recorded |
| **GitHub Copilot CLI** | Yes | Yes | — | — | Recorded |
| **Antigravity** | Yes | Yes | Subagents + step/error counts | Lock + WAL + process | OpenRouter estimate |

A dash means the agent does not expose that data, or ConvoyLens does not read it. **Costs:** *Recorded* means the agent stores its own cost. After **Refresh Prices**, a session can also get an OpenRouter comparison estimate. This needs a model that is in the OpenRouter catalog without a per-request fee, and known input, output and cache-read tokens (also cache-write tokens if the model charges for them); the table names the estimate only where no recorded cost exists. Estimates are never shown as recorded costs. A status is only set to active on positive evidence; otherwise ConvoyLens falls back to a conservative status based on how recently the session was touched. **Live detection is strongest on Linux**, which uses open file descriptors and `/proc` PID and start-time checks. macOS and Windows check processes through `sysinfo` plus timestamp heuristics and have no open-file detection, so a session there can show as recent rather than running.

- **Cursor is experimental.** Cursor is closed source, and its composer index layouts (workspace `composer.composerData` up to 2.6, global `composer.composerHeaders` in 3.0, the `composerHeaders` table from 3.24) are known only from third-party analyses. ConvoyLens reads only composer header metadata (title, timestamps, mode, line counts, workspace folder) and the folder entry of `workspaceStorage/<id>/workspace.json` (for workspace databases and for headers that name their workspace only by ID); tokens, cost and model are shown as unknown.
- **Roo Code is legacy.** The upstream repository has had no commit since 2026-05-15 (extension 3.53.0). Its task folders are still read.

## Where ConvoyLens looks

`~` is your home directory on every system (`%USERPROFILE%` on Windows). All sources are additive: a variable or a custom location never hides the default location.

| Agent | Default locations | Environment variables | Custom location types |
|---|---|---|---|
| Claude Code | `~/.claude` (`projects/`, `sessions/`) | `CLAUDE_CONFIG_DIR` | Agent folder |
| Codex CLI | `~/.codex` (`sessions/`, `archived_sessions/`, `state_<N>.sqlite`) | `CODEX_HOME`, `CODEX_SQLITE_HOME` | Agent folder, Database folder |
| Grok Build | `~/.grok` (`sessions/`, `active_sessions.json`) | `GROK_HOME` | Agent folder |
| GitHub Copilot CLI | `~/.copilot` (`session-state/`) | `COPILOT_HOME` | Agent folder |
| Aider | no default log; for compatibility `~/.aider/analytics.jsonl`, `~/.config/aider/analytics.jsonl`, `~/.aider.analytics.jsonl` | `AIDER_ANALYTICS_LOG` | Analytics log file |
| Hermes | `~/.hermes` and its `profiles/<name>/`; on Windows also `%LOCALAPPDATA%\hermes` | `HERMES_HOME` (a Hermes home or a profile) | Agent folder |
| T3 Code | `~/.t3/userdata` | `T3CODE_HOME` (the folder that holds `userdata`) | Data folder (the folder that holds `userdata`) |
| OpenCode | `~/.local/share/opencode` on every system | `XDG_DATA_HOME` (every system), `OPENCODE_DB` | Data folder, Database file |
| Gemini CLI | `~/.gemini/tmp`; on macOS also `~/.cache/.gemini/tmp` (sandbox) | `GEMINI_CLI_HOME` (replaces the home: `$GEMINI_CLI_HOME/.gemini/tmp`, on macOS also `$GEMINI_CLI_HOME/.cache/.gemini/tmp`) | Data folder (like `~/.gemini/tmp`) |
| Antigravity | `~/.gemini/antigravity`, `~/.gemini/antigravity-cli`, `~/.gemini/antigravity-ide` on every system | none | Data folder (its name sets the profile: `antigravity` → `default`, `antigravity-cli` → `cli`, `antigravity-ide` → `ide`, any other name → `custom`) |
| Cursor | Linux `~/.config/Cursor/User`; macOS `~/Library/Application Support/Cursor/User`; Windows `%APPDATA%\Cursor\User` | `XDG_CONFIG_HOME` (Linux) | Editor user folder |
| Cline | Editor user folders (below), the remote-server folders, and Cline v4 data in `~/.cline/data` | `XDG_CONFIG_HOME` (Linux), `CLINE_DIR`, `CLINE_DATA_DIR`, `CLINE_SESSION_DATA_DIR`, `CLINE_DB_DATA_DIR` | Agent folder (like `CLINE_DIR`; its data is read from `<folder>/data`), Data folder (like `~/.cline/data` or `CLINE_DATA_DIR`, with `sessions/`, `db/` and `tasks/`), Database folder (like `CLINE_DB_DATA_DIR`, the `db` folder with `sessions.db`), Editor user folder. `CLINE_SESSION_DATA_DIR` has no custom location type. |
| Roo Code | Editor user folders (below) and the remote-server folders | `XDG_CONFIG_HOME` (Linux) | Data folder (a custom storage path with `tasks/`), Editor user folder |

**Editor user folders** for Cline and Roo Code, for each of `Code`, `Cursor`, `Windsurf`, `VSCodium`, `Code - Insiders`, `Code - OSS` and `VSCodium - Insiders`: Linux `~/.config/<editor>/User`, `$XDG_CONFIG_HOME/<editor>/User` and the Flatpak folder `~/.var/app/<app id>/config/<editor>/User` (VS Code, VS Code Insiders, Code - OSS, VSCodium and VSCodium Insiders); macOS `~/Library/Application Support/<editor>/User`; Windows `%APPDATA%\<editor>\User`. **Remote-server folders** on every system: `~/.vscode-server`, `~/.vscode-server-insiders`, `~/.vscode-server-oss`, `~/.vscodium-server`, `~/.vscodium-server-insiders`, `~/.vscode-remote` and `~/.cursor-server`, each with `data/User`.

Variables are read only when ConvoyLens scans your real home and only when the app inherits them from the environment it was started in (see [Troubleshooting](TROUBLESHOOTING.md#an-environment-variable-has-no-effect)). A value must be an absolute local path without `.` or `..` components; any other value is ignored with a warning that names only the variable. An empty variable and `OPENCODE_DB=:memory:` are ignored without a warning. No agent configuration file (for example Codex `config.toml`, `.aider.conf.yml` or an editor's `settings.json`) is ever read, so a location that is set only there needs a custom location.

## Formats and evidence

ConvoyLens follows each agent's on-disk format as far as it is documented or visible in the agent's own source code. The evidence column says what a format is based on: **primary source** (the vendor's source code or documentation, pinned to the commit or version that was checked), **secondary source only** (third-party analyses of closed-source software) or **assumption**. Newer agent versions can change a format; ConvoyLens then reports the store as an unknown format in **Sources** instead of silently showing nothing.

| Agent | Formats read | Evidence |
|---|---|---|
| Claude Code | `projects/**/*.jsonl` transcripts, `sessions/` process registry | Primary: vendor documentation (code.claude.com, retrieved 2026-12-16, unversioned). The transcript format is internal and changes; the registry fields are undocumented. |
| Codex CLI | `rollout-*.jsonl` and compressed `rollout-*.jsonl.zst`; `state_<N>.sqlite` (5 is current; a higher number is read if it has the required columns) | Primary: `openai/codex` @ `74c67da`. Versions above `state_5` are a precaution, not evidenced. |
| Grok Build | `sessions/<cwd>/<session>/updates.jsonl` with `summary.json`, `signals.json`, `resources_state.json`; `active_sessions.json` | Primary: `xai-org/grok-build` @ `2bdd1d6` (public snapshot, version 1.0.45). Newer releases are not verified. |
| GitHub Copilot CLI | `session-state/<id>/events.jsonl` (`session.start`, `session.resume`, `session.shutdown`, `assistant.usage`) | Primary: GitHub documentation @ `b24dfe7`, `github/copilot-sdk` @ `99cddbb`, official changelog. The CLI itself is closed source. |
| Aider | Analytics log (JSON lines) | Primary: `Aider-AI/aider` @ `5dc9490` (0.86.3.dev). |
| Hermes | `state.db` per home and profile | Primary: `NousResearch/hermes-agent` @ `1eb1c8f`. |
| T3 Code | `userdata/statev2.sqlite` (0.1.0 and later), `userdata/state.sqlite` (up to 0.0.45) | Primary: `pingdotgg/t3code` @ `9167135`. |
| OpenCode | `opencode.db` and `opencode-<channel>.db` (1.x `session` table and 2.x `session_v2` table), legacy `storage/` JSON files | Primary: `anomalyco/opencode` @ `9def4f9` (release 2.5.1). |
| Gemini CLI | `tmp/<project>/chats/session-*.json` (up to 0.38), `session-*.jsonl` (0.39 and later), subagent sessions below `chats/<parent>/` | Primary: `google-gemini/gemini-cli` @ `35d7eb3` (0.74.0). |
| Cursor | Composer index: workspace `composer.composerData` (up to 2.6), global `composer.composerHeaders` (3.0), `composerHeaders` table (3.24 and later); `workspaceStorage/<id>/workspace.json` for the workspace folder | Secondary source only (closed source; third-party analyses of Cursor 3.24–3.26). Experimental. |
| Cline | Extension tasks `tasks/<id>/ui_messages.json`; Cline v4 `sessions/<id>/<id>.messages.json` and `db/sessions.db`; legacy `~/.cline/data/tasks` | Primary: `cline/cline` @ `04dc845` (4.1.28). The editor folders of Cursor and Windsurf, `~/.cursor-server` and the Flatpak app IDs are secondary sources only; the Flatpak folder layout is derived from the Flatpak conventions. |
| Roo Code | Extension tasks `tasks/<id>/ui_messages.json` | Primary: `RooCodeInc/Roo-Code` @ `b867ec9` (3.53.0). Legacy. |
| Antigravity | `conversation_summaries.db`, `brain/<id>/.system_generated/logs/transcript.jsonl`, `conversations/<id>.db` | Secondary source only (closed source). The CLI data folder is documented by Google. |

Scans of real agent data were run on Linux for Claude Code, Codex CLI, Grok Build, Hermes, T3 Code and Antigravity. The other seven adapters are tested with synthetic fixtures only.

## Custom locations

If an agent keeps its data somewhere ConvoyLens does not look, open **Sources**, expand the agent and choose **Add location…**. Pick the location type (for example *Agent folder* for a folder like `~/.claude`), then the folder or file in the native dialog. ConvoyLens scans it immediately, shows its status next to the default locations and stores the path in its own `settings.json` (key `agent_locations`, see [Where ConvoyLens stores its data](INSTALLATION.md#where-convoylens-stores-its-data)). **Remove** takes it out again. Up to 8 custom locations per agent are allowed. A stored location that no longer exists stays listed as missing; the file checks apply again once it exists.

Typical reasons to add one:

- **The app does not see your shell variables.** On macOS, an app started from Finder or the Dock does not inherit variables such as `CLAUDE_CONFIG_DIR` or `CODEX_HOME` from your shell profile. Linux desktop launchers may behave the same way, depending on where the variable is set.
- The location is set only in an agent's configuration file, which ConvoyLens never reads: Codex `sqlite_home` in `config.toml`, Roo Code's `roo-cline.customStoragePath`, or an editor started with `--user-data-dir`, `VSCODE_PORTABLE` or `VSCODE_APPDATA`.
- The data lives on another local disk.

A custom location must be an absolute local path. ConvoyLens refuses Windows network and device paths (a mounted share cannot be recognized from its path; see [Network drives and shares](TROUBLESHOOTING.md#network-drives-and-shares)), drive or file-system roots, your home folder (or a folder that contains it), folders that overlap the ConvoyLens data folder, and folders that are or lie in a credentials folder such as `.ssh`, `secrets` or `credentials`.

## Aider setup

**Current limitation:** the analytics events that upstream Aider writes carry no session ID, so ConvoyLens cannot tell sessions apart. A log in that format is shown in **Sources** as "Unknown format" and no Aider sessions are displayed. ConvoyLens reads tokens, cache counters and recorded costs only from events that carry a session ID. If `~/.aider` exists but no log is found, Sources shows "analytics log not configured".

Aider writes no log by default. Its local analytics log is opt-in. To create one without sending analytics to Aider, start Aider with:

```sh
aider --analytics-log ~/.aider/analytics.jsonl --no-analytics
```

The same settings in `.aider.conf.yml` are `analytics-log: <absolute path>` and `analytics: false`; the variable `AIDER_ANALYTICS_LOG` also works. `~/.aider/analytics.jsonl` is a location ConvoyLens checks by default. For any other path, add it in **Sources** as a custom *Analytics log file*, or make sure ConvoyLens itself is started with `AIDER_ANALYTICS_LOG` set to an absolute path.

## Known limitations

- **macOS and Windows** are tested only by the test suite on GitHub's runners; the interface is untested there. Claude Code live detection on macOS compares the recorded process start with the running process; the macOS format of that value is a local observation and unverified.
- **Aider:** analytics events carry no session ID, so logs in the current format are reported as unknown format and show no sessions.
- **Cursor:** no tokens, costs or model.
- **Wrappers such as T3 Code threads:** a wrapper is left out of multi-session sums only if every one of its `wraps` links points to a measured, non-wrapping session in the same set. If even one target is missing, the wrapper counts in full. The share already measured by the present targets can then count twice.
- **T3 Code:** a thread whose provider sessions have no usable reference, or that has more than 8 links, can be treated as fully covered by its targets while containing usage no target measures, so totals can be too low.
- **T3 Code threads have no hourly usage buckets**, so the 24-hour chart shows only the usage measured by the underlying agent sessions.
- **GitHub Copilot CLI:** an `assistant.usage` event without a `model` is filed under a fallback model; if the session's shutdown summary reports the same model under another name, both count, which can overstate tokens slightly.
- **Not scanned:** WSL homes from the Windows build, Snap editor packages, `Windsurf - Next`, Devin, `~/.windsurf-server`, the Cursor CLI folder `~/.cursor`, the Codex desktop database `~/.codex/sqlite`, Copilot's pre-0.0.342 `history-session-state`, Cline's `CLINE_SANDBOX_DATA_DIR` and `CLINE_TEAM_DATA_DIR`, and any location configured only in an agent's configuration file.
- **Network shares** behind local links, junctions or mapped drives cannot be detected (see [Troubleshooting](TROUBLESHOOTING.md#network-drives-and-shares)).

Missing an agent? [ADDING_AN_ADAPTER.md](ADDING_AN_ADAPTER.md) explains the adapter trait, the data contract and the required privacy tests.
