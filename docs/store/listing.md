# Chrome Web Store listing — KestremDM Companion

Everything the submission form asks for, written to be pasted. Character limits
are Chrome's; the counts were measured, not estimated.

## Name (45 max)

```
KestremDM Companion
```
19 characters.

## Short description (132 max)

```
Hand downloads and videos to KestremDM, the segmented download manager running on your own computer.
```
100 characters.
## Category

**Productivity** (primary). Not "Developer Tools": nothing here is for developers.

## Language

English.

## Single purpose (the store now requires this statement)

```
The extension's single purpose is to hand downloads from the browser to the KestremDM desktop application on the same computer. It recognises when a page offers a file or a video, and passes that address to the application the user has installed, which performs the download.
```

## Detailed description

```
KestremDM Companion connects your browser to KestremDM, a download manager that
runs on your own computer. The browser is good at finding files and bad at
downloading them; this hands the second job to something built for it.

WHAT IT DOES

* Catches downloads. When you start a download, the extension offers it to
  KestremDM instead, then cancels the browser's copy. Nothing is downloaded
  twice.
* Finds the video. Media served in fragments - the kind your browser plays but
  will not let you save - is detected from response headers, and the address is
  passed along so the application can fetch it properly.
* Keeps you signed in. Files behind a login need your session. The extension
  passes the cookies for that one address to the application, over loopback, so
  protected downloads arrive as files instead of login pages.
* Per-download routing. Send one file direct, another through a proxy, without
  changing a global setting.
* Tells you where it is. A badge on the toolbar icon shows what is running.

WHAT IT NEEDS

The KestremDM desktop application, installed on the same machine. The extension
is useless without it and says so rather than failing quietly. They talk over
127.0.0.1 only; nothing leaves your computer.

WHAT IT DOES NOT DO

No account. No telemetry. No analytics. No server of ours exists that could
receive your data, and the extension contacts no address other than your own
machine. It reads the URL, the response headers and the cookies of the download
you asked for - never page content, never keystrokes, never files.

OPEN SOURCE

The extension and the application are both at
https://github.com/lightcode4/kestremdm - read the code before you trust it.
```

## Privacy practices tab

- **Does the item collect user data?** The honest answer for the form is *no
  data is transmitted off the device*: URLs, cookies and headers are handed to a
  local process on the same machine. If the form forces a category because
  cookies are read, tick **Authentication information** and link the policy —
  the policy explains that it never leaves the machine.
- **Privacy policy URL:** required. Needs the page in `privacy.html` (or
  `privacy.md`) published somewhere stable.

## Screenshots, in the order they should appear

| File | Caption |
|---|---|
| `01-main-dark.png` | The list, the speed cap, a segmented download running |
| `02-route-menu.png` | Per-download routing, opened on one row |
| `03-route-test.png` | Settings, network route with its Test button |

All three are `?mock=1` captures of the real interface with invented numbers.
That is normal for a store listing, but it means the listing must not imply the
figures are measured — measured numbers live in `bench/results/`.

## Before submitting

- [ ] `sudo xcodebuild -license` if building here, or the extension build is fine but the app is not
- [ ] $5 developer registration, which assigns the publisher id
- [ ] Privacy policy published at a stable URL
- [ ] Two more screenshots if you want five: a finished 1 GB download, and `--doctor`
- [ ] Check the `key` in `manifest.json` is the one tied to the publisher account, or the extension id will change on upload
