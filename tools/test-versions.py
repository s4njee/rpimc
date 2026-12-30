"""Rehearse backup, upgrade and rollback with the real rpimc (`cargo build` first).

A disposable home, no network and no sudo.
"""

import os
from pathlib import Path
import shutil
import socket
import sqlite3
import subprocess
import tarfile
from tempfile import TemporaryDirectory
import time
import urllib.request


ROOT = Path(__file__).resolve().parents[1]
RPIMC = ROOT / "target/debug/rpimc"


def script(path, body):
    path.write_text("#!/usr/bin/env bash\nset -eu\n" + body + "\n")
    path.chmod(0o755)


with TemporaryDirectory() as tmp:
    home = Path(tmp) / "home"
    commands = Path(tmp) / "commands"
    films = Path(tmp) / "films"
    app = home / "rpimc"
    for directory in (commands, films, app / "bin", app / "web", home / ".config/rpimc"):
        directory.mkdir(parents=True)
    (films / "Example (2026).mkv").write_bytes(b"fixture")
    shutil.copy(RPIMC, app / "bin/rpimc")
    shutil.copy(ROOT / "packaging/pi/versions.sh", app)
    (app / "web/index.html").write_text("old UI")
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    config = home / ".config/rpimc/config.toml"
    settings = f"""# the owner's comment
[server]
listen = "127.0.0.1:{port}"
web_dir = "{app}/web"
[display]
mode = "none"
[shares]
discover = false
[[library.sources]]
name = "Films"
path = "{films}"
kind = "movies"
"""
    config.write_text(settings)
    config.with_name("secrets.toml").write_text('omdb = "private-marker"\n')
    config.with_name("secrets.toml").chmod(0o600)
    script(commands / "systemctl", "exit 0")
    script(commands / "sudo", 'echo "$*" >> "$HOME/actions"')
    env = {k: v for k, v in os.environ.items() if not k.startswith("XDG_")}
    env.update(HOME=str(home), PATH=f"{commands}:{os.environ['PATH']}")
    db = home / ".local/share/rpimc/library.db"

    def run(*command, ok=True):
        result = subprocess.run(list(map(str, command)), env=env, capture_output=True, text=True)
        assert (result.returncode == 0) == ok, (command, result.stdout, result.stderr)
        return result.stdout + result.stderr

    def versions(*args, ok=True):
        return run(app / "versions.sh", *args, ok=ok)

    def sql(statement):
        conn = sqlite3.connect(db)
        try:
            rows = conn.execute(statement).fetchall()
            conn.commit()
            return rows
        finally:
            conn.close()

    # A populated library, saved and refused for import while rpimc runs.
    service = subprocess.Popen([app / "bin/rpimc", "serve"], env=env,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    archive = home / "live.tar.gz"
    try:
        for _ in range(100):
            try:
                urllib.request.urlopen(f"http://127.0.0.1:{port}/api/health", timeout=1).close()
                if sql("SELECT 1 FROM movie"):
                    break
            except (OSError, sqlite3.Error):
                pass
            time.sleep(0.1)
        else:
            raise AssertionError("rpimc did not scan the film")
        versions("save")
        run(app / "bin/rpimc", "backup", "export", archive)
        assert "in use" in run(app / "bin/rpimc", "backup", "import", archive, ok=False)
    finally:
        service.terminate()
        service.wait(timeout=20)
    first = versions("list").strip()
    with tarfile.open(archive) as tar:
        assert sorted(tar.getnames()) == ["config.toml", "library.db"]
        assert all(b"private-marker" not in tar.extractfile(m).read() for m in tar)

    # A damaged archive leaves the library alone.
    before = sql("SELECT id, path FROM file")
    assert before
    broken = home / "broken.tar.gz"
    broken.write_bytes(archive.read_bytes()[:400])
    run(app / "bin/rpimc", "backup", "import", broken, ok=False)
    assert sql("SELECT id, path FROM file") == before
    assert config.read_text() == settings

    # Same schema: rollback keeps what was watched since.
    (app / "web/index.html").write_text("new UI")
    sql("CREATE TABLE since_upgrade (x)")
    assert "kept the current library" in versions("restore")
    assert (app / "web/index.html").read_text() == "old UI"
    assert sql("SELECT name FROM sqlite_master WHERE name = 'since_upgrade'")
    assert config.read_text() == settings, "comments survive"
    # A second restore undoes the first.
    versions("restore")
    assert (app / "web/index.html").read_text() == "new UI"

    # A schema the old version can't read: its own library comes back.
    schema = sql("PRAGMA user_version")
    sql("PRAGMA user_version = 999")
    config.write_text(settings + "[from_the_future]\n")
    # Nor can this build read its own settings now, like one that is broken.
    assert "returned to the library" in versions("restore", first)
    assert sql("PRAGMA user_version") == schema
    assert sql("SELECT id, path FROM file") == before
    assert not sql("SELECT name FROM sqlite_master WHERE name = 'since_upgrade'")
    newest = app / "versions" / versions("list").splitlines()[-1]
    assert (newest / "library-files/library.db").is_file()
    assert config.read_text() == settings

    versions("restore", "20000101-000000", ok=False)
    versions("restore", "../rpimc", ok=False)
    actions = (home / "actions").read_text().splitlines()
    assert actions == ["systemctl stop rpimc.service", "systemctl start rpimc.service"] * 3
    assert not [p for p in app.iterdir() if p.name.startswith(".")]
    print("Backup, upgrade and rollback checks passed")
