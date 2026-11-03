#!/usr/bin/env python3
"""rpimc spike backend.

Serves the web UI and a movie library, launches the webview, and plays files
through the player profiles in players.json so each display path can be
measured on the Pi. Standard library only: it must run on a stock Raspberry
Pi OS Lite image with nothing installed from pip.
"""

import argparse
import codecs
import json
import os
import queue
import shlex
import signal
import socket
import subprocess
import tempfile
import threading
import time
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlparse

SPIKE = Path(__file__).resolve().parent.parent
WEB = SPIKE / "web"
RESULTS = SPIKE / "results"
FIXTURES = SPIKE / "fixtures"
VIDEO_EXT = {".mkv", ".mp4", ".m4v", ".mov", ".ts", ".webm"}
CONTENT_TYPES = {
    ".html": "text/html; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
    ".json": "application/json",
    ".svg": "image/svg+xml",
    ".jpg": "image/jpeg",
    ".png": "image/png",
    ".ttf": "font/ttf",
    ".mp4": "video/mp4",
    ".m4v": "video/mp4",
    ".mkv": "video/x-matroska",
    ".webm": "video/webm",
    ".ts": "video/mp2t",
}

# Steady-state window for speed and drop figures: playback start is noisy.
WARMUP_S = 5.0


def ms_since(t0):
    return round((time.monotonic() - t0) * 1000)


def record(name, entry):
    """Append one result line to results/<name>.jsonl and echo it."""
    RESULTS.mkdir(exist_ok=True)
    entry = {"ts": time.strftime("%Y-%m-%dT%H:%M:%S"), "host": socket.gethostname(), **entry}
    line = json.dumps(entry)
    with open(RESULTS / f"{name}.jsonl", "a") as f:
        f.write(line + "\n")
    print(f"[{name}] {line}", flush=True)


class Bus:
    """Fan-out of server events to every open /api/events stream."""

    def __init__(self):
        self._subs = set()
        self._lock = threading.Lock()

    def subscribe(self):
        q = queue.Queue(maxsize=64)
        with self._lock:
            self._subs.add(q)
        return q

    def unsubscribe(self, q):
        with self._lock:
            self._subs.discard(q)

    def publish(self, event):
        with self._lock:
            subs = list(self._subs)
        for q in subs:
            try:
                q.put_nowait(event)
            except queue.Full:
                pass  # a stalled client misses events rather than blocking playback


# --- library -----------------------------------------------------------------

WORDS_A = ["Silent", "Last", "Hollow", "Crimson", "Northern", "Paper", "Glass", "Distant",
           "Burning", "Quiet", "Golden", "Broken", "Velvet", "Iron", "Winter", "Lost"]
WORDS_B = ["Harbor", "Signal", "Garden", "Frontier", "Engine", "Orchard", "Station", "Tide",
           "Archive", "Canyon", "Lantern", "Meridian", "Circuit", "Atlas", "Monsoon", "Relay"]


class Library:
    """Real clips from the media folder, padded with synthetic titles so the
    grid is big enough to stress scrolling. Synthetic titles play the real
    clips in turn."""

    def __init__(self, media_dir, count, posters_dir):
        clips = []
        if media_dir and media_dir.is_dir():
            clips = sorted(p for p in media_dir.rglob("*")
                           if p.is_file() and p.suffix.lower() in VIDEO_EXT)
        posters = sorted(posters_dir.glob("*.jpg"))

        items = [{"title": p.stem.replace("_", " ").replace(".", " "), "path": p,
                  "poster": self._sidecar_poster(p), "synthetic": False} for p in clips]
        n = 0
        while len(items) < count:
            title = f"The {WORDS_A[n % 16]} {WORDS_B[(n * 7 + n // 16) % 16]}"
            if n >= 256:
                title += f" {n // 256 + 1}"
            items.append({"title": title, "path": clips[n % len(clips)] if clips else None,
                          "poster": None, "synthetic": True})
            n += 1
        for i, item in enumerate(items):
            item["id"] = i
            item["year"] = 1968 + (i * 7) % 57
            item["minutes"] = 84 + (i * 13) % 71
            if item["poster"] is None and posters:
                item["poster"] = posters[i % len(posters)]
        self.items = items

    @staticmethod
    def _sidecar_poster(clip):
        for name in (clip.with_suffix(".jpg"), clip.with_name(clip.stem + "-poster.jpg")):
            if name.is_file():
                return name
        return None

    def get(self, item_id):
        if 0 <= item_id < len(self.items):
            return self.items[item_id]
        return None

    def public(self):
        return [{"id": it["id"], "title": it["title"], "year": it["year"],
                 "minutes": it["minutes"], "playable": it["path"] is not None,
                 "synthetic": it["synthetic"],
                 "clip": it["path"].name if it["path"] else None}
                for it in self.items]


