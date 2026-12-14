<p align="center">
  <img src="docs/kestrem-icon.png" width="96" height="96" alt="KestremDM Icon" />
</p>

<h1 align="center">KestremDM</h1>

<p align="center">
  <strong>Cross-platform, Rust-powered Telemetry Pro Internet Download Manager (~8.5 MB installer, ~22 MB idle RAM)</strong>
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
- **Multi-Mirror Acceleration & Auto SHA-256:** Pull segments across multiple mirrors in parallel and automatically discover/verify `<url>.sha256` sidecars.
- **Telemetry Pro UI + `⌘K` Command Palette:** Live 60s throughput graph, 16-segment chunk heatmap (amber for work-stolen segments), global `⌘V` paste, drag-and-drop capture, duplicate warnings, and `ON DISK` / `MOVED` Time Machine tracking.
- **Call Mode & True Auto Call Mode:** One-click 15 MB/s cap from the header or menubar tray—or arm **AUTO CALL** to throttle automatically whenever Zoom, FaceTime, Discord, Teams, or Webex is active.
- **Smart Auto-Routing & Pipelines:** Route files by extension/domain (`Installers`, `Archives`, `Videos`, `Documents`, `ISOs`), auto-extract archives, and run custom post-download shell hooks.
- **Unified Protocols:** HTTP/1.1 & HTTP/2, **YouTube/HLS/DASH streams** (`yt-dlp` + `ffmpeg` with format picker pills), **BitTorrent / Magnet links**, **Batch Pattern Expander** (`img_[001-100].png`), **Webpage Site Grabber**, and **RSS Auto-Downloader**.
- **One-Click Video Grabber:** Hover any video for a `⬇ KestremDM` button. The extension spots MP4/WebM files and HLS/DASH streams on the page (badge count + popup list) and picks the best source automatically — YouTube, Vimeo, X, TikTok and other supported sites go through `yt-dlp` for full quality with merged audio, with your cookies and referer forwarded.
- **Browser Extension Bridge (MV3):** Authenticated localhost bridge (`127.0.0.1:9420`) forwarding cookies & headers from Chrome, Brave, Arc, and Edge—plus **Expired Link Refresh** to resume broken CDN URLs from the exact byte offset.
- **Headless NAS / Server Daemon:** Run `kestrem --daemon --port 9421` (or Docker) and manage transfers from any browser.

---

## Install

### macOS (Homebrew)
```bash
brew install --cask lightcode4/tap/kestremdm
```
Or download the `.dmg` (Apple Silicon & Intel) from [GitHub Releases](https://github.com/lightcode4/kestremdm/releases/latest).

### Windows
Download the `.msi` or `.exe` installer from [GitHub Releases](https://github.com/lightcode4/kestremdm/releases/latest).

### Linux
Download the `.AppImage` or `.deb` package from [GitHub Releases](https://github.com/lightcode4/kestremdm/releases/latest).

### Docker (Headless NAS / Server)
```bash
docker compose up -d
# Open http://localhost:9421/ and paste the X-Kestrem-Token printed in logs
```

### Browser Extension (Chrome / Brave / Arc / Edge)
1. Download `kestremdm-extension.zip` from [GitHub Releases](https://github.com/lightcode4/kestremdm/releases/latest) and unzip it (or use the `extension/` folder).
2. Open `chrome://extensions` → enable **Developer mode** → **Load unpacked**.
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
cargo test -p vortex-engine

# Run standalone CLI
cargo run -p vortex-cli -- https://ash-speed.hetzner.com/100MB.bin 16

# Run headless NAS daemon
cargo run -p vortex-cli -- --daemon --port 9421

# Run Tauri desktop app in dev mode
cd app && npm install && npm run tauri dev
```
