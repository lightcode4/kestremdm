#!/usr/bin/env python3
"""Turn the master artwork into every icon this project ships.

One painted source (a flat image with a background, a shadow and a watermark in
the corner) has to become: the macOS .icns, a Windows .ico, the PNG sizes Tauri
asks for, the extension's four sizes, and the logo on the landing page. Doing
that by hand once is fine; doing it again when the mark changes is how a product
ends up with four slightly different logos.

So: the mark is lifted out by colour (it is the only saturated thing in the
frame), the tile behind it is drawn here rather than cropped, and every output
is a resample of one 1024 master. A rounded square drawn at 1024 and downsampled
stays a rounded square at 16; a cropped one keeps whatever faint edge the
original had, in the wrong place.

    tools/make_icons.py <master.webp|png>

Requires Pillow. Everything it writes is committed, so this only has to run when
the artwork changes.
"""

import io
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent

# The tile. Near-black, a hair lighter than pure black so it is still a shape on
# a black desktop, with a 1px-ish rim that survives being scaled down.
TILE = (10, 10, 11, 255)
RIM = (28, 28, 32, 255)
RADIUS = 0.225          # of the canvas; the squircle Apple and Microsoft both use
MARK = 0.60             # of the canvas, measured across the mark's own bounds
SMALL_MARK = 0.74       # the same, at 16-48 px, where a wide margin is wasted


