# Benchmark

A download manager's only falsifiable claim is throughput on a server you
control. Public speed tests can't provide that: the server changes every run, so
"we're 3x faster" means nothing. This directory builds a server that is
deliberately limited in known ways, then measures what each client does with it.

Everything is local, reproducible, and verified by hash.

```bash
cargo build --release -p kestrem-cli
python3 bench/run.py                 # all scenarios, 16 MB, median of 1
python3 bench/run.py --reps 3        # median of 3
python3 bench/run.py --scenario resume
python3 bench/run.py --scenario resume-h2     # kill and restart over HTTP/2
python3 bench/run.py --scenario h2   # needs node (built-in http2 module)
python3 bench/run.py --scenario mirror
python3 bench/run.py --scenario tamper
python3 bench/run.py --scenario h2cap         # h2 with eight sessions per address
python3 bench/run.py --scenario connections   # four downloads, per-IP ceilings
python3 bench/run.py --scenario hostile       # the host goes silent, then maybe stays that way
python3 bench/run.py --scenario recover       # it comes back: does the pool come back too
```

Results land in `bench/results/latest.md` and a timestamped JSON next to it.

## The origin

`bench/origin.py` is a stdlib-only HTTP server with byte ranges, an ETag, a
stable SHA-256, and a per-connection token bucket:

| flag | meaning |
| --- | --- |
| `--per-conn-rate` | MiB/s allowed on each connection, like a CDN edge |
| `--latency-ms` | artificial time-to-first-byte on every request |
| `--straggler` | the first 4 range requests are throttled to 1/8 speed — a congested route |
| `--close` | close the socket after each range (default is keep-alive, like a real CDN) |
| `--no-range` | pretend ranges aren't supported |

The throttle is what makes the test meaningful. A server that hands everyone
1 MiB/s per connection is measuring one thing only: how many connections a
client keeps usefully busy, and whether it can tell a slow one from a fast one.

`GET /__stats` reports bytes served and connections; `GET /__reset` zeroes them
so every tool starts from an identical server state.

### The h2 origin

`bench/h2origin.js` is the same server over TLS + ALPN, written against Node's
built-in `http2` module (no dependencies). It exists because the HTTP/1.1 origin
cannot express the thing that matters most about HTTP/2: a byte range no longer
occupies a connection.

The token bucket lives on the **session**, not the stream. One socket carrying
sixteen streams still gets one socket's worth of MiB/s. That is how a CDN meters
an edge connection, and it is why "HTTP/2 multiplexes, so stop opening sockets"
is a performance bug rather than an optimisation.

Because the listener is TLS-only with a self-signed certificate, kestrem is
pointed at it with `KESTREMDM_EXTRA_CA=bench/.certs/cert.pem` — one extra trusted
root, not `--insecure` — and the certificate is generated on first run. `curl`
runs with `-k` for the same reason.

## Scenarios

**segment-cap** — 16 connections are each capped. `curl` gets 1× the cap, so
anything that segments should approach 16×. The `curl x16` row is the control:
16 unmanaged curls, one range each. Nothing coordinates them, so that number is
the best any client could do against this origin. A tool above it means the
measurement is broken, not that the tool is magic.

**straggler** — the first four range requests crawl at 1/8 speed. A fixed-N
client stays on those connections and its last chunk takes forever. Reconnecting
escapes the penalty, which is exactly what work-stealing is supposed to exploit.

**tamper** — download, `SIGKILL` at half, flip one byte inside the part already
on disk, restart. Nothing about the file's length or the recorded offsets reveals
that the byte is wrong, so a client that resumes by offset finishes "successfully"
with a corrupt file and only fails at the final hash — at which point the whole
file is thrown away. kestrem hashes each segment as it writes (and snapshots the
digest together with the offset), so on resume it drops only the segment that
disagrees with the disk.

**mirror** — one live origin and one URL on a port that is refused. Both tools
are given the dead address first and the working one second. A client that pins
connections to the URL it was handed either fails or spends its retry budget on
the dead host; the file is on disk either way, but only one of those is a
download. This is the scenario that caught a real bug: rotating the URL also
rotated the *segment index*, so the worker wrote the wrong byte range.

**h2** — the same file over TLS + ALPN, where a fixed segment count no longer
implies a connection count. A client that puts every segment on one socket is
capped at that socket's share; a client that opens one socket per stream matches
the 16-connection control. The row is the only place h1 and h2 disagree, and the
connection count reported next to it comes from the server, not the client.

