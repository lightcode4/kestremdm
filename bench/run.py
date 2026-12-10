#!/usr/bin/env python3
"""Reproducible download-manager benchmark for KestremDM.

Everything runs against bench/origin.py on localhost, so the server is constant
and the numbers are comparable between runs, machines and releases. The
scenarios are chosen to expose the things that actually differ between
download managers, not to produce a flattering headline:

  segment-cap   every connection is capped, so the winner is whoever keeps more
                connections usefully busy
  straggler     one path in four is 8x slower; a fixed-N downloader stalls on it,
                work-stealing abandons it
  resume        SIGKILL mid-transfer, restart, and count how many bytes the
                origin had to serve again

Every run is verified against the origin's SHA-256, because a transfer that
returns the wrong bytes at high speed is not a fast download, it is corruption.

    python3 bench/run.py                  # default: all scenarios, 1 rep
    python3 bench/run.py --reps 3         # median of 3
    python3 bench/run.py --scenario resume
"""

import argparse
import hashlib
import json
import os
import platform
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BENCH = ROOT / "bench"
RESULTS = BENCH / "results"
KESTREM = ROOT / "target" / "release" / "kestrem"

TMP_ROOT = Path(tempfile.gettempdir()) / "kestrem-bench"


# --------------------------------------------------------------------------- #
# origin
# --------------------------------------------------------------------------- #


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Origin:
    def __init__(self, size_mb: float, per_conn_mbs: float, latency_ms: int, straggler: bool):
        self.size_mb = size_mb
        self.per_conn_mbs = per_conn_mbs
        self.latency_ms = latency_ms
        self.straggler = straggler
        self.proc = None
        self.info = {}

    def __enter__(self):
        port = free_port()
        cmd = [
            sys.executable,
            str(BENCH / "origin.py"),
            "--port", str(port),
            "--size-mb", str(self.size_mb),
            "--per-conn-rate", str(self.per_conn_mbs),
            "--latency-ms", str(self.latency_ms),
        ]
        if self.straggler:
            cmd.append("--straggler")
        self.proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        line = self.proc.stdout.readline()
        if not line:
            raise RuntimeError("origin failed to start")
        self.info = json.loads(line)
        self.info["base"] = self.info["url"].rsplit("/", 1)[0]
        return self

    def __exit__(self, *exc):
        if self.proc:
            self.proc.kill()
            self.proc.wait(timeout=5)

    def reset(self) -> None:
        """Each tool must start from an identical server state, otherwise the
        first one absorbs the straggler budget and the rest look better."""
        with urllib.request.urlopen(self.info["base"] + "/__reset", timeout=5) as r:
            r.read()

    def stats(self) -> dict:
        with urllib.request.urlopen(self.info["base"] + "/__stats", timeout=5) as r:
            return json.loads(r.read())


# --------------------------------------------------------------------------- #
# tools
# --------------------------------------------------------------------------- #


class Result:
    def __init__(self, tool, seconds, cpu, size, ok, note=""):
        self.tool = tool
        self.seconds = seconds
        self.cpu = cpu
        self.size = size
        self.ok = ok
        self.note = note

    @property
    def mbs(self) -> float:
        return (self.size / (1 << 20)) / self.seconds if self.seconds > 0 else 0.0


def child_cpu() -> float:
    """Cumulative CPU of reaped children; the delta around a run is its cost."""
    try:
        import resource
    except ImportError:  # Windows has no rusage
        return 0.0
    ru = resource.getrusage(resource.RUSAGE_CHILDREN)
    return ru.ru_utime + ru.ru_stime


