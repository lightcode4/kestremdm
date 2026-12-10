# KestremDM benchmark

Generated 2026-12-10 09:32 UTC on Darwin arm64

Local origin, throttled per connection, SHA-256 verified. Numbers are comparable between runs because the server never changes.

## Per-connection cap: who keeps more streams usefully busy

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 1

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 3.54 | 4.52 | 0.15 | yes | 16 segments, work-stealing |
| aria2 | 3.69 | 4.34 | 0.12 | yes | 16 connections, fixed segments |
| curl | 31.82 | 0.50 | 0.06 | yes | single connection |
| curl x16 | 1.97 | 8.14 | 0.46 | yes | 16 unmanaged connections (server ceiling) |

## One path in four is congested (work-stealing)

32 MB file · 0.5 MiB/s per connection · 30 ms TTFB · every 4th connection throttled to 1/8 · median of 1

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 8.54 | 3.75 | 0.26 | yes | 16 segments, work-stealing |
| aria2 | 14.17 | 2.26 | 0.14 | yes | 16 connections, fixed segments |
| curl x16 | 30.10 | 1.06 | 0.49 | yes | 16 unmanaged connections (server ceiling) |

## Kill at 25%, restart, count re-fetched bytes

16 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 1

| tool | killed at | re-fetched | ideal remaining | wasted | verified |
| --- | --- | --- | --- | --- | --- |
| kestrem | 28.9% | 17.2 MB | 11.4 MB | 36.7% | yes |
| curl | 25.0% | 16.1 MB | 12.0 MB | 25.8% | no |

Reproduce with `python3 bench/run.py`. See `bench/README.md` for what each
scenario proves and what it deliberately does not measure.
