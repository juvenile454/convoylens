<div align="center">

<img src="apps/desktop/src-tauri/icons/icon.svg" width="112" height="112" alt="ConvoyLens app icon">

# ConvoyLens

**A local, read-only desktop monitor for your AI coding agents.**

Sessions, subagents, context pressure, tokens and costs in one place.<br>
Metadata only. No proxy, no API key, no telemetry.

[![CI](https://github.com/juvenile454/convoylens/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/juvenile454/convoylens/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/juvenile454/convoylens?color=1f8a70)](https://github.com/juvenile454/convoylens/releases)
[![crates.io](https://img.shields.io/crates/v/convoylens?color=99512E)](https://crates.io/crates/convoylens)
[![MIT License](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

[Install](#install) · [Views](#views) · [Agents](#supported-agents) · [Privacy](#privacy) · [Platforms](#platform-support) · [Docs](#documentation)

</div>

<p align="center">
  <img src="docs/assets/demo.gif" width="900" alt="Tour of ConvoyLens: the session list with a running group, a session with two subagents and its token split, then the Projects, Analytics and Sources views">
  <br>
  <sub>Every image on this page shows synthetic sample data, never real sessions.</sub>
</p>

Claude Code in one terminal, Codex in the next, a few subagents in between: every agent keeps its own session files, and none of them shows you the others. ConvoyLens reads the metadata they already store on your disk and answers three questions:

- **What is running, and where?** One tree of sessions and subagents, grouped by agent or by project.
- **How full is the context?** Context usage per session, at a glance.
- **What did it use?** Tokens with their cache split, and recorded costs. A value an agent does not report stays empty instead of becoming a zero.

## Install

**Desktop app:** download the file for your system from the [latest release](https://github.com/juvenile454/convoylens/releases/latest).

| System | Files |
|---|---|
| Linux (x86_64, aarch64) | `.deb`, `.rpm`, `.AppImage` |
| macOS (Apple Silicon, Intel) | `.dmg` |
| Windows (x86_64) | `.exe`, `.msi` |

The builds are not signed with a paid certificate, so macOS and Windows warn on first launch. [docs/INSTALLATION.md](docs/INSTALLATION.md) explains what to click, how to check a download and what Linux needs.

**Command line only:**

```sh
cargo install convoylens --locked
convoylens
```

**From source** (Rust 1.95+, Node.js 22.12+, on Linux also the [WebKitGTK packages](docs/INSTALLATION.md#build-from-source)):

```sh
git clone https://github.com/juvenile454/convoylens
cd convoylens/apps/desktop
npm ci
npx tauri dev
```

Just curious? `npm run dev` in the same folder opens the interface with sample data at `http://localhost:1420/`, without reading anything on your machine.

## Views

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/assets/inspector-view.png"><img src="docs/assets/inspector-view.png" alt="Sessions view with the inspector: own and subtree tokens, cost, duration, context usage and token split of a running session"></a>
      <b>Sessions.</b> A tree with running sessions on top, nested subagents, a timeline and an inspector for the selected session.
    </td>
    <td width="50%" valign="top">
      <a href="docs/assets/projects-view.png"><img src="docs/assets/projects-view.png" alt="Projects view: projects with their contributing agents, token and cache bars and costs"></a>
      <b>Projects.</b> Which agents work in which project, with tokens, cache share and costs across all of them.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/assets/analytics-view.png"><img src="docs/assets/analytics-view.png" alt="Analytics view: key figures, daily tokens by agent, an activity heatmap and the token composition"></a>
      <b>Analytics.</b> Daily tokens by agent, an activity heatmap, cache efficiency and leaderboards.
    </td>
    <td width="50%" valign="top">
      <a href="docs/assets/sources-view.png"><img src="docs/assets/sources-view.png" alt="Sources view: detected agents with field coverage, and the search locations and stores of one agent"></a>
      <b>Sources.</b> Every place ConvoyLens looked, what it found there and why something was skipped.
    </td>
  </tr>
</table>

`Ctrl+K` opens the command palette, `F1` lists all shortcuts, and any filtered session list exports to CSV or JSON. More in [docs/USAGE.md](docs/USAGE.md).

## Supported agents

| Agent | Tokens | Cache split | Subagents | Live detection | Costs |
|---|:---:|:---:|:---:|:---:|---|
| **Claude Code** | ✓ | ✓ | ✓ | ✓ | client estimate |
| **Codex CLI** | ✓ | ✓ | ✓ | Linux | comparison only |
| **Gemini CLI** | ✓ | reads | ✓ | – | comparison only |
| **GitHub Copilot CLI** | ✓ | ✓ | – | – | recorded |
| **OpenCode** | ✓ | ✓ | ✓ | – | recorded |
| **Antigravity** | ✓ | ✓ | ✓ | ✓ | comparison only |
| **Cline** | ✓ | ✓ | v4 | – | recorded |
| **Roo Code** (legacy) | ✓ | ✓ | – | – | recorded |
| **Grok Build** | ✓ | ✓ | links | ✓ | comparison only |
| **Hermes** | ✓ | ✓ | ✓ | ✓ | recorded |
| **T3 Code** | 0.1.0+ | 0.1.0+ | 0.1.0+ | ✓ | comparison only |
| **Cursor** (experimental) | – | – | flag | – | – |
| **Aider** (limited)¹ | – | – | – | – | – |

¹ The logs that current Aider versions write carry no session ID, so no Aider sessions are shown ([details](docs/SUPPORTED_AGENTS.md#aider-setup)).

*Comparison only* means the agent stores no cost of its own. After you click **Refresh Prices**, ConvoyLens can show what the same tokens would cost on OpenRouter, always marked as an estimate.

Default folders are found automatically on every system, the agents' own variables such as `CODEX_HOME` are honored, and you can add folders in **Sources**. Locations, formats, evidence and known gaps are in [docs/SUPPORTED_AGENTS.md](docs/SUPPORTED_AGENTS.md). Your agent is missing? [Write an adapter](docs/ADDING_AN_ADAPTER.md) or [request one](https://github.com/juvenile454/convoylens/issues/new?template=adapter_request.yml).

## Privacy

ConvoyLens is built so that your conversations do not end up in it:

- **Metadata only.** Agent files are read into fixed structures that have no field for prompts, messages or credentials. The tests plant marker texts in such places for all 13 adapters and fail if one shows up anywhere.
- **Read-only.** It never writes or creates files in an agent's folder. The one exception is SQLite's own reader mark in an already existing `-shm` file.
- **One network request, and only when you click it.** **Refresh Prices** fetches the public OpenRouter price list. Nothing about your sessions is sent.
- **Its own files stay in one folder:** settings, the price list and a metadata cache.

Two things to know: ConvoyLens shows the short session titles that agents store, and those can hint at what a session was about. Diagnostics can contain project and file names, so review a report before you share it.

The full specification is in [docs/PRIVACY.md](docs/PRIVACY.md), the security policy in [SECURITY.md](SECURITY.md).

## Platform support

| Platform | Status |
|---|---|
| **Linux x86_64** | Tested with real agent data, including the interface |
| **macOS, Windows** | The test suite runs on both in CI. The interface has not been tested there yet |
| **Linux aarch64** | Built, not tested |

Live detection is strongest on Linux. On macOS and Windows a running session can show as recent instead of running.

You run ConvoyLens on macOS or Windows? A short [report](https://github.com/juvenile454/convoylens/issues/new?template=bug_report.yml) of what works and what does not helps a lot.

## Documentation

| Document | Contents |
|---|---|
| [Installation](docs/INSTALLATION.md) | Downloads, checksums, first launch, building from source, data folder |
| [Usage](docs/USAGE.md) | Views, shortcuts, export, command line |
| [Supported agents](docs/SUPPORTED_AGENTS.md) | Locations, formats, custom folders, known limitations |
| [Troubleshooting](docs/TROUBLESHOOTING.md) | Missing sessions, WSL, blank window, network drives |
| [Privacy](docs/PRIVACY.md) | What is read, what is never kept, how it is tested |
| [Architecture](docs/ARCHITECTURE.md) | Crates, data flow, cache, file watcher |
| [Changelog](CHANGELOG.md) | Release notes |

## Contributing

Bug reports, adapters and platform tests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) has the setup and the privacy rules, and `./scripts/verify.sh` runs the local checks. Please never post real agent logs.

## License

[MIT](LICENSE). [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) lists the dependencies, [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) has their license texts.

ConvoyLens is an independent project. It is not affiliated with the makers of the agents it reads, or with other projects named Convoy.
