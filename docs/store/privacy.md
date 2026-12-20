# Privacy policy — KestremDM Companion

Draft, written against the extension's actual code on 2026-12-20. Every claim
here was checked against `extension/background.js`, `content.js` and
`popup.js`; nothing is aspirational. Have someone read it as a legal document
before publishing, and update it if the extension starts contacting anything
other than `127.0.0.1`.

---

**KestremDM Companion does not send your data anywhere. It talks to one address:
your own computer.**

The extension exists to hand downloads from your browser to the KestremDM
desktop application running on the same machine. That application listens on
`127.0.0.1:9420`, the loopback interface. The extension contacts no other host:
there is no analytics service, no telemetry endpoint, no account, and no server
of ours that could receive anything even if we wanted it to.

## What the extension reads

- **The address of the file you are downloading**, and the page it came from.
- **Cookies for that address**, when you send a download to KestremDM. Many
  files are served only to a signed-in session; without the cookie the desktop
  application would receive a login page instead of your file. Cookies are read
  for that one URL, passed over loopback to the application, and not stored by
  the extension.
- **Response headers** for requests your browser makes, so it can tell a video
  or an archive apart from a web page. Headers only — never response bodies, and
  never the content of a page you are reading.

## What the extension stores, and where

Three things, all in `chrome.storage` on your machine:

- your settings (which downloads to catch, which route to use),
- the bridge port to reach the application,
- a pairing token issued by the application, so that other software on your
  machine cannot drive it.

Per-tab state is kept in `chrome.storage.session` and disappears when the
browser closes. Uninstalling the extension deletes all of it.

## What the extension never does

- It does not send data to us, to advertisers, or to any third party.
- It does not sell, share, or transfer data to anyone.
- It does not use data to determine creditworthiness or for lending.
- It does not read page content, keystrokes, or files — only the URLs, headers
  and cookies described above, and only to start a download you asked for.

## Permissions, and why each one is needed

| Permission | Why |
|---|---|
| `downloads` | catch the download you started and cancel the browser's copy once KestremDM has it |
| `cookies` | attach your session for that one URL so protected files can be fetched |
| `storage` | remember your settings and the pairing token |
| `activeTab` | read the current tab's address when you click the toolbar button |
| `webRequest` | read response headers to recognise media files; no bodies |
| `nativeMessaging` | ask the desktop application for a pairing token |
| `host_permissions: <all_urls>` | a download can begin on any site, and the header check has to see it to decide |
| `host_permissions: http://127.0.0.1:9420/*` | the local bridge, the only address it talks to |

## Removing your data

Uninstall the extension, or clear its data from `chrome://extensions`. The
desktop application keeps its own download history in
`~/Library/Application Support/kestremdm/` on macOS; delete that folder to remove
it.

## Contact

Questions about this policy: open an issue at
`https://github.com/lightcode4/kestremdm/issues`.

Last updated: 2026-12-20.
