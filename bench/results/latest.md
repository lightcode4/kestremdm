# KestremDM benchmark

Generated 2026-12-11 10:08 UTC on Darwin arm64

Local origin, throttled per connection, SHA-256 verified. Numbers are comparable between runs because the server never changes.

## Per-connection cap: who keeps more streams usefully busy

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 1.92 | 8.34 | 0.19 | yes | 16 segments, work-stealing |
| aria2 | 1.93 | 8.29 | 0.10 | yes | 16 connections, fixed segments |
| curl | 31.82 | 0.50 | 0.06 | yes | single connection |
| curl x16 | 1.95 | 8.21 | 0.44 | yes | 16 unmanaged connections |

## One path in four is congested (work-stealing)

32 MB file · 0.5 MiB/s per connection · 30 ms TTFB · every 4th connection throttled to 1/8 · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 8.22 | 3.89 | 0.43 | yes | 16 segments, work-stealing |
| aria2 | 14.17 | 2.26 | 0.16 | yes | 16 connections, fixed segments |
| curl x16 | 30.11 | 1.06 | 0.47 | yes | 16 unmanaged connections |

## HTTP/2: one connection carries every stream unless the client notices

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 2.20 | 7.28 | 0.54 | yes | one socket per stream, ~17 connections per run |
| curl | 33.38 | 0.48 | 0.89 | yes | 1 connection, 1 stream |
| curl x16 (h2) | 2.25 | 7.12 | 0.95 | yes | 16 connections, 1 stream each (ceiling) |

## Corrupt one byte, then resume

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 1

| tool | kept from the first run | re-fetched | resulting file | note |
| --- | --- | --- | --- | --- |
| kestrem | 6.0 MB | 12.4 MB | verified | re-fetched the segment that disagreed |
| aria2 | discarded | 18.0 MB | verified | resumed from offsets, exit 0 |

`re-fetched` is what the origin served after the restart. aria2 only finds out
at the end, from the reference hash, and starts over when it fails — two
thirds of the file again. kestrem compares each segment to the digest it
recorded while writing, so it keeps the 6 MB that still match and fetches
the rest.

## A dead primary URL with one working mirror

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 1.92 | 8.31 | 0.22 | yes | primary dead, mirror used |
| aria2 | 1.93 | 8.30 | 0.10 | yes | both URIs listed |

## HTTP/2 behind a per-IP ceiling of 8 sessions

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | done in (s) | completed | verified | note |
| --- | --- | --- | --- | --- |
| kestrem | 4.26 | yes | yes | adaptive connections |
| curl x8 (h2) | 4.26 | yes | yes | 8 connections, 1 stream each (ceiling) |
| curl x16 (h2) | 2.16 | no | no | control group incomplete |

The origin allows 8 sessions to this address and closes every
later handshake. Eight sockets at 0.5 MiB/s is 4 MiB/s, so 16 MB cannot
finish under 4 s — that is the wall, not the client.

`curl x16` is what an unmanaged client does: it opens sixteen, eight are
closed, and the eight closed ranges never arrive.

## Four downloads against a per-IP connection ceiling

32 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| ceiling | tool | all four done in (s) | completed | refused | verified |
| --- | --- | --- | --- | --- | --- |
| none | kestrem | 4.08 | 4/4 | 0 | yes |
| none | aria2 | 4.00 | 4/4 | 0 | yes |
| 32 | kestrem | 8.06 | 4/4 | 56 | yes |
| 32 | aria2 | 63.93 | 4/4 | 56 | yes |
| 16 | kestrem | 16.10 | 4/4 | 84 | yes |
| 16 | aria2 | 63.92 | 3/4 | 84 | no |
| 8 | kestrem | 32.25 | 4/4 | 60 | yes |
| 8 | aria2 | 63.93 | 1/4 | 60 | no |

`refused` counts connections the origin reset because the ceiling was
already reached. A fixed sixteen is right on one row of this table and
wrong on the others; a fixed sixty-four is right on a different row.

## One address, one token bucket: when more connections are slower

16 MB file · 8 MiB/s per connection · 30 ms TTFB · median of 3

| connections | kestrem | plain curl x n | floor |
| --- | --- | --- | --- |
| 1 | 2.15 | 2.07 | 2.00 |
| 4 | 3.27 | 3.20 | 2.00 |
| 8 | 4.67 | 4.63 | 2.00 |
| 16 | 5.10 | 7.19 | 2.00 |

The address gets 8 MiB/s in total, less 0.2 of it for every connection past the first.
`floor` is the file divided by the whole bucket: 16 MB can never
arrive faster than that, however many sockets are open.

Plain curl does exactly what it is told and pays the handicap. 
kestrem measures the rate at sixteen, halves the pool, keeps the smaller
pool when the rate holds, and reports the change — so the number stops
falling off a cliff as connections are added.

## Kill at 25% over HTTP/2, restart, count re-fetched bytes

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 1

| tool | killed at | kept on disk | re-downloaded | ideal remaining | waste | verified |
| --- | --- | --- | --- | --- | --- | --- |
| kestrem (h2) | 13.8% | 2.2 MB | 0.0 MB | 13.8 MB | 0.0% | yes |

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
