#!/usr/bin/env python3
"""Record RSS and service health during an interactive rpimc soak on the Pi."""

import argparse
from collections import Counter
from datetime import datetime, timezone
import json
from math import isfinite
from pathlib import Path
import subprocess
import sys
import time
from urllib.request import ProxyHandler, build_opener


def command(*args):
    result = subprocess.run(args, capture_output=True, text=True, timeout=10, check=False)
    if result.returncode:
        raise RuntimeError(f"{args[0]} failed with status {result.returncode}: {result.stderr.strip()}")
    return result.stdout


def service(unit):
    fields = dict(
        line.split("=", 1)
        for line in command(
            "systemctl", "show", "--property=ActiveState,MainPID,InvocationID,ControlGroup", unit
        ).splitlines()
        if "=" in line
    )
    pid = int(fields.get("MainPID", "0"))
    invocation = fields.get("InvocationID")
    group = fields.get("ControlGroup")
    if fields.get("ActiveState") != "active" or not pid or not invocation or not group:
        raise RuntimeError(f"{unit} has no active service process")
    return pid, invocation, Path("/sys/fs/cgroup") / group.lstrip("/")


def journal(unit, invocation, cursor=None):
    position = ("--after-cursor", cursor) if cursor else ("--lines=1",)
    lines = command(
        "journalctl", "--quiet", "--no-pager", "--output=json", "--unit", unit,
        f"_SYSTEMD_INVOCATION_ID={invocation}", *position
    ).splitlines()
    return [json.loads(line) for line in lines]


def process_memory(pid):
    try:
        status = Path(f"/proc/{pid}/status").read_text(errors="replace")
    except FileNotFoundError:
        return None
    fields = dict(line.split("\t", 1) for line in status.splitlines() if "\t" in line)
    rss = fields.get("VmRSS:")
    return fields["Name:"], int(rss.split()[0]) if rss else None


def is_chromium(pid, name):
    if name == "chrome" or name.startswith("chromium"):
        return True
    # Chromium can rename its main thread to CrRendererMain or similar.
    try:
        executable = Path(f"/proc/{pid}/exe").readlink().name.removesuffix(" (deleted)")
    except (FileNotFoundError, PermissionError):
        return False
    return executable == "chrome" or executable.startswith("chromium")


def memory(pid, group):
    processes = set()
    for member_list in group.rglob("cgroup.procs"):
        try:
            processes.update(member_list.read_text().split())
        except FileNotFoundError:
            continue
    backend = process_memory(pid)
    if str(pid) not in processes or backend is None or backend[1] is None:
        raise RuntimeError("service process RSS is unavailable")
    chromium = []
    for member in processes:
        if current := process_memory(member):
            name, rss = current
            if rss is not None and is_chromium(member, name):
                chromium.append(rss)
    # Chromium subprocesses can share pages. RSS counts each process's view.
    return {
        "backend_rss_kib": backend[1],
        "chromium_rss_kib": sum(chromium) if chromium else None,
        "chromium_processes": len(chromium),
    }


def display_event(message):
    if not isinstance(message, str):
        return None
    _, separator, body = message.partition("rpimc_display::supervisor: ")
    if separator:
        for text, event in (
            ("cage exited unexpectedly", "display_failure"),
            ("kiosk UI did not report ready", "display_failure"),
            ("cannot start cage", "display_failure"),
            ("kiosk UI ready", "ui_ready"),
        ):
            if body.startswith(text):
                return event
        if body.startswith("display released "):
            return "handoff" if body.endswith("ok=true") else "display_failure"
    _, separator, body = message.partition("rpimc_player: ")
    if separator:
        if body.startswith("restoring the display failed"):
            return "display_failure"
        if body.startswith("playing item="):
            if body.endswith(" route=InCompositor"):
                return "sdr_play_started"
            if body.endswith(" route=Handoff"):
                return "hdr_play_started"
    return None


def emit(kind, **data):
    print(json.dumps({"kind": kind, "time": datetime.now(timezone.utc).isoformat(), **data}), flush=True)


def run(options):
    pid, invocation, group = service(options.unit)
    recent = journal(options.unit, invocation)
    if not recent:
        raise RuntimeError(f"no journal entries visible for the current invocation of {options.unit}")
    cursor = recent[-1]["__CURSOR"]
    opener = build_opener(ProxyHandler({}))
    health_url = f"{options.url.rstrip('/')}/api/health"
    duration = options.hours * 3600
    emit("start", unit=options.unit, pid=pid, duration_s=duration, sample_s=options.sample_seconds)
    start = time.monotonic()
    next_sample = 0
    totals = Counter()
    samples = 0
    while True:
        elapsed = time.monotonic() - start
        if service(options.unit) != (pid, invocation, group):
            raise RuntimeError("rpimc service restarted during the soak")
        with opener.open(health_url, timeout=5) as response:
            health = json.load(response)
        if not isinstance(health, dict) or health.get("display_mode") != "cage":
            raise RuntimeError("the health endpoint is not serving a cage kiosk")

        records = journal(options.unit, invocation, cursor)
        if records:
            cursor = records[-1]["__CURSOR"]
        events = Counter(
            event for record in records if (event := display_event(record.get("MESSAGE", "")))
        )
        if events:
            totals.update(events)
            emit("events", elapsed_s=round(elapsed, 1), events=events)
        if events["display_failure"]:
            raise RuntimeError("the rpimc journal reported a display failure")

        if elapsed >= next_sample or elapsed >= duration:
            emit("sample", elapsed_s=round(elapsed, 1), **memory(pid, group))
            samples += 1
            next_sample = (int(elapsed // options.sample_seconds) + 1) * options.sample_seconds
        if elapsed >= duration:
            emit("end", elapsed_s=round(elapsed, 1), samples=samples, events=totals)
            return
        delay = min(next_sample, duration) - (time.monotonic() - start)
        time.sleep(max(0, min(options.poll_seconds, delay)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--unit", default="rpimc.service")
    parser.add_argument("--url", default="http://127.0.0.1:8787")
    parser.add_argument("--hours", type=float, default=8)
    parser.add_argument("--sample-seconds", type=int, default=3600)
    parser.add_argument("--poll-seconds", type=int, default=60)
    options = parser.parse_args()
    if not isfinite(options.hours) or options.hours <= 0 or min(options.sample_seconds, options.poll_seconds) <= 0:
        parser.error("the duration and intervals must be positive")
    try:
        run(options)
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
        emit("failure", error=str(error))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
