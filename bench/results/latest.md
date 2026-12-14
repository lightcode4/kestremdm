# KestremDM benchmark

Generated 2026-12-10 11:44 UTC on Darwin arm64

Local origin, throttled per connection, SHA-256 verified. Numbers are comparable between runs because the server never changes.

## Per-connection cap: who keeps more streams usefully busy

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 1.93 | 8.29 | 0.14 | yes | 16 segments, work-stealing |
| aria2 | 1.93 | 8.31 | 0.10 | yes | 16 connections, fixed segments |
| curl | 31.83 | 0.50 | 0.07 | yes | single connection |
| curl x16 | 1.95 | 8.22 | 0.45 | yes | 16 unmanaged connections (server ceiling) |

## One path in four is congested (work-stealing)

32 MB file · 0.5 MiB/s per connection · 30 ms TTFB · every 4th connection throttled to 1/8 · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 6.24 | 5.12 | 0.25 | yes | 16 segments, work-stealing |
| aria2 | 14.16 | 2.26 | 0.13 | yes | 16 connections, fixed segments |
| curl x16 | 30.10 | 1.06 | 0.45 | yes | 16 unmanaged connections (server ceiling) |

## HTTP/2: one connection carries every stream unless the client notices

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 2.21 | 7.25 | 0.45 | yes | one socket per stream, ~17 connections per run |
| curl | 33.41 | 0.48 | 0.85 | yes | 1 connection, 1 stream |
| curl x16 (h2) | 2.25 | 7.13 | 0.90 | yes | 16 connections, 1 stream each (ceiling) |

## A dead primary URL with one working mirror

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 3

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 1.93 | 8.28 | 0.15 | yes | primary dead, mirror used |
| aria2 | 1.93 | 8.28 | 0.10 | yes | both URIs listed |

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
