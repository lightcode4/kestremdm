# PROGRESS.md — the working log

Append-only. One entry per item: what was claimed, how it was verified, the number that came back.
`spec.md` holds the contract; this file holds the receipts.

## Decision log (start of this cycle)

- **Agents.md, features.md and spec.md did not exist in the repo.** The brief assumed they did. Rather
  than invent a spec, they were written from what the tree actually does, and every line was run
  before it was written down. Anything that could not be run in one cycle is marked `blocked` or
  `not verified this cycle` in `features.md` instead of being called done.
- Verification runs on the release bundle installed at `/Applications/KestremDM.app`, not on the dev
  server, and UI claims are read back from the accessibility tree plus a pixel measurement.

## 2026-12-22 — G6: a day group's size is what the rows hold

Claim: the day header summed each row's *declared* size (`totalBytes ?? downloadedBytes`), so a failed
row that fetched 25 MB of a declared 100 MB was counted as 100 MB.

Evidence before the change (Windows 0.4.3, real rows): completed 64 MB + failed 25-of-100 MB rendered
`Today 2 · 164 MB`, while the rail's Library total for the same rows read `89 MB`.

Fix: `groupByDay()` in `app/src/library.ts` now carries `bytes` per group, summed with `bytesOf()`
(the rule `library.ts` already used for the rail: completed → `totalBytes`, anything else →
`downloadedBytes`). Both views render `formatBytes(g.bytes)`; no component re-sums anything.

Verification (macOS, installed bundle, real downloads from a local Range server):

| Step | Result |
|------|--------|
| honest download, 8 segments | `[Completed] 64.00 MB / 64.00 MB`, 8 segs (0 stolen), exit 0 |
| mirror that 429s after 25 MiB | `[Failed] 24.69 MB / 100.00 MB`, exit 1, row holds 25,886,720 B |
| list view header | `Today 4 · 88.69 MB` |
| telemetry view header | `Today 4 · 88.69 MB` |
| arithmetic | 67,108,864 + 25,886,720 = 93,323,264 B = 88.69 MiB |
| old rule would have read | 67,108,864 + 104,857,600 = 164 MB |
| `tsc --noEmit` | exit 0 |

## 2026-12-22 — G8: a range removes as one act

| Step | Result |
|------|--------|
| select 2 rows with ⇧↓ | toolbar announces `2 downloads selected` |
| Remove | exactly one toast `Removed 2 downloads from the queue`, one Undo, one Dismiss |
| list after remove | `All downloads 46`, Today group gone |
| DB after remove | 50 → 46 rows |
| Undo inside the 6 s window | `All downloads 48`, Today group back with both rows |

## 2026-12-22 — gates

| Gate | Command | Result |
|------|---------|--------|
| G1 | `cargo test -p kestrem-engine` | 138 passed, 0 failed, 1 ignored, 16.19 s |
| G2 | `cargo test -p kestrem-cli` | 3 passed, 0 failed, 0.03 s |
| G3 | `tsc --noEmit` | exit 0 |
| G5 | installed bundle, 1280×800 window | list, rail tree, day groups, telemetry all paint |
| G7 | disk bar fill vs used/total | fill 195 px of 366 px = 53.3 %, used/total = 53.3 % — agrees |

## 2026-12-22 — O1: the retry column stopped ending under the scrollbar

| Step | Result |
|------|--------|
| before | rightmost table ink 2507 device px, thumb starts 2514 → 7 px gap (3.5 pt) |
| change | `padding-right: 12px` on `.k-seglist`, which holds both the sticky header and the rows |
| after | rightmost table ink 2483, thumb still 2514..2523 → 31 px gap (15.5 pt) |

## 2026-12-22 — a claim the snapshot could not support

`MainView` printed "Browser extension connected" whenever `bridgeListening` was true — that is, when
the local socket bound. Chrome's `Default/Extensions` on this machine is empty and the label still
appeared. It now reads `Extension bridge listening · :9420`, which is exactly what the snapshot knows.

## 2026-12-22 — A8: closing the window killed the download

Tray menu existed (Show / Call mode / Pause all / Quit) but nothing intercepted `CloseRequested`, so
⌘W ended the process: measured `pgrep` empty and System Events reporting no such process.

Fix: `CloseRequested` → `prevent_close()` + hide; `RunEvent::Reopen` (macOS) shows it again; Quit is
the tray item or ⌘Q.

| Step | Result |
|------|--------|
| ⌘W | pid 33043 still alive, 0 windows, bridge still bound on 127.0.0.1:9420 |
| `open -a` (dock click) | window back at 224,104, same pid |

## 2026-12-22 — frozen decisions

- O2 keeps `done` in the SPEED column: the muted row and the hidden bar do not say "finished", the
  word does. Recorded in `features.md`.
- O3 was already correct in the tree (one hairline at zero, no grid when idle) — closed by
  observation, not by a change.
- P4 stays `partial`: the native-host manifest and the bridge are verifiable here, an extension
  handshake is not (no unpacked extension exists on this machine).
- P3 (WiX MSI) and P5 (winget CLA) stay blocked outside the code: non-ASCII profile path and a CLA
  only the owner can sign.

## 2026-12-22 — G6 checked on the other platform, and the MSI that used to fail

Pushed `4304215`, pulled it on Windows, rebuilt the app there and ran it. The same two rows that
used to read `Today 2 · 164 MB` now read:

| Surface | Text |
|---------|------|
| day header | `Today 2 · 89 MB` |
| rail Library | `89 MB` |

64 MiB finished + 24.69 MiB of 100 MiB failed is 88.69 MiB, so the two surfaces finally agree with
each other and with the disk. That closes G6 on Windows as well as macOS.

Rebuilding there first meant fixing the toolchain, which is not the toolchain the notes assumed:
`rustc -V -v` says `host: x86_64-pc-windows-gnu`, so a plain `cargo build` wants gcc/ar/as/ld/dlltool,
and mingw's `ar` cannot open a cache under `C:\Users\𓂀\...`. A portable w64devkit on `PATH` plus a
robocopy of `CARGO_HOME` to `C:\kdm\cargo` produced a clean release build (1m50s) and the binary runs
(pid 26868, bridge on :9420, window renders).

With the build working, `--bundles msi` stopped failing: candle and light both succeed from the ASCII
path and produce `KestremDM_0.4.3_x64_en-US.msi`, 8,568,832 B,
sha256 `3A9012E24E9B361F619B0387103AFA5B34B80299B2C9B739250A66630A3B6E7C`. P3 is therefore a
path problem, not a WiX problem. What remains out of reach here is the install itself: the MSI is
per-machine, `msiexec /i /qn` returns 1925 "you do not have sufficient privileges" in this unelevated
session, so the payload was verified with `/a` extraction instead (`kestrem-app.exe`, 19,639,296 B).

P5 (winget) is unchanged: the CLA is the owner's to sign.

## 2026-12-22 — P4: the extension's host contract, exercised rather than assumed

The manifest was installed and the socket was bound, but nobody had ever run the conversation Chrome
runs. Chrome invokes the host binary with a `chrome-extension://…` argument and speaks length-prefixed
JSON over stdio; `main.rs` keys off exactly that argument, so it can be driven from a script.

| Step | Result |
|------|--------|
| send `{"type":"pair"}` to `/Applications/KestremDM.app/Contents/MacOS/kestrem-app chrome-extension://blbecafoclfijjnlihnapiiaagenholf/` | `{"ok":true,"bridgePort":9420,"running":true,"token":"ks_470fe…","version":"0.4.3"}`, exit 0 |
| compare to `bridge.token` on disk | same string, 35 chars |
| `POST /download` with `X-Kestrem-Token`, body `{url:"http://127.0.0.1:8101/one.bin"}` | 200, row queued with one segment |
| wait, hash the result | `~/Downloads/nmprobe.bin` 1,048,576 B, sha256 `59e3e663…b19e` — identical to the source |
| clean up | file removed, row deleted, `downloads` back to 46 |

What this does not prove is Chrome loading `extension/` unpacked and its service worker calling
`sendNativeMessage` itself; that step needs a browser session with the extension installed.

## 2026-12-22 — G7 by arithmetic, and one token that failed it

The contract asks for computed ratios, not screenshots, so: 64 custom properties declared, 59
referenced, and the only three without a `:root` definition (`--i`, `--n`, `--tt-ms`) are set inline
by `ui.tsx` and `App.tsx`, so nothing silently falls back.

Dark `--text-3` was #474e5e — **2.33:1** on `--ink-1` and 2.23:1 on `--ink-2`, under the 3:1 floor
the same spec sets for secondary ink. It paints axis labels, the `■ done` legend and hints, so it is
read, not decoration. Changed to #5f6779: 3.43:1 / 3.28:1, still well below `--text-2` (4.15) so the
third tier stays a third tier. Verified present in the built stylesheet
(`dist/assets/index-CHMQlH00.css`: `--text-3:#5f6779` dark, `#7b8290` light).

Everything else clears its target: text-0 17.97, text-1 9.13, text-2 4.15, accent 11.07, bad 7.10,
good 11.91, warn 10.44 on the dark canvas; light rail text-3 3.86.

