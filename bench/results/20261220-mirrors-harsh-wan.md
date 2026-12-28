# One mirror at an eighth of the speed

2026-12-20. The case a WAN profile makes interesting: two origins serving the
same 256 MiB file at the same 80 ms round trip, one of them rate-limited to
0.25 MiB/s per connection instead of 2 MiB/s. Same loss and jitter as
`20261220-harsh-wan-vs-aria2c.md`; the only difference between the two ports is
the token bucket.

```
bench/wan_server.py 8780 --latency 80 --jitter 20 --rate 2    --loss 0.005   # fast
bench/wan_server.py 8782 --latency 80 --jitter 20 --rate 0.25 --loss 0.005   # slow
```

## Result

32 segments, 256 MiB, same output sha256 (`585f7eff…`) everywhere.

| client | time | notes |
| :-- | --: | :-- |
| kestrem, fast mirror only | 12.62 s | the floor for this route |
| kestrem, both mirrors, before this change | 22.81 s | 81% slower than the floor |
| kestrem, both mirrors, after | **14.44 s** | 14% over the floor |
| aria2c `-x16 -s16 -k1M`, both URIs | 36.40 s | it spreads and never reconsiders |
| kestrem, two equal mirrors | 12.58 s | unchanged, no thrash |

The slow mirror is not a broken mirror: it answers every request with a 206 and
the right bytes, just slowly. Nothing resets, so no health signal ever fires, and
the old engine handed it half the file at the start — sixteen workers each
committed to an 8 MiB range they would need 89 s to fetch. Work stealing rescued
the tail (that is why it was 22.81 s and not 89 s), but every stolen range was
still requested from the *same pinned URL*, so the rescue ran at the slow host's
rate too.

## What changed

Three parts, each with a bound on how far it will go.

1. **Per-URL throughput is measured, not assumed.** Every worker already computes
   a smoothed rate per 250 ms window for work-stealing; that same number is now
   reported to `MirrorHealth` as a per-URL exponential average.
2. **Selection prefers a peer measured at twice the rate.** Not "fastest wins":
   a URL keeps being chosen unless a live peer has at least two samples and is
   ≥2× faster, and the caller's own URL must have a sample before it can be
   outranked. Two peers on the same route differ by single-digit percent; jitter
   moves a single 250 ms sample by 3×; only a different class of host clears 2×.
3. **A worker may leave mid-segment.** At a window boundary, if a peer outranks
   the current URL, the worker stops, keeps the bytes it already wrote (they are
   flushed and hashed), and resumes that range on the better host. Capped at two
   moves per worker, so a table of mirrors that keeps changing places cannot turn
   into a download that moves house five times.

## The 1.8 s that remains

14.44 s against a 12.62 s floor. Two costs, both bounded and both visible in the
`KDM_TRACE_SEGMENTS=1` timeline:

- **The first half-second is blind.** Until a window has been sampled on both
  hosts there is nothing to compare, so the initial split still sends sixteen
  workers to the slow mirror. They leave as soon as the first samples land.
- **Leaving costs the bytes in flight.** A reroute abandons whatever the socket
  was about to deliver; the server keeps streaming into a socket nobody reads.
  With 0.25 MiB/s per connection that is little, but it is not nothing.

Sixteen extra sockets also land on the fast host once the slow one is abandoned.
If that host meters per address, `HostBudget` shrinks the pool and the transfer
settles back to sixteen there — slower than 14.44 s, correctly, because the host
said so.

## What this does not measure

- **Two mirrors is the smallest interesting case.** Three, with one dead and one
  slow, is where a scoring table with hysteresis would earn its keep; not run.
- **Rate instability over a long transfer.** A mirror that starts fast and decays
  has not been modelled. The exponential average would follow it, but how far
  behind — and whether the 2× gate then re-shuffles the whole transfer — is
  untested.
- **aria2's 36.40 s is one run.** It is enough to say the strategies differ, not
  enough to quote a percentage. Its internal URI selection is also configurable
  (`--lowest-speed-limit`), which was not tried.