def load_mark(path: Path) -> Image.Image:
    """The wing and the bolt, with everything else removed.

    The artwork is painted on black, so its own antialiased edges are already
    blended toward black: a 70%-covered edge pixel is 70% cyan and 30% nothing.
    Copying those pixels behind a new alpha leaves a dark rim — on the dark tile
    nobody notices, but in the header on a light bar the mark looks dirty and
    smaller than it is.

    So coverage is recovered rather than guessed: alpha is the pixel's brightest
    channel over that colour's own peak channel, and the colour is divided back
    out of it. Per colour, not globally: the bolt is brighter than the wing, and
    one shared peak would leave the whole wing slightly transparent and washed
    out. The peak is the most common interior value, not the brightest pixel,
    because a stray light pixel would otherwise pull every solid area down.
    """
    src = Image.open(path).convert("RGB")
    pixels = src.load()
    w, h = src.size

    # Saturation, not brightness: the tile and the background are grey, the mark
    # is cyan and orange, and the watermark in the corner is neither.
    samples: dict[bool, list[int]] = {True: [], False: []}
    for y in range(0, h, 2):
        for x in range(0, w, 2):
            r, g, b = pixels[x, y]
            if max(r, g, b) - min(r, g, b) > 40 and max(r, g, b) > 60:
                samples[b >= r].append(max(r, g, b))
    if not samples[True] and not samples[False]:
        raise SystemExit(f"no mark found in {path}: is the artwork still coloured?")

    def peak_of(values: list[int]) -> int:
        if not values:
            return 255
        counts: dict[int, int] = {}
        for v in values:
            counts[v // 4] = counts.get(v // 4, 0) + 1
        return max(counts, key=lambda k: counts[k]) * 4 + 2

    peak = {cls: peak_of(values) for cls, values in samples.items()}

    mark = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    out = mark.load()
    left, top, right, bottom = w, h, 0, 0
    for y in range(h):
        for x in range(w):
            r, g, b = pixels[x, y]
            # Hue, not brightness: the mark's own edge pixels are dark but still
            # strongly coloured, while the tile's rim is merely a slightly bluish
            # grey. Ratio, not difference, is what separates them.
            span = max(r, g, b) - min(r, g, b)
            if max(r, g, b) < 25 or span < 0.35 * max(r, g, b):
                continue  # background, tile, shadow, watermark: nothing to keep
            coverage = min(1.0, max(r, g, b) / peak[b >= r])
            if coverage <= 0.02:
                continue
            nr, ng, nb = (min(255, round(c / coverage)) for c in (r, g, b))
            out[x, y] = (nr, ng, nb, round(coverage * 255))
            left, top = min(left, x), min(top, y)
            right, bottom = max(right, x), max(bottom, y)

    if right <= left:
        raise SystemExit(f"no mark found in {path}: is the artwork still coloured?")
    return mark.crop((left, top, right + 1, bottom + 1))


def rounded_tile(size: int, rim: bool = True) -> Image.Image:
    tile = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    draw = ImageDraw.Draw(tile)
    radius = int(size * RADIUS)
    draw.rounded_rectangle([0, 0, size - 1, size - 1], radius=radius, fill=TILE)
    # Inset rim, drawn only where the tile already is, so the corners stay clean.
    # Below 24px a 1px rim is a sixteenth of the icon and just reads as a light
    # line around the edge, so small sizes go without it.
    if rim:
        inset = max(1, round(size * 0.004))
        draw.rounded_rectangle(
            [inset, inset, size - 1 - inset, size - 1 - inset],
            radius=radius - inset,
            outline=RIM,
            width=max(1, round(size * 0.004)),
        )
    return tile


def compose(mark: Image.Image, size: int = 1024, ratio: float = MARK) -> Image.Image:
    # Rendered larger and scaled down: a rounded corner drawn straight at 16px
    # has no room for antialiasing, so its curve comes out as a staircase.
    ss = 4 if size <= 256 else 2
    big = size * ss
    canvas = rounded_tile(big, rim=size >= 24)

    # Fit the mark inside MARK of the canvas, keeping its proportions, then place
    # it slightly above centre: the chevron at the bottom reads as part of the
    # arrow, and centring the bounding box would push the wing's tip into the rim.
    target = int(big * ratio)
    scale = min(target / mark.width, target / mark.height)
    fitted = mark.resize(
        (max(1, round(mark.width * scale)), max(1, round(mark.height * scale))),
        Image.LANCZOS,
    )
    x = (big - fitted.width) // 2
    y = (big - fitted.height) // 2 - int(big * 0.01)
    canvas.alpha_composite(fitted, (x, y))
    if big == size:
        return canvas
    small = canvas.resize((size, size), Image.LANCZOS)
    # LANCZOS leaves a percent or two of alpha in the pixels just outside a
    # rounded corner. Invisible on screen, but it is a faint square halo on white,
    # so anything under 4/255 becomes nothing.
    alpha = small.getchannel("A").point(lambda v: 0 if v < 4 else v)
    small.putalpha(alpha)
    return small


def _dib_frame(image: Image.Image) -> bytes:
    """One frame as a 32-bit DIB, the format Explorer has always understood.

    Height is doubled because a DIB icon stores two bitmaps: the colour one and
    a 1-bit AND mask. Windows 11 ignores the mask when the colour bitmap has an
    alpha channel, but older shells and a number of installers still read it, and
    a wrong mask shows up as a black box around the icon.
    """
    w, h = image.size
    pixels = image.convert("RGBA").load()
    rows = []
    for y in range(h - 1, -1, -1):  # DIBs are bottom-up
        row = bytearray()
        for x in range(w):
            r, g, b, a = pixels[x, y]
            row += bytes((b, g, r, a))
        rows.append(bytes(row))
    colour = b"".join(rows)

    # AND mask: 1 means "transparent", padded to a 4-byte boundary per row.
    stride = ((w + 31) // 32) * 4
    mask = bytearray()
    for y in range(h - 1, -1, -1):
        bits = bytearray(stride)
        for x in range(w):
            if pixels[x, y][3] < 128:
                bits[x // 8] |= 0x80 >> (x % 8)
        mask += bits

    header = struct.pack(
        "<IiiHHIIiiII",
        40,          # biSize
        w,           # biWidth
        h * 2,       # biHeight: colour bitmap + mask
        1,           # biPlanes
        32,          # biBitCount
        0,           # biCompression: BI_RGB
        len(colour) + len(mask),
        0, 0, 0, 0,
    )
    return header + colour + bytes(mask)


def save_ico(master: Image.Image, out: Path) -> None:
    """Windows wants two different things at two different sizes.

    A 256px frame must be PNG - a DIB that size is a quarter of a megabyte. Below
    that, a 32-bit DIB is the safer frame: it is what every shell and installer
    since Windows 95 reads, while PNG in a small frame is only guaranteed from
    Vista onward and still trips some packaging tools.
    """
    entries, blobs = [], []
    offset = 6 + 16 * 7
    for px in (16, 24, 32, 48, 64, 128, 256):
        frame = compose(master, px, SMALL_MARK if px <= 48 else MARK)
        if px >= 256:
            buf = io.BytesIO()
            frame.save(buf, format="PNG", optimize=True)
            data = buf.getvalue()
        else:
            data = _dib_frame(frame)
        entries.append(struct.pack("<BBBBHHII", px % 256, px % 256, 0, 0, 1, 32, len(data), offset))
        blobs.append(data)
        offset += len(data)

    out.write_bytes(struct.pack("<HHH", 0, 1, len(entries)) + b"".join(entries) + b"".join(blobs))


def save_icns(master: Image.Image, out: Path) -> None:
    """iconutil wants an .iconset folder with these exact names."""
    with tempfile.TemporaryDirectory() as tmp:
        iconset = Path(tmp) / "icon.iconset"
        iconset.mkdir()
        for name, px in [
            ("icon_16x16.png", 16),
            ("icon_16x16@2x.png", 32),
            ("icon_32x32.png", 32),
            ("icon_32x32@2x.png", 64),
            ("icon_128x128.png", 128),
            ("icon_128x128@2x.png", 256),
            ("icon_256x256.png", 256),
            ("icon_256x256@2x.png", 512),
            ("icon_512x512.png", 512),
            ("icon_512x512@2x.png", 1024),
        ]:
            master.resize((px, px), Image.LANCZOS).save(iconset / name)
        subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(out)], check=True)


def main() -> None:
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    mark = load_mark(Path(sys.argv[1]))
    master = compose(mark)
    master.save(ROOT / "tools" / "icon-master.png")

    def write(rel: str, px: int) -> None:
        path = ROOT / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        # Below about 48 the mark is a few pixels wide and the tile's margin is
        # wasted space: at those sizes it is redrawn larger rather than shrunk.
        image = (
            compose(mark, px, SMALL_MARK) if px <= 48 else master.resize((px, px), Image.LANCZOS)
        )
        image.save(path)
        print(f"{rel:<34} {px}x{px}")

    # Tauri reads these; the names are fixed by tauri.conf.json.
    write("app/src-tauri/icons/32x32.png", 32)
    write("app/src-tauri/icons/128x128.png", 128)
    write("app/src-tauri/icons/128x128@2x.png", 256)
    write("app/src-tauri/icons/icon.png", 512)
    save_icns(master, ROOT / "app/src-tauri/icons/icon.icns")
    print(f"{'app/src-tauri/icons/icon.icns':<34} 10 sizes")

    for px in (16, 32, 48, 128):
        write(f"extension/icons/{px}.png", px)
    # Windows picks 16/24/32/48/256 out of the .ico; drawing those larger here
    # means the .ico is not a downscale of a 60%-full master either.
    save_ico(compose(mark, 256, SMALL_MARK), ROOT / "app/src-tauri/icons/icon.ico")

    # The landing page shows it at 128; docs/ is what gets copied to the site.
    write("docs/kestrem-icon.png", 128)
    # The app's own header, two files: the tiled icon for anything that shows a
    # product tile, and the mark alone for the header, where a 20px dark tile on
    # a dark bar is invisible and the tile's corners are mush at that size.
    write("app/public/kestrel-icon.png", 128)
    mark_only = mark.copy()
    pad = int(max(mark.size) * 0.04)
    padded = Image.new("RGBA", (mark.width + pad * 2, mark.height + pad * 2), (0, 0, 0, 0))
    padded.alpha_composite(mark_only, (pad, pad))
    padded.save(ROOT / "app/public/kestrel-mark.png")
    print(f"{'app/public/kestrel-mark.png':<34} {padded.width}x{padded.height}")


if __name__ == "__main__":
    main()