Caveat recorded honestly: the screenshot that would show the new tertiary ink could not be taken —
`CGSSessionScreenIsLocked` came back true, so the desktop is locked and CU cannot observe the app.
The change is verified in the built CSS and by arithmetic, not yet by eye.

## 2026-12-22 — cycle close: what is left, and why

| Item | State |
|------|-------|
| G1 engine | 138 passed, 0 failed, 1 ignored (16.19 s) |
| G2 cli | 3 passed, 0 failed |
| G3 tsc | exit 0 |
| G4 hash round-trip | pass (earlier run, 64 MiB / 8 segs, identical sha256) |
| G5 painted UI | pass — captured at 224,104,1280,800 (2560×1600 @2x) from the installed bundle, both views |
| G6 day bytes | pass on macOS and Windows, both `2 · 89 MB` |
| G7 contrast | pass by arithmetic; one token raised from 2.33:1 to 3.43:1 |
| G8 bulk remove | pass, one toast / one Undo / 4 rows |
| P3 MSI | builds and packages; install needs elevation |
| P4 extension | host handshake + bridge download verified end to end |
| P5 winget | blocked — CLA must be signed by the owner |

Two things only the owner can move: the CLA reply on
`microsoft/winget-pkgs#511778`, and unlocking this Mac so the new tertiary ink can be eyeballed
once before it is called done.

## 2026-12-22 — the locked desktop unlocked, and the ink was measured

The screen came back, so the outstanding visual check could run on the installed bundle rather than
on arithmetic alone. Telemetry view, 2560×1600 for a 1280×800 window, histogram of every exact RGB in
the frame:

| colour | pixels | token |
|--------|--------|-------|
| (244,246,251) | 35,551 | `--text-0` #f4f6fb |
| (171,178,196) | 7,697 | `--text-1` #a9b2c6 |
| (109,116,134) | 11,446 | `--text-2` #6b7488 |
| **(96,103,119)** | **6,267** | **`--text-3` #5f6779 (new)** |
| (71,78,94) | **0** | `--text-3` #474e5e (old) |

The tertiary ink is on screen as the token declares it (1–2 units of PNG rounding), and the old
value does not appear anywhere in the frame. The three known inks land on their exact hex values in
the same capture, so the two-unit difference is the colour pipeline, not a wrong token.

Also visible in the same frame: the inspector's RT column ends 31 device px clear of the scrollbar
thumb, and the footer reads `Extension bridge listening · :9420` rather than claiming a browser.

## 2026-12-22 — the Windows tray finally carries a picture

"Closing the window should put the app in the tray" had been reported pass on the strength of a live
process and a `tray_icon_app` window. That is not the contract: the user who closes the window needs
an icon to click. On Windows the entry was being added with no bitmap, because
`app.default_window_icon()` is only `Some` when the config gives the *window* an icon, and this
config only lists `bundle.icon`. `b17ccbd` falls back to `icons/32x32.png` through
`Image::from_bytes` (which needs the `image-png` feature on `tauri 2.13`) and, on Windows only, sets
`show_menu_on_left_click(false)` so left click means "show the window" and right click means "menu".

Measured on the rebuilt exe (`4365D6A8…C4AB4`, 19,480,576 B, deployed over
`%LOCALAPPDATA%\KestremDM\kestrem-app.exe`, hash equal at both paths):

| check | result |
|-------|--------|
| `CloseMainWindow()` | True, pid 31304 still alive |
| window after close | `Tauri Window | KestremDM | vis=False` + `tray_icon_app` present |
| bridge | `:9420` Listen |
| notification area | `NotifyItemIcon` button "KestremDM — Idle" |
| icon bitmap | `IconSnapshot` = 1,362 B PNG, `89 50 4E 47` |
| icon decode | stderr empty — no `tray icon decode failed` |

Two lessons went into `spec.md` (W1). First, a tray *window* is not a tray *icon*; the contract is a
`NotifyItemIcon` with a snapshot, which is why the registry's `NotifyIconSettings\…\IconSnapshot`
is the cheapest hard evidence. Second, the earlier "there is no icon" reading was taken on the wrong
shell: `omni_device_use` binds the PIP desktop by default, and that taskbar is not the one the app
registers into. Only after `gcu.switchDesktop('main')` did the entry appear.

Left open: the left-click restore was not exercised this round, because input authority stayed
paused while the desktop was in use. The handler is unchanged from `d6cdf94` (toggle on
`TrayIconEvent::Click{Left,Up}`), and the same code path is what brings the window back on macOS.

## 2026-12-22 — the tray click was exercised, both directions

The previous entry left one line open because input authority was paused. It is closed now, without
taking the desktop: the shell delivers a tray click to the app as `WM_USER_TRAYICON` (6002) with the
button message in `lParam`, so the message itself can be posted to the `tray_icon_app` window and the
real handler runs — `get_tray_rect`, the winit event, `TrayIconEvent::Click{Left,Up}`, the toggle.

| step | measurement |
|------|-------------|
| post 6002 / `WM_LBUTTONUP` on a visible window | `vis=True` → `vis=False` |
| post it again | `vis=False` → `vis=True`, rect `-7,-7 1721×1033` |
| process after both | `Responding=True`, pid 21332, `:9420` Listen |

So left click is a toggle in both directions, and the window that comes back is the same window at
the same rect.

Not measured: the right-click menu. Posting `WM_RBUTTONUP` (0x0205) produced no `#32768` popup
window and left the app responsive — `TrackPopupMenu` needs the foreground, which a posted message
from another process does not carry. That one needs a real mouse and is left to the owner.

## 2026-12-22 — the exe I deployed painted Chromium's error page

Deployed the release binary, launched it, captured the window with `PrintWindow(PW_RENDERFULLCONTENT)`
and got "Hmmm… can't reach this page / localhost refused to connect / ERR_CONNECTION_REFUSED". The
app was alive, the bridge was listening, and nothing had failed to build — the binary was simply a
**dev** binary: `tauri`'s build script sets `cfg(dev)` whenever the `custom-protocol` feature is
absent (`tauri-2.13.0/build.rs:260-265`), and this crate never declares it, so `devUrl`
(`http://localhost:1420`) is what `generate_context!` embeds.

| build | bytes | sha256 | window |
|-------|-------|--------|--------|
| `cargo build --release -p kestrem-app` | 19,480,576 | `4365D6A8…C4AB4` | `ERR_CONNECTION_REFUSED` |
| `npx tauri build --bundles msi` | 19,884,544 | `5BF4BB5A…CA18A4` | rail + `Today 2 · 89 MB` |
| `cargo build --release --features tauri/custom-protocol` | 19,884,544 | `5BF4BB5A…CA18A4` | same |

The third row matters more than the first: the documented command now reproduces the packaged
binary byte for byte, so a Windows build can be trusted without going through WiX. `Agents.md` §3
carries the warning; the 400,288 B difference is the frontend the dev build does not embed.

The tray results from earlier today were measured on the 19,480,576 B binary, so they were re-run on
the packaged one (pid 4760, `5BF4BB5A…CA18A4`): `CloseMainWindow()` True, `vis=False`, tray window at
`264188`, first click `vis=True`, second click `vis=False`, bridge on `:9420` throughout. The
`ERR_CONNECTION_REFUSED` screenshots are not used as UI evidence.

## 2026-12-22 — it opened as the work area, not as a window

The owner's complaint was exact: download managers do not open full screen. On Windows this one did.

Chain of measurements, each one correcting the last guess:

| what I assumed | what the machine said |
|----------------|------------------------|
| the window is maximized because of the config | `is_maximized()` true inside `setup`, outer `2582x1550` device px — but `tauri.conf.json` said `1120x660`, `maximized: false` |
| sizing it in `setup` will fix the size | `set_size(LogicalSize(1120,660))` produced outer `1135x697` — the logical size landed 1:1 as device pixels |
| `PhysicalSize(w * scale)` with `scale_factor()` will fix that | `scale_factor()` reads `1.5` at that point, yet the result was identical: the size is applied before the window has settled |
| maybe the launcher maximized it | same result from `Start-Process -WindowStyle Normal` and from `explorer.exe` |

Fix, in `lib.rs` `setup`, Windows-only: `unmaximize()`, then set `PhysicalSize` computed from
`monitor.size()` — 66% x 62% of the panel — then `center()`. Measured on the deployed build
(pid 32064, `E9146828…976F`, 19,877,888 B): `IsZoomed` False, outer `1712x1048`, client `1690x992`
(`1127x661` logical), at `283,163` on a 2560x1600 panel at 150%, and the whole UI — rail with
Library/Disk/Queue, four filters, both rows, footer `Extension bridge listening · :9420` — fits
inside it.

`tauri.conf.json` moved from `1280x800 / min 940x600` to `1120x660 / min 900x520` so both
platforms open at the same compact size; on macOS the config is honoured as-is, so that machine
will pick the new size up on its next rebuild.

macOS picked the same size up from the config alone (no Windows-only code runs there): rebuilt
`ab02bbc`, installed to `/Applications/KestremDM.app` (20.72 MiB, binary 21,289,360 B), launched —
pid 52342, window `304,245 1120x660` via `System Events`. At that size the telemetry view still
works: the rail is a scroll container (`overflow-y:auto; min-height:0`, the comment in `theme.css`
records the same bug on a short window), and the queue list scrolls under it.