The h2 origin mints its own certificate and, the first time this was written, it
minted one for two days and then trusted it forever. Three days later every h2
scenario failed in 30 ms with "Network probe failed (hash mismatch)" — the
handshake was refused, so there were no bytes to hash. It now checks expiry with
`openssl x509 -checkend` on start and re-mints for thirty days.

**h2cap** — the h2 origin with `--max-sessions 8`: eight sessions to this address,
every later handshake closed without a response, which is how a CDN enforces a
per-IP connection limit. Over h1 a ceiling and a segment count are the same number;
over h2 they are not, so a client that opens sixteen sockets silently fights the
edge.

| tool | done in (s) | completed |
| --- | --- | --- |
| kestrem | 5.36 | yes |
| curl x8 (h2) | 4.42 | yes |
| curl x16 (h2) | 2.23 | no — 8 ranges never arrive |

The wall is 4 s: eight sockets at 0.5 MiB/s is 4 MiB/s, and the file is 16 MB. The
first implementation of this scenario failed the download at 93.75% with 174 refused
handshakes, because the socket pool kept handing out clients whose handshakes the
server had already closed — twelve congestion retries per segment, each on a socket
that had just been refused. The pool now parks a refused socket with a doubling
backoff (2 s, 4 s, 8 s, capped at 30 s), so sixteen sockets collapse to the eight
that work, and the retry goes to a different socket instead of repeating the
handshake. The origin counted 174 refusals on the failing run and 24–32 per run
once the pool parks, and the file verifies.

**connections** — four 32 MB downloads handed to one client against an origin that
caps connections per address, at 0, 32, 16 and 8. The origin refuses the excess
the way an edge does: `SO_LINGER` and an immediate close, so the client sees a
reset rather than a queue. `aria2c -x16 -s16` runs four separate processes, which
is what a user does with it.

This is the scenario a fixed connection count cannot pass. At a ceiling of 16 the
engine with a hard 16-per-task limit fails two of four downloads: the retry budget
is spent on connections the server had already refused. At 8 it fails more. Raise
the fixed limit instead and a host with no ceiling is left half idle — 64
connections are four times faster than 16 there. The engine therefore measures:
it starts by meeting demand, and the first refusal switches it to paced growth with
a limit derived from how many connections the host just accepted.

| ceiling | kestrem | aria2 |
| --- | --- | --- |
| none | 4.06 s, 4/4 | 4.05 s, 4/4 |
| 32 | 8.06 s, 4/4 | 63.94 s, 4/4 |
| 16 | 16.09 s, 4/4 | 63.93 s, 3/4 |
| 8 | 32.25 s, 4/4 | 64.02 s, 4/4 |

The walls are set by the ceiling, not by the client: at 16 the host gives at most
8 MiB/s, so 128 MB cannot finish faster than 16 s, and 32.2 s at a ceiling of 8 is
the floor plus the retries the refusals cost. The point of the table is that every
kestrem row ends with all four files hash-verified. Every aria2 run ends at 63.9 s —
its own retry limit — so which files arrive is luck: across three full runs it lost
two of four once, three of four once, and none once. The 2-4 column is that spread.

Three things this scenario caught, all of them wrong in the first implementation:

- Growth on every blocked worker let 48 queued workers raise the limit from 16 to
  64 in one millisecond, before a single refusal came back. Shrinking by three
  quarters then landed at 48 — still three times the real ceiling.
- Shrinking on every refusal turned one burst of nine refusals into nine successive
  halvings, taking a budget of 17 down to 1-2 while the host was still serving
  eight. The engine then stalled on a ceiling it should have settled under.
- Clamping the in-flight count to the new limit made the counter disagree with the
  sockets actually open, so the engine kept hammering: 188 refusals at a ceiling of
  eight with the budget reading 1.

A fourth was in the waiting itself: a blocked worker only woke when a slot was
released, so a worker one slot short of demand slept for a whole segment — 4 s —
before it could ask to grow. It now re-checks every 100 ms, which is the difference
between 12.0 s and 8.6 s at a ceiling of exactly 32.

**ipthrottle** — one address, one token bucket. The origin gives the whole
address 8 MiB/s and takes another 20% away for every connection past the first,
which is the shape `proof.ovh.net` showed: sixteen sockets are accepted, each gets
a sixteenth of the budget, and the handshakes and slow-starts cost more than the
extra parallelism buys. Nothing in the response says a word about it.

