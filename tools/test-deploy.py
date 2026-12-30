"""Exercise deploy.sh with local rsync and a disposable Pi home. No network or sudo."""

import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]


def script(path, body):
    path.write_text("#!/usr/bin/env bash\nset -eu\n" + body + "\n")
    path.chmod(0o755)


with TemporaryDirectory() as tmp:
    work = Path(tmp)
    home = work / "pi"
    commands = work / "commands"
    for directory in (home, commands, work / "tools", work / "web/dist"):
        directory.mkdir(parents=True)
    shutil.copy(ROOT / "tools/deploy.sh", work / "tools")
    shutil.copytree(ROOT / "packaging/pi", work / "packaging/pi")
    release = work / "target/aarch64-unknown-linux-gnu/release"
    release.mkdir(parents=True)
    for binary in ("rpimc", "rpimc-mount", "rpimc-xsfs"):
        # Stands in for `rpimc backup export ARCHIVE`.
        script(release / binary, 'echo archive > "$3"')
    script(commands / "cargo", 'test "$*" = "pi --locked"')
    script(work / "tools/web-build.sh", "echo built > web/dist/index.html")
    script(commands / "ssh", """
        if [[ $1 == -t ]]; then shift; fi
        [[ $1 == media@test-pi ]] || exit 1
        cd "$HOME"
        exec sh -c "$2"
    """)
    script(commands / "rsync", """
        dest=${!#}
        [[ $dest == media@test-pi:rpimc/* ]] || exit 1
        # macOS rsync also looks up its local receiver in PATH.
        export PATH=${PATH#*:}
        exec rsync "${@:1:$#-1}" "$HOME/${dest#*:}"
    """)
    script(work / "packaging/pi/install.sh", 'echo "install${1:+ $1}" >> actions')
    script(commands / "systemctl", 'test "$*" = "is-enabled --quiet rpimc.service"')
    script(commands / "sudo", 'echo "$*" >> actions')

    def deploy(*args, expected=0):
        env = dict(os.environ, HOME=str(home), PI="media@test-pi",
                   PATH=f"{commands}:{os.environ['PATH']}")
        result = subprocess.run(["tools/deploy.sh", *args], cwd=work, env=env)
        assert result.returncode == expected, args

    config = home / ".config/rpimc/config.toml"
    deploy("--install", "--install-check", expected=2)
    # A failed render must leave the next deploy free to seed a complete file.
    script(commands / "sed", "echo partial; exit 1")
    deploy("--install", expected=1)
    assert not config.exists()
    assert not list(config.parent.glob("config.toml.*"))
    (commands / "sed").unlink()

    deploy("--install")
    template = (ROOT / "packaging/pi/config.toml").read_text()
    assert config.read_text() == template.replace("@HOME@", str(home))
    index = home / "rpimc/web/index.html"
    assert index.read_text() == "built\n"
    assert (home / "rpimc/bin/rpimc-mount").is_file()

    secrets = config.with_name("secrets.toml")
    library = home / ".local/share/rpimc/library.db"
    library.parent.mkdir(parents=True)
    saved = {config: "# owner settings", secrets: 'tmdb = "fixture"', library: "watch history"}
    for path, contents in saved.items():
        path.write_text(contents)
    deploy("--install")
    deploy("--install-check")
    index.write_text("keep this UI")
    deploy("--no-web")
    assert index.read_text() == "keep this UI"
    for path, contents in saved.items():
        assert path.read_text() == contents
    restart = "systemctl restart rpimc.service"
    assert (home / "actions").read_text().splitlines() == [
        "install", restart, "install", restart, "install --dry-run", restart, restart
    ]
    versions = sorted((home / "rpimc/versions").iterdir())
    assert len(versions) == 4, "one for each deploy but the first"
    assert (versions[-1] / "web/index.html").read_text() == "keep this UI"
    assert (versions[-1] / "library.tar.gz").is_file()
    assert not list((home / "rpimc/versions").rglob("secrets.toml"))
    # A library that can't be saved stops the deploy before it copies anything.
    script(home / "rpimc/bin/rpimc", "exit 1")
    deploy("--no-web", expected=1)
    assert (home / "rpimc/bin/rpimc").read_text().endswith("exit 1\n")
    assert len(list((home / "rpimc/versions").iterdir())) == 4
    print("Deploy checks passed")
