# Installation

- [Download a release](#download-a-release)
- [First launch](#first-launch)
- [Command line only](#command-line-only)
- [Build from source](#build-from-source)
- [Where ConvoyLens stores its data](#where-convoylens-stores-its-data)
- [Platform status](#platform-status)

## Download a release

Releases are built by GitHub Actions and published on the [Releases page](https://github.com/juvenile454/convoylens/releases):

| System | Files |
|---|---|
| Linux x86_64 and aarch64 | `.deb`, `.rpm`, `.AppImage` |
| macOS, Apple Silicon and Intel | `.dmg` |
| Windows x86_64 | `.exe` (NSIS), `.msi` (stable versions only) |

Every release has a `SHA256SUMS.txt`. Check your download against it:

```sh
sha256sum --check --ignore-missing SHA256SUMS.txt   # Linux
shasum -a 256 <downloaded-file>                      # macOS: compare with SHA256SUMS.txt
```

```powershell
Get-FileHash .\<downloaded-file> -Algorithm SHA256   # Windows: compare with SHA256SUMS.txt
```

**Linux** needs glibc 2.35 or newer and WebKitGTK 4.1 (`libwebkit2gtk-4.1-0`), for example Ubuntu 22.04, Debian 12 or newer releases. AppImages also need FUSE 2 (see [Troubleshooting](TROUBLESHOOTING.md#linux-the-appimage-does-not-start)).

## First launch

The bundles are not signed with a paid certificate, so the system warns you:

- **macOS:** the app is ad-hoc signed and not notarized. Open **System Settings → Privacy & Security** and choose **Open Anyway**, or remove the quarantine attribute with `xattr -dr com.apple.quarantine "/Applications/ConvoyLens.app"`.
- **Windows:** the installers are unsigned, so SmartScreen can show a warning.

If you prefer not to run unsigned builds, build from source.

ConvoyLens looks for your agents' session stores by itself. **Sources** shows every place it looked and what it found. If something is missing, see [Troubleshooting](TROUBLESHOOTING.md).

## Command line only

```sh
cargo install convoylens --locked
```

This needs Rust 1.95 or newer and a C compiler, because SQLite is built from source. [Usage](USAGE.md#command-line) lists the options.

## Build from source

You need:

- **Rust 1.95 or newer**.
- **Node.js 22.12 or newer** with `npm`, from an even-numbered release line (22, 24, …).
- **Linux:** a C toolchain (for example `build-essential`), `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `librsvg2-dev` and `libayatana-appindicator3-dev`. Bundling an AppImage also needs `patchelf`.
- **macOS:** the Xcode Command Line Tools (`xcode-select --install`).
- **Windows:** the Microsoft C++ Build Tools and the WebView2 runtime.

Tauri's [prerequisites guide](https://v2.tauri.app/start/prerequisites/) has the details per system.

```sh
git clone https://github.com/juvenile454/convoylens
cd convoylens/apps/desktop
npm ci
npx tauri dev          # run in development
npx tauri build        # build installers for your platform
```

The installers are written to `target/release/bundle/` in the repository root.

## Where ConvoyLens stores its data

ConvoyLens keeps `settings.json`, `openrouter-prices.json` and `cache.db` in one directory:

| Platform | Location |
|---|---|
| Linux | `~/.local/share/convoylens` (or `$XDG_DATA_HOME/convoylens`) |
| macOS | `~/Library/Application Support/convoylens` |
| Windows | `%LOCALAPPDATA%\convoylens` |

Two variables override this: `CONVOYLENS_DATA_DIR` (an absolute path) moves the data directory, and `CONVOYLENS_HOME` makes ConvoyLens scan an isolated home and keep its data there. An unsafe value is rejected: the app then keeps its state in memory, and the command line stops with an error. [PRIVACY.md](PRIVACY.md#2-what-convoylens-writes) has the rules.

To remove ConvoyLens completely, uninstall the app (the Linux package is called `convoy-lens`, for example `sudo apt remove convoy-lens`) and delete this directory. The system's web view keeps a separate folder: `~/.local/share/io.github.juvenile454.convoylens` on Linux and `%LOCALAPPDATA%\io.github.juvenile454.convoylens` on Windows. You can delete it as well. Your agents' files are not affected.

## Platform status

| Platform | Status |
|---|---|
| Linux x86_64 | Test suite, scans of real agent data and manual checks of the interface. Release builds are made on Ubuntu 22.04. |
| Linux aarch64 | Release builds, not tested. |
| macOS Apple Silicon | Test suite and clippy on GitHub's macOS runner, release builds. The interface is untested. |
| macOS Intel | Release builds, not tested. |
| Windows x86_64 | Test suite and clippy on GitHub's Windows runner, release builds. The interface is untested. |

Path rules of Windows and macOS (drive letters, case-insensitive comparison, `%LOCALAPPDATA%`, `~/Library/Application Support`) are also covered by unit tests that simulate those systems on Linux.
