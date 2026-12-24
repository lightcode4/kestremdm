# Per-download route — measured 2026-12-20

Claim: a download can be sent somewhere other than Settings, in either direction,
without changing Settings.

Three states, and the third is the one that needs care:

| Value | Meaning |
|---|---|
| unset | whatever Settings resolves to |
| a URL | this download only |
| `direct` | no proxy at all, **even when Settings has one** |

`direct` cannot be expressed as "a client with no proxy configured", because
reqwest fills an unset proxy from the environment. It is a client built with
proxying switched off.

## A: a task escapes a broken global proxy

Settings point at a dead port. The file is local, so if the task reaches it, the
proxy was skipped:

```
$ kestrem http://127.0.0.1:8920/big.bin 4 /tmp/r1 --proxy http://127.0.0.1:9999 --route direct
Downloading big.bin -> /tmp/r1/big.bin (1 segments, resumable=false)
[Completed] 20.00 MB / 20.00 MB
Done! SHA-256: 9967cd5fffa2328e7451ace458479c60da382328bd8e6df681f0201361fb4916
```

The same command without `--route direct` fails at the probe. That is the
difference the flag makes, and it is the flag working as intended: the global
route is still dead, this one download just does not use it.

## B: a task uses a proxy Settings do not have

Settings are empty — the engine prints `Route: direct — no proxy in the system
settings or environment`. The task carries its own route, and the hostname cannot
resolve, so any byte that lands came through that proxy:

```
$ kestrem http://origin.invalid/test.bin 4 /tmp/r2 --route http://127.0.0.1:8931
Route: http://127.0.0.1:8931, for this download only
Downloading test.bin -> /tmp/r2/test.bin (4 segments, resumable=true)
[Completed] 20.00 MB / 20.00 MB | 4 segs (0 stolen)

# the proxy's log
   1 HEAD http://origin.invalid/test.bin
   1 GET  http://origin.invalid/test.bin.sha256
   4 GET  http://origin.invalid/test.bin
```

Both the probe and all four segments went through the task's route, not Settings.

## Where the route is honoured

- the **probe** and the `.sha256` sidecar at add time (a wrong probe means the
  wrong size, the wrong segment plan, or a refusal that should not happen)
- every **segment worker**, and the extra HTTP/2 clients on the same task — those
  are separately constructed, so they need the route passed or half the segments
  would connect direct
- **yt-dlp** (stream probe and download), **aria2**, **rqbit**
- the **torrent** route check: a task routed to SOCKS with only aria2 installed
  fails with the same message as the global setting would

## A typo loses the route, not the download

`normalize_task_proxy` runs at the door: unparseable values fall back to Settings
instead of producing a client that fails every request. Unit-tested for empty,
`Direct`, `http://…`, a bare `host:port`, and `ftp://nope`.

## Not covered

- **Changing the route of a running or finished download.** The route is fixed
  when the task is created and stored with it, so a resumed task does not silently
  change networks halfway through. There is no "re-route this" button; removing
  and re-adding does it.
- **Per-download routes from the browser extension.** The bridge accepts the
  field, but the extension does not offer it yet — a download started from a page
  follows Settings.
- **Batch and page-grabber.** They queue every link with no route of their own.
