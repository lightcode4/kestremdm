# Changelog

Version numbers describe what shipped in the installer, not what is in the
working tree. Every claim below was measured by something in `bench/`; where a
number is missing, it is because nobody measured it.

## 0.4.3 — 2026-12-21

Every build before this one shipped dialogs with **no styling at all**. Open the
Add dialog in 0.4.2 and you get a column of plain text: "Link", "Batch", "From a
page", "Connections", "The file is fetched in 16 pieces at once" — no sheet, no
backdrop, no segment picker, nothing. The markup was fine; the stylesheet that
styles it, `app/src/dialogs.css`, had never been committed, and neither had the
one-line `@import` that pulls it in. A clean checkout could not reproduce the
UI the author was looking at.

### Fixed

- `app/src/dialogs.css` is in the repository (1,540 lines, 221 rules), and
  `index.css` imports it. It is not self-contained: it reads 29 `--pu-*` tokens
  with no fallbacks, and seven of them exist only in the rewritten
  `precision.css`, so the two ship together.
- `.dl-space-short` had no rule at all: the "needs 4.2 GB · 900 MB more than this
  volume has free" line in the add dialog's footer rendered as ordinary body
  copy. It is now a 12px warning in `--pu-warn`.
- `.dl-add` had no rule either. The add sheet carries a URL field, a batch box
  and a scanned page's file list, so it is 680px wide instead of the 600px the
  other sheets use.

### Verified

- `npm run build` passes; the CSS bundle is 82.57 kB, up from a bundle that
  contained no `dl-*` rule at all.
- Every `dl-*` class used in `App.tsx`/`ui.tsx` has a rule (45 used, 0
  unstyled), and every `var(--x)` in `dialogs.css` resolves.
- Built and launched the macOS bundle: the add dialog renders as a sheet with
  the Link/Batch/From-a-page segment control, the 4/8/16/32 connection picker
  and the footer keyboard hints. The same dialog in 0.4.2 was unstyled text.

### Not verified

- `.dl-space-short` was not seen on screen: showing it needs a preflight that
  reports less free space than the download needs, which was not staged.
- Windows and Linux were not launched; the change is CSS only.

## 0.4.2 — 2026-12-21

0.4.1 was supposed to be the release that put the new mark in the Windows
installer. It did not. The 0.4.1 `KestremDM_0.4.1_x64-setup.exe` contained seven
icon frames at 16/32/48 in 4/8/32bpp — none of them ours, and none of them
matching each other's sizes either. The same seven frames appear byte-for-byte in
0.3.0, 0.4.0 and 0.4.1, which is the tell: a constant, not a build input.

### Cause

The frames are `Contrib/Graphics/Icons/modern-install.ico`, NSIS's MUI default.
All seven `RT_ICON` blobs in the installer are md5-identical to that file's
entries, so the installer never received an icon at all: `bundle.icon` lists
`icons/icon.ico`, but the NSIS installer reads
`bundle.windows.nsis.installerIcon`, and that was unset. Nothing in the repo
could show this — only the compiled `.exe` could.

### Fix

- `bundle.windows.nsis.installerIcon` and `uninstallerIcon` now point at
  `icons/icon.ico`, and `bundle.windows.iconPath` pins the app binary's icon to
  the same file instead of relying on a default.
- `tools/check_exe_icon.py` extracts every `RT_ICON` frame from a `.exe` and
  compares it against a reference `.ico`, exiting non-zero when nothing matches.
  Run against the 0.4.1 installer it fails and prints the foreign frames' hashes;
  its whole purpose is to make "the icon is in the installer" a measurement.
- The release workflow runs that check on `windows-latest` after bundling and
  fails the job when it does not pass, so a wrong-icon installer can no longer
  reach a release unnoticed.

### Verified

