# Security

Please report a vulnerability privately, not in an issue:
[open a private report](https://github.com/s4njee/rpimc/security/advisories/new).
Say what an attacker could do and how to reproduce it. Only the latest release
gets fixes.

## What rpimc defends against

- **Other devices on your network.** By default rpimc listens only to the Pi
  itself. If you open it to the network, a device must pair with a code shown
  on the TV before it can see or do anything.
- **Web pages you visit.** A page from another site cannot use a paired browser
  to control rpimc.
- **Its own mount helper.** rpimc runs as your user. The one program it may run
  as root only mounts and unmounts shares under `/media/rpimc`.

## What it does not

- Traffic is plain HTTP: someone who can read your network's traffic can take
  over a paired device's access. Do not expose the port to the internet.
- Anyone with an account on the Pi can use rpimc without pairing.
- Media files are read by FFmpeg and mpv; keep Raspberry Pi OS updated.
