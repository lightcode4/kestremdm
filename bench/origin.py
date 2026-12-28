#!/usr/bin/env python3
"""A throttled HTTP origin that makes download-manager behaviour measurable.

Public speed tests are useless for comparing download managers: you cannot hold
the server constant, so every run scores a different network. This origin does
the opposite — it is deliberately slow in a way you control.

  * every connection is capped at --per-conn-rate, like a CDN edge that hands
    each TCP stream a slice of its uplink
  * --straggler makes every 4th connection 8x slower, which is what a real
    route looks like when one path is congested; a fixed-N downloader waits for
    that segment, a work-stealing one does not
  * every response carries byte ranges, an ETag and a stable SHA-256, so a
    resumed transfer can be verified instead of assumed

Only the standard library is used, so it runs anywhere Python 3.9+ exists.

    python3 bench/origin.py --port 8801 --size-mb 64 --per-conn-rate 1
"""

import argparse
import hashlib
import json
import random
import socket
import struct
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BLOCK_BYTES = 1 << 20  # 1 MiB repeating pattern: exact size, tiny memory
CHUNK = 128 << 10


def make_block(seed: int = 20261210) -> bytes:
    rng = random.Random(seed)
    return rng.randbytes(BLOCK_BYTES)


class Origin:
    def __init__(self, size_bytes: int, per_conn_rate: int, latency_ms: int, straggler: bool,
                 shared_rate: int = 0, penalty: float = 0.0, cutoff_bytes: int = 0,
                 cutoff_secs: float = 0.0, cutoff_forever: bool = False):
        self.size_bytes = size_bytes
        self.per_conn_rate = per_conn_rate
        self.latency_ms = latency_ms
        self.straggler = straggler
        # A per-IP rate limiter, which is a different animal from a per-connection
        # cap. Real edges exist that allow sixteen connections and then hand the
        # address as a whole less than they handed one connection: measured on
        # proof.ovh.net, one stream moved 3.7 MB/s, sixteen moved 0.75 MB/s, and a
        # later single stream was refused outright. The aggregate is
        # shared_rate / (1 + penalty * (n - 1)) and every connection splits it.
        self.shared_rate = shared_rate
        self.penalty = penalty
        # A host that serves at full speed and then stops answering altogether.
        # Measured on proof.ovh.net: sixteen sockets moved 12.2 MiB/s for eight
        # seconds, then the address was ignored — no reset, no 5xx, no bytes —
        # and the transfer died at 18.75%. This is the shape that hangs a client
        # with no read timeout, so it is worth having on the bench.
        self.cutoff_bytes = cutoff_bytes
        self.cutoff_secs = cutoff_secs
        self.cutoff_forever = cutoff_forever
        self.silent_until = None
        self.straggler_slots = 4
        self.block = make_block()
        # Materialise the payload once. Slicing a prebuilt buffer keeps the
        # server's own CPU cost negligible, so what the benchmark measures is
        # the downloader, not Python.
        reps = size_bytes // BLOCK_BYTES + 1
        self.content = (self.block * reps)[:size_bytes]
        self.view = memoryview(self.content)
        self.lock = threading.Lock()
        self.bytes_served = 0
        self.recent_ranges = []
        self.connections = 0
        self.range_requests = 0
        # Connections open right now, and how many we turned away for exceeding
        # the per-IP ceiling. A CDN edge does the same thing: past its limit it
        # stops being polite and drops the handshake.
        self.live = 0
        self.rejected = 0
        self.max_conns = 0

    def admit(self) -> bool:
        """Take a slot, or refuse because the ceiling is already reached."""
        with self.lock:
            if self.max_conns and self.live >= self.max_conns:
                self.rejected += 1
                return False
            self.live += 1
            return True

    def release(self) -> None:
        with self.lock:
            self.live -= 1

    def next_connection(self) -> int:
        with self.lock:
            idx = self.connections
            self.connections += 1
            return idx

    def rate_for(self, index: int) -> int:
        """Slow only for the first few requests, like a congested route.

        Those are the connections a client opened before it could know better.
        Opening a new one escapes the penalty, which is exactly the situation
        work-stealing is supposed to exploit; a fixed-N downloader never leaves
        the bad path and its last chunk crawls.
        """
        if self.straggler and index < self.straggler_slots:
            return max(1, self.per_conn_rate // 8)
        return self.per_conn_rate

    def gate(self) -> bool:
        """Stall here if the address is in its silent window.

        Returns True when the connection was held off, so callers can tell a
        stall from an ordinary byte.
        """
        if not self.cutoff_bytes:
            return False
        with self.lock:
            now = time.time()
            if self.bytes_served < self.cutoff_bytes:
                return False
            if self.silent_until is None:
                self.silent_until = float("inf") if self.cutoff_forever else now + self.cutoff_secs
            until = self.silent_until
        remaining = until - time.time()
        if remaining <= 0:
            return False
        time.sleep(min(0.25, remaining))
        return True

    def slice_at(self, offset: int, length: int) -> memoryview:
        return self.view[offset:offset + length]

    def digest(self) -> str:
        return hashlib.sha256(self.content).hexdigest()


def make_handler(origin: Origin):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):  # silence per-request stderr noise
            pass

        def _parse_range(self):
            raw = self.headers.get("Range")
            if not raw or not raw.startswith("bytes="):
                return None
            spec = raw[len("bytes="):].split(",")[0].strip()
            if "-" not in spec:
                return None
            first, last = spec.split("-", 1)
            if first == "":  # suffix range: last N bytes
                n = int(last or 0)
                if n <= 0:
                    return None
                return max(0, origin.size_bytes - n), origin.size_bytes - 1
            start = int(first)
            end = int(last) if last else origin.size_bytes - 1
            return start, min(end, origin.size_bytes - 1)

        def _headers(self, status, start, end):
            self.send_response(status)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("ETag", '"kestrem-bench-v1"')
            self.send_header("Cache-Control", "no-store")
            self.send_header("Connection", "keep-alive" if origin.keep_alive else "close")
            length = end - start + 1
            self.send_header("Content-Length", str(length))
            if status == 206:
                self.send_header("Content-Range", f"bytes {start}-{end}/{origin.size_bytes}")
            self.end_headers()
            return length

        def do_HEAD(self):
            idx = origin.next_connection()
            if origin.latency_ms:
                time.sleep(origin.latency_ms / 1000.0)
            self._headers(200, 0, origin.size_bytes - 1)
            self.close_connection = not origin.keep_alive
            _ = idx

        def do_GET(self):
            # Statistics and reset are the harness talking to itself; they must not
            # count against the ceiling they are used to measure.
            if self.path.startswith("/__"):
                return self._serve_get()
            if not origin.admit():
                # Drop it the way a rate-limiting edge does: no response body, and
                # an immediate close so the client sees a reset, not a slow load.
                try:
                    self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER,
                                               struct.pack("ii", 1, 0))
                except OSError:
                    pass
                self.close_connection = True
                return
            try:
                return self._serve_get()
            finally:
                origin.release()

        def _serve_get(self):
            if self.path.startswith("/__reset"):
                with origin.lock:
                    origin.bytes_served = 0
                    # The silence window is part of the server's state: a second
                    # tool measured against a window the first one already spent
                    # would be measuring something else.
                    origin.silent_until = None
                    origin.connections = 0
                    origin.range_requests = 0
                    origin.recent_ranges = []
                self.send_response(204)
                self.send_header("Content-Length", "0")
                self.send_header("Connection", "close")
                self.end_headers()
                self.close_connection = True
                return

            if self.path.startswith("/__stats"):
                with origin.lock:
                    body = json.dumps(
                        {
                            "bytes_served": origin.bytes_served,
                            "live": origin.live,
                            "rejected": origin.rejected,
                            "connections": origin.connections,
                            "range_requests": origin.range_requests,
                            "recent_ranges": origin.recent_ranges[-40:],
                        }
                    ).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(body)
                self.close_connection = True
                return

            # A real server answers paths it does not have with 404. Serving the
            # file body for "/anything.sha256" would also hide client bugs: an
            # uncapped sidecar probe would "succeed" here while timing out in the
            # wild. Serve the one real extra path, refuse the rest.
            if self.path.endswith(".sha256"):
                body = (origin.digest() + "  bench.bin\n").encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/plain")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                self.close_connection = True
                return
            if not self.path.startswith("/bench.bin"):
                self.send_response(404)
                self.send_header("Content-Length", "0")
                self.end_headers()
                self.close_connection = True
                return

            idx = origin.next_connection()
            if origin.latency_ms:
                time.sleep(origin.latency_ms / 1000.0)

            rng = self._parse_range() if origin.ranges_enabled else None
            range_seq = idx
            if rng:
                with origin.lock:
                    # Probes (HEAD, metadata) must not eat the straggler budget:
                    # only requests that actually move a segment count.
                    range_seq = origin.range_requests
                    origin.range_requests += 1
                start, end = rng
                with origin.lock:
                    origin.recent_ranges.append([start, end])
                if start >= origin.size_bytes:
                    self.send_response(416)
                    self.send_header("Content-Range", f"bytes */{origin.size_bytes}")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    self.close_connection = True
                    return
                status = 206
            else:
                start, end = 0, origin.size_bytes - 1
                status = 200

            # Bound how long a thread can sit writing into a socket whose peer is
            # gone. Without this a SIGKILLed client leaves handler threads blocked
            # for minutes, and their "delivered" bytes keep inflating the counter
            # long after the client stopped reading them.
            try:
                self.connection.settimeout(2.0)
            except OSError:
                pass
            length = self._headers(status, start, end)
            rate = origin.rate_for(range_seq)
            sent = 0
            started = time.perf_counter()
            try:
                while sent < length:
                    if origin.gate():
                        continue
                    take = min(CHUNK, length - sent)
                    # sendall on a memoryview: no Python-level copy per chunk,
                    # which is what keeps the origin from becoming the ceiling.
                    self.connection.sendall(origin.slice_at(start + sent, take))
                    sent += take
                    with origin.lock:
                        origin.bytes_served += take
                    if origin.shared_rate:
                        # The whole address shares one bucket, so what this socket
                        # gets depends on how many are open — the feedback loop that
                        # makes more connections slower rather than faster.
                        with origin.lock:
                            n = max(1, origin.live)
                        total = origin.shared_rate / (1.0 + origin.penalty * (n - 1))
                        rate = max(4096.0, total / n)
                    # Token bucket: keep the socket at `rate` bytes/sec.
                    target = sent / rate
                    elapsed = time.perf_counter() - started
                    if target > elapsed:
                        time.sleep(target - elapsed)
            except (BrokenPipeError, ConnectionResetError, TimeoutError):
                pass
            self.close_connection = not origin.keep_alive

    return Handler


