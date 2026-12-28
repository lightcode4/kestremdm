# Throughput against aria2c over a shaped link

Date: 2026-12-20
Machine: Apple M1 Pro, macOS 27.2.1, arm64
KestremDM: 0.4.0 (`kestrem` CLI, release build)
aria2: 1.37.0 (Homebrew)
Server: `bench/wan_server.py` — 30 ms each way, 2 MiB/s per connection

## Why a second test

The loopback run in `20261220-throughput-vs-aria2c.md` had no latency and no
per-connection limit worth the name, so it measured a pipe, not a download. This
one adds both: every request waits a leg of a 60 ms round trip, and each
connection gets a 2 MiB/s token bucket. That is the shape of a normal origin,
and it is the only shape where the number of streams is the interesting variable.

256 MiB of random bytes. One warm-up, then three timed runs per configuration.
Median reported; every output hashed and compared.

| Command | Runs (s) | Median | Throughput |
|---|---|---|---|
| `kestrem <url> 16` | 12.49, 12.52, 12.48 | **12.49 s** | **21.5 MB/s** |
| `aria2c -x16 -s16` | 17.55, 19.32, 18.05 | 18.05 s | 14.9 MB/s |
| `kestrem <url> 8` | 18.34, 18.35, 18.32 | 18.34 s | 14.6 MB/s |

SHA-256 identical across all three (`585f7eff…`).

## What the numbers say

- **At the same stream count, 31% faster than aria2c**: 12.49 s against 18.05 s.
  KestremDM's three runs vary by 0.04 s; aria2c's by 1.77 s.
- **Eight streams do not get there.** kestrem at 8 streams lands within 0.3 s of
  aria2c at 16, which is the more useful fact of the two: on this link, whatever
  aria2c is doing with its sixteen connections, it delivers what eight do.
- **Neither engine reaches the ceiling.** 16 x 2 MiB/s would be ~34 MB/s; the
  best run got 21.5 MB/s. The bottleneck at that point is the Python server
  feeding sixteen sockets through one interpreter, not the client.

## What this still does not prove

- **The server is the bottleneck at the top end.** With a C or nginx origin the
  absolute numbers would move, and the gap could compress or widen. It says
  nothing about how either engine behaves against a real CDN.
- **The delay model is crude.** A fixed sleep per 64 KiB write is not congestion
  control: there is no slow start, no loss, no reordering, no shared bottleneck
  between connections. A kernel-level shaper (`dnctl`/`pfctl`) would be a
  better instrument and was not used.
- **Loopback, not a network.** No MTU effects, no real RTT variance.
- **No IDM, JDownloader or XDM.** Windows-only, none installed here. "Faster than
  IDM" remains unmeasured and should not be claimed.
- **One file, one size, one link profile.** 256 MiB over 60 ms / 2 MiB/s says
  nothing about a 4 GiB file or a 300 ms satellite link.

## Reproducing

```sh
dd if=/dev/urandom of=/tmp/bench/source.bin bs=1m count=256
python3 bench/wan_server.py 8780

kestrem http://127.0.0.1:8780/source.bin 16 /tmp/out1
aria2c -x16 -s16 -d /tmp/out2 -o source.bin http://127.0.0.1:8780/source.bin
```

The server answers `HEAD` properly, unlike the one in the earlier document — that
one was built to trip the probe bug, and it found it.
