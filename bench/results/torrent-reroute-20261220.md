# Re-routing a torrent, and a finished torrent that actually finishes

**Date:** 2026-12-20
**Branch:** `feat/dual-ui`
**Host:** macOS (Apple Silicon), `aria2c` 1.37.0 from Homebrew

Two things were checked here, and one of them found a bug worth having found.

## 1. `reroute` reaches aria2, `.torrent`, webseed and tracker alike

A 2 MiB payload was published as a torrent with **only a web seed** (no reachable
tracker) and a hostname that does not resolve, so every byte of it has to go
through the proxy:

```
announce   http://origin.invalid/announce
url-list   http://origin.invalid/payload.bin
```

A local absolute-URI proxy (`127.0.0.1:8931`) maps `origin.invalid` to a local
file server and logs every request it carries.

Sequence against a real daemon, one task, one change:

```
add  proxy: http://127.0.0.1:9999  (dead)          -> 200, kind: torrent, queued
4 s later: reroute while active                    -> 409
   {"error":"this download is transferring — pause it first, then change its route"}
pause                                              -> 200, status: paused
reroute -> http://127.0.0.1:8931                   -> 200 {"ok":true,"proxy":"http://127.0.0.1:8931"}
resume                                             -> 200
final                                              -> completed, 2097152 / 2097152
```

The proxy log for that resumed attempt — no `-x` flags anywhere, this is aria2
being told where to go by the route the task carries:

```
GET http://origin.invalid/payload.torrent
GET http://origin.invalid/payload.bin
GET http://origin.invalid/announce?info_hash=%B4fd…&event=started&…&left=2097152
```

And the file is the file:

```
1933cb44cc59bbd6a1bfcce29943547078a187b5c3124eccd9ade54fe55c3407  /tmp/tdir/payload.bin
1933cb44cc59bbd6a1bfcce29943547078a187b5c3124eccd9ade54fe55c3407  ~/Downloads/Torrents/payload.bin
```

That covers the three places a torrent's traffic actually goes: the metadata, the
payload, and the tracker. The 409 before it is the same rule as for HTTP — a
backend already running keeps the route it started with.

## 2. The bug: 100% downloaded, still "active", forever

The first run of the test above never left `active` — at 2 097 152 of 2 097 152
bytes, file correct on disk, `peers=0`, `state=active`, for over 80 seconds:

```
0s active 2097152/2097152 ... 78s active 2097152/2097152
```

The cause is aria2, not the routing: with every piece verified it keeps the
process alive while it retries the tracker, and `--bt-stop-timeout` defaults to
"never". A torrent whose tracker is dead — which is most of them after a few
years — would sit in the list at 100% with a spinner, and the user would have to
guess whether the file was safe to open.

Aria2 only counts `completedLength` for pieces it has hashed, so 100% there means
"all of it is on disk and verified". The backend is now stopped once two
consecutive RPC polls report every piece, and that stop is not judged by the
child's exit status (a killed process exits non-zero).

Re-run of the same test after the change:

```
final: completed 2097152/2097152 peers=0 proxy=http://127.0.0.1:8931 err=-
```

`test torrent::route_tests::finished_means_every_piece_and_a_known_size ... ok`
— including the two cases that must *not* count as finished: a magnet whose
metadata has not arrived (no size at all), and a zero-length total.

## Not covered

- **rqbit.** Only `aria2c` is installed here, and the completion fix is in the
  aria2 RPC path; the console backend still relies on the process exiting, which
  rqbit does.
- **Seeding.** `--seed-time=0` was already set, so the fix does not change
  sharing behaviour — it only stops the wait after the last piece.
- **A torrent that is re-routed and *then* finds real peers.** The test used a
  web seed; peer TCP still goes direct under an HTTP proxy, which is physical,
  and remains the documented limitation.
- **The row menu in the app.** `bench/results/reroute-20261220.md` records the
  same gap: headless Chromium on this machine currently dies during startup.
