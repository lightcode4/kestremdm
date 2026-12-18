# KestremDM benchmark

Generated 2026-12-18 22:24 UTC on Darwin arm64

Local origin, throttled per connection, SHA-256 verified. Numbers are comparable between runs because the server never changes.

## Per-connection cap: who keeps more streams usefully busy

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 1.93 | 8.29 | 0.19 | yes | 16 segments, work-stealing |
| aria2 | 1.93 | 8.28 | 0.10 | yes | 16 connections, fixed segments |
| curl | 31.83 | 0.50 | 0.06 | yes | single connection |
| curl x16 | 1.97 | 8.13 | 0.46 | yes | 16 unmanaged connections |

## One path in four is congested (work-stealing)

32 MB file · 0.5 MiB/s per connection · 30 ms TTFB · every 4th connection throttled to 1/8 · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 6.24 | 5.13 | 0.38 | yes | 16 segments, work-stealing |
| aria2 | 14.16 | 2.26 | 0.16 | yes | 16 connections, fixed segments |
| curl x16 | 30.10 | 1.06 | 0.48 | yes | 16 unmanaged connections |

## HTTP/2: one connection carries every stream unless the client notices

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 2.24 | 7.13 | 0.53 | yes | one socket per stream, ~17 connections per run |
| curl | 34.66 | 0.46 | 0.90 | yes | 1 connection, 1 stream |
| curl x16 (h2) | 2.33 | 6.87 | 1.02 | yes | 16 connections, 1 stream each (ceiling) |

## Corrupt one byte, then resume

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 1

| tool | kept from the first run | re-fetched | resulting file | note |
| --- | --- | --- | --- | --- |
| kestrem | 6.0 MB | 12.4 MB | verified | re-fetched the segment that disagreed |
| aria2 | discarded | 18.1 MB | verified | resumed from offsets, exit 0 |

`re-fetched` is what the origin served after the restart. aria2 only finds out
at the end, from the reference hash, and starts over when it fails — two
thirds of the file again. kestrem compares each segment to the digest it
recorded while writing, so it keeps the 6 MB that still match and fetches
the rest.

## A dead primary URL with one working mirror

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 1.93 | 8.27 | 0.19 | yes | primary dead, mirror used |
| aria2 | 1.95 | 8.22 | 0.10 | yes | both URIs listed |

## HTTP/2 behind a per-IP ceiling of 8 sessions

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | done in (s) | completed | verified | note |
| --- | --- | --- | --- | --- |
| kestrem | 5.36 | yes | yes | adaptive connections |
| curl x8 (h2) | 4.42 | yes | yes | 8 connections, 1 stream each (ceiling) |
| curl x16 (h2) | 2.23 | no | no | control group incomplete |

The origin allows 8 sessions to this address and closes every
later handshake. Eight sockets at 0.5 MiB/s is 4 MiB/s, so 16 MB cannot
finish under 4 s — that is the wall, not the client.

`curl x16` is what an unmanaged client does: it opens sixteen, eight are
closed, and the eight closed ranges never arrive.

## Four downloads against a per-IP connection ceiling

32 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| ceiling | tool | all four done in (s) | completed | refused | verified |
| --- | --- | --- | --- | --- | --- |
| none | kestrem | 4.06 | 4/4 | 0 | yes |
| none | aria2 | 4.05 | 4/4 | 0 | yes |
| 32 | kestrem | 8.06 | 4/4 | 56 | yes |
| 32 | aria2 | 63.94 | 4/4 | 56 | yes |
| 16 | kestrem | 16.09 | 4/4 | 85 | yes |
| 16 | aria2 | 63.93 | 3/4 | 85 | no |
| 8 | kestrem | 32.25 | 4/4 | 106 | yes |
| 8 | aria2 | 64.02 | 4/4 | 106 | yes |

`refused` counts connections the origin reset because the ceiling was
already reached. A fixed sixteen is right on one row of this table and
wrong on the others; a fixed sixty-four is right on a different row.