| connections | kestrem | plain curl x n | floor |
| --- | --- | --- | --- |
| 1 | 2.15 s | 2.07 s | 2.00 s |
| 4 | 3.28 s | 3.23 s | 2.00 s |
| 8 | 4.68 s | 4.64 s | 2.00 s |
| 16 | 4.94 s | 7.21 s | 2.00 s |

`floor` is the file divided by the whole bucket, and it is the same on every row
on purpose: no arrangement of sockets can beat it. `curl x n` is the honest
control — it does exactly what it is told, so its column is what the handicap
costs. kestrem tracks it to eight, notices that eight was no slower than sixteen,
and keeps going: at sixteen it measures 4.94 s, between the eight- and
four-connection rows, because the pool came down twice while the file was still
arriving.

The engine change this drove is a throughput probe in the host budget. Every
250 ms it samples bytes and keeps an EWMA of the rate. When the remaining file is
worth at least four windows of transfer it halves the pool for 700 ms: if the rate
holds at 85% or better the smaller pool is kept, and if it drops the cap goes back.
Yielding is cooperative — the segment loop flushes at a chunk boundary, writes
back what it has, and hands its slot back, so no bytes and no retries are thrown
away.

Two details were not obvious, and both were ten-times-slower bugs first:

- The ceiling has to come down with the cap, and it has to be clamped to the *new*
  cap. Growth is bounded by the ceiling alone, and the pre-refusal fast start
  regrows 8 to 16 inside a single tick, so a ceiling left at sixteen undid every
  probe the instant it fired.
- The limit has to come down with the cap too, or a yielded worker re-acquires its
  permit immediately and sixteen workers thrash in lockstep. The first version of
  this probe ran in 76.66 s against a 7.29 s baseline.

The probe also had to learn when not to run. Against a host that refuses
connections it is a pure loss: four downloads behind a per-IP ceiling spend the
whole transfer being reset, so the probe's 700 ms half-pool window buys nothing
and costs a second per download. The first version of this table was 9.75 / 17.87
/ 34.00 s against the 8.06 / 16.10 / 32.25 s above — the entire regression was the
probe asking a question the host had already answered with a TCP reset. It now
skips a host that refused anything in the last ten seconds. The token bucket above
never refuses, so it still gets probed twice; the connection ceiling below never
stops refusing, so it never is.

A kept pool is an invitation to ask again, and the first version did not read it
that way: the ceiling a probe set also stopped the next probe, so sixteen
connections came down to eight and then sat there at the eight-connection rate —
5.10 s where four connections take 3.28 s. Each keep now lowers the floor the
halving rule has to clear, from six connections to two, and halves the runway
requirement, because the next question is being asked of a host that already said
yes. Sixteen → eight → four now happens inside the transfer: 4.94 s at sixteen
instead of 5.10 s.

The last 1.5 s to the four-connection number is the price of asking at all. You
cannot know a bucket is shared without holding still long enough to measure it,
and the measurement needs a 700 ms window at a lower connection count; the ideal
client would have known at t=0. Tuning the gaps produced the opposite result —
shortening the baseline between probes from 1000 ms to 500 ms made the table *worse*
(7.65 s at sixteen, worse than plain curl), because the EWMA had not settled and
the second probe compared two transition states. Four samples between probes stays.

The third step, four → two, never fires here: by the time the pool is at four,
less than two windows of transfer remain. That is not a floor in the code — a
larger file does take it to two — it is the 16 MB test file running out of work.

**seed** — the second download to a metered host should not pay the first one's
tuition. Same origin as `ipthrottle`, but three downloads in a row share one
database:

| download | kestrem | verified |
| --- | --- | --- |
| first download, host unknown | 4.95 s | yes |
| second download, profile on disk | 2.78 s | yes |
| third download, profile on disk | 2.80 s | yes |

`floor` is 2.00 s. The first download is the `ipthrottle` sixteen-connection row:
it has to measure, and measuring costs the 700 ms windows it holds still for. The
next two open at four connections — the pool the host already proved it allows —
and never climb to sixteen, so they land next to the four-connection number
instead of the sixteen-connection one.

