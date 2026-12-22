# Contributing to ConvoyLens

Thanks for helping. ConvoyLens is a **local, read-only** monitor, and every contribution has to keep it
that way. Please read the [privacy rules](#privacy-rules-for-contributions) before you open an issue
or a pull request. Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## Report a problem

For a bug or a missing field, [open an issue](https://github.com/juvenile454/convoylens/issues)
with the ConvoyLens version, your operating system, which agent or harness is involved **and its
version**, and what you expected instead. If an agent's data is not found or shows as
"Unknown format" in **Sources**, include the output of `convoylens --doctor` (see below)
after you have reviewed it. A synthetic reproduction is ideal.

**Never paste real agent data.** Do not post session logs, prompts, message contents, tokens, API
keys or unredacted file paths in an issue, a pull request, a fixture or a screenshot. Diagnostics
redact your home directory, but they can still contain project names, file names and model IDs.
Review them before you share them.

For suspected vulnerabilities, use [private reporting](SECURITY.md#reporting-a-vulnerability)
instead of opening a public issue.

## Set up

You need:

- **Rust 1.95 or newer** with `rustfmt` and `clippy`.
- **Node.js 22.12 or newer** with `npm`, from an even-numbered release line (22, 24, …). CI uses Node.js 22.
- **Python 3.11 or newer** for the version checks in `scripts/verify.sh`.
- **Linux only:** `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `librsvg2-dev` and `libayatana-appindicator3-dev`
  (plus `patchelf` if you bundle an AppImage).

```sh
git clone https://github.com/juvenile454/convoylens
cd convoylens/apps/desktop
npm ci
npx tauri dev
```

To work without touching your real home, point ConvoyLens at a fresh, empty isolated scan home.
It then uses `<CONVOYLENS_HOME>/Data/convoylens` as its data directory and ignores the agents'
environment variables. `CONVOYLENS_DATA_DIR` takes precedence over that data directory, and the
custom locations stored in its `settings.json` are still scanned, so unset it or point it to a
fresh, separate test directory:

```sh
env -u CONVOYLENS_DATA_DIR CONVOYLENS_HOME=/absolute/path/to/a/test-home npx tauri dev
```

You can also run the diagnostics CLI on the same adapters. `--doctor` shows your home as `~` and
locations outside it as labels such as `<outside home: CODEX_HOME>`:

```sh
cargo run --release --locked -p convoylens -- --doctor
```

## Before opening a pull request

```sh
./scripts/verify.sh
```

This runs the version parity check (which also compares the license copies of the published
crates), a check that no dependency needs a newer Rust than the minimum supported version,
`cargo fmt --check`, `cargo test --workspace --locked`,
`cargo clippy --workspace --all-targets --locked -- -D warnings`, a core build without default
features, the API documentation, a dry run of the crates.io packages (nothing is uploaded), the
frontend typecheck, Vitest and Vite build, a comparison of the third-party notices with the
lockfiles (`python3 scripts/third_party.py` updates them after a dependency change) and a
`custom-protocol` check of the desktop crate. Use `./scripts/verify.sh --ci` to force a clean
`npm ci` first.

CI additionally checks the minimum supported Rust version (1.95.0), including the dependencies of
every target platform, runs the tests and clippy on macOS and Windows, runs a smoke test of the
CLI on an empty home and runs `cargo audit` and `npm audit`. CI uses the current stable Rust, so
new clippy lints can appear there first.

**Code for Windows or macOS.** `verify.sh` runs on your own system only. If you change
platform-specific code (`cfg(windows)`, `cfg(target_os = "macos")`) or path handling, also
type-check the workspace for the other targets, for example
`cargo clippy --locked --target x86_64-pc-windows-gnu --workspace --all-targets -- -D warnings`
and the same for `aarch64-apple-darwin`. This needs the Rust target and a C cross-compiler (for
example `zig cc`); it only proves that the code compiles. Cover path rules with unit tests that
simulate the other system (`ScanEnv::isolated(..).with_os(..)`), keep tests that compare exact
path strings `#[cfg(unix)]`, and never let a test touch a network path. Say in the pull request
which platforms you actually ran.

Keep the change focused. Explain the behavior before and after, list the checks you ran, and add or update
tests. Use English for code, comments, fixtures, documentation, UI text and commit messages.

## Find the right module

| Area | Start here |
|---|---|
| Data model, session tree, filters, analytics | [`crates/convoylens-core/src`](crates/convoylens-core/src): `model.rs`, `tree.rs`, `filters.rs`, `usage.rs` |
| Pricing, settings, export, diagnostics | `prices.rs`, `settings.rs`, `export.rs`, `health.rs` in the same crate |
| Where ConvoyLens may write | [`paths.rs`](crates/convoylens-core/src/paths.rs): data directory resolution and monitored-root checks |
| Where adapters look and what they may open | [`locations.rs`](crates/convoylens-adapters/src/locations.rs) (`ScanEnv`, variables, custom locations) and [`admit.rs`](crates/convoylens-adapters/src/admit.rs) (file admission, denylist, read-only SQLite) |
| Adapters, collector, cache, liveness | [`crates/convoylens-adapters/src`](crates/convoylens-adapters/src): `common.rs`, `registry.rs`, `cache.rs`, `liveness.rs`, one file per agent |
| Adapter tests, golden home and privacy tests | [`crates/convoylens-adapters/tests`](crates/convoylens-adapters/tests), shared fixtures in `tests/common` |
| Command line (`convoylens`) | [`crates/convoylens/src/main.rs`](crates/convoylens/src/main.rs) |
| Tauri backend, IPC commands, file watcher, export dialog | [`apps/desktop/src-tauri/src/lib.rs`](apps/desktop/src-tauri/src/lib.rs) |
| React UI | [`apps/desktop/src`](apps/desktop/src), tests in `apps/desktop/src/test` |
| CI and releases | [`.github/workflows`](.github/workflows) |

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) explains how these pieces fit together. Maintainers find the
release steps in [docs/RELEASING.md](docs/RELEASING.md).

## Adapter contributions

New agents and harnesses are welcome. Follow [docs/ADDING_AN_ADAPTER.md](docs/ADDING_AN_ADAPTER.md).
An adapter pull request must include:

- a typed allowlist for every file format it reads, and an upstream source (pinned commit or
  version) for every location, variable and format it relies on, with assumptions marked as such,
- a **synthetic** fixture, clearly labeled as synthetic, in its tests,
- **privacy canaries** and, for SQLite, a non-access test (see below),
- store-status tests that give the same result cold and warm,
- entries in the support table of the [README](README.md), in the support, location and format tables of [docs/SUPPORTED_AGENTS.md](docs/SUPPORTED_AGENTS.md) and in [docs/PRIVACY.md](docs/PRIVACY.md) (title source and forbidden fields).

If you want an adapter but cannot write it, use the "adapter request" issue template and describe the
storage format without pasting real content.

## Privacy rules for contributions

These invariants are binding. A change that breaks one will not be merged.

- **Read-only toward agents.** Never write to, checkpoint, delete from or create files in a monitored agent's
  directory or database. Open files only through the admission helpers in `admit.rs` and SQLite through
  `open_sqlite_readonly`; its only side effect is SQLite's own reader mark in an existing `-shm` file of an
  active WAL database. A structural test rejects direct file, directory, database or environment access in
  adapter code.
- **No configuration files, no extra variables.** Never read an agent's configuration file to find a
  location. Environment variables are read only through `ScanEnv` and only if they are on `ENV_ALLOWLIST`.
- **Allowlist deserialization.** Define typed structs that contain only metadata and numeric counters.
  Transcript-style files may be read only through such strict allowlist structs, so prompt text, message
  bodies, system prompts and credentials are skipped and never retained. Pure auth, secret and history
  files are never opened at all (see the forbidden list in [docs/PRIVACY.md](docs/PRIVACY.md)). Besides
  metadata such as model, project and branch names, the only text ConvoyLens keeps is the short
  session title an agent stores itself and the short task label of Claude Code subagents. Each title
  needs a documented source. Task labels are shown and exported by default and can be hidden.
- **Honest accounting.** Missing values are `None`/`null`, never `0`. `input_tokens` includes cache
  reads and writes. Do not add `reasoning_tokens` again when they are already inside `output_tokens`.
  A session's totals never include its child sessions.
- **Own writes stay inside the data directory.** Use `convoylens_core::paths`. Disk writes are limited to the
  validated data directory and a user-selected export file.
- **No new network access.** The only network call is the user-triggered OpenRouter price refresh.
- **Resilience.** A broken file never aborts the scan and never leaks content; report it with a
  sanitized warning where it matters (invalid optional metadata may be skipped silently). JSON parse
  errors are reduced to a category, line and column (`sanitize_json_err`), and SQLite errors to a
  fixed category. Warnings may name a file but must never contain file content or a raw parser error
  that could quote it.
- **Privacy canary tests are mandatory for every adapter.** Plant unique canary strings in every forbidden
  field and file of a synthetic fixture, run a full collection cold and warm with a persistent cache, then
  assert that no canary appears in the snapshot, warnings, doctor report, CLI JSON or `cache.db` and its
  WAL file. The test kit in `crates/convoylens-adapters/tests/common/kit.rs` (`collect_channels`,
  `assert_absent`) does the plumbing; see `privacy_kit_tests.rs` and the `*_portability.rs` tests.
- **Synthetic fixtures only.** Never commit real agent logs, and never present synthetic output as live output.
  Screenshots must come from the synthetic preview mode: run `npm run dev` in `apps/desktop` and open
  `http://localhost:1420/` in a browser. Without the Tauri backend the UI shows synthetic sample data and
  says so in a banner. The README images use the larger showcase dataset (`?preview=showcase`), which
  is marked by the badge in the status bar.

## License

By contributing, you agree that your contribution is licensed under the [MIT License](LICENSE).
