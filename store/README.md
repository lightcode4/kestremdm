# Store submission kit

Everything a reviewer needs, in one place. The zips themselves come from the
release workflow (`kestremdm-extension.zip`, attached to every release since
v0.3.0) — never upload a hand-built zip that differs from the tagged one.

---

## Chrome Web Store

**Developer account:** paid ($5), one-time. Nothing here can do that part for you.

### Listing fields

| Field | Value |
| :-- | :-- |
| Name | KestremDM Companion |
| Summary (132 max) | Catch downloads and videos in your browser and send them to the KestremDM download manager. |
| Category | Productivity |
| Language | English (United States) |
| Homepage | https://lightcode4.github.io/kestremdm/ |
| Support | https://github.com/lightcode4/kestremdm/issues |
| Privacy policy | https://lightcode4.github.io/kestremdm/privacy.html |

Detailed description:

```
KestremDM Companion is the browser half of KestremDM, a download manager that runs
on your own machine.

• Click the toolbar icon on any page: the popup lists the MP4/WebM files and
  HLS/DASH streams the page is using, with the size each one reports.
• Hover a video: a ⬇ KestremDM button appears, and the best source is picked for
  you (yt-dlp is used for YouTube-style sites so audio and video are merged).
• Catch downloads: a file the browser starts to download is handed to KestremDM,
  which resumes it, splits it across connections that actually work with that
  host, and verifies the SHA-256 when it finishes.
• Expired links: when a signed CDN link dies mid-transfer, paste a fresh one and
  the transfer continues at the exact byte offset instead of restarting.

The extension talks only to the KestremDM app on 127.0.0.1:9420. There is no
KestremDM server, no account, and no analytics. See the privacy policy.
```

### Permission justifications (the review form asks per permission)

Paste these verbatim — they are written to match `manifest.json`:

- **`downloads`** — Intercept a download the user starts so it can be routed to the desktop app. Without it the extension cannot see that a download exists.
- **`cookies`** — Attach the cookie header for the exact URL being handed to the app, so authenticated and time-limited links work. Cookies are sent only to `http://127.0.0.1:9420`.
- **`webRequest`** — Read response headers (content-type, content-length, disposition) to detect media and expiring signed URLs. No request bodies and no request modification.
- **`storage`** — Persist the pairing token and the user's own toggle settings locally.
- **`activeTab`** — Act only on the tab whose toolbar icon the user clicked.
- **`nativeMessaging`** — Reach the desktop app through Chrome's native messaging host when the localhost bridge is not running.
- **Host permission `<all_urls>`** — The extension exists to detect downloadable files and media on arbitrary sites; there is no smaller pattern that covers "any page the user is on". The content script reads media elements and network hints, and sends findings only to `127.0.0.1:9420`.

Remote code: **none**. The extension loads only files inside its own package; no
`eval`, no remote script, no `unsafe-eval`.

Data usage disclosures (the "privacy practices" tab): tick **Website content**
(read to detect media) and **Web history** (the URL being downloaded). Tick
"does not sell to third parties", "does not use for unrelated purposes",
"does not use for creditworthiness". Certify all three.

### Screenshots still needed by hand

The store wants 1–5 images at 1280×800 (or 640×400). Two are worth taking, and
they have to come from a real browser with the extension loaded, because a
mock would misrepresent the product:

1. The popup open over a page with a YouTube video, showing the format list.
2. KestremDM with the same file mid-transfer, showing the piece/segment heatmap.

Load `extension/` unpacked in Chrome/Brave, do both, capture. Do not fabricate
these — a store listing that shows a UI the reviewer cannot reproduce is a
rejection, and worse, a lie.

---

## Firefox (addons.mozilla.org) — not ready, and here is exactly why

The Firefox half is blocked on code, not paperwork. `manifest.json` declares
`background.service_worker`, and Firefox does not run MV3 service workers: it
needs `"background": {"scripts": ["background.js"]}` with `persistent: false`
(or Firefox's MV3 `scripts` form). Submitting today would ship a dead extension.

Two small changes would unblock it:

1. Build a second manifest variant (`manifest.firefox.json`) with `background.scripts` and without `nativeMessaging` (Firefox uses a different host manifest format: `allowed_extensions` instead of `allowed_origins`).
2. Register a separate native-messaging host JSON for Firefox's config directory — `~/.mozilla/native-messaging-hosts/` on Linux/macOS, `%APPDATA%\Mozilla\NativeMessagingHosts\` on Windows.

Until then, the honest listing says Chromium browsers only, which is what the
README says too.

---

## Winget (microsoft/winget-pkgs)

Opened as **PR microsoft/winget-pkgs#511778** on 2026-12-19.

Manifests live in `packaging/winget/manifests/l/LightCode4/KestremDM/0.3.0/` — the
folder case must match `PackageIdentifier` exactly or validation fails on the path,
not on the content.
and are copied verbatim into the PR branch. Notes for the next version:

- Bump all three files (`version`, `installer`, `locale`), not just one.
- Recompute `InstallerSha256` from the published `-setup.exe`, not from a local build.
- The `.msi` is not submitted on purpose: a `wix` manifest needs the MSI
  ProductCode, which pins upgrades to a single GUID. The NSIS installer is the
  same payload and needs only `/S`.