The verdict is not kept in memory, because memory is exactly what a download
manager loses between downloads: a kept pool writes `(host, shared|per-connection,
limit)` into `host_profiles`, and the next budget for that host is born at that
limit with the ceiling already clamped. Per-connection hosts start trusted and are
never probed at all — the token bucket was already paid for once.

Two guards keep the shortcut honest:

- A stored verdict expires after 7 days. A CDN that metered last week may not be
  metering now, and the cost of being wrong is one probe.
The profile is keyed by hostname, not by host and port, because what is being
remembered is the edge's connection policy for our address, and that is a property
of the host. The cost of the choice is that two servers on one machine share a
verdict; the seven-day expiry and the provisional seed bound how wrong that can be.

- A transfer that failed stores nothing. A host that blocks us mid-flight has
  answered a different question than the one the profile asks.
- A seed is *provisional* for 120 seconds. If this run's own probe has not fired by
  then, the ceiling is released back to the maximum, so a stale profile can slow
  one transfer's opening but cannot pin a host below what it can do forever. A
  measurement this run made always outranks anything on disk.

**silent** — the host serves at the per-connection cap and then answers nothing
at all: no reset, no status, no bytes, and later it resumes. This is the shape
`proof.ovh.net` showed after a burst, and it is the one failure a connection
budget cannot learn from, because there is nothing to learn — no refusal, no
header, no rate. The origin reproduces it exactly: `cutoff_bytes` plus a window,
and a `gate()` in front of every write that only sleeps.

The first half of the fix was a deadline, not a policy. `req.send()` and the body
stream had no timeout anywhere, so a socket that stopped speaking was waited on
for as long as the process lived — which is why a stalled download in every other
manager sits at "active" until the user notices. Headers now have 20 s, a body
read 8 s, and on expiry the segment is written off with the bytes and hash it
already has, so the retry continues from its own offset instead of the start.

The policy: silence is not a rejection. A reset means "too many connections" and
the ceiling goes back to the maximum, because a probe of ours probably caused it.
Silence means the pool itself is the problem, so the ceiling is halved, growth is
paused for 6 s, and 16 s of quiet is enough for a sustained window to be felt.
Sixteen workers notice the same dead socket within a couple of seconds of each
other, so an event is only counted once per round: a per-worker allowance
multiplied the patience by the pool size, and the transfer sat "waiting" for over
seven minutes on a host that was never coming back.

| tool | finished in (s) | hash verified |
| --- | --- | --- |
| kestrem | 13.97 | yes — one silence event, pool 16 → 8 |
| aria2c -x16 -s16 | 12.68 | yes |
| curl x16 | 12.61 | yes |

Everyone survives a twelve-second window, and that is worth saying plainly: the
window costs what it costs, and kestrem pays about 1.3 s more than the other two
for noticing it and shrinking. The win is not speed, it is what happens at the
edges. Same origin, but the silence never lifts:

| tool | gave up after (s) | left behind |
| --- | --- | --- |
| kestrem | 363.6 | file and segment offsets kept — resumes |
| aria2c -x16 -s16 | 300.9 | partial file deleted |
| curl x16 | 420.2 | partial bytes kept, no offsets |

`kestrem`'s patience is twelve rounds, doubling from 600 ms to a 45 s cap, which
comes to about six minutes including detection (363.6 s this run, 379.1 s the
previous one: the rounds are shared and the exact point where the last one
expires moves with the socket timing) — sized against the roughly five
minutes `proof.ovh.net` ignored the address, not against a feeling. A host that
comes back inside that window is a slow download; one that does not produces
`host stopped answering and did not recover` and a file the next run can
continue, which is the difference between an outage costing a retry and costing
the download. aria2 ends at its socket timeout with the partial file gone, and
curl has no deadline at all: it was still waiting when the harness killed it.

The probe before a transfer had the same hole, and it cost a file. `probe_url`
asks the host for its size and range support before any segment exists; with no
deadline, a host that accepted the connection and answered nothing held it
forever, and with no retry a host inside a punishment window failed the whole
start — which is how a 19%-complete OVH file became a fresh download. It now
gets three attempts, six seconds for the HEAD and twelve for the ranged GET, with
one and two seconds between them. Measured against a socket that accepts and then
never writes a byte:

| | before | after |
| --- | --- | --- |
| time to an answer | never | 57.7 s |
| what the user is told | nothing | `Network probe failed: no answer in 12s` |

