# spec.md — the contracts, and the command that proves each one

Every numbered contract has one verification. A contract without a passing verification is not
implemented; it is a wish. `PROGRESS.md` records the last result of each.

## G1 — Engine unit and integration tests

```sh
cargo test -p kestrem-engine
```

Pass: `test result: ok.` with `0 failed` on every test binary it runs.
Last known: 138 passed, 0 failed, 1 ignored (16.2 s macOS, 16.24 s Windows MSVC).

## G2 — CLI integration tests

```sh
cargo test -p kestrem-cli
```

Pass: `0 failed`.
Last known: 3 passed.

## G3 — The UI typechecks

```sh
cd app && ./node_modules/.bin/tsc --noEmit
```

Pass: exit 0, no output.

## G4 — A segmented download reproduces the source byte for byte

Serve a known blob over HTTP with `Range` support, then download it with several segments.

```sh
python3 /tmp/rangesrv.py &                       # ThreadingHTTPServer, 127.0.0.1:8099, 206 + Range
curl -sI http://127.0.0.1:8099/blob.bin | grep -i accept-ranges   # must print: bytes
./target/release/kestrem http://127.0.0.1:8099/blob.bin 8 /tmp/dl
shasum -a 256 /tmp/dl/blob.bin /tmp/dlsrv/blob.bin
```

Pass: the two hashes are identical, the CLI prints `[Completed] <size> / <size>`, and it exits 0.
Reference run (Windows, 64 MiB, 8 segments): `8 segs (0 stolen)`, 4.51 s,
sha256 `AFD0D4128558335C3109E8142530931209BA3E27277E7FC0C7B273943688043F`.

Failure mode to remember: a mirror answering `429` leaves the preallocated file at full length and
the CLI exits 1. Length is not success; only the hash is.

## G5 — The installed app paints its own UI

Launch `/Applications/KestremDM.app`, screenshot the window, and assert on pixels, not on vibes.

Pass: the rail shows the file-type tree, the list shows day groups, and the theme tokens resolve
(the rail background is the token value, not the webview default white).

## G6 — A day group's size is what the rows hold on disk

A failed row that fetched 25 MB of a declared 100 MB contributes 25 MB, not 100 MB.
Both views read `groupByDay(...).bytes` from `app/src/library.ts`; nothing re-sums `totalBytes`
in a component.

Verify: with a completed 64 MB row and a failed row that stopped at 25 MB in the same day group,
the header reads `2 · 89 MB` (not `2 · 164 MB`), and the rail's Library total agrees at `89 MB`.

## G7 — Colour and contrast

Text roles hold WCAG AA on their own background:

- `--pu-text-3` (secondary ink) ≥ 3.0:1 on the light rail; ≥ 4.5:1 for body text.
- No token reference resolves to a fallback because the token was never defined — a
  `var(--x, y)` whose `--x` does not exist is a bug even when it renders.

Verify: grep the token name exists in the same file's `:root`, and compute the ratio from the
sRGB values rather than eyeballing a screenshot.

