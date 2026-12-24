# Browser extension: downloads can carry their own route

**Date:** 2026-12-20
**Branch:** `feat/dual-ui`
**Host:** macOS (Apple Silicon), Brave/Linux-equivalent Chromium extension (MV3)

The extension was the last hole in the proxy story: everything sent from the
browser arrived with `proxy: null` and therefore always followed the app's
Settings. Someone on a laptop that switches networks all day could set a route
in the app, and their browser downloads ignored it.

Now the popup has one setting — **Route for these downloads** — with three
values, and it is sent with every download the extension starts.

| Popup choice | Sent over the bridge | Meaning |
| --- | --- | --- |
| *Use KestremDM's setting* (default) | *(field absent)* | Follow the app, whatever it says now |
| *Direct — no proxy* | `"proxy": "direct"` | Ignore the proxy, even a configured one |
| *Through a proxy…* | `"proxy": "http://…"` | This address for every download from this browser |

Default is *follow the app* on purpose: a browser-side override that the user
forgot about is a much worse bug than a route that is merely wrong once, and the
app already shows the route it is using on every row.

## End-to-end, through the real bridge

A headless daemon was started with a **dead** proxy in its environment
(`http_proxy=http://127.0.0.1:9999`, nothing listening), then three downloads of
the same 8 MiB file from a local server were POSTed to `POST /download` with the
token the daemon prints at startup — exactly what `background.js` does.

```
env-no-route.bin    (no proxy field)              -> HTTP 400
   {"error":"Network probe failed: error sending request for url (http://127.0.0.1:8921/big2.bin)"}

env-socks.bin       "proxy":"socks5h://127.0.0.1:9998"   -> HTTP 400
   {"error":"Network probe failed: error sending request for url (http://127.0.0.1:8921/big2.bin)"}

env-direct.bin      "proxy":"direct"              -> HTTP 200, status queued
   completed, 8388608 bytes, task.proxy == "direct"
```

Read as: with a proxy that cannot work in the environment, an un-routed request
fails (it inherited that proxy — the daemon honours the environment), a request
routed through a *different* dead proxy also fails (the explicit route was used,
not silently dropped), and a request that says `direct` succeeds and ignores the
dead proxy entirely.

The file on disk is exactly 8388608 bytes:

```
8388608 /Users/Apple/Downloads/env-direct.bin
8388608 /Users/Apple/Downloads/probe-direct.bin
```

## What the extension sends (`extension/background.js`)

`routeForDownloads()` reads `chrome.storage.local` and returns `null`, `'direct'`
or a URL; `sendToKestrem` puts it in the payload as `proxy`. The seven cases were
run against the real file in a Node VM with a stubbed `chrome`:

```
PASS  defaults to settings (follow app): null
PASS  explicit settings: null
PASS  direct: "direct"
PASS  custom url: "socks5h://h:1080"
PASS  custom but empty -> follow app: null
PASS  trimmed: "http://h:3128"
PASS  unknown mode -> follow app: null
```

The last one matters: a stored mode this build does not know (older/newer popup)
falls back to following the app instead of sending an unparseable string.

## The popup

The section sits above **Pairing** and reuses the popup's existing input styling.
The address field only appears for *Through a proxy…*, and it is saved on `blur`,
not on every keystroke — a half-typed `socks5h://` must never be the route the
next download uses. Values are checked against the same scheme list the engine
accepts (`http`, `https`, `socks5`, `socks5h`, `socks4`); a bare `host:port` is
reported in the hint line and marked `aria-invalid` rather than being sent and
failing as a download later.

Rendered popup (Chromium's own layout, JS stubbed out): the control appears
between *Auto-intercept downloads* and *Pairing*, with *Use KestremDM's setting*
selected by default.

## Engine side

`BridgeDownloadPayload.proxy` is `Option<String>` with `#[serde(default)]`, so an
extension that predates this change keeps working unchanged. It is passed
straight into `AddDownloadRequest.proxy`, which means the same normalisation as
the CLI's `--route` and the Add dialog: empty → follow Settings, `direct`/`none`/
`off` → direct, anything else sanitised, unparseable dropped.

```
test bridge::tests::route_is_optional_and_kept_verbatim ... ok
test result: ok. 128 passed, 0 failed, 1 ignored
```

## Not covered

- **Real extension in a real browser.** The popup was rendered and the logic was
  run against the actual source with a stubbed `chrome` API, but a load-unpacked
  click-through in Brave did not happen this session: headless Brave on this
  machine dies with `GPU process isn't usable` regardless of flags. The bridge
  path itself was exercised end to end with `curl`, so the contract is proven;
  the browser's storage plumbing is the part that has only been tested against a
  stub.
- **Torrents started from the extension.** The extension sends HTTP downloads;
  the route reaches aria2/rqbit only for tasks added through the app.
- **Changing the route of a task already queued.** Same limitation as the rest
  of per-task routing: the route is fixed when the task is created.
- **Proxy authentication from the popup.** Credentials would have to be in the
  URL (`http://user:pass@host:port`); there is no separate field, and nothing
  tests that path from the browser.