Those attempts are for silence only. A connection that is refused, reset, or
cannot be resolved is an answer, and a fast one, so it is not asked again: a dead
primary URL behind a working mirror was paying three seconds of sleeps between
attempts it could never pass, and that row went from 1.93 s to 4.96 s until the
retry learned the difference between "said no" and "said nothing".

A healthy origin is unaffected: probe plus 16 MB still starts in under a second.
The trade is deliberate — the probe gets less patience than the transfer, because
a first byte that never arrives is better spent starting late than waited for
forever.

Two things this deliberately does not do. Silence is not written to
`host_profiles` — a quiet host is evidence about this transfer, not a standing
verdict about its connection policy, and storing it would poison the next run
the way the OVH `per_conn / 64` verdict did. And a probe that fails teaches the
budget nothing either: the transfer aborts before a budget exists, so the next
attempt starts at sixteen again. Making "this host would not answer" a stored
fact is the same poisoning question as above, and it is not settled here.

**recover** — the other half of a silence. Halving the pool when a host goes
quiet is right; keeping it small after the host comes back is not, and nothing
in the transfer asks for more sockets while the smaller pool is already carrying
what is left. Two defects sat behind that sentence.

The first was compounding. A silence that outlasts a retry cycle was counted
again: sixteen came down to eight when the first read deadline expired, then
eight to four on the next attempt, so a long outage left the transfer paying for
its tail at a quarter of the pool. Now one outage halves once, and an outage only
ends when bytes arrive — the one thing a dead host cannot fake.

The second was that the ceiling never came back. It could not be a timer: after a
silence the pool sits *below* its shrunken limit (workers park their sockets and
return their permits), so the branch that grows a pool never runs, and a
`recover_at` checked there is dead code — tried, measured, and it never fired once.
Recovery now hangs off the per-chunk path instead: the first bytes that arrive
after a two-second cooldown restore the ceiling, and it doubles again every four
seconds while bytes keep coming, so the pool climbs back exactly as fast as the
host proves it can carry it.

Same origin, two outage lengths, 32 MB file, silence after a quarter of it:

| outage | done in (s) | before | ideal |
| --- | --- | --- | --- |
| 10 s | 14.07 | 15.43 | 14.0 |
| 20 s | 24.06 | 30.12 | 24.0 |

`ideal` is window + the second before the cutoff + the remaining 24 MB at sixteen
sockets; both rows land on it. The ten-second row is the one that shows the fix
costs nothing where there was nothing to fix: that outage ends before the smaller
pool has time to matter, and 1.4 s of the previous time was the second halving,
not the window. Both runs verified the hash, so this is a rate difference, not a
correctness one.

There is no aria2 column here, and that is deliberate. This origin pays a socket
that sat through a stall the whole stall's worth of rate budget, so a client that
keeps its stalled sockets open gets a free burst afterwards and one that retires
them pays the real per-connection rate. That is an artifact of the harness, not of
recovery, and a cross-tool column would flatter whichever client it happened to
suit. The honest comparison is the same client before and after, which is what the
middle two columns are.

The read deadlines cost something: sixteen connections against the token bucket
went from 4.68 s to 4.94 s when every body read became interruptible. That is
the price of not hanging forever, paid on every transfer, and it is visible here
rather than hidden in a footnote.

**resume-h2** — the same kill and restart over TLS + HTTP/2. Resume is the one
place where protocol and connection count are independent: the offsets live in
SQLite and no socket survives the kill, so the restart has to rebuild a pool around
segments that are already a quarter done. Measured: killed at 28.3% with 4.5 MB on
disk, restarted, 0.0 MB re-fetched, hash verified. The same holds behind the
eight-session ceiling (killed at 28.3%, 0.0 MB re-fetched), which is the combination
that would break if the pool's new parking state were not rebuilt per run.

**resume** — download, `SIGKILL` at 25% of *bytes served*, restart with the same
command, and count how many bytes the origin had to send twice. Waste of 0%
means the partial file was reused; waste near 100% means it started over.

One correction to the first version of these numbers: the commit that
introduced this harness also claimed 16 segments had only bought about four
connections. That was a small-file artifact — fixed per-request overhead
dominating a short run — not a connection ceiling. At steady state 16 segments
do reach the `curl x16` line, and the per-connection cap row above shows it.

A second correction, from the first run of this harness: the cap row used to
show 3.12 s against a 1.96 s control, with the missing time concentrated in the
last few hundred milliseconds. The segments were not slow — eight of sixteen
were being reset on connect, and the client answered every reset with a fixed
600 ms wait before retrying. Two bugs, one on each side:

