#!/usr/bin/env python3
"""Measure what KestremDM actually costs in memory.

The old README claimed "~22 MB idle RAM". That number was never produced by
anything, and it is wrong: on macOS the app is a Rust process plus the system
WebKit helpers that a Tauri v2 window drags in. This script measures all of it
and prints the parts separately, so a claim can quote whichever part it means
(and stop pretending the WebView is free).

Usage:
    python3 bench/mem.py                     # measure the installed app + daemon
    python3 bench/mem.py --app /path/to.app
    python3 bench/mem.py --no-app            # daemon only (no GUI needed)

Measurement, not estimation:
- macOS "MEM" from `top -l 1` is the resident size of the process, which is what
  Activity Monitor shows in the Memory column.
- WebKit helpers (`com.apple.WebKit.WebContent`, `.GPU`, `.Networking`) are
  launched by launchd, not by the app, so they cannot be found by walking the
  process tree. They are attributed by diffing the WebKit PID set before and
  after the app launches. Anything that starts in between belongs to the app.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import time
from typing import Dict, List

SETTLE_SECONDS = 12  # a WebView is still warming up at 3 s; 12 s is honest idle


def top_table() -> Dict[int, tuple]:
    """pid -> (bytes, command) for every process.

    `top -l 1` is not usable for this: its first sample reports MEM 0 for every
    process that started after top's own startup, which silently turns the
    measurement into "0 MB". Sample twice and keep the second table.
    """
    out = subprocess.run(
        ["top", "-l", "2", "-stats", "pid,mem,command"],
        capture_output=True,
        text=True,
    ).stdout
    blocks = out.split("\nPID")
    body = ("PID" + blocks[-1]) if len(blocks) > 1 else out
    rows: Dict[int, tuple] = {}
    for line in body.splitlines():
        parts = line.split(None, 2)
        if len(parts) < 3 or not parts[0].isdigit():
            continue
        pid, mem, command = int(parts[0]), parts[1], parts[2].strip()
        rows[pid] = (parse_mem(mem), command)
    return rows


def parse_mem(text: str) -> int:
    m = re.match(r"([\d.]+)([BKMG])", text)
    if not m:
        return 0
    value, unit = float(m.group(1)), m.group(2)
    scale = {"B": 1, "K": 1024, "M": 1024**2, "G": 1024**3}[unit]
    return int(value * scale)


def webkit_pids(rows: Dict[int, tuple]) -> Dict[int, int]:
    return {pid: size for pid, (size, cmd) in rows.items() if "com.apple.WebKit" in cmd}


def app_pids(rows: Dict[int, tuple]) -> List[int]:
    return [pid for pid, (_, cmd) in rows.items() if cmd.startswith("kestrem-app")]


def kill(pid: int) -> None:
    try:
        os.kill(pid, 9)
    except ProcessLookupError:
        pass


def mb(n: int) -> str:
    return f"{n / 1024 / 1024:.0f} MB"


def measure_app(app: str, settle: int) -> dict:
    for pid in app_pids(top_table()):
        kill(pid)
    time.sleep(2)

    before = webkit_pids(top_table())
    subprocess.run(["open", "-a", app], check=False)
    time.sleep(settle)

    rows = top_table()
    rust = {pid: rows[pid][0] for pid in app_pids(rows)}
    webkit = {pid: size for pid, size in webkit_pids(rows).items() if pid not in before}

    for pid in rust:
        kill(pid)

    return {
        "rust": rust,
        "webkit": webkit,
        "rust_total": sum(rust.values()),
        "webkit_total": sum(webkit.values()),
    }


def measure_daemon(cli: str, port: int, settle: int) -> int:
    proc = subprocess.Popen(
        [cli, "--daemon", "--port", str(port), "--bind", "127.0.0.1"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    time.sleep(settle)
    rows = top_table()
    total = 0
    for pid, (size, cmd) in rows.items():
        if pid == proc.pid or cmd.startswith("kestrem"):
            # Only this run's tree: the daemon is a single process.
            if pid == proc.pid:
                total += size
    proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
    return total


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", default="/Applications/KestremDM.app")
    ap.add_argument("--cli", default="target/release/kestrem")
    ap.add_argument("--port", type=int, default=9437)
    ap.add_argument("--settle", type=int, default=SETTLE_SECONDS)
    ap.add_argument("--no-app", action="store_true")
    ap.add_argument("--no-daemon", action="store_true")
    args = ap.parse_args()

    lines = []
    if sys.platform != "darwin":
        lines.append("This harness reads macOS `top` output; on other platforms "
                      "measure the binary with your own tool and add a note.")

    if not args.no_app:
        result = measure_app(args.app, args.settle)
        lines.append(f"| Desktop app, idle {args.settle} s | RSS |")
        lines.append("| :-- | --: |")
        for pid, size in sorted(result["rust"].items(), key=lambda kv: -kv[1]):
            lines.append(f"| kestrem-app (Rust, pid {pid}) | {mb(size)} |")
        for pid, size in sorted(result["webkit"].items(), key=lambda kv: -kv[1]):
            lines.append(f"| WebKit helper (pid {pid}) | {mb(size)} |")
        lines.append(f"| **Rust process** | **{mb(result['rust_total'])}** |")
        lines.append(f"| **Everything the window costs** "
                      f"| **{mb(result['rust_total'] + result['webkit_total'])}** |")

    if not args.no_daemon and os.path.exists(args.cli):
        size = measure_daemon(args.cli, args.port, max(3, args.settle // 3))
        lines.append("")
        lines.append(f"| Headless daemon (`kestrem --daemon`) | {mb(size)} |")

    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