def poster_svg(item):
    hue = (item["id"] * 47) % 360
    title = item["title"].replace("&", "&amp;").replace("<", "&lt;")
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="400" height="600" viewBox="0 0 400 600">
<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
<stop offset="0" stop-color="hsl({hue},45%,32%)"/><stop offset="1" stop-color="hsl({(hue + 60) % 360},50%,12%)"/>
</linearGradient></defs>
<rect width="400" height="600" fill="url(#g)"/>
<text x="32" y="540" font-family="sans-serif" font-size="34" font-weight="700" fill="#f2efee">{title}</text>
</svg>""".encode()


# --- webview process -----------------------------------------------------------

class UiProcess:
    """The webview this backend launched, so a handoff profile can take the
    display away from it and give it back."""

    def __init__(self, cmd):
        self.cmd = cmd
        self.proc = None

    @property
    def managed(self):
        return bool(self.cmd)

    def start(self):
        if self.cmd:
            print(f"[ui] start: {shlex.join(self.cmd)}", flush=True)
            # Own process group: WPE and Chromium fork helper processes that
            # must die with it, or one of them keeps DRM master.
            self.proc = subprocess.Popen(self.cmd, start_new_session=True)

    def stop(self, timeout=5.0):
        if not self.proc or self.proc.poll() is not None:
            return
        os.killpg(self.proc.pid, signal.SIGTERM)
        try:
            self.proc.wait(timeout)
        except subprocess.TimeoutExpired:
            os.killpg(self.proc.pid, signal.SIGKILL)
            self.proc.wait()


# --- player engines ------------------------------------------------------------

def expand(template, **values):
    return [arg.format(**values) for arg in template]


def probe_mode(path):
    """The clip's exact display mode as mpv's --drm-mode wants it (WxH@R),
    so the TV runs at the content's own rate. Atrium found mode indices
    reorder when the TV is re-probed, so it is always a spec, never an index."""
    out = subprocess.run(
        ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
         "stream=width,height,r_frame_rate", "-of", "json", str(path)],
        capture_output=True, text=True, timeout=10, check=True)
    s = json.loads(out.stdout)["streams"][0]
    num, _, den = s["r_frame_rate"].partition("/")
    return f"{s['width']}x{s['height']}@{int(num) / int(den or 1):.3f}"


def profile_env(profile):
    """Environment for a player: profile values fill in, never override, so
    WAYLAND_DISPLAY inherited inside cage wins over the outside-cage default."""
    env = dict(os.environ)
    for key, value in profile.get("env", {}).items():
        env.setdefault(key, value)
    return env


class MpvIpc:
    """Minimal synchronous client for mpv's JSON IPC socket."""

    def __init__(self, path, proc, timeout=10.0):
        deadline = time.monotonic() + timeout
        while True:
            if proc.poll() is not None:
                raise RuntimeError(f"mpv exited with {proc.returncode} before its IPC socket opened")
            try:
                self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                self.sock.connect(path)
                break
            except (FileNotFoundError, ConnectionRefusedError):
                self.sock.close()
                if time.monotonic() > deadline:
                    raise RuntimeError("mpv IPC socket never opened")
                time.sleep(0.05)
        self.sock.settimeout(2.0)
        self.buf = b""
        self.next_id = 1

    def get(self, prop):
        rid = self.next_id
        self.next_id += 1
        self.sock.sendall(json.dumps({"command": ["get_property", prop], "request_id": rid}).encode() + b"\n")
        while True:
            while b"\n" not in self.buf:
                chunk = self.sock.recv(65536)
                if not chunk:
                    raise ConnectionError("mpv closed IPC")
                self.buf += chunk
            line, self.buf = self.buf.split(b"\n", 1)
            msg = json.loads(line)
            if msg.get("request_id") == rid:
                return msg.get("data") if msg.get("error") == "success" else None

    def close(self):
        self.sock.close()


