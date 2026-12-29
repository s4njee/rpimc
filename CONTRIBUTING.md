# Contributing

Bug reports, reports from TVs and Pis we have not tried, and code are all
welcome. For anything larger than a fix, open an issue first: the
[backlog](docs/backlog.md) shows what is planned, and
[docs/plan.md](docs/plan.md) why things are the way they are.

## On a desktop

rpimc builds on Linux only (on Windows, use WSL2). You need
[Rust](https://rustup.rs), Node 24, and `mpv` and `ffmpeg` if you want to play
something.

```sh
pip install pillow
tools/demo-library.py ~/rpimc-demo          # films and shows to look at
(cd web && npm ci && npm run build)
cargo run -p rpimc -- --config ~/rpimc-demo/config.toml
```

Open <http://127.0.0.1:8787>. For changes to the interface, leave that running
and start `npm run dev` in `web/`: <http://localhost:5173> reloads as you save.

`?bench&fake=1500` on the address measures scrolling through 1,500 films.

## On a Pi

Cross-building needs [zig](https://ziglang.org) 0.17,
`cargo install cargo-zigbuild` and
`rustup target add aarch64-unknown-linux-gnu`. Then, with SSH access to the Pi:

```sh
export PI=raspberrypi.local
tools/deploy.sh --install-check   # what a full install would change
tools/deploy.sh --install         # the first time; builds the HDR player on the Pi
tools/deploy.sh                   # afterwards: just the program
```

`tools/bench.sh` measures frame rates on the Pi. `docs/plan.md` section 7 has
the budgets.

## Before a pull request

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test                        # also rewrites web/src/api/generated: commit it
(cd web && npm test && npm run build)
packaging/pi/test-install.sh      # if you changed the installer; needs no Pi
```

CI runs these, the Pi build, and a check of dependencies' licences and known
vulnerabilities (`deny.toml`).

- A bug fix comes with a test that fails without it, where that is practical.
- A new setting goes in [docs/configuration.md](docs/configuration.md); a test
  fails until it does.
- If people who run rpimc will notice the change, add a line to
  [CHANGELOG.md](CHANGELOG.md).
- Commit messages start with the area, then say what changed:
  `library: read sources through a Vfs trait`.
- If it touches playback or the display, say which Pi and TV you tried it on, or
  that you could not.

Contributions are under the project's [MIT License](LICENSE).

## Recording TMDB answers

The film-matching test replays recorded TMDB searches and skips itself while
there are none. With a TMDB key in `secrets.toml`:

```sh
cargo run -p rpimc -- record-fixtures
```

Check that the recordings hold no key before committing them.

## Releasing

1. Set `version` in `Cargo.toml` and run `cargo check` to update `Cargo.lock`.
2. Give the version its date in `CHANGELOG.md`.
3. Run the *release* workflow by hand on that commit, and install its result on
   a Pi.
4. Push the tag: `git tag v0.1.0 && git push origin v0.1.0`. The workflow
   builds everything again and publishes it.
