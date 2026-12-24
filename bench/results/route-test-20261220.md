# Test route — one real request, and the answer in the UI

**Date:** 2026-12-20
**Build:** 0.4.0, branch `feat/dual-ui`
**Machine:** macOS arm64 (this laptop), no proxy configured, no proxy in the environment

The problem this fixes: until now the only way to find out whether a proxy
address worked was to start a download and watch it fail. The failure arrived
late, in a probe, as something like `error sending request for url (…)` — which
names neither the proxy nor the reason and gives no way to tell "wrong password"
from "wrong port".

So: a Test button beside the proxy field (Settings → Network route), a
`--check-route` flag on the CLI, and a `test_route` command behind both. Same
code path for all three.

## What a test actually does

One GET to `http://cp.cloudflare.com/generate_204` through the route; if that
fails, one GET to `http://connectivitycheck.gstatic.com/generate_204`. 8s
timeout each. **No download is created, nothing is written to disk, no task
appears in the list.**

Three rules decide how the result is read:

- **`direct` is not a proxy.** It is sent with `Client::builder().no_proxy()`,
  not by handing the string `"direct"` to the proxy builder — the second would
  try to resolve a host called `direct`.
- **Any HTTP response means the route works.** 204 is the happy path; 502 from
  the proxy, or 407 asking for credentials, both prove a TCP path exists and
  that the proxy answered. Those are reported as `ok` with the status code, not
  as failures, because "your proxy wants a password" is a different problem from
  "nothing is listening".
- **A value this build cannot use is refused, not silently dropped.** This was a
  real bug found while testing: `--check-route --route ftp://nope` used to fall
  back to `direct`, connect fine and report 204 — a confident answer to a
  question nobody asked. It now fails with
  `not a route this build can use: ftp://nope`.

## Measured (CLI, `kestrem --check-route`)

| `--route` | Output | Exit |
| --- | --- | --- |
| `direct` | `HTTP 204 in 162 ms via http://cp.cloudflare.com/generate_204` | 0 |
| `system` | `direct (nothing configured)` → `HTTP 204 in 305 ms` | 0 |
| *(empty)* | `direct (nothing configured)` → `HTTP 204 in 149 ms` | 0 |
| `http://127.0.0.1:9999` (dead) | `FAILED after 0 ms — client error (Connect): tcp connect error: Connection refused (os error 61)` | 1 |
| `socks5h://127.0.0.1:1080` (dead) | `FAILED after 1 ms — … error connecting to socks proxy: SOCKS error: failed to create underlying connection` | 1 |
| `http://127.0.0.1:8931` (proxy alive, upstream returns 502) | `HTTP 502 in 0 ms` | 0 |
| `ftp://nope` | `FAILED after 0 ms — not a route this build can use: ftp://nope (http://, https://, socks5://, socks5h://, or direct)` | 1 |
| `direct --json` | `{"via":"direct","target":"http://cp.cloudflare.com/generate_204","ok":true,"status":204,"ms":86,"error":null}` | 0 |

The 502 row is the point of the "any response counts" rule: a proxy whose
upstream is down is still a proxy that can be reached, and it is reported as
such with the code that came back.

## Second bug found: `error sending request` told nobody anything

reqwest's `Display` for a failed send is `error sending request for url (…)` —
it does not include the cause. `describe_reqwest` now walks the source chain, so
the same dead port reads:

```
before: error sending request for url (http://cp.cloudflare.com/generate_204)
after : client error (Connect): tcp connect error: Connection refused (os error 61)
```

The URL is dropped from the message when a cause follows, because the UI and the
CLI both print the target separately — repeating it pushed the useful half off
the edge of the line.

## In the app

`Settings → Network route` now has the address field and a **Test** button on
one row, and one line under it. Verified in the built app (Chromium, `?mock=1`),
light and dark:

- `Works — HTTP 204 in 312 ms from direct, through cp.cloudflare.com/generate_204`
- `Failed after 0 ms — client error (Connect): tcp connect error: Connection refused (os error 61)` — with `Failed` in red, the rest grey

The result is cleared the moment the address is edited. A result that belongs to
a value you no longer have on screen is worse than no result: it invites you to
save a broken route because the line above it is green.

Screenshots: `/tmp/rt_ok_light.png`, `/tmp/rt_fail_light.png`,
`/tmp/rt_fail_dark.png` (regenerate with `node /tmp/pw2.js` against
`python3 -m http.server 4175` in `app/dist`).

## In the row menu

The same test is now reachable from a download's own route menu, because the
question "is this route broken, or is this file a problem" almost always starts
at one row, not at Settings.

- It tests the route that row is on; if you have typed an address in the
  "Through a proxy…" box but not applied it, it tests **that** address — what is
  on screen, not what is saved.
- It stays enabled while the transfer is running. Every other control in the
  menu goes dead then, but a test does not touch the task, and a stuck download
  is exactly when you want the answer.
- Verified in the built app: `Works — HTTP 204 in 312 ms from direct`, and with
  a typed `socks5h://127.0.0.1:1080` the result names that address, proving the
  button tests what the box holds.

## Two UI bugs this screen found

Neither is about routing; both were in the way of reaching the menu, and both
predate this change.

1. **Clicks landed on the row below.** The menu is absolutely positioned inside
   `.pu-rowacts`, hangs *below* its button, and rows paint in DOM order — so the
   next row (and its hairline) sat on top of the open menu.
   `document.elementFromPoint` at the menu's own coordinates returned
   `div.pu-name`; a click on "Direct — no proxy" closed the menu and rerouted
   nothing. The menu had looked right in every screenshot since the reroute
   work, because a screenshot does not click. Fixed with
   `.pu-row[data-menu] { z-index: 30 }`; re-verified by clicking
   "Direct — no proxy" and watching the button's title go
   `Route: follows Settings` → `Route: direct`, menu closed.

2. **The last rows could not use the menu at all.** The list scrolls
   (`overflow: auto`) and the menu opened downward regardless, so for a row near
   the bottom its lower half — including the new Test line, which is last — was
   clipped out of existence. Measured on the last row: menu bottom 1015 px,
   list bottom 868 px. The menu now measures the space below its button and
   flips above it when there is no room. Guard against oscillation: the decision
   is made against the *button*, not against the menu, so opening upward does
   not change the number that decided it. Re-verified on the last row:
   `{"flipped":true,"insideList":true,"clickable":"pu-routemenu-testbtn"}`.

Both checks are in `/tmp/pw7.js` and `/tmp/pw9.js` (Playwright, headless
Chrome-for-Testing against `python3 -m http.server` in `app/dist`).

## Tests

`tests::route_test_names_the_proxy_that_failed` — a dead proxy on
`127.0.0.1:1` must fail, name the proxy in `via`, carry no status, and carry a
reason. Deliberately uses a refused connection rather than the internet: a test
that needs Cloudflare reachable is a test that fails on a plane.

Workspace: **132 passed, 0 failed, 1 ignored**.

## Not covered

- **Windows `reg query` branch** — the OS-proxy read for Windows is written and
  compiles, but has not been run on a real Windows machine; `system` on this
  laptop resolves through macOS `scutil`.
- **macOS with a proxy actually configured** — every row above is a machine with
  no proxy, so the "configured" path of the OS read is unexercised here.
- **A proxy that needs authentication over HTTPS** — the test target is plain
  HTTP, so a proxy that only allows `CONNECT` is tested by the 407/502 rule, not
  by a successful tunnel.
- **PAC files** — still reported, never executed.
