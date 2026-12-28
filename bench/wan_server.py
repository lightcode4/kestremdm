"""A file server that behaves like a WAN, for comparing download engines.

Loopback answers instantly and saturates the link, so every engine looks the
same there and the comparison measures nothing. This adds the things a real
origin has:

  * latency      - a fixed delay before headers and before each write, so a
                   Round Trip Time exists even on localhost;
  * per-connection throughput - a token bucket, so the number of parallel
                   connections decides the total, which is why segmented
                   downloaders exist;
  * loss         - a fraction of the writes arrive late by a retransmit timeout
                   instead of on time. Loopback cannot drop packets, so loss is
                   modelled where it actually hurts a downloader: a stalled
                   connection that has to wait out an RTO;
  * jitter       - latency is not constant, so a scheduler that assumes the
                   first sample predicts the next one gets punished.

Everything is a flag, because a benchmark whose network is hard-coded can only
ever tell one story:

    python3 bench/wan_server.py 8780 --latency 80 --rate 2 --loss 0.005

Defaults match the earlier shaped runs (30 ms each way, 2 MiB/s per connection,
no loss) so old numbers stay reproducible.

It answers HEAD properly. Real origins usually do; the engine's bug with origins
that do not is covered separately in segment.rs.
"""
import argparse
import http.server
import os
import random
import socketserver
import sys
import time

FILE = "/tmp/bench/source.bin"

CFG = {
    "latency": 30.0,        # ms, one way, so a request/response round trip is ~2x this
    "jitter": 0.0,          # ms, uniform +/- applied to every delay
    "rate": 2.0,            # MiB/s per connection
    "loss": 0.0,            # probability per write that it waits out an RTO
    "rto": 250.0,           # ms, the retransmit timeout a lost write pays
    "chunk": 64 * 1024,
}


def delay(ms):
    """Sleep for a WAN leg, with jitter, never below zero."""
    if CFG["jitter"]:
        ms += random.uniform(-CFG["jitter"], CFG["jitter"])
    time.sleep(max(0.0, ms) / 1000)


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_HEAD(self):
        delay(CFG["latency"])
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

        delay(CFG["latency"])
        if partial:
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{end}/{SIZE}")
        else:
            self.send_response(200)
        self.send_header("Content-Length", str(end - start + 1))
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Type", "application/octet-stream")
        self.end_headers()

        per_conn = CFG["rate"] * 1024 * 1024
        burst = 2 * CFG["chunk"]
        chunk_max = CFG["chunk"]
        budget = burst
        last = time.monotonic()
        with open(FILE, "rb") as f:
            f.seek(start)
            left = end - start + 1
            while left > 0:
                now = time.monotonic()
                budget = min(burst, budget + (now - last) * per_conn)
                last = now
                n = int(min(chunk_max, left, budget))
                if n <= 0:
                    time.sleep(0.002)
                    continue
                chunk = f.read(n)
                if not chunk:
                    break
                # A lost segment does not disappear here - the byte still
                # arrives - but it arrives one retransmit timeout late, which is
                # the cost the downloader actually pays.
                if CFG["loss"] and random.random() < CFG["loss"]:
                    delay(CFG["rto"])
                try:
                    self.wfile.write(chunk)
                except (BrokenPipeError, ConnectionResetError):
                    return
                # The delay is what makes this a WAN and not a pipe: each write
                # waits a leg of the round trip to be acknowledged.
                delay(CFG["latency"])
                budget -= len(chunk)
                left -= len(chunk)


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True
    # Python's default listen backlog is 5, so sixteen simultaneous connects are
    # refused by the harness rather than by the network. A real origin queues
    # them; leaving the default here measured the harness, not the downloader.
    request_queue_size = 128


def main(argv):
    global FILE, SIZE
    ap = argparse.ArgumentParser()
    ap.add_argument("port", nargs="?", type=int, default=8780)
    ap.add_argument("--file", default=FILE)
    ap.add_argument("--latency", type=float, default=CFG["latency"])
    ap.add_argument("--jitter", type=float, default=CFG["jitter"])
    ap.add_argument("--rate", type=float, default=CFG["rate"], help="MiB/s per connection")
    ap.add_argument("--loss", type=float, default=CFG["loss"], help="0..1, per write")
    ap.add_argument("--rto", type=float, default=CFG["rto"])
    ap.add_argument("--chunk", type=int, default=CFG["chunk"])
    ap.add_argument("--backlog", type=int, default=128,
                    help="listen backlog; small values emulate a tiny accept queue")
    a = ap.parse_args(argv)

    Server.request_queue_size = a.backlog
    FILE = a.file
    SIZE = os.path.getsize(FILE)
    CFG.update(latency=a.latency, jitter=a.jitter, rate=a.rate,
               loss=a.loss, rto=a.rto, chunk=a.chunk)

    jit = f" +/-{CFG['jitter']:.0f}" if CFG["jitter"] else ""
    print(f"{SIZE/1e6:.0f} MB, {CFG['latency']:.0f} ms each way{jit}, "
          f"{CFG['rate']:.2f} MiB/s per connection, "
          f"loss {CFG['loss']*100:.2f}% (rto {CFG['rto']:.0f} ms), "
          f"chunk {CFG['chunk']//1024} KiB, port {a.port}", flush=True)
    Server(("127.0.0.1", a.port), Handler).serve_forever()


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