- The origin set `request_queue_size = 256` after `socketserver` had already
  called `listen()`, so the real backlog was still 5. Sixteen simultaneous
  connects over-ran it. It now re-listens explicitly.
- The client now retries a reset *before the request was written* immediately,
  and only backs off on later attempts or when bytes were actually lost. A
  connection that was never established cost nothing, so charging 600 ms for it
  was charging for nothing.

Both were test-harness-adjacent, but only one was a harness bug: a real CDN
edge resets connections too, and a download manager that stalls 600 ms on each
one is measurably worse for it.

## Verifying

Every completed run is hashed and compared against the origin's digest. A
transfer that returns the wrong bytes quickly is corruption, not speed, so a
`verified: no` row invalidates the timing.

## What it deliberately does not measure

- **HTTP/2 multiplexing.** Everything here is HTTP/1.1, where N connections ≈ N
  streams. On h2 a fixed 16 can be *slower* than 4 because of stream limits.
- **Real network conditions.** No packet loss, no reordering, no DNS, no middle
  boxes. A win here is necessary, not sufficient.
- **IDM and XDM.** Neither runs on macOS or in CI. Their settings are mirrored in
  the aria2 row (16 connections, fixed segments), which is the fair proxy.
- **Disk speed.** The destination is `/tmp`; a slow disk is its own scenario.
- **Torrents and streams.** HTTP only, for now.

## Adding a tool

Add a `run_<tool>(url, workdir, timeout)` returning a `Result` and register it in
`TOOLS`. Keep the argv honest: match the connection count the product claims,
not the one that flatters it.

## Reading the results

The control row is the reference for everything else:

- control ≈ kestrem → the origin caps the test; raise `--per-conn-rate` or use
  more connections to find the real ceiling.
- kestrem ≈ control but control is low → the server is the limit, and the
  number says nothing about the client.
- kestrem well below control → the client is leaving capacity on the table. That
  is the finding worth writing a test for.


## Beyond the local origin

Everything above runs against an origin on 127.0.0.1 so that the server never
changes. That control has a cost: a real CDN has its own queueing, its own TLS
handshake, and its own opinion about how many connections one address may hold.
Two checks against the public internet, both with 16 segments and both hash-verified:

| origin | kestrem | aria2c -x16 -s16 | file |
| --- | --- | --- | --- |
| cdn.kernel.org, 140 MB tarball | 27.03 s / 26.68 s | 26.32 s / 33.54 s | identical SHA-256 from both |
| cdn.kernel.org, 133.6 MB tarball, cold then seeded | 27.46 s | — | verified |
| cdn.kernel.org, same host, three seeded repeats | 29.49 / 43.43 / 25.66 s | — | verified |

Against a real edge there is nothing to win: both clients are network-bound at
about 5 MiB/s and the two files are byte-identical. The value of the check is
negative — the engine does not lose to aria2 once the origin is real, and the TLS
path (custom root, h2, 16 sockets) works outside the harness.

The second and third rows are the negative control for the host profile: the
same 133.6 MB tarball, once cold and then three times from a stored
`per_conn / 64` verdict. Four runs, 25.66 s to 43.43 s, all verified, and the
spread is the CDN's own — a seeded run is not distinguishable from a cold one,
which is what a verdict of "this host is not the limit" should look like. A
stored profile is only interesting where the host *is* the limit, and that has
not yet been reproducible outside the local origin (below).

One warning came out of the same exercise. `proof.ovh.net` rate-limits per address:
a 100 MB transfer with 16 connections took 140 s there, aria2c -x16 did not finish
inside 300 s, and afterwards a single-stream `curl` was refused outright for a
while. Sixteen connections to an edge that meters per IP can be far slower than
one, and nothing in the response says so — the requests simply get slower.

Re-measured while testing the host profile, that host is worse than "slower". A
100 MB transfer at sixteen sockets moved 12.2 MiB/s for eight seconds, then every
connection was refused: the transfer died at 18.75%, `curl` was refused for about
five minutes afterwards, and the next attempt at four sockets timed out at 300 s
without a byte. The penalty is for the burst, not for each socket, and it arrives
*after* the bytes — no 700 ms probe window can see it coming. Two consequences:

