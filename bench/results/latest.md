# KestremDM benchmark

Generated 2026-12-10 10:35 UTC on Darwin arm64

Local origin, throttled per connection, SHA-256 verified. Numbers are comparable between runs because the server never changes.

## Per-connection cap: who keeps more streams usefully busy

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 1

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 3.54 | 4.52 | 0.15 | yes | 16 segments, work-stealing |
| aria2 | 3.95 | 4.05 | 0.11 | yes | 16 connections, fixed segments |
| curl | 31.82 | 0.50 | 0.06 | yes | single connection |
| curl x16 | 1.96 | 8.17 | 0.44 | yes | 16 unmanaged connections (server ceiling) |

## One path in four is congested (work-stealing)

32 MB file · 0.5 MiB/s per connection · 30 ms TTFB · every 4th connection throttled to 1/8 · median of 1

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 8.54 | 3.74 | 0.28 | yes | 16 segments, work-stealing |
| aria2 | 14.18 | 2.26 | 0.20 | yes | 16 connections, fixed segments |
| curl x16 | 30.11 | 1.06 | 0.48 | yes | 16 unmanaged connections (server ceiling) |

## Kill at 25%, restart, count re-fetched bytes

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 1

| tool | killed at | kept on disk | re-downloaded | ideal remaining | waste | verified |
| --- | --- | --- | --- | --- | --- | --- |
| kestrem | 18.8% | 3.0 MB | 0.0 MB | 13.0 MB | 0.0% | yes |
| curl | 25.0% | 4.0 MB | 16.1 MB | 12.0 MB | 25.8% | no |

`re-downloaded` counts bytes requested below what was already on disk
(for curl, which has no record of its own progress, bytes served after restart).

Reproduce with `python3 bench/run.py`. See `bench/README.md` for what each
scenario proves and what it deliberately does not measure.
