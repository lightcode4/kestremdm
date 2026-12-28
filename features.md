# features.md — what ships, and how it is proven

Each line is a capability that exists in the tree today. `Verify` names the proof; `State` is the
last recorded result in `PROGRESS.md`. A feature is only "shipped" when its proof has been run on
the release build, not on `npm run dev`.

## Engine (`crates/engine`)

| # | Feature | Verify | State |
|---|---------|--------|-------|
| E1 | Segmented HTTP download, N connections, `Range` reopen | G4 | pass — 64 MiB / 8 segs, hash identical |
| E2 | Mirror racing and per-mirror failure handled without corrupting output | G1 (`mirrors`, `reroute` tests) | pass |
| E3 | Resume from on-disk piece state | G1 | pass |
| E4 | Speed throttle | G1 (`throttle`) | pass |
| E5 | Queue scheduler with active hours | G1 (`rules`) | pass |
| E6 | Per-task and system proxy routing | G1 (`sysproxy`, `connpool`) | pass |
| E7 | BitTorrent / magnet | G1 (`torrent`) | pass (unit), no external swarm run this cycle |
| E8 | HLS / YouTube stream grab | G1 (`stream`, `grabber`) | pass (unit) |
| E9 | Post-download hash verification | G1 (`hash`) | pass |
| E10 | Disk-space preflight before starting | G1 | pass |
| E11 | Host budget / connection caps | G1 (`hostbudget`) | pass |
| E12 | Autocall / rules-driven routing | G1 (`autocall`, `rules`) | pass |

## CLI (`crates/cli`, binary `kestrem`)

| # | Feature | Verify | State |
|---|---------|--------|-------|
| C1 | `kestrem <url> [segments] [dir]` downloads and exits 0 / 1 / 2 | G4 | pass |
| C2 | `--json` machine-readable progress | G2 | pass |
| C3 | `--daemon`, `--doctor`, `--mirror` modes | G2 | pass |

## App (`app`, Tauri v2 + React)

| # | Feature | Verify | State |
|---|---------|--------|-------|
| A1 | Main view paints installed from the bundle | G5 | pass (Windows 0.4.3 NSIS) |
| A2 | Library rail: file-type tree, collapsible, persisted | G5 | pass |
| A3 | Day groups with count and on-disk bytes | G6 | pass — `2 · 89 MB` after fix |
| A4 | Row range selection (⇧click, ⇧↑↓) and one-act bulk remove with one Undo | G8 | pass |
| A5 | Telemetry view with per-segment inspector | G5 | pass |
| A6 | Dark and light themes from one token set | G7 | pass — token audit clean; every ink clears its floor; tertiary ink measured in the shipped build at (96,103,119) against the `#5f6779` the token declares, with zero pixels of the old value |
| A7 | Add-download dialog with preflight (size, space, segments) | G5 | pass |
| A8 | Tray menu, and close keeps the engine running | window close leaves the process alive, dock icon brings it back | pass — macOS: pid alive with 0 windows, bridge still on :9420, `open -a` returns the window. Windows: `CloseMainWindow()` → True, pid 31304 alive, main window `Tauri Window | KestremDM | vis=False`, `tray_icon_app` window present; the notification area lists a `NotifyItemIcon` button "KestremDM — Idle" whose shell-captured `IconSnapshot` is a 1,362 B PNG of the app mark, and stderr carries no `tray icon decode failed` line. Left click toggles both ways — posting `WM_USER_TRAYICON`/`WM_LBUTTONUP` to the tray window took the window `vis=True`→`False`→`True` at the same rect with the process still `Responding` |

## Packaging & distribution