class MpvEngine:
    PROPS = ["playback-time", "frame-drop-count", "decoder-frame-drop-count",
             "vo-delayed-frame-count", "estimated-frame-number", "hwdec-current",
             "container-fps", "video-codec", "width", "height"]

    def __init__(self, profile, path):
        self.profile = profile
        self.path = path
        self.ipc_path = os.path.join(tempfile.gettempdir(), f"rpimc-mpv-{os.getpid()}.sock")
        self.proc = None
        self.ipc = None

    def start(self):
        if os.path.exists(self.ipc_path):
            os.unlink(self.ipc_path)
        self.mode = probe_mode(self.path) if any("{mode}" in a for a in self.profile["cmd"]) else ""
        cmd = expand(self.profile["cmd"], file=str(self.path), ipc=self.ipc_path, mode=self.mode)
        print(f"[player] {shlex.join(cmd)}", flush=True)
        self.proc = subprocess.Popen(cmd, env=profile_env(self.profile))
        self.ipc = MpvIpc(self.ipc_path, self.proc)

    def sample(self):
        """Current position and counters, or None once playback has ended."""
        if self.proc.poll() is not None:
            return None
        try:
            values = {name: self.ipc.get(name) for name in self.PROPS}
        except (ConnectionError, OSError, ValueError):
            return None
        values["pos"] = values.pop("playback-time")
        return values

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()

    def close(self):
        self.stop()
        if self.proc:
            try:
                self.proc.wait(5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
            self.result_code = self.proc.returncode
        if self.ipc:
            self.ipc.close()


class KodiRpc:
    """Kodi's TCP JSON-RPC sends bare JSON objects with no delimiter, mixed
    with notifications, so replies are framed by decoding one object at a time."""

    def __init__(self, port, proc, timeout=30.0):
        deadline = time.monotonic() + timeout
        while True:
            if proc.poll() is not None:
                raise RuntimeError(f"kodi exited with {proc.returncode} before JSON-RPC came up")
            try:
                self.sock = socket.create_connection(("127.0.0.1", port), timeout=2.0)
                break
            except OSError:
                if time.monotonic() > deadline:
                    raise RuntimeError(f"kodi JSON-RPC never answered on port {port}")
                time.sleep(0.2)
        self.text = ""
        self.utf8 = codecs.getincrementaldecoder("utf-8")()
        self.decoder = json.JSONDecoder()
        self.next_id = 1

    def call(self, method, params=None):
        rid = self.next_id
        self.next_id += 1
        msg = {"jsonrpc": "2.0", "method": method, "id": rid}
        if params is not None:
            msg["params"] = params
        self.sock.sendall(json.dumps(msg).encode())
        while True:
            obj = self._read()
            if obj.get("id") == rid:
                if "error" in obj:
                    raise RuntimeError(f"{method}: {obj['error']}")
                return obj.get("result")

    def _read(self):
        while True:
            self.text = self.text.lstrip()
            if self.text:
                try:
                    obj, end = self.decoder.raw_decode(self.text)
                    self.text = self.text[end:]
                    return obj
                except json.JSONDecodeError:
                    pass  # incomplete object: read more
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ConnectionError("kodi closed JSON-RPC")
            self.text += self.utf8.decode(chunk)

    def close(self):
        self.sock.close()


class KodiEngine:
    """Kodi standalone on GBM as a playback-only child: spawn, Player.Open,
    poll position, quit when the file ends."""

    def __init__(self, profile, path):
        self.profile = profile
        self.path = path
        self.proc = None
        self.rpc = None
        self.player_id = None

    def start(self):
        cmd = expand(self.profile["cmd"], file=str(self.path))
        print(f"[player] {shlex.join(cmd)}", flush=True)
        self.proc = subprocess.Popen(cmd)
        self.rpc = KodiRpc(self.profile.get("rpc_port", 9090), self.proc)
        self.rpc.call("Player.Open", {"item": {"file": str(self.path)}})

    def sample(self):
        if self.proc.poll() is not None:
            return None
        try:
            players = self.rpc.call("Player.GetActivePlayers")
            video = [p for p in players if p.get("type") == "video"]
            if not video:
                # Player.Open returns before the player exists; only an
                # empty list after playback started means the file ended.
                return None if self.player_id is not None else {"pos": None}
            self.player_id = video[0]["playerid"]
            props = self.rpc.call("Player.GetProperties", {
                "playerid": self.player_id, "properties": ["time", "totaltime", "speed"]})
        except (ConnectionError, OSError, RuntimeError):
            return None
        t = props["time"]
        pos = t["hours"] * 3600 + t["minutes"] * 60 + t["seconds"] + t["milliseconds"] / 1000
        return {"pos": pos, "speed": props.get("speed")}

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()

    def close(self):
        if self.rpc and self.proc.poll() is None:
            try:
                self.rpc.call("Application.Quit")
            except (ConnectionError, OSError, RuntimeError):
                pass
        if self.rpc:
            self.rpc.close()
        if self.proc:
            try:
                self.proc.wait(10)
            except subprocess.TimeoutExpired:
                self.proc.terminate()
                self.proc.wait()
            self.result_code = self.proc.returncode


ENGINES = {"mpv": MpvEngine, "kodi": KodiEngine}


class Player:
    """Runs one playback at a time and records how the display path behaved."""

    def __init__(self, profiles, ui, bus):
        self.profiles = profiles
        self.ui = ui
        self.bus = bus
        self.engine = None
        self.lock = threading.Lock()
        self.pending = None  # record waiting for the webview to come back after a handoff
        self.restore_t0 = None

    def play(self, item, profile_name):
        with self.lock:
            if self.engine is not None or self.pending is not None:
                return "busy"
            profile = self.profiles.get(profile_name)
            if profile is None:
                return f"unknown profile {profile_name}"
            kind = profile.get("kind", "mpv")
            self.engine = ENGINES[kind](profile, item["path"])
        threading.Thread(target=self._run, args=(item, profile_name, profile), daemon=True).start()
        return None

    def stop(self):
        with self.lock:
            if self.engine:
                self.engine.stop()

    def ui_ready(self, info):
        with self.lock:
            rec, t0 = self.pending, self.restore_t0
            self.pending = None
        if rec is not None:
            rec["ui_restore_ms"] = ms_since(t0)
            rec["ui_load_ms"] = info.get("loadMs")
            record("playback", rec)

    def _run(self, item, profile_name, profile):
        engine = self.engine
        handoff = bool(profile.get("handoff")) and self.ui.managed
        rec = {"profile": profile_name, "clip": item["path"].name, "handoff": handoff}
        self.bus.publish({"type": "player", "state": "starting", "title": item["title"],
                          "profile": profile_name})
        t0 = time.monotonic()
        if handoff:
            self.ui.stop()
            rec["ui_down_ms"] = ms_since(t0)
        try:
            # Pre-play commands run once the display is free, e.g. raising
            # the connector's max bpc, which mpv never sets itself.
            for pre in profile.get("pre", []):
                done = subprocess.run(pre, capture_output=True, text=True, timeout=10)
                if done.returncode != 0:
                    rec.setdefault("pre_errors", []).append(f"{pre[0]}: {done.stderr.strip()[-200:]}")
            engine.start()
            if getattr(engine, "mode", ""):
                rec["drm_mode"] = engine.mode
            rec.update(self._watch(engine, t0))
        except Exception as e:  # recorded, not raised: the UI must come back
            rec["error"] = str(e)
        finally:
            engine.close()
            rec["exit_code"] = getattr(engine, "result_code", None)
            with self.lock:
                self.engine = None
                if handoff:
                    self.pending, self.restore_t0 = rec, time.monotonic()
            self.bus.publish({"type": "player", "state": "idle"})
        if handoff:
            self.ui.start()
            threading.Timer(60.0, self.ui_ready, args=({"loadMs": None},)).start()
        else:
            record("playback", rec)

    def _watch(self, engine, t0):
        out = {}
        first = None  # (wall, sample) at the first advancing position
        warm = None   # (wall, sample) after WARMUP_S of playback
        last = None
        while True:
            s = engine.sample()
            now = time.monotonic()
            if s is None:
                break
            if first is None and now - t0 > 60:
                engine.stop()
                out["error"] = "no frame within 60 s"
                break
            if s.get("pos") is not None:
                if first is None and s["pos"] > 0:
                    first = (now, s)
                    out["first_frame_ms"] = round((now - t0) * 1000)
                if first and warm is None and now - first[0] >= WARMUP_S:
                    warm = (now, s)
                last = (now, s)
                self.bus.publish({"type": "stats", **s})
            time.sleep(0.05 if first is None else 1.0)

        if last:
            s = last[1]
            out.update({k: s.get(k) for k in ("hwdec-current", "video-codec", "width", "height",
                                               "container-fps") if k in s})
            out["drops_total"] = s.get("frame-drop-count")
            out["decoder_drops_total"] = s.get("decoder-frame-drop-count")
        if warm and last and last[0] - warm[0] >= 2.0:
            (w_t, w), (l_t, l) = warm, last
            wall = l_t - w_t
            out["window_s"] = round(wall, 1)
            # Video seconds per wall second: a path can report few drops
            # because it presents late (slow motion), so drops alone lie.
            out["speed"] = round((l["pos"] - w["pos"]) / wall, 3)
            if "frame-drop-count" in l and l.get("frame-drop-count") is not None:
                frames = (l.get("estimated-frame-number") or 0) - (w.get("estimated-frame-number") or 0)
                drops = l["frame-drop-count"] - (w.get("frame-drop-count") or 0)
                out["window_frames"] = frames
                out["window_drops"] = drops
                out["window_drop_pct"] = round(100 * drops / frames, 1) if frames > 0 else None
        return out


# --- HTTP ----------------------------------------------------------------------

class Handler(BaseHTTPRequestHandler):
    server_version = "rpimc-spike"
    app = None  # set in main()

    def log_message(self, fmt, *args):
        pass  # results go to stdout via record(); per-request logs drown them

    # helpers

    def send_json(self, obj, status=HTTPStatus.OK):
        body = json.dumps(obj).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def send_bytes(self, body, ctype, cache=True):
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "max-age=3600" if cache else "no-store")
        self.end_headers()
        self.wfile.write(body)

    def send_file(self, path):
        """Serve a file with single-range support, which <video> needs to seek."""
        ctype = CONTENT_TYPES.get(path.suffix.lower(), "application/octet-stream")
        size = path.stat().st_size
        start, end = 0, size - 1
        rng = self.headers.get("Range")
        if rng and rng.startswith("bytes="):
            first, _, last = rng[6:].split(",")[0].partition("-")
            if first:
                start = int(first)
                end = int(last) if last else end
            else:
                start = max(0, size - int(last))
            end = min(end, size - 1)
            if start > end:
                self.send_response(HTTPStatus.REQUESTED_RANGE_NOT_SATISFIABLE)
                self.send_header("Content-Range", f"bytes */{size}")
                self.end_headers()
                return
            self.send_response(HTTPStatus.PARTIAL_CONTENT)
            self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        else:
            self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", ctype)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(end - start + 1))
        # The UI files change while iterating on the spike; posters and clips do not.
        self.send_header("Cache-Control", "no-cache" if path.is_relative_to(WEB) else "max-age=3600")
        self.end_headers()
        with open(path, "rb") as f:
            f.seek(start)
            remaining = end - start + 1
            try:
                while remaining > 0:
                    chunk = f.read(min(1 << 20, remaining))
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    remaining -= len(chunk)
            except (BrokenPipeError, ConnectionResetError):
                pass  # the video element abandons ranges all the time

    def read_json(self):
        length = int(self.headers.get("Content-Length") or 0)
        if not length:
            return {}
        return json.loads(self.rfile.read(length))

    def item_from_path(self, prefix):
        try:
            return self.app.library.get(int(self.path_only[len(prefix):]))
        except ValueError:
            return None

    # routes

    def do_GET(self):
        app = self.app
        self.path_only = urlparse(self.path).path
        p = self.path_only
        if p == "/api/library":
            return self.send_json(app.library.public())
        if p == "/api/config":
            return self.send_json({"profiles": list(app.profiles), "profile": app.default_profile,
                                   "uiManaged": app.ui.managed, "host": socket.gethostname()})
        if p == "/api/ui-state":
            return self.send_json(app.ui_state)
        if p == "/api/events":
            return self.stream_events()
        if p.startswith("/poster/"):
            item = self.item_from_path("/poster/")
            if item is None:
                return self.send_error(HTTPStatus.NOT_FOUND)
            if item["poster"]:
                return self.send_file(item["poster"])
            return self.send_bytes(poster_svg(item), "image/svg+xml")
        if p.startswith("/media/"):
            item = self.item_from_path("/media/")
            if item is None or item["path"] is None:
                return self.send_error(HTTPStatus.NOT_FOUND)
            return self.send_file(item["path"])
        target = (WEB / p.lstrip("/")).resolve()
        if p.endswith("/"):
            target = target / "index.html"
        if not target.is_relative_to(WEB) or not target.is_file():
            return self.send_error(HTTPStatus.NOT_FOUND)
        return self.send_file(target)

    def do_POST(self):
        app = self.app
        self.path_only = urlparse(self.path).path
        p = self.path_only
        try:
            body = self.read_json()
        except ValueError:
            return self.send_json({"error": "bad json"}, HTTPStatus.BAD_REQUEST)
        if p == "/api/play":
            item = app.library.get(int(body.get("id", -1)))
            if item is None or item["path"] is None:
                return self.send_json({"error": "not playable"}, HTTPStatus.BAD_REQUEST)
            err = app.player.play(item, body.get("profile") or app.default_profile)
            if err:
                return self.send_json({"error": err}, HTTPStatus.CONFLICT)
            return self.send_json({"ok": True})
        if p == "/api/stop":
            app.player.stop()
            return self.send_json({"ok": True})
        if p == "/api/ready":
            app.player.ui_ready(body)
            return self.send_json({"ok": True})
        if p == "/api/ui-state":
            app.ui_state.update(body)
            return self.send_json({"ok": True})
        if p == "/api/bench":
            record("bench", body)
            return self.send_json({"ok": True})
        if p == "/api/video-test":
            record("video-test", body)
            return self.send_json({"ok": True})
        return self.send_error(HTTPStatus.NOT_FOUND)

    def stream_events(self):
        q = self.app.bus.subscribe()
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        try:
            self.wfile.write(b": connected\n\n")
            self.wfile.flush()
            while True:
                try:
                    event = q.get(timeout=15)
                    self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())
                except queue.Empty:
                    self.wfile.write(b": keepalive\n\n")
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass
        finally:
            self.app.bus.unsubscribe(q)