## MSI re-cut with the compact window

The 22:15 MSI predated `ab02bbc`, so the payload still carried the full-screen binary.
Re-ran `pwsh tools\build-windows.ps1 -Bundles msi`:

| artifact | bytes | sha256 |
| --- | --- | --- |
| `KestremDM_0.4.3_x64_en-US.msi` | 8,667,136 | `E27766A9…30A4` |
| build output `kestrem-app.exe` | 19,877,888 | `652FEE58…1806` |
| MSI `/a` payload `kestrem-app.exe` | 19,877,888 | `E488E6D9…C734` |

Payload hash differs from the build output because cabbing rewrites the file; the
proof that matters is behavioural. Launched the `/a`-extracted exe on its own
(pid 7412): `IsZoomed=False`, pos `283,163`, outer `1141x699` virtual = `1712x1048`
device px, `/health` port 9420 in `Listen` — same geometry as the workspace build.
Then replaced `%LOCALAPPDATA%\KestremDM\kestrem-app.exe` with that payload
(`E488E6D9…C734`) and relaunched (pid 3544).

## P4 closed: the extension in a real browser, and the bug that showed up

Loading the unpacked extension in Chrome for Testing 139 (`--load-extension`, temp profile,
CDP on 9333) surfaced a defect that the earlier host-side P4 test could not see: the extension
never reached the bridge. Every call died on Chrome's Local Network Access check —

```
Access to fetch at 'http://127.0.0.1:9420/health' from origin 'chrome-extension://blbecafo…'
has been blocked by CORS policy: Permission was denied for this request to access the
`unknown` address space.
```

Pairing still worked (`sendNativeMessage` is not a web fetch), so the extension looked healthy
while every download silently fell back to the browser: `chrome.downloads` ended `interrupted /
SERVER_BAD_CONTENT`, DB row count unchanged. Tried and rejected: `targetAddressSpace:'local'`
on the fetch, `localhost` instead of `127.0.0.1` — all three blocked, no manifest permission
lifts it.

Fix: the bridge hop moves into the native-messaging host, which is a plain process with no LNA.
`native_host.rs` gained a `bridge` request (GET/POST, path must start with `/`, token read from
`bridge.token`, 800 ms connect / 10 s read, chunked decoding as a fallback); `background.js` and
`popup.js` now call `bridgeCall()` instead of `fetch()`. 8 host unit tests pass, including two
that drive a real one-shot TCP stub.

Verified in the browser, fresh profile:

| step | result |
| --- | --- |
| download `kdm-ext-test4.bin` (5 MiB) fired from the page | Chrome's own entry erased — `chrome.downloads.search` returns `[]` |
| engine task | `status completed`, `totalBytes 5,242,880` |
| file at `C:\Users\…\Downloads\kdm-ext-test4.bin` | 5,242,880 B, sha256 `9201b58f…6254` = source hash |
| popup badge | `ONLINE · 0.0 MB/s`, `PAIRED · AUTO` |

Two build notes from this cycle: `cargo test` on this box needs a `libgcc_eh.a` shim (w64devkit
ships GCC 16, which folded the EH objects into `libgcc.a`, while rustc still passes `-lgcc_eh`);
an empty archive next to `libgcc.a` satisfies the link. And Chrome caches extension scripts per
profile — a stale `background.js` kept running after a plain restart, so a fresh `--user-data-dir`
is required when the extension itself changed.

MSI rebuilt from `c4cab09` (`655517F5…970F`, payload 19,894,272 B) and the payload itself was
launched: `IsZoomed=False`, pos `283,163`, outer `1141x699` virtual, bridge 9420 listening.
`%LOCALAPPDATA%\KestremDM\kestrem-app.exe` now holds that same payload.

Still open on the Apple Silicon box: the macOS build predates `c4cab09`, so its native host has no
`bridge` message and the extension there would still fall back to the browser. The Mac environment
reported offline when this was attempted, so it is queued, not forgotten.

## macOS rebuilt at 7c8e02e, and the host tunnel verified on this box

`pulled 7c8e02e`, built with the usual SDK/Cc flags: `KestremDM.app` 20.73 MiB, binary
21,432,192 B. Installed over `/Applications`, launched, pid 75122, window `304,245 1120×660`.

The native host now answers `bridge` here too — the same binary, invoked the way the browser
invokes it (`chrome-extension://…` as argv[1], 4-byte little-endian framed JSON on stdio):

| request | reply |
| --- | --- |
| `{"type":"pair"}` | `{"ok":true,"token":"ks_470fec…","bridgePort":9420,"running":true,"version":"0.4.3"}` |
| `{"type":"bridge","method":"GET","path":"/health"}` | `{"ok":true,"status":200,"body":{"activeDownloads":0,"callMode":false,"ok":true,"totalSpeedBps":0}}` |
| `{"type":"bridge","path":"health"}` | `{"ok":false,"error":"Bridge path must start with /"}` |

End to end through that hop: `POST /download` for a 2 MiB file → task `completed`,
`totalBytes 2,097,152`, destination sha256 `af5c0364…7006cb` = source. Row and file removed
afterwards, DB back to 46.

## Media coverage: 48 page-first hosts, cookies and playlists opt-in, real file on the row

Asked for: "download videos from all social media platforms — X, YouTube, Threads, Instagram".
The gap was not the engine (it already hands page URLs to yt-dlp) but who qualifies, and what
happens to a login wall or a playlist.

**Extension.** `PAGE_FIRST_HOSTS` 15 → 48 (threads.net/.com, douyin, kuaishou, weibo, t.me,
pinterest, snapchat, linkedin, vk, ok.ru, rumble, odysee, kick, youku, iqiyi, v.qq, ixigua,
nicovideo, bandcamp, mixcloud, audiomack, xhslink, zhihu, b23.tv, acfun). `sendToKestrem` now
decides `stream` from `isPageFirst(url)` itself, so the popup's *send this tab* and the overlay
button cannot disagree. Harness over the real file: **14/14 cases, 48 hosts** — including
`notyoutube.com` and `example.com/video.mp4` staying on the plain-HTTP path.

**Engine.** `SavedSettings` += `streamCookieBrowser` (sanitized to 8 yt-dlp browser names) and
`streamPlaylist`; `download_stream`/`probe_stream` pass `--cookies-from-browser` (both, since a
private video must also pass the probe) and `--yes-playlist`. New `set_stream_options` is a
Tauri command and `POST /api/stream-options`. Measured through the bridge on this Mac:

| POST /api/stream-options | snapshot |
| --- | --- |
| `{"cookieBrowser":"Chrome","playlist":true}` | `streamCookieBrowser: "chrome"`, `streamPlaylist: true` |
| `{"cookieBrowser":"netscape","playlist":false}` | `None`, `false` (rejected, not stored) |

`settings.json` after the second call carries both keys; `cargo test -p kestrem-engine` 142
passed (was 141: `cookie_browser_keeps_only_names_ytdlp_knows`). `yt-dlp --cookies-from-browser
firefox` on this box answers *could not find firefox cookies database* — the flag is accepted,
and an absent profile surfaces as a task error rather than a silent fallback.

**The row now describes the file.** First real grab through the bridge
(`youtube.com/watch?v=jNQXAC9IVRw`) finished as `252,182 B`, `www.youtube.com_stream.mp4`, while
the file on disk was `Me at the zoo.mp4`, 475,990 B. Cause: yt-dlp's progress line counts the
video-only stream before ffmpeg merges audio, and nothing afterwards corrected the row.
`download_stream` now asks for `after_move:filepath` through `--print-to-file` and returns that
path; `run_stream_task` takes filename, totalBytes, downloadedBytes and `destination` from the
file. Re-run after the fix:

| field | value |
| --- | --- |
| status | `completed` |
| filename | `Me at the zoo.mp4` |
| totalBytes / downloadedBytes | 475,990 / 475,990 |
| destination | a file, 475,990 B on disk |

Gates on this tree: G1 142 passed / 0 failed (16.18 s), G2 3 passed, G3 `tsc --noEmit` clean.
Build `KestremDM.app` 20.79 MiB, `kestrem-app` 21,369,744 B sha256 `88eb025a…`; installed over
`/Applications` and relaunched before the table above was measured. Commits `bdfd49c` (code).

**Still open.** yt-dlp and ffmpeg are not bundled: the engine finds Homebrew's copies here
(`/opt/homebrew/bin`), and `brew install yt-dlp` was required on this Mac to get the numbers
above. A clean Windows box has neither, so the first stream there fails with "yt-dlp not found"
until they are installed or shipped as sidecars. Windows MSI has not been rebuilt from
`bdfd49c` — that environment is not online in this session.

## Shipped media tools beat PATH, and Settings says which copy is running

`find_binary` searched `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin`, then PATH — so a
bundled yt-dlp would have been ignored on any machine that also had one. It now checks the
executable's own folder first (`<exe>/<name>`, `<exe>/sidecars/<name>`, and on macOS
`Contents/Resources[/sidecars]`), then falls back to the old order. `SidecarStatus` gained
`ytDlpPath` / `ffmpegPath`, printed in Settings → Media under *Sign in as*, so "missing" is a
reason instead of a guess.