## One address, one token bucket: when more connections are slower

16 MB file · 8 MiB/s per connection · 30 ms TTFB · median of 3

| connections | kestrem | plain curl x n | floor |
| --- | --- | --- | --- |
| 1 | 2.15 | 2.07 | 2.00 |
| 4 | 3.28 | 3.23 | 2.00 |
| 8 | 4.68 | 4.64 | 2.00 |
| 16 | 4.94 | 7.21 | 2.00 |

The address gets 8 MiB/s in total, less 0.2 of it for every connection past the first.
`floor` is the file divided by the whole bucket: 16 MB can never
arrive faster than that, however many sockets are open.

Plain curl does exactly what it is told and pays the handicap. 
kestrem measures the rate at sixteen, halves the pool, keeps the smaller
pool when the rate holds, and reports the change — so the number stops
falling off a cliff as connections are added.

## The host serves, then goes silent: who comes back

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | done in (s) | verified | what it did |
| --- | --- | --- | --- |
| kestrem | 13.97 | yes | 16 segments, work-stealing; 1 silence event, pool shrank |
| aria2c -x16 -s16 | 12.68 | yes | 16 connections, fixed segments |
| curl x16 | 12.61 | yes | 16 unmanaged connections |

The origin serves 12 MB at the per-connection cap,
then answers nothing at all for 12 s and resumes. No reset,
no error status, no bytes — the shape measured on proof.ovh.net.


Now the same origin, but the silence never lifts:

| tool | gave up after (s) | gave up at all | left behind |
| --- | --- | --- | --- |
| kestrem | 379.1 | yes | file and segment offsets kept, resumes |
| aria2c -x16 -s16 | 300.9 | yes | partial file deleted on failure |
| curl x16 | 420.2 | yes | partial bytes kept, no offsets |

The origin sent its cutoff threshold and then nothing at all.
What survives decides whether the outage cost a retry or a
download: kestrem reports the host and keeps the offsets, aria2
ends at its socket timeout with the partial file gone, and curl
waits without a deadline until it is killed.

A client with no read timeout sits on a socket that will never speak
again and reports progress forever. One that calls the stall a failure
spends its retry budget on the wall and gives up before the window ends.

## A host that metered us last time is not a stranger the second time

16 MB file · 8 MiB/s per connection · 30 ms TTFB · one shared 8 MiB/s bucket · median of 3

| download | kestrem | verified |
| --- | --- | --- |
| first download, host unknown | 4.95 | yes |
| second download, profile on disk | 2.78 | yes |
| third download, profile on disk | 2.80 | yes |

Same 8 MiB/s token bucket as above, floor 2.00 s.
The first download has no history and measures the host. The next two read
the verdict it wrote and open the pool the host already proved it allows,
so they never climb to sixteen and halve back down.

## Kill at 25% over HTTP/2, restart, count re-fetched bytes

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 1

| tool | killed at | kept on disk | re-downloaded | ideal remaining | waste | verified |
| --- | --- | --- | --- | --- | --- | --- |
| kestrem (h2) | 28.3% | 4.5 MB | 0.0 MB | 11.5 MB | 0.0% | yes |

`re-downloaded` counts bytes requested below what was already on disk
(for curl, which has no record of its own progress, bytes served after restart).

## Kill at 25%, restart, count re-fetched bytes

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 1

| tool | killed at | kept on disk | re-downloaded | ideal remaining | waste | verified |
| --- | --- | --- | --- | --- | --- | --- |
| kestrem | 25.0% | 4.0 MB | 0.0 MB | 12.0 MB | 0.0% | yes |
| curl | 25.0% | 4.0 MB | 16.1 MB | 12.0 MB | 25.8% | no |

`re-downloaded` counts bytes requested below what was already on disk
(for curl, which has no record of its own progress, bytes served after restart).

Reproduce with `python3 bench/run.py`. See `bench/README.md` for what each
scenario proves and what it deliberately does not measure.

