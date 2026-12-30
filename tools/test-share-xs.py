#!/usr/bin/env python3
"""Checks packaging/server/share-xs.sh and xs-gate in a scratch home. Needs no
xs, sudo or avahi; run it as a regular user."""
import os
import subprocess
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

root = Path(__file__).resolve().parent.parent
KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITEST rpimc@neo"


def script(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"#!/bin/sh\n{body}\n")
    path.chmod(0o755)


with tempfile.TemporaryDirectory() as tmp_name:
    tmp = Path(tmp_name)
    home, etc, films = tmp / "home", tmp / "etc", tmp / "films"
    films.mkdir()
    etc.mkdir()
    script(home / ".local/bin/xs", 'case $1 in mount) echo "  --serve-only" ;; *) echo "xs $*" ;; esac')
    # sudo writes into the scratch folder instead of /etc/avahi/services.
    script(tmp / "bin/sudo", f'''for a do last=$a; done; dest={etc}/$(basename "$last")
if [ "$1" = install ]; then shift 7; cp "$1" "$dest"; else rm -f "$dest"; fi''')
    env = dict(os.environ, HOME=str(home), PATH=f"{tmp}/bin:{os.environ['PATH']}")
    authorized = home / ".ssh/authorized_keys"
    authorized.parent.mkdir()
    authorized.write_text("ssh-ed25519 AAAAOWN me@mac")  # no final newline

    def share(*args: str) -> subprocess.CompletedProcess:
        return subprocess.run([root / "packaging/server/share-xs.sh", *args], env=env, capture_output=True, text=True)

    for _ in range(2):  # a second run replaces the first
        done = share("--key", KEY, str(films), str(tmp))
        assert done.returncode == 0, done.stderr
    lines = authorized.read_text().splitlines()
    gate = home / ".local/libexec/rpimc-xs-gate"
    assert lines == [
        "ssh-ed25519 AAAAOWN me@mac",
        f'restrict,command="{gate} {home}/.local/bin/xs {films} {tmp}" {KEY}',
    ], lines
    advert = ET.parse(etc / "rpimc-xs.service")
    assert [t.text for t in advert.iter("txt-record")][1:] == [f"path={films}", f"path={tmp}"]

    for bad in (["--key", KEY, "/no/such"], ["--key", "not a key", str(films)], ["--key", KEY + '" evil', str(films)],
                ["--key", KEY], [str(films)]):
        assert share(*bad).returncode == 2, bad
    assert authorized.read_text().splitlines() == lines, "a refused run changes nothing"

    def login(asked: str) -> str:
        command = lines[1].split('"')[1]
        run = subprocess.run(["sh", "-c", command], env=dict(env, SSH_ORIGINAL_COMMAND=asked), capture_output=True, text=True)
        return run.stdout.strip() if run.returncode == 0 else "refused"

    ask = "PATH=\"$HOME/.local/bin:$PATH\" 'xs' '--server' '{}'"
    assert login(ask.format(films)) == f"xs --server --read-only {films}"
    for bad in ("", "sh", ask.format("/etc"), ask.format(f"{films}/.."), ask.format(films) + "; id", f"xs --server {films}"):
        assert login(bad) == "refused", bad

    assert share("--remove").returncode == 0
    assert authorized.read_text() == "ssh-ed25519 AAAAOWN me@mac\n"
    assert not gate.exists() and not (etc / "rpimc-xs.service").exists()
print("ok")
