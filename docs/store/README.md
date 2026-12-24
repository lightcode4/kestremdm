# Store assets

Everything the Chrome Web Store asks for, at the sizes it asks for, except where
noted below. Regenerate the tiles with the command in the last section; the
screenshots come from the real interface against `?mock=1`.

- `listing.md` — name, short description, category, single-purpose statement,
  the detailed description, screenshot captions and the submission checklist,
  written to be pasted into the form. Character counts measured.
- `privacy.md` / `privacy.html` — the privacy policy, in Markdown and as a
  self-contained page. Every claim was checked against the extension's code:
  the only host it ever contacts is `127.0.0.1`. Publish the HTML somewhere
  stable (GitHub Pages on this repo is the obvious place) before submitting.

| File | Size | Where it goes |
|---|---|---|
| `icon-128.png` | 128×128 | Store icon — the extension's own `icons/128.png`, not a redraw |
| `01-main-dark.png` | 1280×800 | Screenshot 1 — the list, the cap, a segmented download running |
| `02-route-menu.png` | 1280×800 | Screenshot 2 — per-download routing, opened on one row |
| `03-route-test.png` | 1280×800 | Screenshot 3 — Settings, network route with its Test button |
| `promo-440x280.png` | 440×280 | Small promo tile |
| `marquee-1400x560.png` | 1400×560 | Marquee promo tile (optional slot) |

Screenshots 01–03 are `?mock=1`: the bridge is faked, the numbers are invented.
They show the real interface, not the real machine, so anything published with
them should say so — the store listing is a description of the product, and the
separate benchmark documents under `bench/results/` are where measured numbers
live.

## What is still missing

- **Two more screenshots** (the store allows five). Worth taking from the real
  app rather than the mock: a completed 1 GB download, and the Doctor output.
- **$5 developer registration**, which also gets a publisher id.
- **A privacy policy URL.** The extension requests `cookies`, `webRequest`,
  `<all_urls>` and `nativeMessaging`. Chrome requires a policy for that, and it
  has to say plainly what is read, what leaves the machine (nothing does — the
  bridge is `127.0.0.1:9420`) and what is stored.
- **A description and a category**, plus the single-purpose statement Chrome
  now demands for broad host permissions.

## Regenerating the promo tiles

The tiles are composed from `app/public/kestrel-mark.png`, never redrawn, so they
cannot drift from the app icon:

```sh
/tmp/venv/bin/python3 - <<'PY'
from PIL import Image, ImageDraw, ImageFont
MARK = Image.open("app/public/kestrel-mark.png").convert("RGBA")
FONT = "/System/Library/Fonts/SFNS.ttf"
# see git history for the full composer: centred lockup, fitted text
PY
```
