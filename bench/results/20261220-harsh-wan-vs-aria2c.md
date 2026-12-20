# 80 ms RTT, 0.5% loss: kestrem against aria2c

2026-12-20. 256 MiB file, one origin on loopback, shaped to look like a
transatlantic route rather than a pipe.

| knob | value |
| :-- | :-- |
| one-way latency | 80 ms, plus uniform jitter of ±20 ms |
| throughput per connection | 2 MiB/s (token bucket, 64 KiB writes) |
| loss | 0.5% of writes, each costing a 250 ms retransmit timeout |
| range size | 64 KiB |

Round trip is therefore ~160 ms and a single connection cannot exceed roughly
0.8 MiB/s, whatever the client does. Every number below produced the same file:
`sha256 585f7effe0c6a3d90299edbe303f3884bb759f7fb40c6cc08893dbb2f42e4d4c`.

```
python3 bench/wan_server.py 8780 --latency 80 --jitter 20 --rate 2 --loss 0.005
```

## Result

Median of two runs each, wall clock, same machine, back to back.

| client | connections | time | throughput |
| :-- | --: | --: | --: |
| kestrem | 16 | 23.85 s | 10.7 MiB/s |
| aria2c `-x16 -s16` | 16 | 22.80 s | 11.2 MiB/s |
| kestrem | 32 | **12.62 s** | **20.3 MiB/s** |
| aria2c | 16 (its maximum) | 22.80 s | 11.2 MiB/s |

Read honestly, this is two claims and one non-claim.

**At equal connection count we are level with aria2c, and 4.6% behind.** 23.85 s
against 22.80 s, consistent across runs (kestrem 23.68/24.02, aria2c
23.03/22.57). On the 30 ms profile recorded in
`20261220-wan-shaped-vs-aria2c.md` kestrem was 31% ahead; on this one it is not.
Both facts are the same fact — the engine's advantage comes from keeping more
sockets busy, not from moving bytes faster down one.

**Aria2c cannot go past sixteen connections to one server** (`-x` takes 1-16,
enforced by its own option parser), so the 32-segment row is not a comparison,
it is kestrem using capacity aria2c declines to use. Quoting "45% faster" from
that row without this sentence would be dishonest, and the sentence is why the
row is here.

**The engine is not demonstrably at its own limit.** The per-connection model
predicts about 0.8 MiB/s and 32 segments should be 25.6 MiB/s; we measured 20.3,
which is 79%. The harness is capable of more — four aria2c instances at 64
connections in total moved 1024 MiB in 23.50 s, or 43.6 MiB/s — so the missing
21% is somewhere in the engine's 32-socket path, and it has not been located.
That is a bug report against ourselves, not a rounding error.

## A bug this run found, in the harness

The first version of this table had kestrem at 28.17 s and 16.99 s for the 16-
and 32-segment rows, 19% slower on both. The cause was `ThreadingMixIn`'s
default `request_queue_size = 5`: sixteen simultaneous connects overflow the
listen backlog, the kernel refuses the excess, and the engine correctly read a
burst of resets. Two separate fixes, in this order.

1. **The harness stopped refusing connections for a living.**
   `request_queue_size` is now 128, and `--backlog` makes a small queue a
   deliberate scenario instead of an accident.
2. **The engine stopped reading a cold-start reset as a ceiling.** A reset that
   arrives before the host has delivered a single byte is the accept queue, not
   a per-address meter; shrinking the pool for it costs the whole ramp back.
   `HostBudget::on_rejection` now ignores refusals while
   `bytes == 0`. Measured against the deliberately tiny accept queue
   (`--backlog 5`), sixteen segments:

   | | time |
   | :-- | --: |
   | before (shrink 16 → 8 on startup resets) | 28.17 s |
   | after | 24.14 s, 24.44 s |
   | aria2c `-x16`, same origin | 22.95 s |

   That is 14% recovered on a host with a small accept queue, which is every
   host for the first few hundred milliseconds of a burst. The new test
   `a_refusal_before_any_bytes_does_not_shrink_the_pool` pins the rule in both
   directions: eight cold-start refusals leave the limit at 16, and the same
   refusal after `note_bytes` still shrinks it.

## What this does not measure

- **No packet loss in the TCP sense.** Loopback cannot drop a segment, so loss
  is modelled as a write that waits out an RTO. It reproduces the throughput
  cost of a retransmit, not congestion-window collapse, and it does not tell you
  how the engine behaves on CUBIC under 2% loss.
- **No queueing, no bufferbloat, no asymmetric route.** Latency is constant
  apart from the jitter flag.
- **One origin.** Multi-mirror behaviour is measured by `bench/run.py --scenario
  mirror`, against a different harness.
- **No IDM, JDownloader or XDM row.** They are Windows-only and no Windows
  machine is available here, so any table that included them would be invented.