- The engine learned `per_conn / 64` from those eight good seconds, because the
  rate was genuinely great while it lasted. That verdict was wrong and would have
  been waiting on disk for the next download. A transfer that fails now teaches
  the engine nothing: its bytes are evidence about the host's patience, not about
  its connection policy.
- A host that stops answering entirely, as opposed to one that resets above a
  ceiling, was a separate gap and had no detection at all: a stalled socket had
  no deadline, so the transfer reported "active" forever. It now has both a
  deadline and a backoff, and the `silent` scenario below measures it.

That shape is now the `ipthrottle` scenario, and the engine answers it with a
throughput probe instead of more retries: measure the rate at the current pool,
try half of it, keep the smaller pool when the rate holds. Against a local origin
shaped like OVH it turns 7.21 s into 4.94 s at sixteen connections. The caveat is
that a probe costs a window of transfer, so it is only spent when the remaining
bytes are worth several — a host that throttles for the last kilobyte of a large
file is still not measured.

### The WAN shaper

`bench/origin.py` shapes a *CDN*: low latency, rate per connection. A download
manager's hardest case is further away than that, and the difference is not
throughput but round trips per range. `bench/wan_server.py` is a second origin
for that case, with every property as a flag so a benchmark can document its own
network instead of inheriting one:

| flag | meaning |
| --- | --- |
| `--latency` | one-way delay before headers and before every write, in ms |
| `--jitter` | uniform ± applied to that delay, so a scheduler cannot assume it |
| `--rate` | MiB/s per connection |
| `--loss` | fraction of writes that pay a retransmit timeout instead of arriving on time |
| `--rto` | that timeout, ms |
| `--chunk` | write size, and therefore how many round trips a range costs |
| `--backlog` | listen backlog; small values emulate an origin that refuses bursts |

```bash
python3 bench/wan_server.py 8780 --latency 80 --jitter 20 --rate 2 --loss 0.005
./target/release/kestrem http://127.0.0.1:8780/source.bin 32 /tmp/out
aria2c -x16 -s16 -k1M -d /tmp/out http://127.0.0.1:8780/source.bin
```

The default backlog matters more than it looks. Python's `ThreadingMixIn` listens
with a queue of five, so sixteen simultaneous connects are refused by the
harness itself; the first version of this table measured that refusal, not the
client, and cost kestrem 19% before anyone noticed. See
`results/20261220-harsh-wan-vs-aria2c.md`.

## What it costs to run

Throughput is half the story; the other half is what the thing costs when it is
not downloading. `bench/mem.py` measures that on macOS by launching the app,
snapshoting the `com.apple.WebKit.*` PID set before and after, and attributing
every helper that appeared in between to the app — a Tauri window is the Rust
process plus three system WebKit helpers, and the helpers are the larger part.

Measured on the published v0.3.0 build, idle 12 s, 2026-12-19
(full table in `bench/results/mem-20261219.md`):

| What | RSS |
| :-- | --: |
| `kestrem-app`, the Rust process | 30 MB |
| WebKit helpers (web content, GPU, networking) | 137 MB |
| Everything an open window costs | 167 MB |
| `kestrem --daemon`, headless server | **13 MB** |

The README used to claim "~22 MB idle RAM". Nothing produced that number and it
is false in the only state the app is ever in, so it is gone. The daemon figure
is the one worth quoting: a download server with its whole HTTP surface in 13 MB.
That figure was first recorded as 4 MB here, from a sample taken while the daemon
was still starting; it does not reproduce at any settle time, and 13 MB is what
the running process reports.

Two caveats, because this is an honour-system harness: `top -l 1` reports 0 for
processes younger than itself, so the script always samples the second iteration;
and WebKit helpers are attributed by PID diff, which misattributes a helper if
another WebKit app launches in the same 12 seconds. Close other browsers first if
you want a clean number.

## Big files

`run.py` throttles its server, so it answers "who uses the connections well". It cannot
show what a client costs per byte, or what happens on a file that takes minutes.
`big.py` does, against `fast_origin.py`, which hands a file straight to the kernel:

```sh
python3 bench/big.py --file big.bin --bin target/release/kestrem --aria2
python3 bench/big.py --file big.bin --bin target/release/kestrem --aria2 --rate 16 --spread 0.45
```

`--bin` can be given twice to compare two builds. The second line gives every connection
its own steady speed, the slowest 45% below the fastest. "ready" is when the file can be
used, "exit" is when its checksum was known as well.
