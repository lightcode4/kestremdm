<p align="center">
  <img src="docs/kestrem-icon.png" width="96" height="96" alt="KestremDM Icon" />
</p>

<h1 align="center">KestremDM</h1>

<p align="center">
  <strong>Cross-platform, Rust-powered download manager — segmented, resumable, and verified (9.3 MB `.dmg`, 6.8 MB `.msi`, 13 MB headless daemon)</strong>
</p>

<p align="center">
  <a href="https://github.com/lightcode4/kestremdm/releases/latest"><img src="https://img.shields.io/github/v/release/lightcode4/kestremdm?color=22d3ee&style=flat-square" alt="Latest Release" /></a>
  <a href="https://github.com/lightcode4/kestremdm/actions"><img src="https://img.shields.io/github/actions/workflow/status/lightcode4/kestremdm/release.yml?style=flat-square" alt="Build Status" /></a>
  <a href="https://lightcode4.github.io/kestremdm/"><img src="https://img.shields.io/badge/website-live-34d399?style=flat-square" alt="Website" /></a>
  <img src="https://img.shields.io/badge/license-MIT-zinc?style=flat-square" alt="MIT License" />
</p>

---

## Why KestremDM?

Most download managers are either stuck in 2005 UIs, Windows-only, ad-ridden, or burn 250 MB of RAM on Electron. **KestremDM** pairs a **pure Rust async engine** (`tokio` + `reqwest` + `SQLite`) with a **Tauri v2** native webview UI designed like a precision telemetry instrument.

### Key Features
- **Dynamic Work-Stealing Segments:** Fast connections automatically bisect and finish the slowest remaining chunks—zero tail bottlenecks, zero byte gaps.
- **Verified, Not Assumed:** Every finished HTTP file is SHA-256 hashed. Paste your own hash in the Add dialog and a mismatch is reported instead of hidden—and rows show `resumable` vs `no-resume` before the download starts.
- **Multi-Mirror Acceleration & Auto SHA-256:** Pull segments across multiple mirrors in parallel and automatically discover/verify `<url>.sha256` sidecars.
- **Live Transfer Inspector + `⌘K` Command Palette:** 60-second throughput graph, per-segment chunk heatmap with live work-steal attribution (amber), pre-flight probe that reports real size / content-type / resumability *before* you commit, global `⌘V` paste, drag-and-drop capture, duplicate detection, and `ON DISK` / `MOVED` tracking.
- **Call Mode — `OFF → AUTO → FORCE`:** One control, three states. **FORCE** caps to 15 MB/s immediately; **AUTO** arms detection so Zoom, FaceTime, Discord, Teams, or Webex throttles you only while a call is actually live. Your own bandwidth cap survives Call Mode.
- **Smart Auto-Routing & Pipelines:** Route files by extension/domain (`Installers`, `Archives`, `Videos`, `Documents`, `ISOs`), auto-extract archives, and run custom post-download shell hooks.
- **Unified Protocols:** HTTP/1.1 & HTTP/2, **YouTube/HLS/DASH streams** (`yt-dlp` + `ffmpeg` with format picker pills), **Magnet links** (handed to `aria2` or `rqbit` when installed; with aria2 the row draws the real piece map read from its `bitfield`, so holes in a 50%-done torrent are visible as holes, and a torrent whose tracker is dead still finishes instead of sitting at 100% waiting for a peer that will never answer), **Batch Pattern Expander** (`img_[001-100].png`), **Webpage Site Grabber**, and **RSS Auto-Downloader**.
- **One-Click Video Grabber:** Hover any video for a `⬇ KestremDM` button. The extension spots MP4/WebM files and HLS/DASH streams on the page (badge count + popup list) and picks the best source automatically — YouTube, Vimeo, X, TikTok and other supported sites go through `yt-dlp` for full quality with merged audio, with your cookies and referer forwarded.
- **Browser Extension Bridge (MV3):** Authenticated localhost bridge (`127.0.0.1:9420`) forwarding cookies & headers from Chrome, Brave, Arc, and Edge—plus **Expired Link Refresh** to resume broken CDN URLs from the exact byte offset.
- **Explicit Network Route:** One proxy for every request — `http://`, `https://`, `socks5://` or `socks5h://`, with credentials in the URL — or leave it on `system`, which reads the actual OS setting (macOS SystemConfiguration, the Windows internet-settings registry) and honours its exception list, not just `http_proxy` in the environment. Covers segments, probes, the video path (yt-dlp), batch, grabber and **torrents** — `aria2` takes an http:// proxy (trackers, webseeds, the `.torrent` fetch), `rqbit` takes SOCKS5 and tunnels peer connections too. A combination a backend cannot honour is refused rather than sent around the proxy, a PAC-file-only setup is reported rather than silently bypassed, and an unparseable value is rejected instead of half-applied. Verified end to end by downloading 20 MB from a hostname that cannot resolve, entirely through a local proxy.
- **Per-Download Route:** Each transfer can carry its own proxy — a different exit for one geo-blocked file, or `Direct` to escape a corporate proxy that is mangling a single host — without touching Settings. The route follows the task through its probe, every segment, the extra HTTP/2 sockets, yt-dlp, aria2 and rqbit, and is shown on the row so a slow one explains itself, and can be changed there later — pause it, pick another exit, resume where it stopped — so a download that turns out to be blocked does not have to be thrown away and started again. A running transfer keeps the route it began with. A route can also be **tested before you trust it**: one button in Settings, or `--check-route --route <url|direct> [--json]` on the command line, sends a single real request through that route and says where it went and what came back — `HTTP 204 in 162 ms`, or `Connection refused (os error 61)`, or `not a route this build can use` — without creating a download. CLI: `--route <url|direct>`; the row's route menu carries the same Test, so a download that is failing on its own exit can be diagnosed without opening Settings — and it tests what the box in front of you holds, applied or not. The extension's popup has the same three-way choice under **Route for these downloads**, and sends *nothing* when it is left on *Use KestremDM's setting*, so the browser follows the app instead of drifting from it.
- **Headless NAS / Server Daemon:** Run `kestrem --daemon --port 9421` (or Docker) and manage transfers from any browser — 13 MB resident, measured with `bench/mem.py` (the desktop window is 167 MB, almost all of it macOS WebKit).