Last known (computed from the hex values, dark canvas `--ink-1` #0b0d12 / `--ink-2` #10131a,
light rail #ffffff):

| token | dark | light |
|-------|------|-------|
| text-0 | 17.97 / 16.8 | 18.58 |
| text-1 | 9.13 / 8.73 | 9.95 |
| text-2 | 4.15 / 3.96 | 5.21 |
| text-3 | 3.43 / 3.28 | 3.86 |
| acc | 11.07 | 3.81 |
| bad / good / warn | 7.10 / 11.91 / 10.44 | 5.70 / 5.38 / 5.10 |

Before this cycle dark `--text-3` was #474e5e = 2.33:1, i.e. below the 3:1 floor its own rule sets.
Token audit: 64 declared, 59 referenced, and the three that are not in `:root` (`--i`, `--n`,
`--tt-ms`) are written per element from React `style`, so no `var()` falls back.

## G8 — Selection and bulk actions act once

Selecting N rows and hitting Remove produces exactly one confirmation and one Undo, and reverses
exactly N rows.

Verify: with 4 rows selected, `Remove` → one toast, day total drops by the 4 rows' bytes; `Undo`
restores the previous count and byte total.

## W1 — On Windows, closing the window leaves the app in the notification area

Closing the main window must hide it, keep the process and the bridge alive, and leave a tray
entry that carries a bitmap and the live tooltip. A tray window (`tray_icon_app`) is not the
contract; a `NotifyItemIcon` in the notification area with an icon is.

Verify (PowerShell, after launching the built `kestrem-app.exe`):

```powershell
$p = Get-Process kestrem-app; $p.CloseMainWindow()          # True
$p.Refresh(); -not $p.HasExited                             # True
# main window still exists, hidden; tray window exists
# EnumWindows over the pid: "Tauri Window | KestremDM | vis=False", "tray_icon_app | vis=False"
(Get-NetTCPConnection -LocalPort 9420).State                # Listen
# the shell captured a bitmap for the entry:
(Get-ItemProperty 'HKCU:\Control Panel\NotifyIconSettings\*' |
  Where-Object ExecutablePath -like '*kestrem*').IconSnapshot[0..3]   # 137 80 78 71  (\x89PNG)
```

Last known: pid 31304, `CloseMainWindow()` True, alive True, main window `vis=False`,
`tray_icon_app` present, `:9420` Listen, tray button "KestremDM — Idle" with a 1,362 B PNG
snapshot, and no `tray icon decode failed` on stderr.

Watch out: `omni_device_use` on Windows defaults to the PIP desktop, whose taskbar belongs to a
different shell. The app's own tray entry only shows on the visible desktop's taskbar
(`gcu.switchDesktop('main')` first).

Second half of W1 — the click itself:

```powershell
# after closing the window (app hidden, tray entry live)
$tray = <HWND of class "tray_icon_app" for the pid>
[W]::PostMessage($tray, 6002, [IntPtr]::Zero, [IntPtr]0x0202)   # WM_LBUTTONUP
# main "Tauri Window" visibility flips; post again and it flips back
```

Pass: visibility flips on every post, the window returns at the same rect, `Responding` stays True.
Not covered by this: the right-click menu, which needs a real pointer to own the foreground.

## W2 — On Windows the window opens compact, not maximized

A download manager opens as a window you put beside a browser. This one opened as the work area.

Verify: launch the built exe, then

```powershell
# IsZoomed must be False and the outer size must be about 66% x 62% of the monitor
$h = <HWND of class "Tauri Window" for the pid>
[W]::IsZoomed($h)            # False
# and the first frame is centred rather than pinned to -7,-7
```

Last known (2560x1600 panel, 150% scaling): `IsZoomed` False, outer `1712x1048` device px
(`1690x992` client = 66% x 62% of the panel, `1127x661` logical), at `283,163`, with the whole UI
inside it — rail, filters, rows, footer.

Two traps worth keeping, both measured rather than reasoned:

- The configured size is not honoured on its own: with `1120x660` in `tauri.conf.json` the window
  still came up with `is_maximized()` true and outer `2582x1550` device px — the work area. The
  size has to be applied in `setup` after `unmaximize()`.
- `set_size(LogicalSize)` applies 1:1 as device pixels on this box: asking for `1120x660` produced
  an outer `1135x697`. Compute the target in device pixels from `monitor.size()` instead.

## W3 — the extension reaches the app from a real browser

A browser extension is the one client whose calls do not come from a normal process. Chrome treats
an extension origin as an `unknown` address space, so Local Network Access refuses its `fetch()` to
`127.0.0.1:9420` outright:

```
Permission was denied for this request to access the `unknown` address space.
```

Pairing still succeeds (`chrome.runtime.sendNativeMessage` is not a web fetch), which is what makes
this dangerous: the extension reports itself as paired while every download quietly falls back to
the browser. `targetAddressSpace: 'local'` and the `localhost` spelling do not help; no manifest
permission lifts it.

So the bridge hop lives in the native-messaging host instead — an ordinary process, no LNA.
`handle_message` answers `{type:"bridge", method, path, body}`, reads `bridge.token` itself, and
speaks HTTP/1.1 to the bridge with `Connection: close`.

Verify (Chrome for Testing, unpacked extension, fresh `--user-data-dir`):

```powershell
# 1. the extension is live and paired
#    chrome-extension://<id>/background.js present in /json/list
# 2. fire a download and see Chrome give it up
chrome.downloads.search({limit:3})   # the entry is gone: it was cancelled and erased
# 3. the engine has it, and the bytes are the source bytes
select payload from downloads where payload like '%<name>%'
#    status "completed", totalBytes matches, file sha256 == source sha256
```

Last known: `kdm-ext-test4.bin`, 5,242,880 B, sha256 `9201b58f…6254` on both sides; popup badge
`ONLINE · 0.0 MB/s` / `PAIRED · AUTO`; 8 `native_host` unit tests green, two of them against a real
one-shot TCP stub.

## W4 — a social page URL ends as the real file, at its real size

A page URL from a covered host must be a `stream` task (never an HTTP fetch of the HTML), and
the finished row must describe the file that exists — not the pre-merge track yt-dlp's progress
line reports.

1. `POST /download` with `{"url":"https://www.youtube.com/watch?v=jNQXAC9IVRw","stream":true}`
   through the bridge, poll `GET /api/snapshot` until the row leaves `active`.
2. Pass: `status: completed`, `filename` is the video's title (not `<host>_stream.mp4`),
   `totalBytes == downloadedBytes ==` the on-disk size, `destination` is a file.

Last run: `closed` — `completed`, `Me at the zoo.mp4`, 475,990 / 475,990, destination a
475,990 B file. The same URL before the fix reported 252,182 B because only the video track had
been counted.

`GET /api/snapshot` also exposes `streamCookieBrowser` / `streamPlaylist`. Setting them via
`POST /api/stream-options` must echo back in the snapshot, and an unknown browser name must be
stored as `null` rather than passed to yt-dlp. Last run: `chrome`/`true` echoed; `netscape` →
`null`.
