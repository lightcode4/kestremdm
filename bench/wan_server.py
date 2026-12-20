"""A file server that behaves like a WAN, for comparing download engines.

Loopback answers instantly and saturates the link, so every engine looks the
same there and the comparison measures nothing. This adds the two things a real
origin has:

  * latency      - a fixed delay before headers and before each 64 KiB write,
                   so a Round Trip Time exists even on localhost;
  * per-connection throughput - a token bucket, so the number of parallel
                   connections decides the total, which is why segmented
                   downloaders exist.

It answers HEAD properly. Real origins usually do; the engine's bug with origins
that do not is covered separately in segment.rs.
"""
import http.server
import os
import socketserver
import sys
import time

FILE = "/tmp/bench/source.bin"
SIZE = os.path.getsize(FILE)

LATENCY_MS = 30          # one-way, so a request/response round trip is ~60 ms
PER_CONN = 2 * 1024 * 1024   # 2 MiB/s per connection
BURST = 128 * 1024
CHUNK = 64 * 1024


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_HEAD(self):
        time.sleep(LATENCY_MS / 1000)
        self.send_response(200)
        self.send_header("Content-Length", str(SIZE))
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Type", "application/octet-stream")
        self.end_headers()

    def do_GET(self):
        rng = self.headers.get("Range")
        start, end = 0, SIZE - 1
        partial = False
        if rng and rng.startswith("bytes="):
            a, _, b = rng[6:].partition("-")
            start = int(a) if a else 0
            end = int(b) if b else SIZE - 1
            partial = True

        time.sleep(LATENCY_MS / 1000)
        if partial:
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{end}/{SIZE}")
        else:
            self.send_response(200)
        self.send_header("Content-Length", str(end - start + 1))
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Type", "application/octet-stream")
        self.end_headers()

        budget = BURST
        last = time.monotonic()
        with open(FILE, "rb") as f:
            f.seek(start)
            left = end - start + 1
            while left > 0:
                now = time.monotonic()
                budget = min(BURST, budget + (now - last) * PER_CONN)
                last = now
                n = int(min(CHUNK, left, budget))
                if n <= 0:
                    time.sleep(0.002)
                    continue
                chunk = f.read(n)
                if not chunk:
                    break
                try:
                    self.wfile.write(chunk)
                except (BrokenPipeError, ConnectionResetError):
                    return
                # The delay is what makes this a WAN and not a pipe: each write
                # waits a leg of the round trip to be acknowledged.
                time.sleep(LATENCY_MS / 1000)
                budget -= len(chunk)
                left -= len(chunk)


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8780
    print(f"{SIZE/1e6:.0f} MB, {LATENCY_MS} ms each way, {PER_CONN/1e6:.0f} MB/s per connection, port {port}", flush=True)
    Server(("127.0.0.1", port), Handler).serve_forever()