---

## Install

### macOS (Homebrew)
```bash
brew install --cask lightcode4/tap/kestremdm
```
Or download the `.dmg` (Apple Silicon & Intel) from [GitHub Releases](https://github.com/lightcode4/kestremdm/releases/latest).

> **First launch:** the build is ad-hoc signed, not yet Developer ID signed or
> notarized, so macOS will say it cannot verify the developer. Right-click
> KestremDM in Applications → **Open** → **Open**, or clear the quarantine flag
> once: `xattr -dr com.apple.quarantine /Applications/KestremDM.app`. The bundle
> seal itself is valid (`codesign --verify --deep --strict` passes, checked in CI
> on every release), so this is the ordinary unidentified-developer prompt, not a
> damaged download.

### Windows
Download the `.msi` or `.exe` installer from [GitHub Releases](https://github.com/lightcode4/kestremdm/releases/latest).

Or, once the manifest PR lands: `winget install LightCode4.KestremDM` (microsoft/winget-pkgs#511778).

### Linux
Download the `.AppImage` or `.deb` package from [GitHub Releases](https://github.com/lightcode4/kestremdm/releases/latest).

Both carry yt-dlp, ffmpeg and ffprobe under `usr/lib/KestremDM/sidecars`, so a
clean Ubuntu 22.04 machine downloads from YouTube, X, Instagram, Threads and the
rest without installing anything first. The engine looks there before it looks at
`/usr/bin`, which on Ubuntu holds a 301 KB ffmpeg 4.4 stub.

### Docker (Headless NAS / Server)
```bash
docker compose up -d
# Open http://localhost:9421/ and paste the X-Kestrem-Token printed in logs
```

### Browser Extension (Chrome / Brave / Arc / Edge)
1. Download `kestremdm-extension.zip` (45 KB) from [GitHub Releases](https://github.com/lightcode4/kestremdm/releases/latest) and unzip it — or point **Load unpacked** straight at the `extension/` folder in this repo.
2. Open `chrome://extensions` → enable **Developer mode** → **Load unpacked** → pick the unzipped folder.
3. Open KestremDM once. The extension pairs with the app automatically — no token to paste.
   (Fallback: click **Copy Ext Token** in KestremDM's sidebar and paste it under **Manual pairing** in the extension popup.)

Headless / CLI-only setups can register the pairing host with `kestrem --register-native-host`.

---

## Keyboard Shortcuts
| Shortcut | Action |
| :--- | :--- |
| `⌘K` / `Ctrl+K` | Open Command Palette & Time Machine search |
| `⌘V` / `Ctrl+V` | Paste any URL, magnet, or batch pattern to queue instantly |
| `Esc` | Close active modal or palette |

---

## Development

```bash
# Run Rust engine tests
cargo test -p kestrem-engine

# Reproducible throughput benchmark vs aria2/curl (local throttled origin)
cargo build --release -p kestrem-cli && python3 bench/run.py

# Run standalone CLI
cargo run -p kestrem-cli -- https://ash-speed.hetzner.com/100MB.bin 16

# Run headless NAS daemon
cargo run -p kestrem-cli -- --daemon --port 9421

# Run Tauri desktop app in dev mode
cd app && npm install && npm run tauri dev
```

### Scriptable CLI

The binary is `kestrem`. It reports progress as newline-delimited JSON with
`--json`, and its exit codes are stable: `0` finished, `1` failed, `2` bad
arguments.

```bash
kestrem --help                                   # usage, options, exit codes
kestrem --version
kestrem https://host/file.iso 16 --json | jq -r '.percent // empty'
kestrem https://host/file.iso 16 ~/Downloads     # url, segments, destination
kestrem --doctor                                 # what a bug report never says
```

`--doctor` checks the things that actually explain a failed download and prints
one table: a real request through the route (and why it failed, if it did), what
the OS says about the proxy, whether the store and the download folder accept
writes, free space, which sidecars are present, and the settings that make a
transfer slow — speed cap, queue limits, a held queue. `--json` gives the same
as objects, and the exit code is `1` if anything failed, so it can gate an
install check:

```
  PASS  route     direct (nothing configured) — HTTP 204 in 330 ms via http://cp.cloudflare.com/generate_204
  INFO  system    no proxy set in the OS or the environment
  PASS  store     1 download · ~/Library/Application Support/kestremdm/kestremdm.sqlite · settings readable
  INFO  tools     yt-dlp no · ffmpeg yes · torrent aria2c
  PASS  disk      225.2 GB free of 494.4 GB at ~/Downloads
  PASS  write     can create and remove files in ~/Downloads
```

A finished transfer prints the file path and its SHA-256 on the `completed`
event, so a pipeline can verify the artifact without a second pass. Windows
binaries are Authenticode-signed in CI when a certificate is configured — see
[docs/SIGNING.md](docs/SIGNING.md).
