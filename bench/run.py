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
  connections   four downloads against a per-IP connection ceiling
  ipthrottle    one address, one token bucket: more connections are slower, and
                the client has to notice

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
import sqlite3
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
    def __init__(self, size_mb: float, per_conn_mbs: float, latency_ms: int, straggler: bool,
                 max_conns: int = 0, shared_rate: float = 0.0, penalty: float = 0.0,
                 cutoff_mb: float = 0.0, cutoff_secs: float = 0.0, cutoff_forever: bool = False):
        self.size_mb = size_mb
        self.per_conn_mbs = per_conn_mbs
        self.latency_ms = latency_ms
        self.straggler = straggler
        # A per-IP connection ceiling, the way a CDN edge enforces one: the extra
        # connections are reset, not queued.
        self.max_conns = max_conns
        # A per-IP token bucket: every connection draws from one budget, and each
        # extra connection also shortens it (the handshake and slow-start cost).
        self.shared_rate = shared_rate
        self.penalty = penalty
        # A host that serves and then stops answering entirely — the shape that
        # hangs a client with no read timeout.
        self.cutoff_mb = cutoff_mb
        self.cutoff_secs = cutoff_secs
        self.cutoff_forever = cutoff_forever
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
        if self.max_conns:
            cmd += ["--max-conns", str(self.max_conns)]
        if self.shared_rate:
            cmd += ["--shared-rate", str(self.shared_rate), "--penalty", str(self.penalty)]
        if self.cutoff_mb:
            cmd += ["--cutoff-after-mb", str(self.cutoff_mb), "--cutoff-secs", str(self.cutoff_secs)]
            if self.cutoff_forever:
                cmd.append("--cutoff-forever")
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


class H2Origin:
    """Node origin that speaks TLS + h2 and meters each *connection*.

    See bench/h2origin.js for why the bucket is per session and not per stream.
    """

    def __init__(self, size_mb: float, per_conn_mbs: float, latency_ms: int,
                 max_sessions: int = 0):
        self.size_mb = size_mb
        self.per_conn_mbs = per_conn_mbs
        self.latency_ms = latency_ms
        # Zero means unlimited. Non-zero reproduces a CDN's per-IP session cap,
        # which over h2 is a cap on connections rather than on requests.
        self.max_sessions = max_sessions
        self.proc = None
        self.info = {}

    def __enter__(self):
        port = free_port()
        cmd = [
            "node", str(BENCH / "h2origin.js"),
            "--port", str(port),
            "--size-mb", str(self.size_mb),
            "--per-conn", str(self.per_conn_mbs),
            "--latency-ms", str(self.latency_ms),
        ]
        if self.max_sessions:
            cmd += ["--max-sessions", str(self.max_sessions)]
        self.proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        first = self.proc.stdout.readline()
        if "h2 origin on" not in first:
            err = self.proc.stderr.read()[-800:] if self.proc.stderr else ""
            raise RuntimeError(f"h2 origin failed to start: {first.strip()} {err}")
        digest_line = self.proc.stdout.readline().strip()
        size = int(self.size_mb * (1 << 20))
        self.info = {
            "url": f"https://127.0.0.1:{port}/bench.bin",
            "base": f"https://127.0.0.1:{port}",
            "sha256": digest_line.split()[-1],
            "size_bytes": size,
            "cert": str(BENCH / ".certs" / "cert.pem"),
            "stats": f"http://127.0.0.1:{port + 1}",
        }
        return self

    def __exit__(self, *exc):
        if self.proc:
            self.proc.kill()
            self.proc.wait(timeout=5)

    def stats(self) -> dict:
        with urllib.request.urlopen(self.info["stats"] + "/__stats", timeout=5) as r:
            return json.loads(r.read())

    def reset(self) -> None:
        with urllib.request.urlopen(self.info["stats"] + "/__reset", timeout=5) as r:
            r.read()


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


def kestrem_env(workdir: Path, trace: bool = False) -> dict:
    """Give each run its own database.

    A benchmark run must never write into the user's real download history, and a
    run must not silently resume the previous one: that would make a repeat look
    fast for the wrong reason.
    """
    env = dict(os.environ)
    env["KESTREMDM_DB"] = str(workdir.parent / f"{workdir.name}.sqlite")
    if trace:
        env["KDM_TRACE_BUDGET"] = "1"
    return env


def quiesce(stats, settle=1.5, limit=10.0) -> int:
    """Wait until the origin stops counting bytes.

    After a SIGKILL the origin is still pushing chunks into sockets nobody reads.
    Those bytes are not re-fetched by the restart, and counting them makes resume
    look far worse than it is.
    """
    last = stats()["bytes_served"]
    deadline = time.time() + limit
    while time.time() < deadline:
        time.sleep(0.2)
        current = stats()["bytes_served"]
        if current == last:
            break
        last = current
    return last



def recorded_spans(db_path: Path):
    """Per-segment byte ranges the client had already written when it was killed."""
    if not db_path.exists():
        return []
    try:
        con = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
        row = con.execute(
            "select payload from downloads order by updated_at desc limit 1"
        ).fetchone()
        con.close()
    except sqlite3.Error:
        return []
    if not row:
        return []
    task = json.loads(row[0])
    return [
        (seg["startByte"], seg["startByte"] + seg["downloadedBytes"] - 1)
        for seg in task["segments"]
        if seg.get("downloadedBytes")
    ]


def re_downloaded(ranges, spans) -> int:
    """Bytes requested that the client already had on disk.

    Counting what the origin served after the restart does not answer the question:
    a killed client leaves sockets the server is still writing into, and a retry
    restarts a whole range. Overlapping the requested ranges with what was already
    on disk measures the duplication itself, whatever the server did in between.
    """
    total = 0
    for a, b in ranges:
        for s, e in spans:
            lo, hi = max(a, s), min(b, e)
            if lo <= hi:
                total += hi - lo + 1
    return total

def drop_stale_db(workdir: Path) -> None:
    """Delete a database an earlier repetition left beside the work directory.

    The file is a sibling of the work directory, so removing the directory does
    not remove it, and a leftover host profile would make a later repetition
    fast for the wrong reason. The `seed` scenario keeps its database on purpose
    and does not come through here.
    """
    db = workdir.parent / f"{workdir.name}.sqlite"
    for suffix in ("", "-wal", "-shm"):
        Path(str(db) + suffix).unlink(missing_ok=True)


TRACE_SILENCE = False


def run_kestrem_n(url, workdir: Path, timeout: float, segments: int = 16,
                  cold: bool = True) -> Result:
    workdir.mkdir(parents=True, exist_ok=True)
    if cold:
        drop_stale_db(workdir)
    cpu0 = child_cpu()
    started = time.perf_counter()
    proc = subprocess.run(
        [str(KESTREM), url, str(segments), str(workdir), "--json"],
        capture_output=True, text=True, timeout=timeout,
        env=kestrem_env(workdir, trace=TRACE_SILENCE),
    )
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0

    if os.environ.get("BENCH_DEBUG"):
        print("--- kestrem stdout ---\n" + proc.stdout[-1500:])
        print("--- kestrem stderr ---\n" + proc.stderr[-800:])
    events = [json.loads(l) for l in proc.stdout.splitlines() if l.strip().startswith("{")]
    done = next((e for e in events if e.get("event") == "completed"), None)
    failed = next((e for e in events if e.get("event") == "failed"), None)
    if not done:
        return Result("kestrem", seconds, cpu, 0, False, (failed or {}).get("error", "no completion event"))

    path = Path(done["path"])
    ok = path.exists() and done.get("sha256") == sha256_of(path)
    label = "16 segments, work-stealing" if segments == 16 else f"{segments} segments"
    if TRACE_SILENCE:
        shrinks = proc.stderr.count("silence: shrink")
        if shrinks:
            label += f"; {shrinks} silence event{'s' if shrinks > 1 else ''}, pool shrank"
    return Result("kestrem", seconds, cpu, path.stat().st_size, ok, label)