| step | `sidecars.ytDlpPath` |
| --- | --- |
| this Mac, stock | `/opt/homebrew/bin/yt-dlp` |
| stub dropped at `…/Contents/Resources/sidecars/yt-dlp`, relaunch | `/Applications/KestremDM.app/Contents/Resources/sidecars/yt-dlp` |
| stub deleted, relaunch | `/opt/homebrew/bin/yt-dlp` |

G1 143 passed (added `sidecar_status_names_the_path_it_found`), G3 clean, bundle 20.80 MiB.
Still not shipped inside the bundle: the binaries themselves (~17 MB yt-dlp, ~80 MB ffmpeg) add
that much to every installer, so the decision to include them is the owner's, not a default.

## winget CLA closed on the fourth phrasing, not the third

`license/cla` had sat `queued` since 16:36:59Z with three agreements posted (two company-form,
one personal). Posting the company form once more at 18:16 — same text, a fresh comment — made
the check run start and finish in the same second: `success`, `completed_at 2026-12-22T18:16:43Z`.
The service was not waiting on wording; the earlier runs were stuck in the queue and a new
comment re-enqueued them. Labels afterwards: `Azure-Pipeline-Passed`, `Validation-Completed`,
`Needs-Attention`, `New-Package` — `Needs-CLA` and `Needs-Author-Feedback` both gone, PR
`MERGEABLE`. What remains is maintainer review, not author action.

## Windows MSI from f1bc818: compact window, sidecars found by the app, a real video downloaded

Built on DESKTOP-QD7GLM5 with the only trusted command (`pwsh -NoProfile -File tools\build-windows.ps1`
then `-Bundles msi`). Toolchain now reports `host: x86_64-pc-windows-msvc`; the libgcc_eh.a shim was
not needed this run.

| artifact | size | sha256 |
| --- | --- | --- |
| `kestrem-app.exe` | 20,005,888 B | `26908ABD…` (first run) / `888F52A0…` (msi run) |
| `KestremDM_0.4.3_x64_en-US.msi` | 8,712,192 B | `36B24DA6…DD77` |
| payload from `msiexec /a` | 20,005,888 B | `6AF8DEEC…1409` |

The two exe hashes differ between runs at identical size — the PE carries a build timestamp — so
size is the invariant here, and 20,005,888 B is above the 19,700,000 B floor that separates a real
release binary from the dev one.

Installed by copying the extracted payload over `%LOCALAPPDATA%\KestremDM\kestrem-app.exe` and
launching it:

| check | result |
| --- | --- |
| window | `zoomed=False`, rect `424,244 1712×1048` device px |
| bridge | `/api/snapshot` answers with `streamCookieBrowser`, `streamPlaylist` |
| sidecars before | `ytDlpAvailable:false, ffmpegAvailable:false` |
| sidecars after dropping `yt-dlp.exe` + `ffmpeg.exe` into `%LOCALAPPDATA%\KestremDM\sidecars` | both `true`, paths point at that folder — with the `𓂀` profile path in them |
| close button | `WM_CLOSE` → process alive, main window `vis=False` |
| YouTube through `/download` (`stream:true`) | `completed`, `Me at the zoo.mp4`, 475,990 / 475,990, `ondisk=475990` |

The sidecar folder is the answer to "a clean Windows box has no yt-dlp": `yt-dlp.exe` 23,676,803 B
(release 2026.12.12) and `ffmpeg.exe`/`ffprobe.exe` from gyan.dev essentials (ffmpeg 9.1) sit in
`sidecars\`, and `find_binary` prefers them. They are **not** inside the MSI yet — that is a
packaging decision (about 245 MB uncompressed), not a code one.

Caveat worth keeping: driving the window with `ShowWindow` from a script restored a *different*
top-level window (a 22×22 helper) at one point, and a later `SW_RESTORE` on the right handle
maximized it. The compact geometry above was measured after a clean restart, which is the only
state the app itself creates.

## The MSI now carries yt-dlp and ffmpeg

"Add the yt-dlp/ffmpeg for it" — done for Windows packaging, not just for this box's
`%LOCALAPPDATA%\KestremDM\sidecars`.

How: the binaries are 245 MB, so they stay out of git. `tools/fetch-sidecars.ps1` fetches them into
the gitignored `app/src-tauri/vendor/`, and `app/src-tauri/tauri.windows.conf.json` maps

```json
"bundle": { "resources": {
  "vendor/yt-dlp.exe": "sidecars/yt-dlp.exe",
  "vendor/ffmpeg.exe": "sidecars/ffmpeg.exe",
  "vendor/ffprobe.exe": "sidecars/ffprobe.exe" } }
```

The destination is relative to the install directory, which is exactly `<exe>/sidecars` — the
first place `find_binary` looks. Windows-only via the platform config file, so the macOS bundle is
untouched. `build-windows.ps1 -Bundles msi` now runs the fetch first (`-SkipSidecars` opts out);
the fetch is idempotent and refuses a file under a size floor, because a truncated yt-dlp.exe still
"exists" and would be bundled happily.

Measured:

| artifact | before | now |
| --- | --- | --- |
| MSI | 8,712,192 B | **112,836,608 B** (107.61 MiB) |
| sha256 | `36B24DA6…DD77` | `8499F95E…72C7` |
| payload | `kestrem-app.exe` only | plus `sidecars\yt-dlp.exe` 23,676,803 B, `ffmpeg.exe` 110,590,976 B, `ffprobe.exe` 110,374,912 B |

Proof the shipped copies are the ones used, not this machine's leftovers: renamed
`%LOCALAPPDATA%\KestremDM\sidecars` away, ran the `/a`-extracted `C:\kdm\msi_x3\PFiles\KestremDM\kestrem-app.exe`,
and the snapshot reported

```
ytDlpPath  C:\kdm\msi_x3\PFiles\KestremDM\sidecars\yt-dlp.exe
ffmpegPath C:\kdm\msi_x3\PFiles\KestremDM\sidecars\ffmpeg.exe
```

then downloaded `youtube.com/watch?v=jNQXAC9IVRw` through it: `completed`,
`Me at the zoo.mp4`, 475,990 / 475,990, `ondisk=475990`. The extracted payload was afterwards
copied over `%LOCALAPPDATA%\KestremDM` (exe + `sidecars\`) and the same snapshot reported those
paths, so the dev copy matches what the MSI installs.

Licensing, stated plainly: gyan.dev's "essentials" ffmpeg is a **GPL** build, and yt-dlp is
Unlicense/Public Domain but shells out to ffmpeg. Redistributing the installer now means shipping
GPL ffmpeg, which obliges us to offer its corresponding source. If that is not wanted, the
alternative is an LGPL ffmpeg build (`ffmpeg-release-lgpl` from the same source) — the merge path
this app uses does not need GPL-only components.

macOS is still not bundling them: `KestremDM.app` remains 20.8 MiB and relies on Homebrew or a
`Contents/Resources/sidecars` drop. Doing it there needs the same vendor mapping in a
`tauri.macos.conf.json` plus a decision about a 245 MB dmg — the user has only asked for the
Windows build so far.

## The macOS app carries yt-dlp and ffmpeg too

Same shape as Windows: `tools/fetch-sidecars.sh` fills the gitignored
`app/src-tauri/vendor/`, and `app/src-tauri/tauri.macos.conf.json` maps it

```json
"bundle": { "resources": {
  "vendor/yt-dlp": "sidecars/yt-dlp",
  "vendor/ffmpeg": "sidecars/ffmpeg",
  "vendor/ffprobe": "sidecars/ffprobe" } }
