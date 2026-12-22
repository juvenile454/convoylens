# Troubleshooting

Start in **Sources**: it shows every place ConvoyLens looked and what it found there. The search locations per agent are listed in [SUPPORTED_AGENTS.md](SUPPORTED_AGENTS.md), and the known limits of this version are listed [there too](SUPPORTED_AGENTS.md#known-limitations).

## No sessions for an agent

Open **Sources** and expand the agent (agents without data are under "Not detected"). Each search location shows where it comes from and whether it exists; each store shows its status:

- *Missing:* nothing at that location. If your agent keeps its data elsewhere, add a [custom location](SUPPORTED_AGENTS.md#custom-locations).
- *Unknown format:* a store was found, but its format is not recognized, so its sessions are not shown. Your agent version is probably newer than ConvoyLens; please [report it](https://github.com/juvenile454/convoylens/issues/new?template=bug_report.yml) with the agent version.
- *Rejected:* the location or file was refused, with the reason (for example a symbolic link below the agent location, a file over the size limit, or a network path).
- *Unreadable:* the store exists but could not be read (for example a WAL database with pending changes but no `-shm` file).

## An environment variable has no effect

ConvoyLens reads agent variables only from the environment it was started in. An app started from the macOS Finder or Dock, or from some Linux desktop launchers, does not see variables from your shell profile. Start ConvoyLens from a terminal, or add the folder as a [custom location](SUPPORTED_AGENTS.md#custom-locations). Variables are also ignored when you scan an isolated home (`CONVOYLENS_HOME` or `--home`), and a relative or non-local value is ignored with a warning.

## Agents inside WSL

The Windows build does not look inside WSL distributions, and a `\\wsl$\…` or `\\wsl.localhost\…` path is refused as a network path. To monitor agents that run inside WSL, run the Linux build inside WSL (with WSLg); this setup is untested.

## Linux: blank or white window

On some systems (mostly NVIDIA GPUs, Wayland or X11) WebKitGTK's DMABUF renderer fails (`AcceleratedSurfaceDMABuf was unable to construct a complete framebuffer`, `Error 71 (Protocol error)`). ConvoyLens therefore sets `WEBKIT_DISABLE_DMABUF_RENDERER=1` at startup if you have not set that variable yourself. The side effect is a slower rendering path, so animations can feel less smooth. To keep WebKitGTK's default, start with `CONVOYLENS_KEEP_DMABUF=1`; to choose the value yourself, set `WEBKIT_DISABLE_DMABUF_RENDERER` (any value except `0` disables the DMABUF renderer; `0` keeps it). For NVIDIA on Wayland you can also try `__NV_DISABLE_EXPLICIT_SYNC=1`. See Tauri's [Linux graphics notes](https://tauri.app/develop/debug/linux-graphics/).

## Linux: the AppImage does not start

AppImages need FUSE 2. On Ubuntu install `libfuse2` (`libfuse2t64` on Ubuntu 24.04), or run the AppImage with `--appimage-extract-and-run`. See the [AppImage FUSE guide](https://docs.appimage.org/user-guide/troubleshooting/fuse.html). The `.deb` and `.rpm` packages do not need FUSE.

## Linux: `GLIBC_2.xx not found` or missing `libwebkit2gtk-4.1`

Your distribution is older than the minimum (glibc 2.35, WebKitGTK 4.1). Build from source on that system instead.

## Network drives and shares

On Windows, UNC, device and other network paths (`\\server\share`, `\\?\UNC\…`) and paths without a drive letter are refused when they come from a variable or a custom location. Linux and macOS have no UNC syntax: a leading `//` is an ordinary local path there. Default locations below your home folder are scanned even if the home folder itself is on a network share. A mounted network file system, or a local link, junction or mapped drive that points to a network share, cannot be recognized from its path and is scanned like a local folder, which can cause network traffic; avoid pointing ConvoyLens at such locations if it must not touch the network.

## Settings, cache and prices are not kept ("in-memory" or "memory mode")

The desktop app could not use its data directory safely: an invalid `CONVOYLENS_DATA_DIR` or `CONVOYLENS_HOME`, or a data directory that overlaps an agent location. In this mode settings, the cache and the price catalog are not persisted, and a warning names the reason; an export file you choose is still written. A `CONVOYLENS_HOME` that is not a local path additionally stops all scans, custom location changes and exports. If a custom location causes the overlap, **Sources** names the agent; remove that entry from the `agent_locations` key of `settings.json` (see [Where ConvoyLens stores its data](INSTALLATION.md#where-convoylens-stores-its-data)) or set `CONVOYLENS_DATA_DIR` to another absolute folder.
