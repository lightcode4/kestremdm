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

**The 32-segment row is 95% of the floor the origin actually provides, not 79%
of the one arithmetic predicts.** The first version of this file claimed 79% and
called it an unlocated engine bug. That was measuring the model instead of the
machine: a single connection on this profile delivers 0.72 MiB/s, not the
0.8 MiB/s the latency and chunk size imply, and kestrem and aria2c agree on that
number to two decimal places (32 MiB in 44.39 s and 44.17 s). With 32 connections
the floor is therefore 11.11 s; the transfer took 11.70 s. The rest of the wall
clock is the whole-file SHA-256, below.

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

## Where the wall clock actually goes

`KDM_TRACE_SEGMENTS=1` prints a per-worker timeline — start, time spent waiting
for a connection slot, finish — plus markers around the join and the terminal
status. It is off by default because a queue of downloads would fill a console.

One instrumented 32-segment run, 256 MiB, same profile:

| phase | time |
| :-- | --: |
| process start → first worker has a socket | 0.16 s |
| transfer (32 workers, all up within 0.9 s of each other) | 11.70 s |
| whole-file SHA-256, after the last byte lands | 0.84 s |
| confirmation and exit | 0.08 s |
| **wall clock** | **12.62 s** |

Three things this rules out, each of which was a plausible guess in the previous
version of this file:

- **Slow start.** No worker waited for a connection slot at all (zero waits
  ≥ 5 ms), and the first byte moves 163 ms after the process starts. There is no
  ramp to fix.
- **A straggler.** All 32 segments finish inside a 1.08 s band (10.61 s to
  11.69 s). Nothing was left pulling alone at 1/32 of the rate while the transfer
  waited on it.
- **The per-connection model.** It was wrong by 10%, and the single-connection
  measurement that corrects it is the same for both clients, which is how a
  harness artefact and a client defect are told apart.

The verification pass is the one honest remaining cost: SHA-256 does not compose
across byte ranges, so a whole-file digest means reading the file back. On 256 MiB
that is 0.84 s; on a 20 GiB file it would be about a minute of `Verifying`, which
the UI already shows as a distinct state. Making it optional would trade the only
number this directory can use as proof for a faster headline, so it is not
optional here.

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