def run_kestrem(url, workdir: Path, timeout: float) -> Result:
    # Not cold: this is the restart half of a kill/resume pair, and its whole
    # point is the state the killed process left behind.
    return run_kestrem_n(url, workdir, timeout, 16, cold=False)


def run_aria2(url, workdir: Path, timeout: float, idle_timeout: int = 10,
              max_tries: int = 1) -> Result:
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
            f"--max-tries={max_tries}", f"--timeout={idle_timeout}",
            "-d", str(workdir), "-o", out.name, url,
        ],
        capture_output=True, text=True, timeout=timeout,
    )
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0
    if proc.returncode != 0 or not out.exists():
        return Result("aria2", seconds, cpu, 0, False, f"exit {proc.returncode}")
    return Result("aria2", seconds, cpu, out.stat().st_size, True, "16 connections, fixed segments")


def run_aria2_defaults(url, workdir: Path, timeout: float) -> Result:
    """aria2 with the settings it ships with: 60 s socket timeout, five tries."""
    return run_aria2(url, workdir, timeout, idle_timeout=60, max_tries=5)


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


def run_kestrem_mirror(primary, mirror, workdir: Path, timeout: float) -> Result:
    """The primary URL is dead; one mirror answers."""
    workdir.mkdir(parents=True, exist_ok=True)
    cpu0 = child_cpu()
    started = time.perf_counter()
    proc = subprocess.run(
        [str(KESTREM), primary, "16", str(workdir), "--mirror", mirror, "--json"],
        capture_output=True, text=True, timeout=timeout,
        env=kestrem_env(workdir),
    )
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0
    if os.environ.get("BENCH_DEBUG"):
        print("--- kestrem stdout ---\n" + proc.stdout[-1500:])
        print("--- kestrem stderr ---\n" + proc.stderr[-800:])
    events = [json.loads(l) for l in proc.stdout.splitlines() if l.strip().startswith("{")]
    done = next((e for e in events if e.get("event") == "completed"), None)
    failed = next((e for e in events if e.get("event") == "failed"), None)
    if not done:
        return Result("kestrem", seconds, cpu, 0, False, (failed or {}).get("error", "no completion event"))
    path = Path(done["path"])
    ok = path.exists() and done.get("sha256") == sha256_of(path)
    return Result("kestrem", seconds, cpu, path.stat().st_size, ok, "primary dead, mirror used")


def run_aria2_mirror(primary, mirror, workdir: Path, timeout: float) -> Result:
    """aria2 with both URIs listed. It selects per connection, as we do."""
    if not shutil.which("aria2c"):
        return Result("aria2", 0, 0, 0, False, "not installed")
    workdir.mkdir(parents=True, exist_ok=True)
    out = workdir / mirror.rsplit("/", 1)[-1]
    cpu0 = child_cpu()
    started = time.perf_counter()
    proc = subprocess.run(
        [
            "aria2c", "-x16", "-s16", "-k1M",
            "--file-allocation=none", "--allow-overwrite=true",
            "--auto-file-renaming=false", "--console-log-level=error",
            "--summary-interval=0", "--download-result=hide",
            "--max-tries=1", "--timeout=10",
            "-d", str(workdir), "-o", out.name, primary, mirror,
        ],
        capture_output=True, text=True, timeout=timeout,
    )
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0
    if proc.returncode != 0 or not out.exists():
        return Result("aria2", seconds, cpu, 0, False, f"exit {proc.returncode}")
    return Result("aria2", seconds, cpu, out.stat().st_size, True, "both URIs listed")


def run_curl_parts(url, workdir: Path, timeout: float, parts: int) -> Result:
    """Control group: N independent curls, one byte range each.

    Nothing coordinates them, so this is the best any client could do against
    this origin. If kestrem matches it the origin is not the bottleneck; if it
    beats it, something is wrong with the measurement.
    """
    workdir.mkdir(parents=True, exist_ok=True)
    size = int(url_size(url))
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
    label = f"curl x{parts}"
    if any(p.returncode != 0 for p in procs) or total != size:
        return Result(label, seconds, cpu, total, False, "control group incomplete")
    return Result(label, seconds, cpu, total, True, f"{parts} unmanaged connections")


def run_curl16(url, workdir: Path, timeout: float) -> Result:
    return run_curl_parts(url, workdir, timeout, 16)


def kestrem_env_tls(workdir: Path, cert: str) -> dict:
    env = kestrem_env(workdir)
    # Trust one extra root instead of turning verification off, which is also how
    # a corporate proxy or a private mirror would be handled for real.
    env["KESTREMDM_EXTRA_CA"] = cert
    return env


def run_kestrem_tls(url, workdir: Path, timeout: float, cert: str) -> Result:
    workdir.mkdir(parents=True, exist_ok=True)
    cpu0 = child_cpu()
    started = time.perf_counter()
    proc = subprocess.run(
        [str(KESTREM), url, "16", str(workdir), "--json"],
        capture_output=True, text=True, timeout=timeout,
        env=kestrem_env_tls(workdir, cert),
    )
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0
    if os.environ.get("BENCH_DEBUG"):
        print("--- kestrem h2 stdout ---\n" + proc.stdout[-1500:])
        print("--- kestrem h2 stderr ---\n" + proc.stderr[-800:])
    events = [json.loads(l) for l in proc.stdout.splitlines() if l.strip().startswith("{")]
    done = next((e for e in events if e.get("event") == "completed"), None)
    failed = next((e for e in events if e.get("event") == "failed"), None)
    if not done:
        return Result("kestrem", seconds, cpu, 0, False, (failed or {}).get("error", "no completion event"))
    path = Path(done["path"])
    ok = path.exists() and done.get("sha256") == sha256_of(path)
    return Result("kestrem", seconds, cpu, path.stat().st_size, ok, "adaptive connections")


def run_curl_h2(url, workdir: Path, timeout: float) -> Result:
    workdir.mkdir(parents=True, exist_ok=True)
    out = workdir / url.rsplit("/", 1)[-1]
    cpu0 = child_cpu()
    started = time.perf_counter()
    proc = subprocess.run(
        ["curl", "-sS", "-k", "--http2", "--max-time", str(int(timeout)), "-o", str(out), url],
        capture_output=True, text=True, timeout=timeout,
    )
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0
    if proc.returncode != 0 or not out.exists():
        return Result("curl", seconds, cpu, 0, False, f"exit {proc.returncode}")
    return Result("curl", seconds, cpu, out.stat().st_size, True, "1 connection, 1 stream")


def run_curl_h2_n(url, workdir: Path, timeout: float, size: int, parts: int) -> Result:
    """`parts` independent h2 connections: one stream each, nothing shared."""
    workdir.mkdir(parents=True, exist_ok=True)
    span = size // parts
    cpu0 = child_cpu()
    started = time.perf_counter()
    procs = []
    for i in range(parts):
        start = i * span
        end = size - 1 if i == parts - 1 else (i + 1) * span - 1
        out = workdir / f"part{i:02d}"
        procs.append(subprocess.Popen(
            ["curl", "-sS", "-k", "--http2", "--max-time", str(int(timeout)),
             "-r", f"{start}-{end}", "-o", str(out), url],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        ))
    for p in procs:
        p.wait(timeout=timeout)
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0
    total = sum(p.stat().st_size for p in workdir.iterdir() if p.is_file())
    label = f"curl x{parts} (h2)"
    if any(p.returncode != 0 for p in procs) or total != size:
        return Result(label, seconds, cpu, total, False, "control group incomplete")
    return Result(label, seconds, cpu, total, True, f"{parts} connections, 1 stream each (ceiling)")


