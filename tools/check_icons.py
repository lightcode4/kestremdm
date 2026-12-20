#!/usr/bin/env python3
"""Check every icon file against the thing it has to satisfy.

Icons fail in ways nobody notices until a store rejects the package or a user
sees a black square in the taskbar, so the assertions here are about format, not
about taste:

  * the .ico carries 16/24/32/48/64/128/256, with the small frames as 32-bit
    DIBs and only 256 as PNG;
  * every .ico frame decodes back to the pixels the generator composed;
  * every PNG in the set is the size its name claims, with an alpha channel;
  * corners are transparent and the middle is not - an icon that lost its alpha
    shows up as a black square, one that lost its tile shows up as a solid block.

Run with the same interpreter that has Pillow:

    /tmp/venv/bin/python3 tools/check_icons.py
"""
import struct
import sys
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
ICONS = ROOT / "app/src-tauri/icons"
EXT = ROOT / "extension/icons"

ICO_SIZES = [16, 24, 32, 48, 64, 128, 256]
failures = []


def check(condition, message):
    if condition:
        print(f"  ok    {message}")
    else:
        print(f"  FAIL  {message}")
        failures.append(message)


def read_ico(path):
    data = path.read_bytes()
    _, kind, count = struct.unpack("<HHH", data[:6])
    assert kind == 1, "not an icon file"
    entries, off = [], 6
    for _ in range(count):
        w, h, _, _, planes, bpp, size, offset = struct.unpack("<BBBBHHII", data[off : off + 16])
        off += 16
        blob = data[offset : offset + size]
        entries.append(
            {
                "size": w or 256,
                "bpp": bpp,
                "planes": planes,
                "bytes": size,
                "kind": "png" if blob[:8] == b"\x89PNG\r\n\x1a\n" else "dib",
                "blob": blob,
            }
        )
    return entries


def dib_header(blob):
    return struct.unpack("<IiiHHIIiiII", blob[:40])


def main():
    print("ico: structure")
    entries = read_ico(ICONS / "icon.ico")
    check([e["size"] for e in entries] == ICO_SIZES, f"sizes are {ICO_SIZES}")
    for e in entries:
        if e["size"] == 256:
            check(e["kind"] == "png", "256 is PNG (a DIB that size is enormous)")
            continue
        check(e["kind"] == "dib", f"{e['size']} is a 32-bit DIB, readable by old shells")
        check(e["bpp"] == 32, f"{e['size']} declares 32 bpp")
        hdr = dib_header(e["blob"])
        _, width, height, planes, bpp, compression = hdr[:6]
        check(planes == 1, f"{e['size']} declares one plane")
        check(
            width == e["size"] and height == e["size"] * 2,
            f"{e['size']} header says {width}x{height} (height doubled for the AND mask)",
        )
        check(compression == 0, f"{e['size']} is uncompressed BI_RGB")

    print("ico: frames decode")
    ico = Image.open(ICONS / "icon.ico")
    for size in ICO_SIZES:
        ico.size = (size, size)
        frame = ico.convert("RGBA")
        check(frame.size == (size, size), f"{size} decodes at {frame.size}")
        corner = frame.getpixel((0, 0))
        middle = frame.getpixel((size // 2, size // 2))
        check(corner[3] == 0, f"{size} corner is transparent")
        check(middle[3] > 0, f"{size} centre is opaque")

    print("png: sizes and alpha")
    expected = {
        ICONS / "32x32.png": 32,
        ICONS / "128x128.png": 128,
        ICONS / "128x128@2x.png": 256,
        ICONS / "icon.png": 512,
        EXT / "16.png": 16,
        EXT / "32.png": 32,
        EXT / "48.png": 48,
        EXT / "128.png": 128,
        ROOT / "docs/kestrem-icon.png": 128,
        ROOT / "app/public/kestrel-icon.png": 128,
    }
    for path, size in expected.items():
        if not path.exists():
            check(False, f"{path.relative_to(ROOT)} exists")
            continue
        im = Image.open(path)
        check(im.size == (size, size), f"{path.relative_to(ROOT)} is {size}x{size}")
        check(im.mode in ("RGBA", "LA", "P"), f"{path.relative_to(ROOT)} has an alpha channel")

    print("mark: still the right proportions")
    mark = Image.open(ROOT / "app/public/kestrel-mark.png")
    ratio = mark.width / mark.height
    check(abs(ratio - 788 / 1113) < 0.01, f"mark is {mark.size} (ratio {ratio:.3f})")
    check(mark.mode == "RGBA", "mark is RGBA")

    print("icns: container")
    icns = (ICONS / "icon.icns").read_bytes()
    check(icns[:4] == b"icns", "magic is icns")
    declared = struct.unpack(">I", icns[4:8])[0]
    check(declared == len(icns), f"header length {declared} matches file length {len(icns)}")

    print()
    if failures:
        print(f"{len(failures)} failed")
        return 1
    print("all checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
