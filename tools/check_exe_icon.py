#!/usr/bin/env python3
"""Verify that a Windows .exe really carries the icon we ship.

Why this exists: the v0.4.0 and v0.4.1 installers both looked fine in the repo
and wrong on disk. `bundle.icon` listed `icons/icon.ico`, yet the built NSIS
installer contained NSIS's MUI default (`modern-install.ico`) frame-for-frame,
because `bundle.windows.nsis.installerIcon` was never set. Nothing in the repo
could tell you that; only the binary could.

Usage:
    python tools/check_exe_icon.py <file.exe> [<icon.ico>]

Exits 0 when at least one embedded RT_ICON frame is byte-identical to a frame in
the reference .ico, 1 when none is (the file is carrying somebody else's icon),
2 on usage/parse errors.

Needs `pefile` (pip install pefile).
"""
from __future__ import annotations

import hashlib
import struct
import sys

try:
    import pefile
except ImportError:  # pragma: no cover - environment problem, not a verdict
    sys.exit("check_exe_icon: pefile is required (pip install pefile)")


def ico_frames(path: str) -> dict[tuple[int, int], bytes]:
    """Map (size, bits_per_pixel) -> raw frame bytes for an .ico file."""
    data = open(path, "rb").read()
    if data[:4] != b"\x00\x00\x01\x00":
        raise SystemExit(f"{path}: not an .ico file")
    count = struct.unpack_from("<H", data, 4)[0]
    frames: dict[tuple[int, int], bytes] = {}
    for i in range(count):
        width, _h, _colors, _res, _planes, bpp, size, offset = struct.unpack_from(
            "<BBBBHHII", data, 6 + i * 16
        )
        frames[(width or 256, bpp)] = data[offset : offset + size]
    return frames


def exe_icons(path: str) -> list[tuple[int, int, bytes]]:
    """Return (width, bits_per_pixel, bytes) for every RT_ICON in a PE file."""
    pe = pefile.PE(path, fast_load=True)
    pe.parse_data_directories(
        directories=[pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_RESOURCE"]]
    )
    out: list[tuple[int, int, bytes]] = []
    for entry in getattr(pe, "DIRECTORY_ENTRY_RESOURCE", None).entries or []:
        if entry.id != pefile.RESOURCE_TYPE["RT_ICON"]:
            continue
        for name in entry.directory.entries:
            for lang in name.directory.entries:
                blob = pe.get_data(lang.data.struct.OffsetToData, lang.data.struct.Size)
                if blob[:8] == b"\x89PNG\r\n\x1a\n":
                    # 256px frames are PNG-compressed; width lives in IHDR.
                    width = struct.unpack_from(">I", blob, 16)[0]
                    out.append((width, 32, blob))
                    continue
                # BITMAPINFOHEADER: biWidth, biHeight, biBitCount
                width, _height, _planes, bpp = struct.unpack_from("<iiHH", blob, 4)
                out.append((width, bpp, blob))
    return out


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print(__doc__.strip().splitlines()[0])
        return 2
    exe = argv[1]
    ref = argv[2] if len(argv) > 2 else "app/src-tauri/icons/icon.ico"
    wanted = ico_frames(ref)
    found = exe_icons(exe)
    if not found:
        print(f"FAIL {exe}: no RT_ICON resources at all")
        return 1
    hits = [(w, bpp) for w, bpp, blob in found if wanted.get((w, bpp)) == blob]
    print(f"reference {ref}: {sorted(wanted)}")
    print(f"{exe}: {len(found)} frames -> {[(w, bpp) for w, bpp, _ in found]}")
    if hits:
        print(f"PASS {len(hits)} frame(s) identical to the shipped icon: {sorted(hits)}")
        return 0
    print("FAIL no embedded frame matches the shipped icon; the file is using")
    print("     a different icon (NSIS MUI default, or a stale build).")
    for w, bpp, blob in found:
        print(f"     {w}x{w} {bpp}bpp sha256={hashlib.sha256(blob).hexdigest()[:12]}")
    return 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