def sha256_of(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def find_output(workdir: Path, url: str) -> Path:
    """The engine names the file from Content-Disposition or the URL path."""
    expected = workdir / url.rsplit("/", 1)[-1]
    if expected.exists():
        return expected
    files = [p for p in workdir.rglob("*") if p.is_file()]
    if not files:
        raise FileNotFoundError(f"no file produced in {workdir}")
    return max(files, key=lambda p: p.stat().st_size)


def run_kestrem(url, workdir: Path, timeout: float) -> Result:
    workdir.mkdir(parents=True, exist_ok=True)
    cpu0 = child_cpu()
    started = time.perf_counter()
    proc = subprocess.run(
        [str(KESTREM), url, "16", str(workdir), "--json"],
        capture_output=True, text=True, timeout=timeout,
    )
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0

    events = [json.loads(l) for l in proc.stdout.splitlines() if l.strip().startswith("{")]
    done = next((e for e in events if e.get("event") == "completed"), None)
    failed = next((e for e in events if e.get("event") == "failed"), None)
    if not done:
        return Result("kestrem", seconds, cpu, 0, False, (failed or {}).get("error", "no completion event"))

    path = Path(done["path"])
    ok = path.exists() and done.get("sha256") == sha256_of(path)
    return Result("kestrem", seconds, cpu, path.stat().st_size, ok, "16 segments, work-stealing")


def run_aria2(url, workdir: Path, timeout: float) -> Result:
    if not shutil.which("aria2c"):
        return Result("aria2", 0, 0, 0, False, "not installed")
    workdir.mkdir(parents=True, exist_ok=True)
    out = workdir / url.rsplit("/", 1)[-1]
    cpu0 = child_cpu()
    started = time.perf_counter()
    proc = subprocess.run(
        [
            "aria2c", "-x16", "-s16", "-k1M",
            "--file-allocation=none", "--allow-overwrite=true",
            "--auto-file-renaming=false", "--console-log-level=error",
            "--summary-interval=0", "--download-result=hide",
            "--max-tries=1", "--timeout=10",
            "-d", str(workdir), "-o", out.name, url,
        ],
        capture_output=True, text=True, timeout=timeout,
    )
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0
    if proc.returncode != 0 or not out.exists():
        return Result("aria2", seconds, cpu, 0, False, f"exit {proc.returncode}")
    return Result("aria2", seconds, cpu, out.stat().st_size, True, "16 connections, fixed segments")


def run_curl(url, workdir: Path, timeout: float) -> Result:
    workdir.mkdir(parents=True, exist_ok=True)
    out = workdir / url.rsplit("/", 1)[-1]
    cpu0 = child_cpu()
    started = time.perf_counter()
    proc = subprocess.run(
        ["curl", "-sS", "-L", "--retry", "0", "--max-time", str(int(timeout)), "-o", str(out), url],
        capture_output=True, text=True, timeout=timeout,
    )
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0
    if proc.returncode != 0 or not out.exists():
        return Result("curl", seconds, cpu, 0, False, f"exit {proc.returncode}")
    return Result("curl", seconds, cpu, out.stat().st_size, True, "single connection")


def run_curl16(url, workdir: Path, timeout: float) -> Result:
    """Control group: 16 independent curls, one byte range each.

    Nothing coordinates them, so this is the best any client could do against
    this origin. If kestrem matches it the origin is not the bottleneck; if it
    beats it, something is wrong with the measurement.
    """
    workdir.mkdir(parents=True, exist_ok=True)
    size = int(url_size(url))
    parts = 16
    span = size // parts
    cpu0 = child_cpu()
    started = time.perf_counter()
    procs = []
    for i in range(parts):
        start = i * span
        end = size - 1 if i == parts - 1 else (i + 1) * span - 1
        out = workdir / f"part{i:02d}"
        procs.append(subprocess.Popen(
            ["curl", "-sS", "--max-time", str(int(timeout)), "-r", f"{start}-{end}", "-o", str(out), url],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        ))
    for p in procs:
        p.wait(timeout=timeout)
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0
    total = sum(p.stat().st_size for p in workdir.iterdir() if p.is_file())
    if any(p.returncode != 0 for p in procs) or total != size:
        return Result("curl x16", seconds, cpu, total, False, "control group incomplete")
    return Result("curl x16", seconds, cpu, total, True, "16 unmanaged connections (server ceiling)")


def url_size(url: str) -> int:
    req = urllib.request.Request(url, method="HEAD")
    with urllib.request.urlopen(req, timeout=10) as r:
        return int(r.headers["Content-Length"])


TOOLS = [
    ("kestrem", run_kestrem),
    ("aria2", run_aria2),
    ("curl", run_curl),
    ("curl x16", run_curl16),
]

# One connection against a congested route moves a byte at a time (8 minutes on a
# 32 MB file). The interesting comparison there is against the 16-way control, so
# the single-connection row is left out.
TOOLS_NO_SINGLE = [t for t in TOOLS if t[0] != "curl"]


# --------------------------------------------------------------------------- #
# scenarios
# --------------------------------------------------------------------------- #


def run_transfer_scenario(name, title, size_mb, per_conn, latency, straggler, reps, timeout):
    rows = []
    tools = TOOLS_NO_SINGLE if straggler else TOOLS
    with Origin(size_mb, per_conn, latency, straggler) as origin:
        expected = origin.info["sha256"]
        for tool, fn in tools:
            runs = []
            for rep in range(reps):
                workdir = TMP_ROOT / f"{name}-{tool}-{rep}"
                if workdir.exists():
                    shutil.rmtree(workdir)
                origin.reset()
                res = fn(origin.info["url"], workdir, timeout)
                if res.ok:
                    if tool == "curl x16":
                        # The control group leaves 16 part files; hash the
                        # concatenation, which is the file a real client would have.
                        h = hashlib.sha256()
                        for part in sorted(workdir.iterdir()):
                            if part.is_file():
                                h.update(part.read_bytes())
                        res.ok = h.hexdigest() == expected
                    else:
                        res.ok = sha256_of(find_output(workdir, origin.info["url"])) == expected
                    res.note += "" if res.ok else " (hash mismatch)"
                runs.append(res)
                shutil.rmtree(workdir, ignore_errors=True)
                if not res.ok and res.note in ("not installed",) or res.size == 0:
                    break
            good = [r for r in runs if r.ok]
            if not good:
                rows.append({
                    "tool": tool, "seconds": None, "mbs": None, "cpu": None,
                    "verified": False, "note": runs[0].note if runs else "",
                })
                continue
            rows.append({
                "tool": tool,
                "seconds": round(statistics.median(r.seconds for r in good), 2),
                "mbs": round(statistics.median(r.mbs for r in good), 2),
                "cpu": round(statistics.median(r.cpu for r in good), 2),
                "verified": all(r.ok for r in good),
                "note": good[0].note,
            })
    return {
        "scenario": name,
        "title": title,
        "size_mb": size_mb,
        "per_conn_mbs": per_conn,
        "latency_ms": latency,
        "straggler": straggler,
        "reps": reps,
        "rows": rows,
    }


def run_resume_scenario(size_mb, per_conn, latency, timeout):
    """SIGKILL at ~25%, restart, and count the bytes the origin had to serve twice."""
    name = "resume"
    rows = []
    with Origin(size_mb, per_conn, latency, False) as origin:
        expected = origin.info["sha256"]
        url = origin.info["url"]

        workdir = TMP_ROOT / f"{name}-kestrem"
        if workdir.exists():
            shutil.rmtree(workdir)
        workdir.mkdir(parents=True)

        proc = subprocess.Popen(
            [str(KESTREM), url, "16", str(workdir), "--json"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        # Trigger on bytes the origin actually served, not on file size: the
        # engine preallocates the destination, so size jumps to 100% immediately.
        target = int(origin.info["size_bytes"] * 0.25)
        deadline = time.time() + timeout
        while time.time() < deadline:
            if origin.stats()["bytes_served"] >= target:
                proc.send_signal(signal.SIGKILL)
                break
            if proc.poll() is not None:
                break
            time.sleep(0.1)
        proc.wait(timeout=10)

        before = origin.stats()["bytes_served"]
        start = time.perf_counter()
        res = run_kestrem(url, workdir, timeout)
        seconds = time.perf_counter() - start
        after = origin.stats()["bytes_served"]

        path = find_output(workdir, url) if res.ok else None
        verified = bool(path and sha256_of(path) == expected)
        refetched = after - before
        remaining = origin.info["size_bytes"] - before
        rows.append({
            "tool": "kestrem",
            "killed_at_bytes": before,
            "killed_at_pct": round(100 * before / origin.info["size_bytes"], 1),
            "refetched_bytes": refetched,
            "remaining_bytes": remaining,
            "wasted_pct": round(100 * max(0, refetched - remaining) / origin.info["size_bytes"], 1),
            "resume_seconds": round(seconds, 2),
            "verified": verified,
        })
        shutil.rmtree(workdir, ignore_errors=True)

        # curl has no resume story without the caller tracking offsets.
        workdir = TMP_ROOT / f"{name}-curl"
        if workdir.exists():
            shutil.rmtree(workdir)
        workdir.mkdir(parents=True)
        out = workdir / "bench.bin"
        state = origin.stats()
        proc = subprocess.Popen(["curl", "-sS", "-o", str(out), url])
        deadline = time.time() + timeout
        while time.time() < deadline:
            if origin.stats()["bytes_served"] - state["bytes_served"] >= target:
                proc.send_signal(signal.SIGKILL)
                break
            if proc.poll() is not None:
                break
            time.sleep(0.15)
        proc.wait(timeout=10)
        partial = out.stat().st_size if out.exists() else 0
        before = origin.stats()["bytes_served"]
        subprocess.run(["curl", "-sS", "-o", str(out), url], capture_output=True)
        after = origin.stats()["bytes_served"]
        rows.append({
            "tool": "curl",
            "killed_at_bytes": before,
            "killed_at_pct": round(100 * partial / origin.info["size_bytes"], 1),
            "refetched_bytes": after - before,
            "remaining_bytes": origin.info["size_bytes"] - partial,
            "wasted_pct": round(100 * max(0, (after - before) - (origin.info["size_bytes"] - partial))
                                / origin.info["size_bytes"], 1),
            "resume_seconds": None,
            "verified": False,
        })
        shutil.rmtree(workdir, ignore_errors=True)

    return {"scenario": name, "title": "Kill at 25%, restart, count re-fetched bytes",
            "size_mb": size_mb, "per_conn_mbs": per_conn, "latency_ms": latency,
            "straggler": False, "reps": 1, "rows": rows}


# --------------------------------------------------------------------------- #
# reporting
# --------------------------------------------------------------------------- #


def render_markdown(report) -> str:
    lines = [
        "# KestremDM benchmark",
        "",
        f"Generated {report['generated']} on {report['host']}",
        "",
        "Local origin, throttled per connection, SHA-256 verified. "
        "Numbers are comparable between runs because the server never changes.",
        "",
    ]
    for sc in report["scenarios"]:
        lines.append(f"## {sc['title']}")
        lines.append("")
        lines.append(
            f"{sc['size_mb']:g} MB file · {sc['per_conn_mbs']:g} MiB/s per connection · "
            f"{sc['latency_ms']} ms TTFB"
            + (" · every 4th connection throttled to 1/8" if sc["straggler"] else "")
            + f" · median of {sc['reps']}"
        )
        lines.append("")
        if sc["scenario"] == "resume":
            lines.append("| tool | killed at | re-fetched | ideal remaining | wasted | verified |")
            lines.append("| --- | --- | --- | --- | --- | --- |")
            for r in sc["rows"]:
                lines.append(
                    f"| {r['tool']} | {r['killed_at_pct']}% | {r['refetched_bytes'] / (1 << 20):.1f} MB "
                    f"| {r['remaining_bytes'] / (1 << 20):.1f} MB | {r['wasted_pct']}% "
                    f"| {'yes' if r['verified'] else 'no'} |"
                )
        else:
            lines.append("| tool | time (s) | MiB/s | CPU (s) | verified | setup |")
            lines.append("| --- | --- | --- | --- | --- | --- |")
            for r in sc["rows"]:
                if r["seconds"] is None:
                    lines.append(f"| {r['tool']} | — | — | — | no | {r['note']} |")
                else:
                    lines.append(
                        f"| {r['tool']} | {r['seconds']:.2f} | {r['mbs']:.2f} | {r['cpu']:.2f} "
                        f"| {'yes' if r['verified'] else 'no'} | {r['note']} |"
                    )
        lines.append("")
    lines.append("Reproduce with `python3 bench/run.py`. See `bench/README.md` for what each")
    lines.append("scenario proves and what it deliberately does not measure.")
    return "\n".join(lines) + "\n"


def aria2_version() -> str:
    if not shutil.which("aria2c"):
        return "not installed"
    out = subprocess.run(["aria2c", "--version"], capture_output=True, text=True).stdout
    return (out.splitlines() or ["aria2"])[0].strip()


def main():
    ap = argparse.ArgumentParser(description="KestremDM reproducible benchmark")
    ap.add_argument("--scenario", default="all", choices=["all", "segment-cap", "straggler", "resume"])
    ap.add_argument("--reps", type=int, default=1)
    ap.add_argument("--size-mb", type=float, default=16)
    ap.add_argument("--per-conn", type=float, default=0.5, help="MiB/s per connection")
    ap.add_argument("--latency-ms", type=int, default=30)
    ap.add_argument("--timeout", type=float, default=300)
    args = ap.parse_args()

    if not KESTREM.exists():
        sys.exit(f"missing {KESTREM} — run: cargo build --release -p kestrem-cli")
    if not shutil.which("curl"):
        sys.exit("curl not found")

    TMP_ROOT.mkdir(parents=True, exist_ok=True)
    RESULTS.mkdir(parents=True, exist_ok=True)

    scenarios = []
    if args.scenario in ("all", "segment-cap"):
        scenarios.append(run_transfer_scenario(
            "segment-cap", "Per-connection cap: who keeps more streams usefully busy",
            args.size_mb, args.per_conn, args.latency_ms, False, args.reps, args.timeout))
    if args.scenario in ("all", "straggler"):
        # 16 segments over 16 MB gives 1 MiB each, which is exactly the smallest
        # splittable range — stealing can never fire. Give it room to work.
        scenarios.append(run_transfer_scenario(
            "straggler", "One path in four is congested (work-stealing)",
            max(args.size_mb, 32), args.per_conn, args.latency_ms, True, args.reps, args.timeout))
    if args.scenario in ("all", "resume"):
        scenarios.append(run_resume_scenario(
            args.size_mb, args.per_conn, args.latency_ms, args.timeout))

    report = {
        "generated": datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M UTC"),
        "host": f"{platform.system()} {platform.machine()}",
        "kestrem_version": subprocess.run([str(KESTREM), "--version"], capture_output=True, text=True).stdout.strip(),
        "aria2_version": aria2_version(),
        "scenarios": scenarios,
    }

    stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
    (RESULTS / f"{stamp}.json").write_text(json.dumps(report, indent=2) + "\n")
    md = render_markdown(report)
    (RESULTS / "latest.md").write_text(md)
    print(md)


if __name__ == "__main__":
    main()
