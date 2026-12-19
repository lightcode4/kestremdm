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

## 2. macOS signing & notarization (Settings → Secrets, then Settings → Variables)

**What ships today:** ad-hoc signed. `tauri.conf.json` pins
`bundle.macOS.signingIdentity: "-"`, so every macOS build gets a real bundle seal
(`Contents/_CodeSignature/CodeResources`, Info.plist bound, hardened runtime on)
without a certificate. Verified on the v0.3.0 sources: `codesign --verify --deep
--strict` exits 0 and `spctl` reports `rejected` (exit 3) with no "damaged"
complaint. Before this change the bundle carried only the linker's signature —
no `_CodeSignature` at all — and `codesign --verify` failed with *"code has no
resources but signature indicates they must be present"*, which is the state
macOS reports as damaged.

**Every release records the evidence** in `checksums-macos.txt`, attached to the
release: the `codesign --verify` result, the CodeDirectory flags, the `spctl`
verdict, the stapler verdict, and the `.dmg` hashes. `codesign --verify` is a
gate — the build fails if the seal does not validate. `spctl` and `stapler` are
not gates: while the build is unnotarized they are expected to reject.

**To go to Developer ID + notarization**, add these secrets and *then* set the
repository variable `APPLE_SIGNING` to `true`:

| Secret | What it is |
| :-- | :-- |
| `APPLE_CERTIFICATE` | Developer ID Application `.p12`, base64: `base64 -i cert.p12 \| pbcopy` |
| `APPLE_CERTIFICATE_PASSWORD` | password used when exporting the `.p12` |
| `APPLE_SIGNING_IDENTITY` | `Developer ID Application: Name (TEAMID)` |
| `APPLE_ID` | Apple ID for notarization |
| `APPLE_PASSWORD` | an app-specific password for that Apple ID |
| `APPLE_TEAM_ID` | 10-character team ID |

The variable matters more than the secrets: with the secrets present but
`APPLE_SIGNING` unset, nothing is exported, so the build stays ad-hoc — which is
the safe default. The reverse (secrets absent, variable true) is what broke the
first v0.3.0 run: an empty `APPLE_CERTIFICATE` makes the bundler try to import an
empty PKCS#12 and die with *"Unable to decode the provided data"*.

When signing is on, the workflow writes `app/src-tauri/tauri.mac-sign.json` with
the real identity and passes it as `--config`, so the certificate overrides the
`"-"` in the committed config by exactly one flag. After that, `checksums-macos.txt`
should show `TeamIdentifier: <TEAMID>` and `stapler` should report a validated
ticket — if those two lines still say `not set` and `does not have a ticket`, the
run was ad-hoc.

- **Windows:** `WINDOWS_CERTIFICATE_BASE64` + `WINDOWS_CERTIFICATE_PASSWORD` feed
  `packaging/windows/sign.ps1`; the release job then records `Authenticode OK`
  per artifact in `checksums-windows.csv`.

---

## 3. Ready-to-Post Launch Copy

### Hacker News (Show HN)
**Title:** `Show HN: KestremDM – A 9.3 MB Rust + Tauri download manager with work-stealing`

**Body:**
> Hi HN! I built **KestremDM** because most download managers are either Windows-only, stuck in 2005 UIs, ad-ridden, or ship 250 MB Electron bundles just to sit in the menubar.
>
> KestremDM is built with a pure Rust async engine (`tokio` + `reqwest` + SQLite) and a Tauri v2 frontend (9.3 MB `.dmg`, 6.8 MB `.msi`):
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
**Title:** `I built KestremDM — a fast, open-source Rust + Tauri v2 download manager with dynamic work-stealing, Auto Call Mode, and a 9.3 MB installer`
