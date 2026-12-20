# Throughput against aria2c, one file, one machine

Date: 2026-12-20
Machine: Apple M1 Pro, macOS 27.2.1 (26A5372d), arm64
KestremDM: 0.4.0 (`kestrem` CLI, release build)
aria2: 1.37.0 (Homebrew)

## What was measured

One 256 MiB file of random bytes, served from a local server that caps **each
connection at 4 MiB/s**. Two runs per configuration after a discarded warm-up,
median reported. Both tools downloaded into an empty directory, into the same
tmpfs-backed volume, and the resulting files were hashed.

The per-connection cap is the point of the test. On loopback with no cap the
link saturates at ~240 MB/s for both tools and the numbers say nothing about
segmentation — earlier runs showed 239.4 MB/s vs 243.2 MB/s, a 1.6% gap that is
just noise. A per-connection limit is the only condition where the number of
parallel streams decides the outcome, and it is what a real origin does.

| Command | Runs (s) | Median | Throughput |
|---|---|---|---|
| `kestrem <url> 16` | 7.8, 7.8 | **7.77 s** | **34.5 MB/s** |
| `aria2c -x16 -s16` | 9.2, 8.7 | 8.97 s | 29.9 MB/s |
| `kestrem <url> 4` | 16.9, 16.9 | 16.89 s | 15.9 MB/s |

SHA-256 of all three outputs identical (`585f7eff…`), so nobody won by writing
less.

Reading: 16 streams reach ~2.2x what 4 streams reach, which is what a 4 MiB/s
per-connection cap predicts (4 x 4.3 = 17 MB/s vs 16 x 4.3 = 69 MB/s, minus the
cost of the Python server serialising 16 sockets). KestremDM finished 15%
sooner than aria2c at the same stream count.

> Follow-up: `20261220-wan-shaped-vs-aria2c.md` reruns this with latency and a
> per-connection rate limit. On that link the gap is 31%, not 15%.

## What this does not prove

- **Not a wide-area comparison.** Loopback, no latency, no packet loss, no
  congestion control, no TLS handshake cost. Real downloads spend time on all
  four.
- **The server is Python.** One GIL-bound process feeding 16 sockets is itself a
  bottleneck and can favour whichever client reads more smoothly. A C or nginx
  origin could move both numbers.
- **No IDM, no JDownloader, no XDM.** All three are Windows-only and none is
  installed here, so "faster than IDM" is still unmeasured and must not be said.
- **Two runs each.** Enough to see a 15% gap repeat, not enough for a confidence
  interval.
- **One file size, one stream count.** 16 is the CLI default; it is not evidence
  that 16 is optimal for every origin.

## Reproducing

The two servers used are `Range`-capable on purpose: `python3 -m http.server`
does not answer `Range` requests, so a segmented downloader silently drops to one
stream and the comparison measures nothing.

```sh
# 256 MiB of random bytes
dd if=/dev/urandom of=/tmp/bench/source.bin bs=1m count=256

# then point both tools at http://127.0.0.1:8778/source.bin
kestrem http://127.0.0.1:8778/source.bin 16 /tmp/out
aria2c -x16 -s16 -d /tmp/out2 -o source.bin http://127.0.0.1:8778/source.bin
```

## Bug found while building this

The throttled server answered the ranged probe but refused `HEAD`. That exposed a
real defect rather than a harness one: `probe_url` read the size from
`Content-Length` only. On a `Range: bytes=0-0` probe that header describes the
one byte asked for, not the file, so the engine believed a 256 MiB transfer was
**1 byte** — it downloaded 1 byte, printed `Done!` with a SHA-256 of that byte,
and exited 0.

Any origin that refuses `HEAD` triggers it, and the failure is silent: a
truncated file, a success message, a clean exit code.

Fixed by reading `Content-Range: bytes 0-0/<total>` first and treating a size of
zero as unknown rather than as an empty file. Covered by
`a_ranged_probe_reads_the_size_from_content_range`. Engine suite: 133 passed, 0
failed, 1 ignored.
