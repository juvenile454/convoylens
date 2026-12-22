#!/usr/bin/env python3
"""Regenerate the third-party inventory and license texts from the lockfiles.

* THIRD_PARTY_NOTICES.md: crate counts, the SPDX table, the MPL-2.0 table, the table of all Rust
  crates and the versions of the npm packages (the prose is written by hand).
* THIRD_PARTY_LICENSES.txt: the license and notice files of every package that is part of the
  desktop app on one of the release targets. The installers ship this file.

Needs the crate sources (Cargo downloads them) and `npm ci` in apps/desktop. A package without a
license file stops the script: add the text from its repository to scripts/license-texts/ and name
it in FALLBACK_TEXTS.

Usage: python3 scripts/third_party.py [--check]     (--check only compares, exit 1 if outdated)
"""

import json
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NOTICES = ROOT / "THIRD_PARTY_NOTICES.md"
LICENSES = ROOT / "THIRD_PARTY_LICENSES.txt"
TEXTS = ROOT / "scripts" / "license-texts"
FRONTEND = ROOT / "apps" / "desktop"
APP = "convoylens-desktop"
# The targets of .github/workflows/release.yml.
TARGETS = (
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
)
# Packages published without a license file: name pattern -> text from the upstream repository.
FALLBACK_TEXTS = (
    (r"alloc-stdlib", "rust-alloc-no-stdlib.txt"),
    (r"(objc2|block2|dispatch2)(-.*)?", "objc2.txt"),
    (r"dlopen2(_derive)?", "dlopen2.txt"),
    (r"libappindicator(-sys)?", "libappindicator.txt"),
    (r"webview2-com(-.*)?", "webview2-rs.txt"),
    (r"selectors", "MPL-2.0.txt"),
)
LICENSE_FILE = re.compile(r"(?<![a-z])(UN)?(LICEN[SC]E|COPYING|COPYRIGHT|NOTICE)", re.I)
NOT_A_TEXT = {".rs", ".toml", ".py", ".json", ".html", ".sh", ".js", ".ts", ".hbs"}
ALTERNATIVE = re.compile(r"APACHE|UNLICENSE|ZLIB|BSL|BOOST|LGPL", re.I)


def cargo_metadata(target=None):
    cmd = ["cargo", "metadata", "--locked", "--format-version", "1"]
    if target:
        cmd += ["--filter-platform", target]
    return json.loads(subprocess.check_output(cmd, cwd=ROOT))


def all_crates():
    meta = cargo_metadata()
    crates = [p for p in meta["packages"] if p["source"]]
    return sorted(crates, key=lambda p: (p["name"], p["version"]))


def shipped_crates():
    """Crates linked into the app (or its proc macros) on at least one release target."""
    shipped = {}
    for target in TARGETS:
        meta = cargo_metadata(target)
        packages = {p["id"]: p for p in meta["packages"]}
        nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
        todo = [i for i, p in packages.items() if p["name"] == APP]
        seen = set()
        while todo:
            current = todo.pop()
            if current in seen:
                continue
            seen.add(current)
            for dep in nodes[current]["deps"]:
                if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                    todo.append(dep["pkg"])
        shipped.update({i: packages[i] for i in seen if packages[i]["source"]})
    return sorted(shipped.values(), key=lambda p: (p["name"], p["version"]))


def npm_packages():
    """Runtime packages of the frontend: everything reachable through `dependencies`."""
    lock = json.loads((FRONTEND / "package-lock.json").read_text(encoding="utf-8"))["packages"]
    todo, found = list(lock[""]["dependencies"]), {}
    while todo:
        name = todo.pop()
        if name not in found:
            found[name] = lock[f"node_modules/{name}"]
            todo += found[name].get("dependencies", {})
            # Two versions of one package would need their own rows and texts.
            if any(key.endswith(f"/node_modules/{name}") for key in lock):
                sys.exit(f"npm package {name} is installed in more than one version: extend npm_packages()")
    return sorted(found.items())


def license_files(folder, expression):
    files = [
        path
        for pattern in ("*", "*/*")
        for path in folder.glob(pattern)
        if path.is_file()
        and LICENSE_FILE.search(path.name)
        and path.suffix.lower() not in NOT_A_TEXT
        and "node_modules" not in path.relative_to(folder).parts
    ]
    # A plain choice that includes MIT is used under MIT; the texts of the alternatives are left
    # out. Expressions with AND keep every file.
    choice = re.split(r"\s+OR\s+|\s*/\s*", expression)
    if len(choice) > 1 and "MIT" in choice and any("MIT" in f.name.upper() for f in files):
        files = [f for f in files if "MIT" in f.name.upper() or not ALTERNATIVE.search(f.name)]
    return sorted(files, key=lambda f: f.relative_to(folder).as_posix())


def read_text(path):
    text = path.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").replace("\f", "")
    return "\n".join(line.rstrip() for line in text.split("\n")).strip("\n")