```

`bundle.resources` lands under `Contents/Resources/`, so the destination is
`Contents/Resources/sidecars/` — the path `find_binary` checks second, right after
`Contents/MacOS/`. `tools/build-macos.sh` runs the fetch before bundling
(`SKIP_SIDECARS=1` skips it for a UI-only loop). Fetches have size floors and are
idempotent, so a re-run costs nothing.

Which binary: Homebrew's ffmpeg is a 90-library tree and cannot be copied into a
bundle, so the script takes the statically linked arm64 build from
`eugeneware/ffmpeg-static` b6.1.1 (ffmpeg 6.0) and yt-dlp's own `yt-dlp_macos`.
`uname -m` picks `-arm64` or `-x64` for the ffmpeg pair.

Measured:

| | before | now |
| --- | --- | --- |
| app bundle | 20.82 MiB | **143.87 MiB** |
| `Contents/Resources/sidecars/` | absent | `yt-dlp` 37,929,376 B, `ffmpeg` 45,568,216 B, `ffprobe` 45,528,808 B |
| signature | ad-hoc | `codesign --verify --deep --strict` → `valid on disk`, `satisfies its Designated Requirement` |

Runtime, `/Applications/KestremDM.app`, from `/api/snapshot`:

```
ytDlpPath  /Applications/KestremDM.app/Contents/Resources/sidecars/yt-dlp
ffmpegPath /Applications/KestremDM.app/Contents/Resources/sidecars/ffmpeg
```

Those paths are the bundled copies, not `/opt/homebrew/bin` — `find_binary` prefers
the executable's own neighbourhood, and the assertion is the reported string, not a
guess. Both binaries execute out of the signed bundle:

- `sidecars/ffmpeg -version` → `ffmpeg version 6.0`
- `sidecars/yt-dlp -f "bv*[height<=240][ext=mp4]+ba[ext=m4a]" --ffmpeg-location …` →
  `[download] … f395.mp4`, `[download] … f258.m4a`, `[Merger] Merging formats into
  "/tmp/kdm-merge2.mp4"`, result 38,487,634 B, probe reports `av1` + `aac`. A forced
  separate-stream download is the only case that actually proves the merger runs.
- Through the app's own pipeline, `watch?v=aqz-KE-bpKQ`: `active` while pulling
  701,544,095 B of video and 30,767,611 B of audio, then `completed`,
  `Big Buck Bunny 60fps 4K - Official Blender Foundation Short Film.mp4`,
  732,500,502 / 732,500,502, destination is that file, on disk 732,500,502 B,
  probe `av1 3840×2160` + `aac`. Window still opens compact at `304,245 1120×660`.

Licence, unchanged from the Windows note but sharper for macOS: this ffmpeg 6.0 build
is configured `--enable-gpl --enable-nonfree`, i.e. GPL v3 plus components that may
not be redistributed at all. That is fine for a local build; it is not fine to post a
dmg. Before shipping one, swap the ffmpeg pair for an LGPL build (yt-dlp only needs
the muxer) or build our own with `--disable-nonfree`; the app's merge path uses no
GPL-only component. Windows ships gyan.dev essentials (GPL, no nonfree) and needs only
the corresponding-source offer.

## LGPL, not GPL: the ffmpeg we ship is our own build

The first macOS bundle carried ffmpeg-static's arm64 binary, configured
`--enable-gpl --enable-nonfree`. Nonfree components may not be redistributed at
all, so that binary could never leave this machine inside a dmg. Windows had the
milder version of the same problem: gyan.dev's essentials is GPL and obliges us to
offer corresponding source.

Both replaced:

- **Windows** — `tools/fetch-sidecars.ps1` now takes BtbN's
  `ffmpeg-master-latest-win64-lgpl.zip`. `ffmpeg -version` shows
  `--enable-version3` with no `--enable-gpl` / `--enable-nonfree`.
  `ffmpeg.exe` 139,506,176 B, `ffprobe.exe` 139,287,040 B.
- **macOS** — built from ffmpeg 7.1.1 source here with
  `--disable-gpl --disable-nonfree --disable-debug --disable-doc --enable-static
  --disable-shared`; `ffmpeg -hide_banner -L` answers "GNU Lesser General Public
  License … version 3" and `otool -L` lists only Apple frameworks, so there are no
  other copyright holders to satisfy. `ffmpeg` 21,372,136 B,
  `ffprobe` 21,280,376 B — the 45 MB each of the GPL build was mostly libraries
  this app never calls. Reproducible via `tools/build-ffmpeg-lgpl.sh` (which also
  `--publish`es the pair to the `sidecars-ffmpeg-lgpl-7.1.1` release, and is where
  `tools/fetch-sidecars.sh` downloads them from, so a clean checkout needs no
  local compiler run).

Because our build is smaller, the bundles shrank even with the same three tools:

| | GPL build | LGPL build |
| --- | --- | --- |
| macOS `.app` | 143.87 MiB | **97.67 MiB** |
| macOS `.dmg` | — | **62.79 MiB** (65,838,304 B) |
| Windows MSI | 112,836,608 B | **149,172,224 B**, sha256 `029525BD…F698` |

The MSI grew because BtbN's LGPL static build is larger than gyan's essentials;
that is the price of a licence that permits redistribution.

Runtime, both platforms, with the local sidecar folder moved out of the way so the
report has to come from the bundle:

- Windows, `C:\kdm\msi_x4\PFiles\KestremDM\kestrem-app.exe`:
  `ytDlpPath …\sidecars\yt-dlp.exe`, `ffmpegPath …\sidecars\ffmpeg.exe`; a stream
  download of `watch?v=9bZkp7q19f0` finished `completed`,
  `PSY - GANGNAM STYLE(강남스타일) M⧸V.mp4`, 154,899,111 / 154,899,111, on disk
  154,899,111 B, probe `vp9 1920×1080` + `opus`.
- macOS, `/Applications/KestremDM.app`: `…/Contents/Resources/sidecars/yt-dlp`,
  `…/sidecars/ffmpeg`, `codesign --verify --deep --strict` → valid on disk; same
  video through the app → `completed`, 154,899,106 / 154,899,106 B on disk, probe
  `vp9 1920×1080` + `opus`; window still `304,245 1120×660`.
- The installed copies on both machines were then overwritten with the MSI payload
  and the new `.app`, and both report the local install paths.

Still arm64-only: the `.app` is thin arm64, so there is no x86_64 ffmpeg asset yet
and `fetch-sidecars.sh` says so instead of quietly shipping a GPL one.

## Universal sidecars, and CI stops depending on a release upload

Today's earlier macOS asset was arm64-only, because the `.app` was arm64-only
while CI also ships an Intel dmg. Both are now universal:

- built ffmpeg 7.1.1 a second time for `x86_64` (`--enable-cross-compile --arch=x86_64
  --target-os=darwin --cc="clang -arch x86_64" --disable-x86asm`; nasm is not
  installed and this build only muxes) and joined the two slices with `lipo`
- `lipo -archs` on the shipped file → `x86_64 arm64`; both slices run
  (`./ffmpeg -version` and `arch -x86_64 ./ffmpeg -version` both report 7.1.1)
- `ffmpeg` 44,342,504 B, `ffprobe` 44,152,440 B; app **141.39 MiB**, dmg
  **82.58 MiB** (86,589,711 B, sha256 `333069f5…`)

`tools/build-ffmpeg-lgpl.sh` now takes `--universal` and `--out DIR` /
`--vendor`; `tools/fetch-sidecars.sh` resolves ffmpeg from three sources in order:
`KESTREM_FFMPEG_DIR`, the release asset, then a local build. That third path is
not theoretical — uploading 44 MB to this link kept dying, and GitHub left the
asset in `state: starter`, so the download 404s while the asset still lists its
full size. Verified both paths:

| path | command | result |
| --- | --- | --- |
| prebuilt dir | `KESTREM_FFMPEG_DIR=/tmp/uni tools/fetch-sidecars.sh --force` | `copy`, `ffmpeg 44342504 B`, `slices x86_64 arm64` |
| build fallback | `KESTREM_FFMPEG_BASE=https://example.invalid/none … --force` | reaches `build-ffmpeg-lgpl.sh`, produces the same 44,342,504 B universal pair |

So CI no longer trusts a binary asset. `release.yml` gained a `ffmpeg-lgpl` job
that builds the universal pair once on `macos-latest`, uploads it as an artifact,
and both mac matrix entries download it and hand it to `fetch-sidecars.sh` via
`KESTREM_FFMPEG_DIR`; the Windows entry runs `fetch-sidecars.ps1`. Before this,
any new tag would have produced installers with no media tools at all.

Runtime with the universal pair: `watch?v=aqz-KE-bpKQ` through the app →
`completed`, 732,500,486 / 732,500,486 B on disk, probe `av1 3840×2160` + `aac`.

Not verified this round: window geometry. The Mac sat at the login screen while
this ran, so `System Events` reported 0 windows and `screencapture` returned
black frames — the app was running headless behind the lock, which is also why
the 16:59 relaunch produced no visible window. The last measured geometry is
`304,245 1120×660` from the earlier build; the app source has not changed since
(only bundled resources did), but that is an argument, not a measurement.

Release assets: `v0.4.3` on GitHub still holds the pre-sidecar installers, because
re-uploading them from this connection is what kept failing. The next tag now
builds them with tools via CI. The `sidecars-ffmpeg-lgpl-7.1.1` release keeps
only `README.txt` and `COPYING.LGPLv2.1`; its binaries are built by the script.

## The NSIS installer, which is what winget points at

`build-windows.ps1` only ever produced the MSI by hand; the winget manifest
installer is the NSIS `-setup.exe`, and the published one is the pre-sidecar
5,241,354 B file. So the same source built as NSIS, sidecars included:

| | published v0.4.3 | built now |
| --- | --- | --- |
| `KestremDM_0.4.3_x64-setup.exe` | 5,241,354 B | **116,773,909 B** (111.36 MiB) |
| sha256 | `862513B7…D0B69` | `AF3ED17BC88CCED1…B35B7` |

