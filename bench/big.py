#!/usr/bin/env python3
"""Big files on a fast link: time until the file is ready, CPU per GB.

    python3 bench/big.py --file big.bin --bin target/release/kestrem [--bin other] [--aria2]
    python3 bench/big.py --file big.bin --bin ... --rate 40 --spread 0.45

Runs one client at a time against bench/fast_origin.py and compares the result
with the source byte for byte. "ready" is when the client called the file finished,
"exit" is when it had also worked out the checksum and quit.
"""
import argparse
import filecmp
import json
import os
import resource
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent


def cpu():
    r = resource.getrusage(resource.RUSAGE_CHILDREN)
    return r.ru_utime + r.ru_stime


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--file", required=True, type=Path)
    ap.add_argument("--bin", action="append", default=[], help="kestrem binary; repeat to compare two")
    ap.add_argument("--aria2", action="store_true")
    ap.add_argument("--rate", type=float, default=0)
    ap.add_argument("--spread", type=float, default=0)
    ap.add_argument("--segments", type=int, default=16)
    ap.add_argument("--reps", type=int, default=1)
    args = ap.parse_args()
    size = args.file.stat().st_size
    print(f"{size / 2**30:.2f} GiB, {args.segments} connections, "
          f"{f'{args.rate:g} MiB/s each, slowest {args.spread:.0%} below' if args.rate else 'no rate limit'}")
    print(f"{'client':<28}{'ready s':>12}{'exit s':>9}{'MiB/s':>8}{'cpu s':>8}  same file")
    clients = [("kestrem", b) for b in args.bin] + ([("aria2c", "aria2c")] if args.aria2 else [])
    port = 8811
    for _ in range(args.reps):
        for kind, exe in clients:
            port += 1
            origin = subprocess.Popen(
                [sys.executable, str(HERE / "fast_origin.py"), "--file", str(args.file), "--port", str(port),
                 "--rate", str(args.rate), "--spread", str(args.spread)], stdout=subprocess.PIPE, text=True)
            url = origin.stdout.readline().split()[0]
            tmp = Path(tempfile.mkdtemp(prefix="kdm-big-", dir=args.file.parent))
            before, t0, last = cpu(), time.perf_counter(), None
            try:
                if kind == "kestrem":
                    env = dict(os.environ, KESTREMDM_DB=str(tmp / "k.sqlite"))
                    p = subprocess.Popen([exe, "--json", url, str(args.segments), str(tmp)],
                                         stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=env)
                    for line in p.stdout:
                        if last is None and line.startswith("{") and json.loads(line).get("status") == "completed":
                            last = time.perf_counter() - t0
                    p.wait()
                else:
                    n = str(min(args.segments, 16))
                    p = subprocess.run([exe, "-q", "-x", n, "-s", n, "-k", "1M", "--file-allocation=none", "-d", str(tmp), url])
                done = time.perf_counter() - t0
                used = cpu() - before
                same = filecmp.cmp(args.file, tmp / "big.bin", shallow=False) if p.returncode == 0 else f"exit {p.returncode}"
                print(f"{Path(exe).name:<28}{last or done:>12.2f}{done:>9.2f}{size / 2**20 / (last or done):>8.0f}{used:>8.2f}  {same}", flush=True)
            finally:
                origin.terminate()
                origin.wait()
                shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
