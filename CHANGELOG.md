# Changelog

Version numbers describe what shipped in the installer, not what is in the
working tree. Every claim below was measured by something in `bench/`; where a
number is missing, it is because nobody measured it.

## 0.4.1 — 2026-12-21

The Windows installer for 0.4.0 was built before the icon rewrite and shipped the
old mark (no 256×256 frame in its icon group, and its 32×32 differed from the
repository on 668 of 671 opaque pixels). This release exists so the Windows
binary carries the same icon as the Mac and the extension.

### Icons

- The `.ico` now carries 32-bit DIB frames at 16/24/32/48/64/128 with a real AND
  mask, and PNG only at 256. Older Windows shell paths and some installer icon
  extractors do not read PNG-compressed small frames.
- `tools/check_icons.py` re-derives every claim from the bytes — ico directory
  and frame headers, each frame decoding with a transparent corner and an opaque
  centre, all PNG sizes and alpha, the mark's 0.708 ratio, the icns header
  length against the file length. `all checks passed` is now a fact, not a mood.
- Sub-4/255 alpha left outside a rounded corner by LANCZOS is clamped to zero:
  invisible on screen, a faint square halo on a white page.

### Engine

- A range probe now reads the size from `Content-Range`. An origin that refuses
  HEAD used to make the engine treat a 1-byte probe response as the whole file —
  a 256 MiB download became a 1-byte file reported as `Done!`, with that byte's
  hash attached.
- A burst of resets before a host has delivered a single byte is the accept
  queue, not a per-address meter, and no longer halves the connection pool. On a
  shaped 80 ms origin with a small backlog: 28.17 s → 24.14 s.
- Mirror selection now measures each URL's throughput, leaves a host only when a
  live peer is measured at twice its rate, and lets a worker move mid-segment
  with the bytes it already wrote. Two 80 ms mirrors, one at 0.25 MiB/s: 22.81 s
  → 14.44 s, against 12.62 s for the fast mirror alone.
- `KDM_TRACE_SEGMENTS=1` prints a per-worker timeline (start, slot wait, finish)
  and markers around the join, so "slow" can be attributed instead of guessed.

### Bench

- `bench/wan_server.py` takes latency, jitter, per-connection rate, loss with an
  RTO, chunk size and listen backlog as flags, and no longer refuses sixteen
  simultaneous connects through a default backlog of five.
- Results recorded in `bench/results/20261220-*.md`, including a retraction: an
  earlier claim that the 32-segment path was at 79% of its own limit was
  arithmetic against a model, not a measurement. It is 95% of the measured floor.

## 0.4.0 — 2026-12-19

- Per-download routes, a route test that asks before downloading, and a popup
  that picks a route.
- `kestrem --doctor`: the environment facts a bug report never contains.
- Store assets, listing text and a privacy policy that matches the code.

## 0.3.0 — 2026-12-18

- Dual UI (precision and compact), settings for proxy and route, telemetry view.
- Torrent support, resume across restarts, per-host connection budget.