def render_licenses():
    packages = [
        (p["name"], p["version"], p["license"] or "see text", Path(p["manifest_path"]).parent)
        for p in shipped_crates()
    ]
    for name, entry in npm_packages():
        folder = FRONTEND / "node_modules" / name
        if not folder.is_dir():
            sys.exit(f"{folder.relative_to(ROOT)} is missing: run `npm ci` in apps/desktop first")
        packages.append((name, entry["version"], entry.get("license", "see text"), folder))

    texts, missing = {}, []
    for name, version, expression, folder in packages:
        files = license_files(folder, expression)
        if not files:
            files = [TEXTS / text for pattern, text in FALLBACK_TEXTS if re.fullmatch(pattern, name)]
        if not files:
            missing.append(f"{name} {version} ({expression})")
        for file in files:
            text = read_text(file)
            entry = texts.setdefault(" ".join(text.split()), (text, []))
            label = f"{name} {version} ({expression})"
            if label not in entry[1]:
                entry[1].append(label)
    if missing:
        sys.exit("No license text for: " + ", ".join(missing) + "\nSee FALLBACK_TEXTS in scripts/third_party.py.")

    rule = "=" * 80
    out = [
        "Third-party licenses of the ConvoyLens desktop app",
        "",
        f"License and notice texts of the {len(packages)} Rust crates and npm packages that are part of the",
        "app on at least one release platform. Identical texts are printed once. A package that",
        "offers a choice including MIT is used under the MIT license.",
        "Generated by scripts/third_party.py; the overview is in THIRD_PARTY_NOTICES.md.",
    ]
    for text, users in sorted(texts.values(), key=lambda item: (item[1][0].lower(), item[0])):
        out += ["", rule, *users, rule, "", text]
    return "\n".join(out) + "\n", len(packages)


def spdx_ids(expression):
    ids, skip = set(), False
    for token in re.findall(r"[A-Za-z0-9.+-]+", expression.replace("/", " OR ")):
        if skip:
            skip = False
        elif token == "WITH":
            skip = True
        elif token not in ("OR", "AND"):
            ids.add(token)
    return ids


def table(header, align, rows):
    return f"{header}\n{align}\n" + "".join(f"| {' | '.join(row)} |\n" for row in rows)


def render_notices(text):
    crates = all_crates()

    def replace(pattern, replacement, what):
        nonlocal text
        text, count = re.subn(pattern, lambda m: m.expand(replacement), text)
        if count != 1:
            sys.exit(f"THIRD_PARTY_NOTICES.md: {what} not found")

    def replace_table(header, align, rows):
        nonlocal text
        start = text.index(header)
        end = text.index("\n\n", start) + 1
        text = text[:start] + table(header, align, rows) + text[end:]

    replace(r"(\| Rust crates \| )\d+( \|)", rf"\g<1>{len(crates)}\g<2>", "summary row")
    replace(r"(Alphabetical list of the )\d+( third-party crates)", rf"\g<1>{len(crates)}\g<2>", "crate count")
    counts = Counter(i for p in crates for i in spdx_ids(p["license"] or "NOASSERTION"))
    replace_table(
        "| SPDX identifier | Rust crates mentioning it |",
        "|---|---:|",
        [(f"`{k}`", str(v)) for k, v in sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))],
    )
    replace_table(
        "| Crate | Version | Source |",
        "|---|---|---|",
        [
            (f"`{p['name']}`", p["version"], f"<{p['repository'] or 'https://crates.io/crates/' + p['name']}>")
            for p in crates
            if "MPL-2.0" in spdx_ids(p["license"] or "")
        ],
    )
    replace_table(
        "| Crate | Version | License |",
        "|---|---|---|",
        [(f"`{p['name']}`", p["version"], p["license"] or "NOASSERTION") for p in crates],
    )
    npm = npm_packages()
    replace(r"(\| npm runtime packages \| )\d+( \|)", rf"\g<1>{len(npm)}\g<2>", "npm summary row")
    listed = re.findall(r"^\| `([^`]+)` \|", text[text.index("| Package | Version |") :].split("\n\n")[0], re.M)
    if sorted(listed) != [name for name, _ in npm]:
        sys.exit("THIRD_PARTY_NOTICES.md: the npm table must list exactly " + ", ".join(name for name, _ in npm))
    for name, entry in npm:
        replace(
            rf"(\| `{re.escape(name)}` \| )[^|]+ \| [^|]+( \|)",
            rf"\g<1>{entry['version']} | {entry.get('license', 'see text')}\g<2>",
            f"npm package {name}",
        )
    return text, len(crates)


def main():
    check = sys.argv[1:] == ["--check"]
    if sys.argv[1:] and not check:
        sys.exit(__doc__)
    old_notices = NOTICES.read_text(encoding="utf-8")
    notices, crates = render_notices(old_notices)
    licenses, packages = render_licenses()
    old_licenses = LICENSES.read_text(encoding="utf-8") if LICENSES.exists() else ""
    outdated = [p.name for p, old, new in ((NOTICES, old_notices, notices), (LICENSES, old_licenses, licenses)) if old != new]
    if check and outdated:
        sys.exit(f"Outdated: {', '.join(outdated)}. Run python3 scripts/third_party.py")
    if not check:
        NOTICES.write_text(notices, encoding="utf-8", newline="\n")
        LICENSES.write_text(licenses, encoding="utf-8", newline="\n")
    print(f"Third-party files OK: {crates} locked crates, license texts of {packages} shipped packages")


if __name__ == "__main__":
    main()