Verified by installing it, not by reading the archive: `setup.exe /S` →
`%LOCALAPPDATA%\KestremDM` contains `kestrem-app.exe` 20,005,888 B,
`kestrem_app_lib.dll`, `uninstall.exe`, and `sidecars\` with `yt-dlp.exe`
23,676,803 B, `ffmpeg.exe` 139,506,176 B, `ffprobe.exe` 139,287,040 B. The
installed app then reported

```
ytDlpPath …\KestremDM\sidecars\yt-dlp.exe
ffmpegPath …\KestremDM\sidecars\ffmpeg.exe
```

and downloaded `watch?v=9bZkp7q19f0` through it → `completed`,
`PSY - GANGNAM STYLE(강남스타일) M⧸V.mp4`, 154,899,111 / 154,899,111. Window came
up compact, `IsZoomed=False` at `424,244 1712×1048`.

It is built and verified, not published: DPI-aware Win32 upload needs `gh`, and
this box has none, so the asset cannot go to `v0.4.3` from here. winget PR
#511778 still carries the old hash and will keep validating against the old file
until both the asset and the manifest's `InstallerSha256` / `InstallerUrl` /
`InstallerSwitches` size move together.

## Closing the public gap: v0.4.3 assets and the winget manifest

The two artifacts above were built and verified but could not leave the two
machines: the Windows box has no `gh`, and this Mac's uplink had been killing
≥20 MB uploads mid-stream (`state: starter`, API reporting a size that 404s). The
upload path was probed again rather than assumed, and it held, so both artifacts
are now on the release and the manifest follows them.

Transfer chain, each hop hashed: Windows NSIS → CDN → Mac → GitHub. The local
copy and the release download are byte-identical, which is the only claim worth
making about an upload:

| asset | size | sha256 (local = release download) |
| --- | --- | --- |
| `KestremDM_0.4.3_x64-setup.exe` | 116,773,909 B | `af3ed17bc88cced140b7121e41bc61b7766656ecf11c9279794093b3844b35b7` |
| `KestremDM_0.4.3_aarch64.dmg` | 86,589,711 B | `333069f59291dbc512857cb96d2a31edbffe4fccdd9f651f334910ba224690d9` |
| `KestremDM_0.4.3_x64_en-US.msi` | 149,172,224 B | `029525bd42b6c9771761b51b9692aa3c6a54f4c2e8605647385fe698a770f698` (release verified by a 65,536 B range read at offset 100,000,000 plus identical length) |

The stale 5,241,354 B `-setup.exe` and the 7,817,913 B `aarch64.dmg` were deleted
before renaming the new files into their names, so the URLs winget and the README
use did not change. `checksums-macos-arm64.txt` now reports the dmg it actually
ships and lists the three sidecar sizes.

winget PR microsoft/winget-pkgs#511778: `InstallerSha256` moved
`862513b7…d0b69` → `af3ed17b…b35b7` on the PR branch
(`lightcode4.kestremdm-0.3.0`, commit `7895a45`). `InstallerUrl` already pointed
at `v0.4.3/KestremDM_0.4.3_x64-setup.exe` and the filename did not change, so
only the hash had to follow the file.

Still stale on `v0.4.3`: `KestremDM_0.4.3_x64.dmg` (8,327,509 B), the
`*.app.tar.gz` updater payloads, and the Linux `deb`/`rpm`/`AppImage`. They are
all CI output from before this change and none of them can be regenerated from
this Mac: the Intel dmg needs an `x86_64-apple-darwin` toolchain (this machine
has Homebrew `rustc` and no `rustup` targets), and the Linux formats need a Linux
builder. The `ffmpeg-lgpl` job added in `24cc722` is what makes the next CI
release carry universal sidecars for every macOS architecture; until then the
Intel dmg and the Linux packages are tool-less and should not be advertised as
video-capable.

## winget #511778 validates against the real file

The manifest that pointed at the tool-less installer is now validated against
the one that carries the tools. Nothing here is inferred from the Azure UI — the
check runs are read from the API by name:

| check | result | time |
| --- | --- | --- |
| 01. Pull Request Validation | success | 18 s |
| 02. Manifest Validation | success | 52 s |
| 03. URLs Validation | success | 56 s |
| 04. URL Domain Validation | success | 22 s |
| 05. Manifest Policy Validation | success | 13 s |
| 06. Catalog Content Verification | success | — |
| 07. Installers Scan | success | 4 m 12 s |
| 08. Installation Validation | success | 36 m 14 s |
| 09. Installer Metadata Validation | success | 18 s |
| 10. Validation Completed | success | 22 s |
| license/cla | success | — |

`08. Installation Validation` is the one that matters: Microsoft's sandbox
downloads the 116,773,909 B installer and installs it. The PR is `MERGEABLE` with
`REVIEW_REQUIRED` — the only thing left is a maintainer.

Two things were needed to get there, both recorded because they cost the most
time. First: commits written through the Contents API advance the fork's branch
but never moved the PR's head — `head.sha` stayed at `67c43c0` while
`refs/heads/lightcode4.kestremdm-0.3.0` was already at `7895a45`. Only a real
`git push` (commit `b17d7eb`, comment-only on top) fired the `synchronize` event
and started validation. Second: the PR's earlier green run had validated the
*old* hash, which is exactly the failure mode this whole section is about — a
green check on a manifest describing a file that no longer exists.

## The release workflow, run for the first time

`release.yml`'s `ffmpeg-lgpl` job had never executed. Dispatching it by hand
(`gh workflow run release.yml --ref feat/dual-ui`) found two defects that would
have shipped as "a tag produces tool-less installers again":

1. `tools/build-ffmpeg-lgpl.sh` chdirs into `$TMPDIR/kestrem-ffmpeg-lgpl` before
   honouring `--out`, so `--out .ffmpeg` wrote into the work tree. Run
   `51370920001` logged a real build — `ffmpeg.universal 43,996,920 B`,
   `ffprobe.universal 43,823,112 B`, `--disable-gpl --disable-nonfree` — and then
   failed the upload with "No files were found". The script now makes a relative
   `--out` absolute against the caller's directory; a local run from `~/kdm-fftest`
   with `--out relout` produced `relout/ffmpeg` 44,342,504 B / `relout/ffprobe`
   44,152,440 B, the same two sizes the shipped dmg carries, and both report
   `x86_64 arm64` and the LGPL configuration.
2. With the files on disk, run `51380588047` still failed: the new gate printed
   `ffmpeg 43996920 B runs` and `ffprobe 43823112 B runs` against
   `…/kestremdm/.ffmpeg/`, and `upload-artifact@v4` answered "No files were
   found". v4 skips hidden files, and everything under a dot-named directory is
   hidden. The upload step now sets `include-hidden-files: true`.

The build step's own success message is not evidence; the gate that stats both
binaries, checks each is over 20 MB and runs `-version` is. It is in the workflow
so the next silent miss fails next to the build, not in the uploader.

### Blocked: hosted macOS runners are being cancelled before they start

Three hand-dispatches of `release.yml` on this branch:

| run | ffmpeg-lgpl | what bounded it |
| --- | --- | --- |
| 51370920001 | ran, 15:37→15:45, built both binaries | `--out` landed in TMPDIR |
| 51373063945 | **cancelled with zero steps** after 15 m queued | no runner allocated |
| 51380588047 | ran, 16:14→16:29, built both, gate passed | `upload-artifact` skipped a dot-dir |
| 51383401339 | **cancelled with zero steps** after 15 m queued | no runner allocated |

The pattern is the queue, not the YAML: a job that never executes a step cannot
fail on its own script, and both cancels cut at almost exactly fifteen minutes
with `build-desktop` then skipped by `needs`. That is the shape of a macOS
minute/spending limit on this account rather than a workflow defect, so no more
dispatches are being spent until that limit is raised.

What is therefore proven and what is not:

- Proven by run: the ffmpeg job builds the LGPL pair on `macos-latest`
  (`ffmpeg.universal 43,996,920 B`, `ffprobe.universal 43,823,112 B`), and after
  the `--out` fix the pair lands in `$GITHUB_WORKSPACE/.ffmpeg` and both report
  `-version` to the gate (`ffmpeg 43996920 B runs`, `ffprobe 43823112 B runs`).
- Proven locally: the same script with a relative `--out` from another directory
  writes `relout/ffmpeg` 44,342,504 B and `relout/ffprobe` 44,152,440 B,
  `x86_64 arm64`, LGPL configuration — the exact pair the shipped dmg carries.
- **Not** proven by a run: the `include-hidden-files: true` upload and the
  `download-artifact` → `fetch-sidecars.sh` hand-off inside `build-desktop`. The
  next successful dispatch or tag is what closes that line; until then the claim
  "a tag now produces installers with the tools" stays unverified at the CI
  level, even though the same steps were done by hand on both machines.

## Intel macOS build from an Apple Silicon host

`KestremDM_0.4.3_x64.dmg` had been the last stale macOS artifact: 8,327,509 B of
CI output with no sidecars, on the reasoning that this Mac has Homebrew `rustc`
and therefore no `x86_64-apple-darwin` standard library. That reasoning was one
install away from wrong. `rustup` (minimal profile, stable 1.100.1) plus
`rustup target add x86_64-apple-darwin` is what was missing; `tools/build-macos.sh`
then needed to learn a target:

    TARGET=x86_64-apple-darwin tools/build-macos.sh app,dmg

The script now refuses early with `no standard library for <target>; run
'rustup target add <target>'` when the target's `libstd-*.rlib` is absent —
checked against the file, not against `rustc --print target-libdir`, which answers
with a path even when that directory is empty (verified: Homebrew's rustc returns
`/opt/homebrew/Cellar/rust/1.100.0/lib/rustlib/x86_64-apple-darwin/lib` while that
directory holds only the host's std). It also points `CC_<triple>`, `CXX_<triple>`
and `CARGO_TARGET_<TRIPLE>_LINKER` at `tools/mac-cc` for the cross build, which is
what stops every C dependency from being compiled for the host and the link from
dying on "building for macOS-x86_64 but attempting to link with file built for
macOS-arm64".

Result, all measured:

| | |
| --- | --- |
| dmg | 87,151,919 B, sha256 `e04bc53e7cb7f4994d6a1def95d9eecb1be15e06f3e1252325d8d4baf04e8096` |
| app bundle | 142.09 MiB |
| `lipo -archs KestremDM.app/Contents/MacOS/kestrem-app` | `x86_64` |
| sidecars | `ffmpeg` 44,342,504 (universal), `ffprobe` 44,152,440 (universal), `yt-dlp` 37,929,376 |
| `codesign --verify --deep --strict` | PASS (ad-hoc, same as arm64) |
| release download re-hashed | identical to the built file |

Then it was actually run, not merely inspected: launched under Rosetta 2
(`arch -x86_64 /usr/bin/true` confirmed Rosetta is present), the bridge answered
`/health`, `sidecars.ffmpegPath` pointed inside its own bundle, and
`POST /api/download {"url":"…watch?v=jNQXAC9IVRw","stream":true}` returned
`completed / "Me at the zoo.mp4" / 475,957 B`, with
`/Users/Apple/Downloads/Videos/Me at the zoo.mp4` written at 12:03 that minute.

One trap worth remembering: the first attempt reported `completed` at 475,990 B
while the file on disk still had yesterday's mtime — the previous run's copy was
sitting there and the extractor skipped re-downloading it, so the row described an
existing file rather than a new one. The claim only became real after moving the
old file aside and repeating the download.

The asset was swapped in place (`KestremDM_0.4.3_x64.dmg`, old 8,327,509 B
deleted first), `checksums-macos-x64.txt` rewritten to describe the new bundle,
and the release notes' "known gaps" paragraph reduced to the Linux packages.

## Linux: out of scope for now, and the app says so properly

The release notes had claimed the next tagged release would give the Linux
`deb`/`rpm`/`AppImage` media tools. It would not: `release.yml`'s `ffmpeg-lgpl`
job builds **macOS** binaries, and `find_binary` has no Linux-specific location
to look in — a Tauri AppImage runs its executable from `usr/bin` and puts
resources elsewhere, so `<exe>/sidecars` would miss. That sentence is corrected on
the release page rather than left to be discovered by a Linux user.

Two things were checked before stopping there, so the decision is measured:

- A Linux builder does exist (the cloud host: Ubuntu 22.04, 2 cores, 3 GB RAM,
  9.7 GB free, `git`/`node` 22/`npm` available, no `rustc`, `patchelf` present).
  Building a WebKitGTK Tauri app there needs the whole `libwebkit2gtk-4.1-dev`
  stack plus a Rust toolchain and a full dependency compile on two cores, and the
  engine would still need a new Linux branch in `find_binary` plus a fetch path
  for an LGPL Linux ffmpeg. That is a feature, not a packaging fix.
- So Linux stays system-tools-only, and the failure mode is now honest: `brew
  install yt-dlp ffmpeg` was the message on *every* platform. `missing_tool()`
  replaces it, and on Linux it says `pipx install yt-dlp, plus ffmpeg from your
  distribution`, names `sidecars/` and points at Settings → Media.

Gate: `cargo test -p kestrem-engine` → **144 passed, 0 failed, 1 ignored,
16.18 s**; `cargo test -p kestrem-cli` → 3 passed. The new test asserts the
message contains `sidecars/`, mentions Settings → Media, carries the installer for
the running OS, and — on non-macOS — does not leak "brew install".

## Linux: packaged, installed, and the tool pair proven end to end

The section above said Linux would stay system-tools-only. That was superseded:
the ask became "clean machine installs and downloads from the platforms", so the
deb now carries the same three tools as the other two bundles.

What changed, and the measurement behind each part:

| Change | How it was proven |
| --- | --- |
| `tools/fetch-sidecars.sh` is cross-platform (`uname -s`: `Darwin` keeps the three mac sources, `Linux` takes `yt-dlp_linux` + BtbN `ffmpeg-master-latest-linux64-lgpl.tar.xz`, `size_of`/`sha256_of` switch BSD↔GNU) | ran it on Ubuntu 22.04: `ffmpeg` 147,616,336 B, `ffprobe` 147,370,512 B, `yt-dlp` 41,443,808 B (2026.12.12); `grep -c enable-gpl` = 0, `-L` = LGPL v3 |
| `app/src-tauri/tauri.linux.conf.json` maps `vendor/*` → `sidecars/*` | `dpkg-deb -x` of the built deb: `/usr/bin/kestrem-app` + `/usr/lib/KestremDM/sidecars/{ffmpeg,ffprobe,yt-dlp}` |
| `tools/build-linux.sh` (preflight: `webkit2gtk-4.1` via pkg-config, three sidecars present and > 1 MB) | `./tools/build-linux.sh` → `KestremDM_0.4.3_amd64.deb`, 169.11 MiB |
| `find_binary` gains a Linux branch and it is offered **before** `<exe dir>/<name>` | `sidecars.ffmpegPath=/usr/lib/KestremDM/sidecars/ffmpeg` |
| relative default dir no longer means cwd | `POST /api/download` on a host without an XDG user-dirs file reported `destination=/home/user/Downloads/Videos` and the file landed there |

The ordering in that fourth row was a real defect, found by installing the deb
rather than by reading the code. Ubuntu 22.04 ships `/usr/bin/ffmpeg` —
301,544 B, version 4.4.2 — and the executable also lives in `/usr/bin`, so
`dir.join("ffmpeg")` won and the 147 MB packaged copy sat unused. The first
installed deb reported exactly that pair (`ytDlpPath=/usr/lib/…/yt-dlp`,
`ffmpegPath=/usr/bin/ffmpeg`). Moving the Linux candidates ahead of the
exe-dir ones and rebuilding flipped it; both paths now resolve into the package.

End-to-end proof on the installed package, launched under `xvfb-run` with
`/usr/local/bin/yt-dlp` moved aside so nothing system-wide could answer:

- `GET /health` → `{"ok":true,…}`; `GET /api/snapshot` → both tools inside
  `/usr/lib/KestremDM/sidecars`.
- `POST /api/download {"url":"http://127.0.0.1:8099/index.m3u8","segments":4}`
  (an HLS playlist built by the bundled ffmpeg) → `completed`,
  544,321 B at `/home/user/Downloads/Videos/index.mp4`,
  `ffprobe` on that file: `duration=6.037188`, `format_name=mov,mp4`. That exercises
  the pair together — yt-dlp fetches the segments, ffmpeg muxes them.

One honest limit: this build host's egress proxy answers 503 and presents a
self-signed certificate for non-allowlisted hosts, so the YouTube URL was
rejected with `CERTIFICATE_VERIFY_FAILED` here. Platform coverage on Linux is
therefore proven with a stream yt-dlp fetched and ffmpeg muxed, not with X or
YouTube specifically; those were already proven on macOS and Windows, where the
same two binaries and the same URL path are what ran.

Gate: `cargo test -p kestrem-engine` → **144 passed, 0 failed, 1 ignored, 16.19 s**
(macOS); the same suite on the Linux host → 143 passed, 1 ignored, one test being
platform-gated. `cargo test -p kestrem-cli` → 3 passed; `tsc --noEmit` → clean.

### The first real run of the split, and the two defects it caught

Run 51405254565 (dispatch, `b59e4fb`) is the first time `build-linux` and
`build-windows` ran without waiting on a macOS runner. Both started immediately —
that part of the split worked. Both then failed, for reasons the log states:

- `build-windows`: `resource path 'vendor\ffmpeg.exe' doesn't exist`, and the
  `Fetch bundled media tools (Windows)` step is listed as **skipped**. The guard
  `if: matrix.platform == 'windows-latest'` came along with the copy of the step;
  in a job with no matrix that expression is empty, so the fetch never ran and
  Tauri then refused to bundle a directory that was not there. Every windows-only
  step in that job carried the same dead guard; all are gone, and the signing step
  now gates on the secret alone.
- `build-linux`: the bundle step passed, the prove step failed. `dpkg-deb -c |
  grep -q` exits 141 under GitHub's `-o pipefail`, because grep legitimately stops
  at the first match and dpkg-deb dies of SIGPIPE. Replaying the fixed step on the
  cloud host with `bash --noprofile --norc -eo pipefail` prints all three files
  and exits 0.

### AppImage, and a machine with no ffmpeg at all

`--bundles appimage` on the same host produced `KestremDM_0.4.3_amd64.AppImage`,
102,279,657 B, whose `usr/lib/KestremDM/sidecars/` carries the same three tools.
FUSE is not available in that container, so the AppImage was extracted and started
through its own `AppRun`: `sidecars.ffmpegPath` and `ytDlpPath` both resolved
under `/tmp/squashfs-root/usr/lib/KestremDM/sidecars`, and a queued HLS download
completed at 544,321 B — after deleting the previous copy, since a leftover file
makes the row describe a download that did not happen.

The clean-machine claim was then tested literally: `/usr/bin/ffmpeg`,
`/usr/bin/ffprobe` and `/usr/local/bin/yt-dlp` were moved aside, the deb's app
relaunched, and both paths still pointed into `/usr/lib/KestremDM/sidecars`; a
fresh HLS download completed at 02:58:49, 544,321 B, with no system media tool on
the box. The three binaries were moved back afterwards.

The installed package also lists what a desktop needs: `/usr/share/applications/
KestremDM.desktop` with `Exec=kestrem-app` and `Icon=kestrem-app`, plus hicolor
icons at 32, 128, 256@2 and 512 px.

### Publishing, and the mistake that taught the workflow to stop publishing

Run 51421830026 discharged the linux job: `Prove the deb carries the media tools`
printed `proved ffmpeg / ffprobe / yt-dlp`, `Attach the Linux bundles to the
release` uploaded, and the release page now serves

| asset | bytes | sha256 |
| --- | --- | --- |
| `KestremDM_0.4.3_amd64.deb` | 177,327,412 | `cece193afc71b4ac94f0d36fac155b5bf7204f11dd4b6f10e9d21d04a1fab8fa` |
| `KestremDM_0.4.3_amd64.AppImage` | 242,534,904 | `00cd0e4113c26db8e4ee8bd47a0b817f7728d7fd04a74a384f19bc03bde10418` |

The deb was downloaded back and opened, not trusted: walking its ar members and
listing `data.tar.gz` prints `usr/lib/KestremDM/sidecars/{ffmpeg,ffprobe,yt-dlp}`
at 147,616,336 / 147,370,512 / 41,443,808 B — the exact sizes measured during the
build — plus `usr/bin/kestrem-app` at 24,683,632 B and hicolor icons at 32, 128,
256@2 and 512. `7z l` on the published AppImage shows the same three files under
`usr/lib/KestremDM/sidecars` at 150,315,417 / 150,066,377 / 41,452,000 B; the two
ffmpeg binaries are larger there because linuxdeploy rewrites what it copies.

The mistake: that upload only became reachable because the *previous* run had
already replaced the published Windows installers. `build-windows` kept
`tagName: v__VERSION__` when it was split out, so a dispatch republished both
Windows assets (116,711,932 B and 147,996,672 B in place of 116,773,909 B and
149,172,224 B) and the winget manifest's `InstallerSha256` started pointing at
bytes the URL no longer served. Two repairs:

- The manifest was re-hashed to `933bc570…` and pushed to
  `lightcode4/winget-pkgs` (`03200f34775`), which moves the PR head and reruns the
  ten validations.
- `tagName` is now `${{ github.ref_type == 'tag' && 'v__VERSION__' || '' }}` for
  both the mac and Windows jobs, and the Linux upload step runs only on a tag push
  or a dispatch with `publish=true`. A rerun builds and proves; it does not write
  over a published file.

Consequence worth stating: the two Windows installers now on the page are CI
builds that were verified by `check_exe_icon.py` in CI but were not installed on
the Windows box, because that machine is offline. The pair that was installed and
launched is gone. Nothing about the app changed between them, but the evidence is
weaker than it was, and the release notes say so.

### The Windows installer, installed — the evidence the dispatch took away

The box came back online, so the gap closed the only way it can close: the
published file was downloaded, hashed, installed, launched and used.

| step | observable |
| --- | --- |
| download `KestremDM_0.4.3_x64-setup.exe` | 116,711,932 B, sha256 `933bc5708be255aef5beb6cc1f0da263d146ada5fce5c3ed8b896b3376518a40` — the same bytes the release page serves and the winget manifest names |
| `setup.exe /S` | exit code 0; registry `DisplayVersion` 0.4.3; `%LOCALAPPDATA%\KestremDM\kestrem-app.exe` 20,033,024 B |
| the tools the package carries | `sidecars\ffmpeg.exe` 139,525,120 B, `sidecars\ffprobe.exe` 139,305,472 B, `sidecars\yt-dlp.exe` 23,676,803 B |
| first launch | window 1141x699 at 283,163 — compact, not the maximized 1721x1033 |
| `/api/snapshot` | `ffmpegPath` and `ytDlpPath` both resolve inside `%LOCALAPPDATA%\KestremDM\sidecars`, `ytDlpAvailable` and `ffmpegAvailable` true |
| a real YouTube URL | `POST /api/download` on `watch?v=jNQXAC9IVRw` → `completed`, 475,990 B, `Downloads\Videos\Me at the zoo.mp4` written 21:21 local, `ffprobe` `duration=19.006042` `format_name=mov,mp4` |
| the bundled tools themselves | `ffmpeg version N-130592-g2f9b44c128-20261223`, `yt-dlp 2026.12.12` |
| close button | `WM_CLOSE` → `IsWindowVisible` false, process alive on the same pid |
| winget, at head `03200f34` | `08. Installation Validation`, `09. Installer Metadata Validation`, `10. Validation Completed` all `success` |

Two corrections this measurement forces on the written record. The sidecar sizes
in the release notes (139,506,176 / 139,287,040) describe the hand-built installer,
not the CI one now on the page: the published installer carries 139,525,120 and
139,305,472, fetched fresh by the CI run at 04:33. And the earlier download was
reported `completed` with 475,990 B while the file on disk was still the previous
day's copy — yt-dlp skips a file that already exists, so the row was telling the
truth about a download that never happened. Deleting the file first is part of the
test, not a nicety.

### A second launch while the window was in the tray started a second engine

Found by the check above, not by reading code. With pid 24548 hidden in the tray,
starting the app again produced pid 25016: two `kestrem-app` processes, and
`Get-NetTCPConnection -LocalPort 9420` showed the bridge still owned by 24548, so
the second engine ran beside the first over the same SQLite file with no extension
bridge of its own. `tauri-plugin-single-instance` had never been a dependency.

The fix is the plugin plus one shared function. `open_compact` now owns "show the
window the size a download manager is worth", and it runs from both `setup` and
the single-instance callback — because `show()` on a window hidden from the tray
came back at 1721x1033 at -7,-7, the maximized placement Win32 remembers from the
window's creation, undoing the compact start on every tray restore.

Measured on the rebuilt exe (20,020,224 B, sha256
`9B72CAD7EF157EBEE3EC1B38C945F5E2C2D1F3721593CF2A461EB90593E39597`):

| step | observable |
| --- | --- |
| fresh launch | 1141x699 at 283,163, pid 23456, `/health` `ok` |
| `WM_CLOSE` | window hidden, pid 23456 alive |
| launch again | still one process, same pid, window back at 1141x699 at 283,163 |

This build was verified from `target\release`, beside the tree, so it reports
`ytDlpAvailable: false` — the tools live in `%LOCALAPPDATA%\KestremDM\sidecars`
next to the installed exe, and the installed 0.4.3 is the build that resolved them.
The fix is not in the published 0.4.3 bytes and will not be: replacing a released
installer is how the previous evidence was lost. It ships with the next version.

### The same fix on Linux: it needs a session bus, and says nothing when there is none

Clean clone of the branch on the cloud host, the two hunks re-applied, `cargo check
-p kestrem-app` clean in 19.52 s once `libgtk-3-dev`, `libwebkit2gtk-4.1-dev` and
`libayatana-appindicator3-dev` were installed and `app/dist` plus stub `vendor/`
files existed (tauri-build refuses to run otherwise — those are build-system
requirements, not the change).

Release binary 27,575,392 B, run twice under `Xvfb :99`:

| how it was launched | after first | after second |
| --- | --- | --- |
| plain, no session bus | 1 process | **2** — 13946 and 14045, and 14045 logged `bridge: port 9420 is already in use (another KestremDM instance?)` |
| inside `dbus-run-session` | 1 process | 1 process, pid 14149 |

The plugin's Linux implementation announces itself on the session bus, so with no
`dbus-daemon` there is nothing to collide with and the second engine starts. Real
desktops always have a session bus, which is why the mediated run is the one that
describes a user's machine; the headless case is recorded because a duplicated
engine over one SQLite file is exactly the failure the plugin exists to prevent,
and today the engine only prints a line about the port and carries on. Left as an
open item rather than a speculative change at this point in the cycle.

### And on macOS, where the second launch hands focus back

Same branch, `SKIP_SIDECARS=1 ./tools/build-macos.sh app` → `KestremDM.app` 141.43
MiB signed with `-`, CFBundleShortVersionString 0.4.3. Launched from
`Contents/MacOS/kestrem-app` because `open` refuses to start a bundle twice and
that refusal is the OS's, not ours:

| step | observable |
| --- | --- |
| Finder activated | front app `ASN:0x0-0x25025` |
| start the binary again | exits 0 in under a second, one `kestrem-app` process remains |
| front app after that launch | `ASN:0x0-0x15f15f` — `"KestremDM" … (in front)` |

So the three platforms now agree: two launches, one engine, and the window the
user was looking for is the one that comes forward. The bundle above carries no
media tools (`SKIP_SIDECARS=1`), which is why it was run from `target/` and not
installed over `/Applications/KestremDM.app`.
