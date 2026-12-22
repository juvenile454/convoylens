#!/usr/bin/env python3
"""Checks that every place that carries the ConvoyLens version agrees.

Sources: Cargo.toml ([workspace.package] and the versions of the internal dependencies),
Cargo.lock (the four workspace members), package.json, package-lock.json (both root entries),
tauri.conf.json and the fallback version in App.tsx. It also checks that every crate published to
crates.io carries an identical copy of LICENSE. Used by scripts/verify.sh, the CI workflow and the
release workflow. Exits non-zero on a mismatch.
"""
import json, os, re, sys, tomllib
from pathlib import Path

os.chdir(Path(__file__).resolve().parent.parent)

found = {}
workspace = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]
found["Cargo.toml [workspace.package]"] = workspace["package"]["version"]
for name in ("convoylens-core", "convoylens-adapters"):
    # Exact requirement ("=X.Y.Z"): the internal crates have no stable API.
    requirement = workspace["dependencies"][name].get("version") or ""
    exact = requirement.removeprefix("=") if requirement.startswith("=") else f"{requirement!r} (not exact)"
    found[f"Cargo.toml [workspace.dependencies] {name}"] = exact
lock = tomllib.loads(Path("Cargo.lock").read_text())
published = ["convoylens-core", "convoylens-adapters", "convoylens"]
members = [*published, "convoylens-desktop"]
locked = {p["name"]: p["version"] for p in lock["package"] if p["name"] in members}
for m in members:
    found["Cargo.lock " + m] = locked.get(m)
found["package.json"] = json.loads(Path("apps/desktop/package.json").read_text()).get("version")
pl = json.loads(Path("apps/desktop/package-lock.json").read_text())
found["package-lock.json (root)"] = pl.get("version")
found["package-lock.json (packages root)"] = pl.get("packages", {}).get("", {}).get("version")
found["tauri.conf.json"] = json.loads(Path("apps/desktop/src-tauri/tauri.conf.json").read_text()).get("version")
m = re.search(r'\[appVersion,\s*setAppVersion\]\s*=\s*useState<string>\(\s*"([^"]+)"\s*\)', Path("apps/desktop/src/App.tsx").read_text())
found["App.tsx fallback"] = m.group(1) if m else None

for name, value in found.items():
    print(f"  {name}: {value}")
if len(set(found.values())) != 1 or None in found.values():
    sys.exit("Version parity check FAILED: all sources must carry the same version.")
print("Version parity OK: " + next(iter(found.values())))

license_text = Path("LICENSE").read_bytes()
stale = [c for c in published if Path("crates", c, "LICENSE").read_bytes() != license_text]
if stale:
    sys.exit("LICENSE copies differ from the repository's LICENSE: " + ", ".join(stale))
print("LICENSE copies OK: " + ", ".join(published))
