# KestremDM

Cross-platform, high-speed **Telemetry Pro** Internet Download Manager built with **Rust + Tauri v2 + React + Tailwind CSS + SQLite**.

## Workspace Layout

- `crates/engine` — Core async Rust download engine (`tokio`, `reqwest`, multi-segment HTTP Range downloader with dynamic work-stealing, token-bucket Call Mode bandwidth limiter, crash-safe SQLite state, SHA-256 verification, auto-routing rules & post-download pipelines, batch pattern expander, `yt-dlp`/`ffmpeg` streams, BitTorrent/Magnet support, and authenticated localhost extension bridge).
- `crates/cli` — Standalone `kestrem` CLI (`kestrem <url> [segments] [output_dir]`).
- `app/` — Tauri v2 desktop app with the Telemetry Pro React + TypeScript + Tailwind UI and native menubar/system tray widget.
- `extension/` — Manifest V3 Chrome/Firefox companion extension (`KestremDM Companion`).

## Quick Start

```bash
# Run engine unit tests
cargo test -p vortex-engine

# Test CLI download
cargo run -p vortex-cli -- https://speed.hetzner.de/100MB.bin 16

# Run Desktop App
cd app && npm run tauri dev
```