def main():
    ap = argparse.ArgumentParser(description="Throttled range-capable benchmark origin")
    ap.add_argument("--port", type=int, default=8801)
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--size-mb", type=float, default=64)
    ap.add_argument("--per-conn-rate", type=float, default=1.0, help="MiB/s allowed per connection")
    ap.add_argument("--latency-ms", type=int, default=30, help="artificial TTFB on every request")
    ap.add_argument("--straggler", action="store_true",
                    help="throttle the first 4 connections to 1/8 speed (a congested route)")
    ap.add_argument("--close", action="store_true",
                    help="close the socket after each range (default: keep-alive, like a real CDN)")
    ap.add_argument("--no-range", action="store_true", help="pretend byte ranges are unsupported")
    ap.add_argument("--shared-rate", type=float, default=0.0,
                    help="MiB/s for the whole address, split across open connections; 0 = per-connection only")
    ap.add_argument("--penalty", type=float, default=0.0,
                    help="how much the aggregate shrinks per extra connection (0.2 = -17%% at 16 open)")
    ap.add_argument("--cutoff-after-mb", type=float, default=0.0,
                    help="go silent once this many MB have been served")
    ap.add_argument("--cutoff-secs", type=float, default=20.0,
                    help="how long the silence lasts before service resumes")
    ap.add_argument("--cutoff-forever", action="store_true",
                    help="never answer again (the hostile-permanent case)")
    ap.add_argument("--max-conns", type=int, default=0,
                    help="concurrent connection ceiling per client, like a CDN's per-IP limit; 0 = unlimited")
    args = ap.parse_args()

    size_bytes = int(args.size_mb * (1 << 20))
    origin = Origin(size_bytes, int(args.per_conn_rate * (1 << 20)), args.latency_ms, args.straggler,
                    shared_rate=int(args.shared_rate * (1 << 20)), penalty=args.penalty,
                    cutoff_bytes=int(args.cutoff_after_mb * (1 << 20)),
                    cutoff_secs=args.cutoff_secs, cutoff_forever=args.cutoff_forever)
    origin.keep_alive = not args.close
    origin.ranges_enabled = not args.no_range
    origin.max_conns = args.max_conns

    httpd = ThreadingHTTPServer((args.host, args.port), make_handler(origin))
    httpd.daemon_threads = True
    # The default listen backlog is 5, and setting `request_queue_size` here would
    # do nothing: socketserver has already called listen(5) from the constructor.
    # A client opening 16 connections at once gets some of them reset, then retries
    # the whole segment and looks slow. Re-listen explicitly to get the real 256.
    httpd.request_queue_size = 256
    httpd.socket.listen(256)

    # One machine-readable line so the harness can scrape size and hash.
    print(
        json.dumps(
            {
                "url": f"http://{args.host}:{args.port}/bench.bin",
                "size_bytes": size_bytes,
                "sha256": origin.digest(),
                "per_conn_rate_bps": origin.per_conn_rate,
                "latency_ms": args.latency_ms,
                "straggler": args.straggler,
                "straggler_slots": origin.straggler_slots if args.straggler else 0,
            }
        ),
        flush=True,
    )
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        httpd.server_close()


if __name__ == "__main__":
    main()
