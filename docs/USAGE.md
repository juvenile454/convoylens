# Usage

What each view shows, the keyboard shortcuts, the export and the command line.

## Views

### Sessions

A tree of all sessions that match the current period and filters:

- **Running & open** sessions are pinned at the top.
- Subagents are nested below the session that started them. Continued sessions are collapsed into one chain, and idle cron runs are bundled.
- You can group by source or project, or show an ungrouped list.
- The timeline below the list covers 1, 6 or 24 hours.
- The inspector shows the selected session: overview, tokens with cache split and burn rate, subagents and segments, the evidence for its status, and links to related sessions of other agents.

A session's own totals never include its subagents. The sum of a whole subtree is shown separately.

### Projects

One row per project across all agents, with running and open counts, the contributing agents, token and cache bars, and recorded and estimated costs. The project search narrows this list only (for example `2 of 7 projects`) and does not change the session search. Sessions without a project are collected in their own bucket.

### Analytics

Key figures, token composition and leaderboards for the selected period. Two charts have a fixed window: daily tokens by source (14 days) and the activity heatmap by weekday and hour in local time (28 days). Cache efficiency is shown only where it can be measured. Recorded costs and OpenRouter estimates stay separate.

### Sources

For each agent: the search locations with their origin (default, platform, environment variable or custom) and status, every store found with its format status, field coverage and scan time. You also find the collection warnings, the price catalog with **Refresh Prices**, **Add location…** for [custom locations](SUPPORTED_AGENTS.md#custom-locations) and a diagnostics report you can copy. Session counts here cover everything that was collected, independent of period and filters.

## Period and filters

One period applies to Sessions, Projects and Analytics: `Running & open`, last hour, 24 hours, 7 days, all time, or a custom number of hours (confirm with Enter or **Apply**). On narrow windows the filters and the inspector open as temporary side panels.

## Keyboard shortcuts

| Key | Action |
|---|---|
| `Ctrl+K` | Command palette |
| `Ctrl+F` | Search (in Projects: the project search) |
| `F5` | Refresh |
| `Ctrl+B` | Filters panel (Sessions, Projects, Analytics) |
| `Ctrl+I` | Inspector (Sessions) |
| `Ctrl+T` | Timeline (Sessions) |
| `Alt+1` … `Alt+7` | Sort by column (Sessions) |
| `F1` | List of all shortcuts |

On macOS, `⌘` replaces `Ctrl` and `⌥` replaces `Alt`.

## Export

**Export** writes the sessions that match the current global filters to a CSV or JSON file you choose in the system's save dialog. The export contains metadata only. CSV cells that a spreadsheet could read as a formula are escaped. The project search, search locations and store status are not part of the export.

You can hide the task labels of Claude Code subagents with **View → Show task labels**. This also leaves the `task_label` field empty in exports and in the JSON output of the command line. Session titles stay visible.

## Command line

`convoylens` uses the same adapters as the app. It reads your custom locations from `settings.json`, keeps nothing on disk and does not change any agent file. As in the app, SQLite can update its own reader mark in an already existing `-shm` file. Install it with `cargo install convoylens --locked`, or run it from a clone with `cargo run --release --locked -p convoylens --`.

```sh
convoylens                  # diagnostics: one row per agent
convoylens --json           # metadata-only JSON snapshot of all sessions
convoylens --bench          # scan timing, cold and warm
convoylens --home <dir>     # scan an isolated home instead of your own
```

- **Diagnostics** (the default, also `--doctor`) print detection, session counts, field coverage, timings and warnings. Your home is shown as `~`, other locations as labels such as `<outside home: CODEX_HOME>`. On Windows, the home is also recognized in WSL notation (`/mnt/c/Users/…`). Attach this report to an issue after you have reviewed it.
- **`--home <dir>`** scans that folder like a home of its own and ignores the agents' variables. A `CONVOYLENS_DATA_DIR` that is set still applies, together with the custom locations saved there; unset it for a fully isolated scan.
- **`--json`** respects **Show task labels**. It also contains session titles and working directories, and paths outside your home that are not search locations stay unredacted. Review it before you share it.
- **`--bench`** prints the scanned home path in plain text.
- An invalid `CONVOYLENS_DATA_DIR`, `CONVOYLENS_HOME` or `--home`, or a data directory that overlaps an agent location, stops the command with an error.

## How it stays fast

- All adapters are scanned in parallel. A panic while reading one broken store becomes a warning and does not stop the scan.
- A metadata cache (`cache.db`) skips files and databases that have not changed.
- A file watcher refreshes the view when an agent writes. Reads, including those of ConvoyLens, do not trigger it.

Run `convoylens --bench` to see the numbers for your own history. [ARCHITECTURE.md](ARCHITECTURE.md) has the details.
