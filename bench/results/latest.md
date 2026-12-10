# KestremDM benchmark

Generated 2026-12-10 08:40 UTC on Darwin arm64

Local origin, throttled per connection, SHA-256 verified. Numbers are comparable between runs because the server never changes.

## Per-connection cap: who keeps more streams usefully busy

8 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 1

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 4.54 | 1.76 | 0.13 | yes | 16 segments, work-stealing |
| aria2 | 3.68 | 2.18 | 0.10 | yes | 16 connections, fixed segments |
| curl | 15.82 | 0.51 | 0.05 | yes | single connection |
| curl x16 | 0.96 | 8.34 | 0.41 | yes | 16 unmanaged connections (server ceiling) |

## One path in four is congested (work-stealing)

8 MB file · 0.5 MiB/s per connection · 30 ms TTFB · every 4th connection throttled to 1/8 · median of 1

| tool | time (s) | MiB/s | CPU (s) | verified | setup |
| --- | --- | --- | --- | --- | --- |
| kestrem | 8.54 | 0.94 | 0.12 | yes | 16 segments, work-stealing |
| aria2 | 14.18 | 0.56 | 0.10 | yes | 16 connections, fixed segments |
| curl | 126.08 | 0.06 | 0.05 | yes | single connection |
| curl x16 | 6.14 | 1.30 | 0.43 | yes | 16 unmanaged connections (server ceiling) |

## Kill at 25%, restart, count re-fetched bytes

8 MB file · 0.5 MiB/s per connection · 30 ms TTFB · median of 1

| tool | killed at | re-fetched | ideal remaining | wasted | verified |
| --- | --- | --- | --- | --- | --- |
| kestrem | 32.8% | 9.9 MB | 5.4 MB | 56.2% | yes |
| curl | 25.0% | 8.1 MB | 6.0 MB | 26.6% | no |

Reproduce with `python3 bench/run.py`. See `bench/README.md` for what each
scenario proves and what it deliberately does not measure.
