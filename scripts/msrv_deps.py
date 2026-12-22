#!/usr/bin/env python3
"""Checks that no dependency needs a newer Rust than the workspace's minimum supported version.

The MSRV job compiles the workspace on Linux only, so a dependency that exists only on macOS or
Windows (for example `sysinfo`) is never built there. This script reads the resolved dependency
graph for every target from `cargo metadata` and compares each package's `rust-version` with
`[workspace.package] rust-version` in Cargo.toml. Used by scripts/verify.sh and the CI MSRV job.
Exits non-zero if a package requires a newer Rust.
"""
import json, os, subprocess, sys, tomllib
from pathlib import Path

os.chdir(Path(__file__).resolve().parent.parent)


def parse(version: str) -> tuple[int, ...]:
    parts = [int(p) for p in version.split(".")]
    return tuple(parts + [0] * (3 - len(parts)))


msrv = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["rust-version"]
metadata = json.loads(
    subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
)
too_new = sorted(
    f"{p['name']} {p['version']} requires Rust {p['rust_version']}"
    for p in metadata["packages"]
    if p.get("rust_version") and parse(p["rust_version"]) > parse(msrv)
)
if too_new:
    print("\n".join("  " + line for line in too_new))
    sys.exit(f"MSRV check FAILED: {len(too_new)} dependencies need a newer Rust than {msrv}.")
print(f"MSRV OK: all {len(metadata['packages'])} packages support Rust {msrv}")