class App:
    pass


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--host", default="0.0.0.0")
    ap.add_argument("--port", type=int, default=8787)
    ap.add_argument("--media", type=Path, default=FIXTURES / "clips",
                    help="folder scanned for video files (default: fixtures/clips)")
    ap.add_argument("--count", type=int, default=300, help="pad the library to this many titles")
    ap.add_argument("--posters", type=Path, default=FIXTURES / "posters",
                    help="poster art for synthetic titles (default: fixtures/posters)")
    ap.add_argument("--profiles", type=Path, default=SPIKE / "players.json")
    ap.add_argument("--profile", default="dev", help="player profile used unless the UI picks one")
    ap.add_argument("--ui-cmd", default=os.environ.get("UI_CMD", ""),
                    help="webview command to launch and hand the display off from; {url} is replaced")
    args = ap.parse_args()

    profiles = {k: v for k, v in json.loads(args.profiles.read_text()).items() if not k.startswith("_")}
    if args.profile not in profiles:
        ap.error(f"unknown profile {args.profile}; have {', '.join(profiles)}")

    url = f"http://127.0.0.1:{args.port}/"
    ui_cmd = [a.replace("{url}", url) for a in shlex.split(args.ui_cmd)]

    app = App()
    app.bus = Bus()
    app.library = Library(args.media, args.count, args.posters)
    app.profiles = profiles
    app.default_profile = args.profile
    app.ui = UiProcess(ui_cmd)
    app.player = Player(profiles, app.ui, app.bus)
    app.ui_state = {}
    Handler.app = app

    server = ThreadingHTTPServer((args.host, args.port), Handler)
    server.daemon_threads = True
    clips = len({it["path"] for it in app.library.items if it["path"]})
    print(f"[server] {url}  {len(app.library.items)} titles, {clips} clips, "
          f"profile {args.profile}, ui {'managed' if app.ui.managed else 'external'}", flush=True)
    if not clips:
        print("[server] no clips found: run scripts/make-fixtures.sh or pass --media", flush=True)

    def shutdown(*_):
        app.player.stop()
        app.ui.stop()
        threading.Thread(target=server.shutdown, daemon=True).start()

    signal.signal(signal.SIGTERM, shutdown)
    signal.signal(signal.SIGINT, shutdown)
    app.ui.start()
    server.serve_forever()


if __name__ == "__main__":
    main()
