# Changelog

What changed for people who run rpimc. The newest is first; versions follow
[semantic versioning](https://semver.org). While the version starts with 0,
a minor release may need a step from you, and says so here.

## 0.1.0 - unreleased

The first release: a preview for people with a Pi 5 who can live with rough
edges.

- Movies, TV shows and anime from local folders and network shares, matched
  on TMDB and AniList, or described by your own NFO files.
- SDR films play inside the interface; HDR10 films switch the TV to HDR at
  the film's own frame rate.
- Installs and updates with one script, with the HDR player ready built.
- Only the TV itself can use rpimc by default. Phones and browsers on your
  network can be let in, and pair with a code shown on the TV.

If you ran rpimc from a checkout before this release:

- It now lives in `/opt/rpimc`. Once it works, `~/rpimc` can go.
- `listen = "0.0.0.0:8787"` in your config still opens it to the network, but
  every device other than the TV must pair first.
- A misspelt key under `[display.cage]` now stops rpimc with an error.
