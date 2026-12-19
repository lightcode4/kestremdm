# KestremDM Launch & Distribution Checklist

## 1. Store & Package Manager Submissions

| Channel | State (2026-12-19) | What is left |
| :-- | :-- | :-- |
| Homebrew cask | **live**, v0.3.0 pinned with real sha256, `brew fetch` verified | bump the cask on each release |
| winget | **PR open**: microsoft/winget-pkgs#511778 | wait for review |
| Chrome Web Store | listing copy, permission justifications and privacy policy written (`store/README.md`) | $5 dev account, 1280×800 screenshots from a real browser |
| Firefox (AMO) | **blocked by code, not paperwork** | needs a `background.scripts` manifest variant and a Firefox native-messaging host file — see `store/README.md` |

The extension zip every store wants is built by the release workflow and attached
to the release as `kestremdm-extension.zip`. Never upload a hand-built zip.
Privacy policy for both stores: `https://lightcode4.github.io/kestremdm/privacy.html`
(source: `docs/privacy.html`).

## 2. Optional Code Signing (Settings → Secrets, then Settings → Variables)
Add the secrets below, **then** set the repository variable `APPLE_SIGNING` to `true` so the release job exports them. Leaving the secrets in place without that variable is deliberate: an empty `APPLE_CERTIFICATE` makes the macOS bundler attempt a PKCS#12 import and fail the build (this is what broke the first v0.3.0 run).
- **macOS:** `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`
- **Windows:** `TAURI_SIGNING_PRIVATE_KEY` (or Azure Trusted Signing / SignPath)

---

## 3. Ready-to-Post Launch Copy

### Hacker News (Show HN)
**Title:** `Show HN: KestremDM – A 9.4 MB Rust + Tauri download manager with work-stealing`

**Body:**
> Hi HN! I built **KestremDM** because most download managers are either Windows-only, stuck in 2005 UIs, ad-ridden, or ship 250 MB Electron bundles just to sit in the menubar.
>
> KestremDM is built with a pure Rust async engine (`tokio` + `reqwest` + SQLite) and a Tauri v2 frontend (9.1 MB `.dmg`, 6.3 MB `.msi`):
> - **Dynamic work-stealing:** When fast segments finish early, they bisect the slowest remaining active chunk in place so a single slow connection never bottlenecks the download.
> - **Multi-mirror + auto SHA-256:** Pull segments across mirrors simultaneously and auto-discover `<url>.sha256` sidecars.
> - **Auto Call Mode:** Automatically caps throughput to 15 MB/s when Zoom, FaceTime, Discord, Teams, or Webex is active, then ramps back to 100% when the call ends.
> - **Unified workflows:** HTTP, YouTube/HLS streams (`yt-dlp` + `ffmpeg`), Magnet links via `aria2`/`rqbit` (no built-in BitTorrent client yet), Batch Pattern Expander (`img_[001-100].png`), Webpage Site Grabber, RSS Auto-Downloader, Manifest V3 browser extension, and a headless NAS daemon (`kestrem --daemon`).
>
> Repo: https://github.com/lightcode4/kestremdm
> Landing page: https://lightcode4.github.io/kestremdm/
>
> Would love feedback on the work-stealing engine, UI density, or features you miss from IDM/JDownloader/aria2!

### Reddit (`r/rust`, `r/macapps`, `r/software`)
**Title:** `I built KestremDM — a fast, open-source Rust + Tauri v2 download manager with dynamic work-stealing, Auto Call Mode, and a 9.4 MB installer`
