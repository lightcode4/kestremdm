# KestremDM benchmark

Generated 2026-12-10 14:51 UTC on Darwin arm64

Local origin, throttled per connection, SHA-256 verified. Numbers are comparable between runs because the server never changes.

## Per-connection cap: who keeps more streams usefully busy

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 1.91 | 8.36 | 0.17 | yes | 16 segments, work-stealing |
| aria2 | 1.92 | 8.32 | 0.09 | yes | 16 connections, fixed segments |
| curl | 31.82 | 0.50 | 0.06 | yes | single connection |
| curl x16 | 1.95 | 8.18 | 0.44 | yes | 16 unmanaged connections (server ceiling) |

## One path in four is congested (work-stealing)

32 MB file · 0.5 MiB/s per connection · 30 ms TTFB · every 4th connection throttled to 1/8 · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 6.23 | 5.13 | 0.36 | yes | 16 segments, work-stealing |
| aria2 | 14.15 | 2.26 | 0.12 | yes | 16 connections, fixed segments |
| curl x16 | 30.10 | 1.06 | 0.46 | yes | 16 unmanaged connections (server ceiling) |

## HTTP/2: one connection carries every stream unless the client notices

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 2.19 | 7.32 | 0.48 | yes | one socket per stream, ~17 connections per run |
| curl | 33.50 | 0.48 | 0.72 | yes | 1 connection, 1 stream |
| curl x16 (h2) | 2.25 | 7.12 | 0.87 | yes | 16 connections, 1 stream each (ceiling) |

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
| kestrem | 1.92 | 8.35 | 0.19 | yes | primary dead, mirror used |
| aria2 | 1.92 | 8.33 | 0.09 | yes | both URIs listed |

## Four downloads against a per-IP connection ceiling

32 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| ceiling | tool | all four done in (s) | completed | refused | verified |
| --- | --- | --- | --- | --- | --- |
| none | kestrem | 4.08 | 4/4 | 0 | yes |
| none | aria2 | 3.98 | 4/4 | 0 | yes |
| 32 | kestrem | 8.05 | 4/4 | 56 | yes |
| 32 | aria2 | 63.94 | 4/4 | 56 | yes |
| 16 | kestrem | 16.08 | 4/4 | 84 | yes |
| 16 | aria2 | 63.90 | 3/4 | 84 | no |
| 8 | kestrem | 32.24 | 4/4 | 106 | yes |
| 8 | aria2 | 63.93 | 2/4 | 106 | no |

`refused` counts connections the origin reset because the ceiling was
already reached. A fixed sixteen is right on one row of this table and
wrong on the others; a fixed sixty-four is right on a different row.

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