| # | Feature | Verify | State |
|---|---------|--------|-------|
| P1 | macOS `.app` bundle, ad-hoc signed | build script exits 0, `codesign -dv` shows ad-hoc | pass |
| P2 | Windows NSIS installer, silent install, uninstall entry | `setup.exe /S`, registry `DisplayVersion 0.4.3` | pass — **the published CI installer, installed on the box**: `KestremDM_0.4.3_x64-setup.exe` 116,711,932 B sha256 `933bc570…6518a40` (same bytes winget names), `/S` exit 0, `kestrem-app.exe` 20,033,024 B, `sidecars\` ffmpeg 139,525,120 B / ffprobe 139,305,472 B / yt-dlp 23,676,803 B; first launch 1141×699 at 283,163; snapshot resolves both tool paths inside `%LOCALAPPDATA%\KestremDM\sidecars`; `watch?v=jNQXAC9IVRw` after deleting the stale file → `completed` 475,990 B written 21:21, probe `duration=19.006042` `mov,mp4`; `WM_CLOSE` hides the window with the pid alive |
| P3 | Windows MSI (WiX) | `pwsh tools\build-windows.ps1 -Bundles msi` under an ASCII path | pass — `KestremDM_0.4.3_x64_en-US.msi`, 112,836,608 B, sha256 `8499F95E…72C7`, built from `f1bc818` plus the bundle config; `/a` extract yields `kestrem-app.exe` 20,005,888 B that opens `IsZoomed=False` at `424,244 1712×1048`, and `sidecars\` with yt-dlp 23,676,803 B / ffmpeg 110,590,976 B / ffprobe 110,374,912 B. With the local sidecar folder renamed away, the extracted app reported those paths and completed a 475,990 B YouTube download. Install itself returns 1925 (per-machine MSI, no elevation in this session) |
| P4 | Browser extension (`extension/`) | unpacked in Chrome for Testing 139 (`--load-extension`, CDP), real download intercepted | pass — download fired from the page is erased from `chrome.downloads` (`search` → `[]`), a task appears in the DB and finishes `completed` at 5,242,880 B with sha256 `9201b58f…6254` = source, popup shows `ONLINE · … MB/s` / `PAIRED · AUTO`. Note the fix this needed: Chrome's Local Network Access check refuses an extension service worker reaching loopback, so all bridge calls now go through the native host (`bridge` message). **Media coverage (§P4a)**: 48 page-first hosts; `isPageFirst` 14/14 harness cases; a YouTube page URL sent over the bridge finishes `completed` as `Me at the zoo.mp4`, 475,990 B, matching the file on disk |
| P4a | Session and playlist for stream downloads | Settings → Media → *Sign in as* / *Playlists*, or `POST /api/stream-options` | pass — `{"cookieBrowser":"Chrome","playlist":true}` → snapshot `chrome`/`true`, persisted in `settings.json`; `"netscape"` → `null`; yt-dlp accepts `--cookies-from-browser` (`firefox` → "could not find firefox cookies database"). Login-walled and playlist URLs work where a browser session exists; DRM still does not |
| P3a | macOS bundle (`.app` + `.dmg`) | `tools/build-macos.sh app,dmg` (fetches sidecars; `SKIP_SIDECARS=1` skips) | pass — app **97.67 MiB**, dmg 62.79 MiB (65,838,304 B, sha256 `ecefb8d0…`), `Contents/Resources/sidecars/` holds yt-dlp 37,929,376 B / ffmpeg 21,372,136 B / ffprobe 21,280,376 B, `codesign --verify --deep --strict` → valid on disk. Snapshot reports `…/Contents/Resources/sidecars/yt-dlp` and `…/sidecars/ffmpeg` (not Homebrew). `watch?v=9bZkp7q19f0` through the app → `completed`, `PSY - GANGNAM STYLE(강남스타일) M⧸V.mp4`, 154,899,106 / 154,899,106 B on disk, probe `vp9 1920×1080`+`opus`, window `304,245 1120×660` |
| P3b | Redistributable ffmpeg | `tools/fetch-sidecars.ps1` / `tools/fetch-sidecars.sh` / `tools/build-ffmpeg-lgpl.sh` | pass — no GPL/nonfree binary ships: Windows uses BtbN `win64-lgpl` (ffmpeg 139,506,176 B, `--enable-version3` without `--enable-gpl`), macOS uses our own ffmpeg 7.1.1 built `--disable-gpl --disable-nonfree` (21,372,136 B, `ffmpeg -L` → LGPL v3, `otool -L` = Apple frameworks only), published as release `sidecars-ffmpeg-lgpl-7.1.1`. Windows MSI 149,172,224 B sha256 `029525BD…F698`, payload runs from `C:\kdm\msi_x4\PFiles\KestremDM\kestrem-app.exe` and completes the same 154,899,111 B merge |
| P3c | Linux `.deb` / `.AppImage`, media tools inside | `tools/build-linux.sh deb` or CI `build-linux`; then `dpkg-deb -c` | pass — `KestremDM_0.4.3_amd64.deb` 177,327,412 B sha256 `cece193a…fab8fa`, listing `usr/lib/KestremDM/sidecars/` yt-dlp 41,443,808 B / ffmpeg 147,616,336 B / ffprobe 147,370,512 B and `usr/bin/kestrem-app` 24,683,632 B. Installed on Ubuntu 22.04, launched under `xvfb-run` with `/usr/bin/ffmpeg`, `/usr/bin/ffprobe` and `/usr/local/bin/yt-dlp` moved aside: snapshot reported both paths inside the package and an HLS download completed at 544,321 B, probe `duration=6.037188` (yt-dlp fetched, ffmpeg muxed). AppImage 242,534,904 B, `7z l` shows the same three files. Social URLs were not fetched on Linux — that host's egress answers 503 with a self-signed certificate |
| P5 | winget manifest | PR microsoft/winget-pkgs#511778 | open — CLA signed (`license/cla` SUCCESS); at head `03200f34` all ten validations `success`, including `08. Installation Validation` (the sandbox installed the 116,711,932 B installer) and `10. Validation Completed`. Nothing left here but maintainer review |
| P6 | One engine per machine: close to tray, relaunch restores | launch, `WM_CLOSE`, launch again | pass on the rebuilt exe 20,020,224 B sha256 `9B72CAD7…39957` — fresh launch 1141×699 at 283,163; after `WM_CLOSE` the window is hidden and the pid alive; the next launch leaves **one** process on the **same** pid with the window back at 1141×699. Before `tauri-plugin-single-instance`, the same sequence gave two processes (24548 hidden, 25016 visible) and the bridge stayed on 24548. Not in the published 0.4.3 bytes — it ships with the next version. On Linux the same code holds only with a session bus: two launches inside `dbus-run-session` leave one process (pid 14149), while two launches with no `dbus-daemon` leave two (13946, 14045) and the second logs `bridge: port 9420 is already in use`. macOS: bundle 141.43 MiB (`SKIP_SIDECARS=1`), a second launch of `Contents/MacOS/kestrem-app` exits 0 in under a second leaving one process, and `lsappinfo front` moves from Finder to `"KestremDM" … (in front)` |

## Known-open (not features, tracked so they do not get lost)

- ~~O1~~ telemetry connection table: gap from RT ink to the scrollbar thumb went 7 → 31 device px (12 px gutter).
- O2 `SPEED` column prints `done` on a completed segment. **Decision: keep.** The row is muted and its bar hidden, and neither reads as "finished"; the word is the only thing that says so. A rate there would be a number about the past in a column about now.
- ~~O3~~ empty 60-second chart: already draws one hairline at zero and no grid; confirmed on the running bundle.
- ~~O4~~ `docs/ui/*.png` tracked with `docs/ui/README.md`; `docs/ui-probe.png` deliberately left untracked.
| A9 | Window opens compact, not maximized | Windows: `IsZoomed` false, outer ≈ 66%×62% of the monitor, centred | pass — 1712x1048 device px (1690x992 client, 1127x661 logical) at 283,163 on a 2560x1600 panel; whole UI fits |