- `KestremDM_0.4.2_x64-setup.exe`, 5,233,296 bytes, sha256
  `5631513c6cb6a260fcb56f034770740b195da15444f3aa9deffa30a273b6e331`: all seven
  `RT_ICON` frames (16/24/32/48/64/128 DIB, 256 PNG) are byte-identical to
  `app/src-tauri/icons/icon.ico`. The 0.4.1 installer, run through the same
  checker, still reports `FAIL` with NSIS's seven frames.
- The check runs in CI on `windows-latest` after bundling and gated this
  release: the run went green only because the installer carried our icon.

### Not verified

- The icon in the `.msi` (WiX `ARPPRODUCTICON`) was not checked; the WiX schema
  has no icon key, so it comes from `bundle.icon` by default and was not
  measured either way. This release only proves the NSIS path.
- No Windows machine was used: the installer was inspected as bytes, not
  launched. What the icon looks like in Explorer, the Start Menu and
  Add/Remove Programs is still unobserved.

## 0.4.1 — 2026-12-21

**Superseded by 0.4.2.** This release did not do what it says below: the Windows
installer still shipped NSIS's default icon. The Mac and extension icons in this
version are correct; only the Windows installer was wrong. See 0.4.2.

The Windows installer for 0.4.0 was built before the icon rewrite and shipped the
old mark (no 256×256 frame in its icon group, and its 32×32 differed from the
repository on 668 of 671 opaque pixels). This release exists so the Windows
binary carries the same icon as the Mac and the extension.

### Icons

- The `.ico` now carries 32-bit DIB frames at 16/24/32/48/64/128 with a real AND
  mask, and PNG only at 256. Older Windows shell paths and some installer icon
  extractors do not read PNG-compressed small frames.
- `tools/check_icons.py` re-derives every claim from the bytes — ico directory
  and frame headers, each frame decoding with a transparent corner and an opaque
  centre, all PNG sizes and alpha, the mark's 0.708 ratio, the icns header
  length against the file length. `all checks passed` is now a fact, not a mood.
- Sub-4/255 alpha left outside a rounded corner by LANCZOS is clamped to zero:
  invisible on screen, a faint square halo on a white page.

### Engine

- A range probe now reads the size from `Content-Range`. An origin that refuses
  HEAD used to make the engine treat a 1-byte probe response as the whole file —
  a 256 MiB download became a 1-byte file reported as `Done!`, with that byte's
  hash attached.
- A burst of resets before a host has delivered a single byte is the accept
  queue, not a per-address meter, and no longer halves the connection pool. On a
  shaped 80 ms origin with a small backlog: 28.17 s → 24.14 s.
- Mirror selection now measures each URL's throughput, leaves a host only when a
  live peer is measured at twice its rate, and lets a worker move mid-segment
  with the bytes it already wrote. Two 80 ms mirrors, one at 0.25 MiB/s: 22.81 s
  → 14.44 s, against 12.62 s for the fast mirror alone.
- `KDM_TRACE_SEGMENTS=1` prints a per-worker timeline (start, slot wait, finish)
  and markers around the join, so "slow" can be attributed instead of guessed.

### Bench

- `bench/wan_server.py` takes latency, jitter, per-connection rate, loss with an
  RTO, chunk size and listen backlog as flags, and no longer refuses sixteen
  simultaneous connects through a default backlog of five.
- Results recorded in `bench/results/20261220-*.md`, including a retraction: an
  earlier claim that the 32-segment path was at 79% of its own limit was
  arithmetic against a model, not a measurement. It is 95% of the measured floor.

## 0.4.0 — 2026-12-19

- Per-download routes, a route test that asks before downloading, and a popup
  that picks a route.
- `kestrem --doctor`: the environment facts a bug report never contains.
- Store assets, listing text and a privacy policy that matches the code.

## 0.3.0 — 2026-12-18

- Dual UI (precision and compact), settings for proxy and route, telemetry view.
- Torrent support, resume across restarts, per-host connection budget.
