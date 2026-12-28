#!/usr/bin/env python3
"""An origin that is not the bottleneck, for files too big to hold in memory.

`origin.py` is slow on purpose: it answers "who uses the connections well". It
cannot answer "how fast can the client go", because at 8 MiB/s every client has
time to spare. This one hands a file to the kernel with sendfile, one process per
connection, so what is left to measure is the downloader's own cost per byte.

    python3 bench/fast_origin.py --file /path/to/big.bin --port 8811

`--spread` gives connection number i a steady rate between --rate and
--rate * (1 - spread), in MiB/s: sixteen routes that are all healthy and none
equal, which is what sixteen real connections look like. `--rate 0` is unlimited.
"""
import argparse
import os
import re
import signal
import socket
import time


def serve(conn, path, size, rate):
    conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    fd = os.open(path, os.O_RDONLY)
    buf = b""
    while True:
        while b"\r\n\r\n" not in buf:
            data = conn.recv(65536)
            if not data:
                return
            buf += data
        head, _, buf = buf.partition(b"\r\n\r\n")
        method, target = head.split(b" ")[:2]
        if target != b"/big.bin":
            conn.sendall(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
            continue
        m = re.search(rb"(?im)^range:\s*bytes=(\d+)-(\d*)", head)
        start = int(m[1]) if m else 0
        end = min(int(m[2]) if m and m[2] else size - 1, size - 1)
        status = b"206 Partial Content" if m else b"200 OK"
        out = b"HTTP/1.1 " + status + b"\r\nAccept-Ranges: bytes\r\nContent-Length: %d\r\n" % (end - start + 1)
        if m:
            out += b"Content-Range: bytes %d-%d/%d\r\n" % (start, end, size)
        conn.sendall(out + b"\r\n")
        if method == b"HEAD":
            continue
        pos, began = start, time.perf_counter()
        step = 4 << 20 if not rate else max(16384, int(rate / 50))
        while pos <= end:
            pos += os.sendfile(conn.fileno(), fd, pos, min(step, end - pos + 1))
            if rate:
                ahead = (pos - start) / rate - (time.perf_counter() - began)
                if ahead > 0:
                    time.sleep(ahead)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--file", required=True)
    ap.add_argument("--port", type=int, default=8811)
    ap.add_argument("--rate", type=float, default=0, help="MiB/s per connection, 0 = unlimited")
    ap.add_argument("--spread", type=float, default=0, help="0.45 = the slowest route runs at 55%% of --rate")
    args = ap.parse_args()
    size = os.path.getsize(args.file)
    signal.signal(signal.SIGCHLD, signal.SIG_IGN)
    srv = socket.create_server(("127.0.0.1", args.port), backlog=256)
    print(f"http://127.0.0.1:{args.port}/big.bin {size}", flush=True)
    n = 0
    while True:
        conn, _ = srv.accept()
        # A fixed, shuffled ladder, so every client meets the same routes.
        rate = args.rate * (1 << 20) * (1 - args.spread * ((n * 7) % 16) / 15)
        n += 1
        if os.fork() == 0:
            srv.close()
            try:
                serve(conn, args.file, size, rate)
            except OSError:
                pass
            os._exit(0)
        conn.close()


if __name__ == "__main__":
    main()