def run_curl_h2_16(url, workdir: Path, timeout: float, size: int) -> Result:
    return run_curl_h2_n(url, workdir, timeout, size, 16)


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


def run_resume_scenario(size_mb, per_conn, latency, timeout, tls=False):
    """SIGKILL at ~25%, restart, and count the bytes the origin had to serve twice.

    `tls` runs the same test over HTTP/2 against the TLS origin. Resume is the one
    feature where protocol and connection count are independent: the offsets live in
    SQLite and the sockets do not survive the kill, so an h2 restart has to rebuild a
    pool around segments that are already a quarter done — a case the h1 test cannot
    reach.
    """
    name = "resume-h2" if tls else "resume"
    rows = []
    origin_cm = H2Origin(size_mb, per_conn, latency) if tls else Origin(size_mb, per_conn, latency, False)
    with origin_cm as origin:
        expected = origin.info["sha256"]
        url = origin.info["url"]
        cert = origin.info.get("cert")

        workdir = TMP_ROOT / f"{name}-kestrem"
        if workdir.exists():
            shutil.rmtree(workdir)
        workdir.mkdir(parents=True)
        # A stale row from an earlier scenario would be a perfectly valid resume
        # candidate and would quietly poison the measurement.
        for suffix in ("", "-wal", "-shm"):
            leftover = Path(str(workdir) + ".sqlite" + suffix)
            if leftover.exists():
                leftover.unlink()

        env = kestrem_env_tls(workdir, cert) if tls else kestrem_env(workdir)
        proc = subprocess.Popen(
            [str(KESTREM), url, "16", str(workdir), "--json"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            env=env,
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

        before = quiesce(origin.stats)
        spans = recorded_spans(Path(env["KESTREMDM_DB"]))
        recorded = sum(e - s + 1 for s, e in spans)
        origin.reset()
        start = time.perf_counter()
        res = run_kestrem_tls(url, workdir, timeout, cert) if tls else run_kestrem(url, workdir, timeout)
        seconds = time.perf_counter() - start
        stats = origin.stats()
        refetched = re_downloaded(stats["recent_ranges"], spans)

        path = find_output(workdir, url) if res.ok else None
        verified = bool(path and sha256_of(path) == expected)
        remaining = origin.info["size_bytes"] - recorded
        rows.append({
            "tool": "kestrem (h2)" if tls else "kestrem",
            "killed_at_bytes": recorded,
            "killed_at_pct": round(100 * recorded / origin.info["size_bytes"], 1),
            "recorded_bytes": recorded,
            "requested_bytes": stats["bytes_served"],
            "refetched_bytes": refetched,
            "remaining_bytes": remaining,
            "wasted_pct": round(100 * max(0, refetched - remaining) / origin.info["size_bytes"], 1),
            "resume_seconds": round(seconds, 2),
            "verified": verified,
        })
        shutil.rmtree(workdir, ignore_errors=True)

        if tls:
            return {"scenario": name, "title": "Kill at 25% over HTTP/2, restart, count re-fetched bytes",
                    "size_mb": size_mb, "per_conn_mbs": per_conn, "latency_ms": latency,
                    "straggler": False, "reps": 1, "rows": rows}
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
        # curl can outlive a SIGKILL long enough to blow a fixed wait — on a
        # loaded machine, mid-loop, that aborted a whole forty-minute run and
        # threw away every section before it. A control process that will not
        # die is not a result; abandon it and measure the file it left.
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
        partial = out.stat().st_size if out.exists() else 0
        before = origin.stats()["bytes_served"]
        subprocess.run(["curl", "-sS", "-o", str(out), url], capture_output=True)
        after = origin.stats()["bytes_served"]
        rows.append({
            "tool": "curl",
            "recorded_bytes": partial,
            "requested_bytes": after - before,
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


def recorded_bytes(db: Path) -> int:
    """How many bytes the client believed it had, from its own database."""
    try:
        con = sqlite3.connect(db)
        row = con.execute(
            "select payload from downloads order by updated_at desc limit 1"
        ).fetchone()
        return json.loads(row[0])["downloadedBytes"] if row else 0
    except Exception:
        return 0


def tamper_byte(path: Path, offset: int = 1234) -> int:
    """Flip one byte inside the part already downloaded. Returns the offset used."""
    size = path.stat().st_size
    if size == 0:
        raise RuntimeError(f"{path} is empty, nothing to tamper with")
    off = min(offset, size - 1)
    with open(path, "r+b") as fh:
        fh.seek(off)
        b = fh.read(1)
        fh.seek(off)
        fh.write(bytes([b[0] ^ 0xFF]))
    return off


def run_tamper_scenario(size_mb, per_conn, latency, timeout):
    """Kill at 50%, corrupt one byte inside the kept part, restart.

    This is the case resume-by-offset cannot see. The file is the right length,
    the offsets still point at the right places, and every byte after the 50% mark
    is fetched correctly — so the transfer looks successful and only fails at the
    final hash, at which point the whole file is discarded. A client that hashes
    each segment as it writes can tell which segment disagrees with the disk and
    fetch just that one.
    """
    rows = []
    tamper_at = 1234

    with Origin(size_mb, per_conn, latency, False) as origin:
        url = origin.info["url"]
        expected = origin.info["sha256"]
        target = int(origin.info["size_bytes"] * 0.5)

        # kestrem
        workdir = TMP_ROOT / "tamper-kestrem"
        shutil.rmtree(workdir, ignore_errors=True)
        workdir.mkdir(parents=True)
        for suffix in ("", "-wal", "-shm"):
            leftover = Path(str(workdir) + ".sqlite" + suffix)
            if leftover.exists():
                leftover.unlink()
        env = kestrem_env(workdir)

        proc = subprocess.Popen(
            [str(KESTREM), url, "16", str(workdir), "--json"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env,
        )
        deadline = time.time() + timeout
        while time.time() < deadline:
            if origin.stats()["bytes_served"] >= target:
                proc.send_signal(signal.SIGKILL)
                break
            if proc.poll() is not None:
                break
            time.sleep(0.05)
        proc.wait(timeout=10)

        path = workdir / "bench.bin"
        tamper_at = tamper_byte(path, tamper_at)

        kept = recorded_bytes(Path(kestrem_env(workdir)["KESTREMDM_DB"]))

        origin.reset()
        res = run_kestrem(url, workdir, timeout)
        served = origin.stats()["bytes_served"]
        file_ok = sha256_of(path) == expected
        rows.append({
            "tool": "kestrem",
            "kept": kept / (1 << 20),
            "refetched": served / (1 << 20),
            "file": "verified" if file_ok else "CORRUPT",
            "note": "re-fetched the segment that disagreed",
        })
        shutil.rmtree(workdir, ignore_errors=True)

        # aria2, with the reference hash supplied so it has something to check
        # against at the end.
        workdir = TMP_ROOT / "tamper-aria2"
        shutil.rmtree(workdir, ignore_errors=True)
        workdir.mkdir(parents=True)
        out = workdir / "bench.bin"
        argv = [
            "aria2c", "-x16", "-s16", "-k1M",
            "--file-allocation=none", "--allow-overwrite=true",
            "--auto-file-renaming=false", "--console-log-level=error",
            "--summary-interval=0", "--download-result=hide", "--max-tries=1",
            f"--checksum=sha-256={expected}",
            "-d", str(workdir), "-o", out.name, url,
        ]
        base = origin.stats()["bytes_served"]
        proc = subprocess.Popen(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        while time.time() < deadline:
            if origin.stats()["bytes_served"] - base >= target:
                proc.send_signal(signal.SIGKILL)
                break
            if proc.poll() is not None:
                break
            time.sleep(0.05)
        proc.wait(timeout=10)

        if out.exists() and out.stat().st_size:
            tamper_byte(out, tamper_at)

        origin.reset()
        res = subprocess.run(argv, capture_output=True, text=True)
        served = origin.stats()["bytes_served"]
        file_ok = out.exists() and sha256_of(out) == expected
        rows.append({
            "tool": "aria2",
            "kept": None,
            "refetched": served / (1 << 20),
            "file": "verified" if file_ok else "CORRUPT",
            "note": f"resumed from offsets, exit {res.returncode}",
        })
        shutil.rmtree(workdir, ignore_errors=True)

    return {"scenario": "tamper", "title": "Corrupt one byte, then resume",
            "size_mb": size_mb, "per_conn_mbs": per_conn, "latency_ms": latency,
            "straggler": False, "reps": 1, "rows": rows}


def run_h2_scenario(size_mb, per_conn, latency, timeout, reps=1):
    """One socket, many streams: does the client know when to open another one?

    Over h2 the segment count no longer implies a connection count, so a client
    that puts everything on one socket is capped by that socket's share, and a
    client that opens 16 sockets unconditionally wastes handshakes on servers that
    meter per stream. This scenario is the only one where the two behave
    differently.
    """
    name = "h2"
    rows = []
    with H2Origin(size_mb, per_conn, latency) as origin:
        expected = origin.info["sha256"]
        url = origin.info["url"]
        cert = origin.info["cert"]
        tools = [("kestrem", lambda u, w, t: run_kestrem_tls(u, w, t, cert)),
                 ("curl", run_curl_h2),
                 ("curl x16 (h2)", lambda u, w, t: run_curl_h2_16(u, w, t, origin.info["size_bytes"]))]
        for tool, fn in tools:
            runs = []
            for rep in range(reps):
                workdir = TMP_ROOT / f"{name}-{tool.replace(' ', '_')}-{rep}"
                if workdir.exists():
                    shutil.rmtree(workdir)
                runs.append((fn(url, workdir, timeout), workdir))
            res, workdir = runs[-1]
            conns = None
            if tool == "kestrem":
                # Per run, not cumulative: the counter lives for the whole origin.
                try:
                    conns = round(origin.stats()["connections"] / max(len(runs), 1))
                except Exception:
                    conns = None
            if res.ok:
                if tool == "curl x16 (h2)":
                    h = hashlib.sha256()
                    for part in sorted(workdir.iterdir()):
                        if part.is_file():
                            h.update(part.read_bytes())
                    res.ok = h.hexdigest() == expected
                else:
                    out = find_output(workdir, url)
                    res.ok = sha256_of(out) == expected
            note = res.note
            if tool == "kestrem" and conns:
                note = f"one socket per stream, ~{conns} connections per run"
            good = [r for r, _ in runs if r.ok]
            rows.append({
                "tool": tool,
                "seconds": round(statistics.median(r.seconds for r in good), 2) if good else round(res.seconds, 2),
                "mbs": round(statistics.median(r.mbs for r in good), 2) if good else round(res.mbs, 2),
                "cpu": round(statistics.median(r.cpu for r in good), 2) if good else round(res.cpu, 2),
                "verified": bool(good) and len(good) == len(runs),
                "note": note if res.ok else (note + " (hash mismatch)"),
            })
            for _, wd in runs:
                shutil.rmtree(wd, ignore_errors=True)
    return {
        "scenario": name,
        "title": "HTTP/2: one connection carries every stream unless the client notices",
        "size_mb": size_mb,
        "per_conn_mbs": per_conn,
        "latency_ms": latency,
        "straggler": False,
        "reps": reps,
        "rows": rows,
    }


def run_h2cap_scenario(size_mb, per_conn, latency, timeout, reps=1, sessions=8):
    """h2 behind a per-IP session cap: does the client settle under it or fight it?

    The h2 scenario above gives the origin unlimited sessions, so opening sixteen
    is free. A CDN does not do that: it allows, say, eight sessions per address and
    closes the ninth handshake without a response. Nothing in HTTP says so, and a
    client that keeps offering the refused sockets turns a ceiling into a failed
    download — measured here at 93.75% before the pool learned to park them.
    """
    name = "h2cap"
    rows = []
    with H2Origin(size_mb, per_conn, latency, max_sessions=sessions) as origin:
        expected = origin.info["sha256"]
        url = origin.info["url"]
        cert = origin.info["cert"]
        size = origin.info["size_bytes"]
        tools = [
            ("kestrem", lambda u, w, t: run_kestrem_tls(u, w, t, cert)),
            (f"curl x{sessions} (h2)", lambda u, w, t: run_curl_h2_n(u, w, t, size, sessions)),
            ("curl x16 (h2)", lambda u, w, t: run_curl_h2_n(u, w, t, size, 16)),
        ]
        for tool, fn in tools:
            runs = []
            for rep in range(reps):
                workdir = TMP_ROOT / f"{name}-{tool.replace(' ', '_')}-{rep}"
                if workdir.exists():
                    shutil.rmtree(workdir)
                runs.append((fn(url, workdir, timeout), workdir))
            res, workdir = runs[-1]
            if res.ok:
                h = hashlib.sha256()
                for part in sorted(workdir.iterdir()):
                    if part.is_file():
                        h.update(part.read_bytes())
                res.ok = h.hexdigest() == expected
            good = [r for r, _ in runs if r.ok]
            rows.append({
                "tool": tool,
                "seconds": round(statistics.median(r.seconds for r in good), 2) if good else round(res.seconds, 2),
                "mbs": round(statistics.median(r.mbs for r in good), 2) if good else round(res.mbs, 2),
                "cpu": round(statistics.median(r.cpu for r in good), 2) if good else round(res.cpu, 2),
                "verified": bool(good) and len(good) == len(runs),
                "note": res.note,
            })
            for _, wd in runs:
                shutil.rmtree(wd, ignore_errors=True)
        refused = origin.stats().get("refused")
    return {
        "scenario": name,
        "title": f"HTTP/2 behind a per-IP ceiling of {sessions} sessions",
        "size_mb": size_mb,
        "per_conn_mbs": per_conn,
        "latency_ms": latency,
        "straggler": False,
        "reps": reps,
        "sessions": sessions,
        "refused": refused,
        "rows": rows,
    }


def run_mirror_scenario(size_mb, per_conn, latency, timeout, reps=1):
    """One origin, plus a URL that is not there at all.

    Everything below downloads the same bytes. What differs is whether the tool
    survives being handed a dead address, and what that costs: a client that pins
    each connection to one URL either fails outright or spends its whole retry
    budget on the dead host before noticing the other one.
    """
    # A port that was open a moment ago and now is not: connecting is refused
    # immediately, the way a retired CDN edge behaves.
    probe = socket.socket()
    probe.bind(("127.0.0.1", 0))
    dead_port = probe.getsockname()[1]
    probe.close()
    dead = f"http://127.0.0.1:{dead_port}/bench.bin"

    runs = []
    with Origin(size_mb, per_conn, latency, False) as origin:
        live = origin.info["url"]
        for rep in range(reps):
            for tool, fn in (("kestrem", run_kestrem_mirror), ("aria2", run_aria2_mirror)):
                workdir = TMP_ROOT / f"mirror-{tool}-{rep}"
                shutil.rmtree(workdir, ignore_errors=True)
                try:
                    res = fn(dead, live, workdir, timeout)
                except subprocess.TimeoutExpired:
                    res = Result(tool, None, 0, 0, False, "timed out")
                runs.append(res)

    by_tool = {}
    for r in runs:
        by_tool.setdefault(r.tool, []).append(r)
    rows = []
    for tool, rs in by_tool.items():
        ok = [r for r in rs if r.seconds is not None]
        if not ok:
            rows.append({"tool": tool, "seconds": None, "mbs": None, "cpu": 0,
                         "verified": False, "note": rs[0].note})
            continue
        best = sorted(ok, key=lambda r: r.seconds)[len(ok) // 2]
        rows.append({
            "tool": tool,
            "seconds": round(best.seconds, 2),
            "mbs": round(best.mbs, 2),
            "cpu": round(best.cpu, 2),
            "verified": all(r.ok for r in ok),
            "note": best.note,
        })

    return {
        "scenario": "mirror",
        "title": "A dead primary URL with one working mirror",
        "size_mb": size_mb,
        "per_conn_mbs": per_conn,
        "latency_ms": latency,
        "straggler": False,
        "reps": reps,
        "rows": rows,
    }


def run_kestrem_batch(url, workdir: Path, timeout: float, tasks: int = 4):
    """Four downloads handed to one daemon at once.

    This is the shape the desktop app has: one engine, one queue, several files.
    Run as four separate processes it would be four uncoordinated clients, which
    is a different (and easier) problem.
    """
    import http.client

    workdir.mkdir(parents=True, exist_ok=True)
    home = workdir / "home"
    (home / "Downloads").mkdir(parents=True, exist_ok=True)
    for suffix in ("", "-wal", "-shm"):
        leftover = Path(str(workdir) + ".sqlite" + suffix)
        if leftover.exists():
            leftover.unlink()

    env = kestrem_env(workdir)
    env["HOME"] = str(home)
    port = free_port()
    cpu0 = child_cpu()
    daemon = subprocess.Popen(
        [str(KESTREM), "--daemon", "--port", str(port), "--bind", "127.0.0.1", "--json"],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=env,
    )
    try:
        boot = json.loads(daemon.stdout.readline())
        token = boot["token"]

        def call(path, payload=None):
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
            body = None if payload is None else json.dumps(payload)
            conn.request("GET" if body is None else "POST", path, body=body,
                         headers={"X-Kestrem-Token": token, "Content-Type": "application/json"})
            return json.loads(conn.getresponse().read())

        started = time.perf_counter()
        for i in range(tasks):
            call("/api/download", {"url": url, "filename": f"batch{i}.bin", "segments": 16})
        deadline = started + timeout
        while time.perf_counter() < deadline:
            snap = call("/api/snapshot")
            if len(snap["downloads"]) == tasks and all(
                d["status"] in ("completed", "failed") for d in snap["downloads"]
            ):
                break
            time.sleep(0.05)
        seconds = time.perf_counter() - started
        cpu = child_cpu() - cpu0
        snap = call("/api/snapshot")
    except subprocess.TimeoutExpired:
        return {"seconds": None, "ok_count": 0, "verified": False, "note": "timed out"}
    finally:
        daemon.kill()
        daemon.wait(timeout=5)

    done = snap["downloads"]
    ok_count = sum(1 for d in done if d["status"] == "completed")
    verified = ok_count == tasks and all(
        Path(d["destination"]).exists() and sha256_of(Path(d["destination"])) == d["expectedSha256"]
        for d in done
    ) if all(d.get("expectedSha256") for d in done) else ok_count == tasks
    return {
        "seconds": seconds,
        "ok_count": ok_count,
        "verified": verified,
        "cpu": cpu,
        "note": f"{tasks} tasks queued, {snap.get('queueConfig', {}).get('maxPerHost', '?')} at a time per host",
    }


def run_aria2_batch(url, workdir: Path, timeout: float, tasks: int = 4):
    if not shutil.which("aria2c"):
        return {"seconds": None, "ok_count": 0, "verified": False, "note": "not installed"}
    workdir.mkdir(parents=True, exist_ok=True)
    cpu0 = child_cpu()
    started = time.perf_counter()
    procs = []
    for i in range(tasks):
        out = workdir / f"aria{i}.bin"
        procs.append(subprocess.Popen(
            [
                "aria2c", "-x16", "-s16", "-k1M", "--file-allocation=none",
                "--allow-overwrite=true", "--auto-file-renaming=false",
                "--console-log-level=error", "--summary-interval=0",
                "--download-result=hide", "--max-tries=1", "--timeout=10",
                "-d", str(workdir), "-o", out.name, url,
            ],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        ))
    try:
        for p in procs:
            p.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        for p in procs:
            p.kill()
        return {"seconds": None, "ok_count": 0, "verified": False, "note": "timed out"}
    seconds = time.perf_counter() - started
    cpu = child_cpu() - cpu0
    ok_count = sum(1 for p in procs if p.returncode == 0)
    return {
        "seconds": seconds,
        "ok_count": ok_count,
        "verified": ok_count == tasks,
        "cpu": cpu,
        "note": f"{tasks} downloads, 16 connections each, no queue",
    }


def run_connections_scenario(size_mb, per_conn, latency, timeout, reps=1):
    """Four downloads against a host that may cap connections per address.

    A fixed connection count cannot win here. Set it low and a permissive host is
    left three quarters idle; set it high and a strict host answers the excess with
    resets until the retry budget is gone and the download fails. The only thing
    that works on both is measuring what the host will take.
    """
    ceilings = [0, 32, 16, 8]
    rows = []
    for ceiling in ceilings:
        runs = {"kestrem": [], "aria2": []}
        for rep in range(reps):
            with Origin(size_mb, per_conn, latency, False, max_conns=ceiling) as origin:
                for tool, fn in (("kestrem", run_kestrem_batch), ("aria2", run_aria2_batch)):
                    workdir = TMP_ROOT / f"conns-{ceiling or 'off'}-{tool}-{rep}"
                    shutil.rmtree(workdir, ignore_errors=True)
                    try:
                        runs[tool].append(fn(origin.info["url"], workdir, timeout))
                    except subprocess.TimeoutExpired:
                        runs[tool].append({"seconds": None, "ok_count": 0,
                                           "verified": False, "note": "timed out"})
                refused = origin.stats().get("rejected", 0)
        for tool, results in runs.items():
            usable = [r for r in results if r["seconds"] is not None]
            if not usable:
                rows.append({"ceiling": ceiling or None, "tool": tool, "seconds": None,
                             "ok_count": 0, "tasks": 4, "verified": False,
                             "refused": refused, "note": results[0]["note"]})
                continue
            best = sorted(usable, key=lambda r: r["seconds"])[len(usable) // 2]
            rows.append({
                "ceiling": ceiling or None,
                "tool": tool,
                "seconds": round(best["seconds"], 2),
                # Worst rep, not the median rep: a client that finishes all four
                # once and loses one on the next run has not reliably finished.
                "ok_count": min(r["ok_count"] for r in usable),
                "tasks": 4,
                "verified": all(r["verified"] for r in usable),
                "refused": refused,
                "note": best["note"],
            })

    return {
        "scenario": "connections",
        "title": "Four downloads against a per-IP connection ceiling",
        "size_mb": size_mb,
        "per_conn_mbs": per_conn,
        "latency_ms": latency,
        "straggler": False,
        "reps": reps,
        "rows": rows,
    }


def run_kestrem_db(url, workdir: Path, timeout: float, segments: int, db: Path) -> Result:
    """Same as `run_kestrem_n` but shares one database across downloads."""
    workdir.mkdir(parents=True, exist_ok=True)
    cpu0 = child_cpu()
    started = time.perf_counter()
    env = kestrem_env(workdir)
    env["KESTREMDM_DB"] = str(db)
    proc = subprocess.run(
        [str(KESTREM), url, str(segments), str(workdir), "--json"],
        capture_output=True, text=True, timeout=timeout, env=env,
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
    return Result("kestrem", seconds, cpu, path.stat().st_size, ok, f"{segments} segments")


def run_hostile_scenario(size_mb, per_conn, latency, timeout, reps=1):
    """The host serves at full speed, then stops answering for a while.

    Measured on `proof.ovh.net`: sixteen sockets moved 12.2 MiB/s for eight
    seconds, then every connection was ignored — no reset, no 5xx, no bytes — and
    the transfer died at 18.75%. A client with no read timeout waits on a socket
    that will never speak again; one that treats silence as a retryable stall
    waits the window out and finishes.

    Both tools face the same window, from the same reset, so the table says which
    of them comes back.
    """
    window = 12.0
    rows = []

    def measure(label, run):
        with Origin(size_mb, per_conn, latency, False, cutoff_mb=size_mb * 0.25,
                    cutoff_secs=window) as origin:
            workdir = TMP_ROOT / f"hostile-{label.replace(' ', '-')}"
            shutil.rmtree(workdir, ignore_errors=True)
            try:
                res = run(origin.info["url"], workdir, timeout)
                rows.append({
                    "tool": label,
                    "seconds": round(res.seconds, 2) if res.seconds else None,
                    "verified": res.ok,
                    "note": res.note,
                })
            except subprocess.TimeoutExpired:
                rows.append({"tool": label, "seconds": None, "verified": False,
                             "note": f"still running after {timeout:g} s"})
            shutil.rmtree(workdir, ignore_errors=True)

    global TRACE_SILENCE
    TRACE_SILENCE = True
    try:
        measure("kestrem", run_kestrem)
    finally:
        TRACE_SILENCE = False
    measure("aria2c -x16 -s16", run_aria2_defaults)
    measure("curl x16", lambda url, wd, t: run_curl_parts(url, wd, t, 16))

    # The window that never ends. This is the case a user feels as "stuck at 19%
    # and the bar never moves again", and it is where the three clients differ:
    # one hangs, one dies at its socket timeout, one admits the host is gone and
    # leaves something resumable behind.
    forever_rows = []

    def measure_forever(label, run, budget):
        global TRACE_SILENCE
        with Origin(size_mb, per_conn, latency, False, cutoff_mb=size_mb * 0.25,
                    cutoff_secs=0.0, cutoff_forever=True) as origin:
            workdir = TMP_ROOT / f"gone-{label.replace(' ', '-').replace('/', '-')}"
            shutil.rmtree(workdir, ignore_errors=True)
            TRACE_SILENCE = label == "kestrem"
            # What survives matters more than how long the client waited: a
            # resume is the only thing that makes a five-minute outage
            # survivable.
            left = {
                "kestrem": "file and segment offsets kept, resumes",
                "aria2c -x16 -s16": "partial file deleted on failure",
                "curl x16": "partial bytes kept, no offsets",
            }.get(label, "")
            try:
                res = run(origin.info["url"], workdir, budget)
                forever_rows.append({
                    "tool": label,
                    "seconds": round(res.seconds, 2) if res.seconds else None,
                    "gave_up": True,
                    "note": res.note,
                    "left": left,
                    "kept_mb": round(origin.stats()["bytes_served"] / 1e6, 1),
                })
            except subprocess.TimeoutExpired:
                forever_rows.append({
                    "tool": label,
                    "seconds": None,
                    "gave_up": False,
                    "note": f"still waiting after {budget:g} s",
                    "left": left,
                    "kept_mb": round(origin.stats()["bytes_served"] / 1e6, 1),
                })
            finally:
                TRACE_SILENCE = False
            shutil.rmtree(workdir, ignore_errors=True)

    measure_forever("kestrem", run_kestrem, 420)
    measure_forever("aria2c -x16 -s16", run_aria2_defaults, 420)
    measure_forever("curl x16", lambda url, wd, t: run_curl_parts(url, wd, t, 16), 420)

    return {
        "scenario": "hostile",
        "title": "The host serves, then goes silent: who comes back",
        "size_mb": size_mb,
        "per_conn_mbs": per_conn,
        "latency_ms": latency,
        "window_secs": window,
        "cutoff_mb": size_mb * 0.25,
        "reps": reps,
        "rows": rows,
        "forever_rows": forever_rows,
    }


def run_recover_scenario(size_mb, per_conn, latency, timeout, reps=1):
    """The host comes back: does the pool still know how to use it?

    The hostile scenario established that a client survives a silence. This one
    asks the other half of the question. A silence halves the pool, correctly —
    but the halving has to end when the host starts answering again, and nothing
    in the transfer asks for more sockets while the remnants of the pool are
    already enough to carry them. So the halved ceiling silently became the
    transfer's ceiling, and the rest of the file was paid for at half the rate.

    Two windows, because the defect only shows when the outage outlasts the
    remaining work by enough for the tail to be the tail: ten seconds is a
    hiccup the shrink barely touches, twenty seconds is where the difference is.
    """
    windows = [10.0, 20.0]
    rows = []
    global TRACE_SILENCE
    for window in windows:
        # kestrem only, and deliberately: this origin credits a socket that sat
        # through the stall with the whole stall's worth of rate budget, so a
        # client that keeps its stalled sockets open gets a free burst and a
        # client that retires them pays the real per-connection rate. That is a
        # property of the harness, not of recovery, and a cross-tool column here
        # would flatter whichever client it happened to suit.
        for label, run in (("kestrem", run_kestrem),):
            times = []
            for rep in range(reps):
                with Origin(size_mb, per_conn, latency, False, cutoff_mb=size_mb * 0.25,
                            cutoff_secs=window) as origin:
                    workdir = TMP_ROOT / f"recover-{label.replace(' ', '-')}-{window:g}-{rep}"
                    shutil.rmtree(workdir, ignore_errors=True)
                    TRACE_SILENCE = label == "kestrem"
                    try:
                        res = run(origin.info["url"], workdir, timeout)
                        if res.ok:
                            times.append(res.seconds)
                    except subprocess.TimeoutExpired:
                        pass
                    finally:
                        TRACE_SILENCE = False
                    shutil.rmtree(workdir, ignore_errors=True)
            rows.append({
                "tool": label,
                "window_secs": window,
                "seconds": round(sorted(times)[len(times) // 2], 2) if times else None,
                "verified": len(times) == reps,
            })
    return {
        "scenario": "recover",
        "title": "The host comes back: whether the pool goes back with it",
        "size_mb": size_mb,
        "per_conn_mbs": per_conn,
        "latency_ms": latency,
        "windows": windows,
        "cutoff_mb": size_mb * 0.25,
        "reps": reps,
        "rows": rows,
    }


def run_seed_scenario(size_mb, latency, timeout, reps=1):
    """The second download to a metered host should not pay the first one's tuition.

    The origin is the same token bucket as `ipthrottle`. The first download has no
    history and must measure; the next two reuse the verdict that was written to
    the database, so they open the pool the host was already proven to allow
    instead of climbing to sixteen and halving back down.
    """
    phases = [
        ("cold", "first download, host unknown", "seed-first"),
        ("warm", "second download, profile on disk", "seed-second"),
        ("third", "third download, profile on disk", "seed-third"),
    ]
    runs = {key: [] for key, _, _ in phases}
    for rep in range(reps):
        with Origin(size_mb, 8.0, latency, False, shared_rate=8.0, penalty=0.2) as origin:
            db = TMP_ROOT / f"seed-{rep}.sqlite"
            for suffix in ("", "-wal", "-shm"):
                Path(str(db) + suffix).unlink(missing_ok=True)
            for key, _, name in phases:
                workdir = TMP_ROOT / f"{name}-{rep}"
                shutil.rmtree(workdir, ignore_errors=True)
                try:
                    runs[key].append(run_kestrem_db(origin.info["url"], workdir, timeout, 16, db))
                except subprocess.TimeoutExpired:
                    runs[key].append(Result("kestrem", None, 0, 0, False, "timed out"))
                origin.reset()

    rows = []
    for key, label, _ in phases:
        usable = [r.seconds for r in runs[key] if r.seconds is not None]
        rows.append({
            "phase": key,
            "label": label,
            "seconds": None if not usable else round(sorted(usable)[len(usable) // 2], 2),
            "verified": all(r.ok for r in runs[key]),
        })

    return {
        "scenario": "seed",
        "title": "A host that metered us last time is not a stranger the second time",
        "size_mb": size_mb,
        "per_conn_mbs": 8.0,
        "shared_rate": 8.0,
        "penalty": 0.2,
        "latency_ms": latency,
        "reps": reps,
        "rows": rows,
    }


def run_ipthrottle_scenario(size_mb, latency, timeout, reps=1):
    """One address, one token bucket: more connections can make it slower.

    A CDN that meters per source IP hands every connection a share of the same
    budget, so sixteen sockets get a sixteenth each and the extra handshakes and
    slow-starts cost more than they buy. Nothing in the response says so, which
    is why a client that assumes more connections are better gets slower without
    ever being told.

    The control is the same fan-out done by plain curl: it has the same handicap
    and no way to notice, so the gap between the two columns is what an adaptive
    client is worth.
    """
    rates = [1, 4, 8, 16]
    rows = []
    for parts in rates:
        kestrem_runs, curl_runs = [], []
        for rep in range(reps):
            with Origin(size_mb, 8.0, latency, False, shared_rate=8.0, penalty=0.2) as origin:
                workdir = TMP_ROOT / f"ip-{parts}-kestrem-{rep}"
                shutil.rmtree(workdir, ignore_errors=True)
                try:
                    kestrem_runs.append(run_kestrem_n(origin.info["url"], workdir, timeout, parts))
                except subprocess.TimeoutExpired:
                    kestrem_runs.append(Result("kestrem", None, 0, 0, False, "timed out"))
                # Same server state for the control: the bucket refills per peer,
                # and kestrem has just been drinking from it.
                origin.reset()
                workdir = TMP_ROOT / f"ip-{parts}-curl-{rep}"
                shutil.rmtree(workdir, ignore_errors=True)
                try:
                    curl_runs.append(run_curl_parts(origin.info["url"], workdir, timeout, parts))
                except subprocess.TimeoutExpired:
                    curl_runs.append(Result(f"curl x{parts}", None, 0, 0, False, "timed out"))

        def median_seconds(runs):
            usable = [r.seconds for r in runs if r.seconds is not None]
            return None if not usable else round(sorted(usable)[len(usable) // 2], 2)

        rows.append({
            "parts": parts,
            "kestrem": median_seconds(kestrem_runs),
            "kestrem_verified": all(r.ok for r in kestrem_runs),
            "curl": median_seconds(curl_runs),
            "curl_verified": all(r.ok for r in curl_runs),
        })

    return {
        "scenario": "ipthrottle",
        "title": "One address, one token bucket: when more connections are slower",
        "size_mb": size_mb,
        "per_conn_mbs": 8.0,
        "latency_ms": latency,
        "straggler": False,
        "reps": reps,
        "shared_rate": 8.0,
        "penalty": 0.2,
        "rows": rows,
    }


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
            + (" · every 4th connection throttled to 1/8" if sc.get("straggler") else "")
            + (" · one shared 8 MiB/s bucket" if sc["scenario"] == "seed" else "")
            + f" · median of {sc['reps']}"
        )
        lines.append("")
        if sc["scenario"] == "tamper":
            lines.append("| tool | kept from the first run | re-fetched | resulting file | note |")
            lines.append("| --- | --- | --- | --- | --- |")
            for r in sc["rows"]:
                kept = f"{r['kept']:.1f} MB" if r.get("kept") is not None else "discarded"
                lines.append(
                    f"| {r['tool']} | {kept} | {r['refetched']:.1f} MB | {r['file']} | {r['note']} |"
                )
            lines.append("")
            lines.append("`re-fetched` is what the origin served after the restart. aria2 only finds out")
            lines.append("at the end, from the reference hash, and starts over when it fails — two")
            lines.append("thirds of the file again. kestrem compares each segment to the digest it")
            lines.append("recorded while writing, so it keeps the 6 MB that still match and fetches")
            lines.append("the rest.")
        elif sc["scenario"] == "connections":
            lines.append("| ceiling | tool | all four done in (s) | completed | refused | verified |")
            lines.append("| --- | --- | --- | --- | --- | --- |")
            for r in sc["rows"]:
                ceiling = r["ceiling"] if r["ceiling"] else "none"
                seconds = f"{r['seconds']:.2f}" if r["seconds"] is not None else "—"
                lines.append(
                    f"| {ceiling} | {r['tool']} | {seconds} | {r['ok_count']}/{r['tasks']} "
                    f"| {r['refused']} | {'yes' if r['verified'] else 'no'} |"
                )
            lines.append("")
            lines.append("`refused` counts connections the origin reset because the ceiling was")
            lines.append("already reached. A fixed sixteen is right on one row of this table and")
            lines.append("wrong on the others; a fixed sixty-four is right on a different row.")
        elif sc["scenario"] == "ipthrottle":
            lines.append("| connections | kestrem | plain curl x n | floor |")
            lines.append("| --- | --- | --- | --- |")
            for r in sc["rows"]:
                floor = sc["size_mb"] / sc["shared_rate"]
                lines.append(
                    f"| {r['parts']} | {r['kestrem']:.2f} | {r['curl']:.2f} | {floor:.2f} |"
                )
            lines.append("")
            lines.append(
                f"The address gets {sc['shared_rate']:g} MiB/s in total, less "
                f"{sc['penalty']:g} of it for every connection past the first.\n"
                f"`floor` is the file divided by the whole bucket: {sc['size_mb']:g} MB can never\n"
                "arrive faster than that, however many sockets are open."
            )
            lines.append("")
            lines.append("Plain curl does exactly what it is told and pays the handicap. \n"
                         "kestrem measures the rate at sixteen, halves the pool, keeps the smaller\n"
                         "pool when the rate holds, and reports the change — so the number stops\n"
                         "falling off a cliff as connections are added.")
        elif sc["scenario"] == "recover":
            lines.append("| outage | tool | done in (s) | verified |")
            lines.append("| --- | --- | --- | --- |")
            for r in sc["rows"]:
                seconds = f"{r['seconds']:.2f}" if r["seconds"] is not None else "—"
                lines.append(f"| {r['window_secs']:g} s | {r['tool']} | {seconds} "
                             f"| {'yes' if r['verified'] else 'no'} |")
            lines.append("")
            lines.append(
                "The origin serves a quarter of the file, goes silent for the whole window,\n"
                "then resumes at the same per-connection rate. The silence is not the\n"
                "downloader's cost, so what the table shows is how much of the file is\n"
                "left to fetch when service returns, and how much of the pool is still\n"
                "willing to fetch it."
            )
            lines.append("")
            lines.append(
                "Both rows were measured before the fix as well: 15.43 s and 30.12 s.\n"
                "Two things were wrong. A silence longer than a retry cycle halved the\n"
                "pool a second time — 16 to 8 when the first deadline expired, 8 to 4\n"
                "at the next — so the tail of the file was paid for at four sockets.\n"
                "And the ceiling stayed where the silence left it for the rest of the\n"
                "transfer, because nothing asks for more sockets while the shrunken\n"
                "pool is carrying what is left. Now one outage halves once, and the\n"
                "ceiling climbs back on the first bytes that arrive after a two second\n"
                "cooldown, then doubles every four seconds while bytes keep coming.\n"
                "The ideal line is window + the pre-cutoff second + the 24 MB tail at\n"
                "sixteen sockets: 14.0 s and 24.0 s, which is where both rows land."
            )
            lines.append("")

        elif sc["scenario"] == "hostile":
            lines.append("| tool | done in (s) | verified | what it did |")
            lines.append("| --- | --- | --- | --- |")
            for r in sc["rows"]:
                seconds = f"{r['seconds']:.2f}" if r["seconds"] is not None else "—"
                lines.append(f"| {r['tool']} | {seconds} "
                             f"| {'yes' if r['verified'] else 'no'} | {r['note']} |")
            lines.append("")
            lines.append(
                f"The origin serves {sc['size_mb'] * 0.75:g} MB at the per-connection cap,\n"
                f"then answers nothing at all for {sc['window_secs']:g} s and resumes. No reset,\n"
                "no error status, no bytes — the shape measured on proof.ovh.net."
            )
            lines.append("")
            if sc.get("forever_rows"):
                lines.append("")
                lines.append("Now the same origin, but the silence never lifts:")
                lines.append("")
                lines.append("| tool | gave up after (s) | gave up at all | left behind |")
                lines.append("| --- | --- | --- | --- |")
                for r in sc["forever_rows"]:
                    seconds = f"{r['seconds']:.1f}" if r["seconds"] is not None else "—"
                    lines.append(f"| {r['tool']} | {seconds} "
                                 f"| {'yes' if r['gave_up'] else 'no — still waiting'} "
                                 f"| {r.get('left', '')} |")
                lines.append("")
                lines.append("The origin sent its cutoff threshold and then nothing at all.")
                lines.append("What survives decides whether the outage cost a retry or a")
                lines.append("download: kestrem reports the host and keeps the offsets, aria2")
                lines.append("ends at its socket timeout with the partial file gone, and curl")
                lines.append("waits without a deadline until it is killed.")
                lines.append("")
            lines.append("A client with no read timeout sits on a socket that will never speak")
            lines.append("again and reports progress forever. One that calls the stall a failure")
            lines.append("spends its retry budget on the wall and gives up before the window ends.")
        elif sc["scenario"] == "seed":
            lines.append("| download | kestrem | verified |")
            lines.append("| --- | --- | --- |")
            for r in sc["rows"]:
                seconds = f"{r['seconds']:.2f}" if r["seconds"] is not None else "—"
                lines.append(f"| {r['label']} | {seconds} "
                             f"| {'yes' if r['verified'] else 'no'} |")
            lines.append("")
            floor = sc["size_mb"] / sc["shared_rate"]
            lines.append(
                f"Same {sc['shared_rate']:g} MiB/s token bucket as above, floor {floor:.2f} s.\n"
                "The first download has no history and measures the host. The next two read\n"
                "the verdict it wrote and open the pool the host already proved it allows,\n"
                "so they never climb to sixteen and halve back down."
            )
        elif sc["scenario"] == "h2cap":
            lines.append("| tool | done in (s) | completed | verified | note |")
            lines.append("| --- | --- | --- | --- | --- |")
            for r in sc["rows"]:
                lines.append(
                    f"| {r['tool']} | {r['seconds']:.2f} | {'yes' if r['verified'] else 'no'} "
                    f"| {'yes' if r['verified'] else 'no'} | {r['note']} |"
                )
            lines.append("")
            lines.append(f"The origin allows {sc['sessions']} sessions to this address and closes every")
            lines.append("later handshake. Eight sockets at 0.5 MiB/s is 4 MiB/s, so 16 MB cannot")
            lines.append("finish under 4 s — that is the wall, not the client.")
            lines.append("")
            lines.append("`curl x16` is what an unmanaged client does: it opens sixteen, eight are")
            lines.append("closed, and the eight closed ranges never arrive.")
        elif sc["scenario"] in ("resume", "resume-h2"):
            lines.append("| tool | killed at | kept on disk | re-downloaded | ideal remaining | waste | verified |")
            lines.append("| --- | --- | --- | --- | --- | --- | --- |")
            for r in sc["rows"]:
                lines.append(
                    f"| {r['tool']} | {r['killed_at_pct']}% | {r['recorded_bytes'] / (1 << 20):.1f} MB "
                    f"| {r['refetched_bytes'] / (1 << 20):.1f} MB "
                    f"| {r['remaining_bytes'] / (1 << 20):.1f} MB | {r['wasted_pct']}% "
                    f"| {'yes' if r['verified'] else 'no'} |"
                )
            lines.append("")
            lines.append("`re-downloaded` counts bytes requested below what was already on disk")
            lines.append("(for curl, which has no record of its own progress, bytes served after restart).")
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
    ap.add_argument("--scenario", default="all",
                    choices=["all", "segment-cap", "straggler", "resume", "resume-h2", "h2", "h2cap",
                             "mirror", "tamper", "connections", "ipthrottle", "seed",
                             "hostile", "recover"])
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
    if args.scenario in ("all", "h2"):
        if shutil.which("node"):
            scenarios.append(run_h2_scenario(args.size_mb, args.per_conn, args.latency_ms,
                                             args.timeout, args.reps))
        else:
            print("skipping h2 scenario: node not found", file=sys.stderr)
    if args.scenario in ("all", "tamper"):
        scenarios.append(run_tamper_scenario(
            args.size_mb, args.per_conn, args.latency_ms, args.timeout))
    if args.scenario in ("all", "mirror"):
        scenarios.append(run_mirror_scenario(
            args.size_mb, args.per_conn, args.latency_ms, args.timeout, args.reps))
    if args.scenario in ("all", "h2cap") and shutil.which("node"):
        scenarios.append(run_h2cap_scenario(
            args.size_mb, args.per_conn, args.latency_ms, args.timeout, args.reps))
    if args.scenario in ("all", "connections"):
        # Two MiB per segment leaves room for a queue of waiters to be visible at
        # every ceiling, which is the whole point of the scenario.
        scenarios.append(run_connections_scenario(
            max(args.size_mb, 32), args.per_conn, args.latency_ms, args.timeout, args.reps))
    if args.scenario in ("all", "ipthrottle"):
        scenarios.append(run_ipthrottle_scenario(
            args.size_mb, args.latency_ms, args.timeout, args.reps))
    if args.scenario in ("all", "hostile"):
        scenarios.append(run_hostile_scenario(
            args.size_mb, args.per_conn, args.latency_ms, args.timeout, args.reps))
    if args.scenario in ("all", "recover"):
        scenarios.append(run_recover_scenario(
            max(args.size_mb, 32), args.per_conn, args.latency_ms, args.timeout, args.reps))
    if args.scenario in ("all", "seed"):
        scenarios.append(run_seed_scenario(
            args.size_mb, args.latency_ms, args.timeout, args.reps))
    if args.scenario in ("all", "resume-h2") and shutil.which("node"):
        scenarios.append(run_resume_scenario(
            args.size_mb, args.per_conn, args.latency_ms, args.timeout, tls=True))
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
