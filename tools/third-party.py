#!/usr/bin/env python3
"""Print the licence texts of every library compiled into a release.

    tools/third-party.py > THIRD-PARTY-LICENSES.txt

Reads the crates cargo has downloaded for the Pi's target and web's
node_modules (run `npm ci` first). Fails if a package has neither a licence
file nor a declared licence.
"""

import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
TARGET = "aarch64-unknown-linux-gnu"
NAMES = ("licen", "copying", "notice", "unlicense", "copyright")


def texts(folder):
    files = sorted(p for p in folder.iterdir() if p.is_file() and p.name.lower().startswith(NAMES))
    return [(p.name, p.read_text(encoding="utf-8", errors="replace").strip()) for p in files]


def crates():
    """Crates linked into the binaries: normal dependencies, not dev or build ones."""
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET],
        cwd=ROOT, check=True, capture_output=True, encoding="utf-8",
    ).stdout
    meta = json.loads(out)
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    seen, todo = set(), list(meta["workspace_members"])
    while todo:
        pid = todo.pop()
        if pid in seen:
            continue
        seen.add(pid)
        todo += [d["pkg"] for d in nodes[pid]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    for pid in seen:
        p = packages[pid]
        if p["source"]:
            yield p["name"], p["version"], p["license"], pathlib.Path(p["manifest_path"]).parent


def npm():
    lock = json.loads((ROOT / "web/package-lock.json").read_text(encoding="utf-8"))
    for path, p in lock["packages"].items():
        if path and not p.get("dev"):
            yield path.split("node_modules/")[-1], p["version"], p.get("license"), ROOT / "web" / path


def main():
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    print("Libraries compiled into rpimc, and their licences.\n")
    missing = []
    for name, version, licence, folder in sorted({*crates(), *npm()}, key=lambda p: (p[0].lower(), p[1])):
        found = texts(folder)
        if not found and not licence:
            missing.append(name)
        print("=" * 78)
        print(f"{name} {version} ({licence or 'see below'})\n")
        for file, text in found:
            print(f"--- {file}\n{text}\n")
    if missing:
        sys.exit(f"no licence found for: {', '.join(missing)}")


if __name__ == "__main__":
    main()
