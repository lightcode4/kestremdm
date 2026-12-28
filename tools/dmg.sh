#!/bin/sh
# Put a built KestremDM.app into the disk image people open.
#
#   tools/dmg.sh path/to/KestremDM.app path/to/KestremDM_0.4.3_aarch64.dmg
#
# tools/build-macos.sh calls this for `dmg`, and release.yml calls it on what
# tauri-action built. The window (picture and layout) is packaging/dmg, drawn by
# `swift tools/dmg-window.swift packaging/dmg`; nothing here scripts Finder, so
# the image is the same on this Mac and on a runner.
set -eu

[ $# -eq 2 ] || { echo "usage: tools/dmg.sh KestremDM.app OUT.dmg" >&2; exit 2; }
root=$(cd "$(dirname "$0")/.." && pwd)
app=$1
dmg=$2
[ -d "$app/Contents/MacOS" ] || { echo "dmg: no app at $app" >&2; exit 1; }

work=$(mktemp -d)
mnt="$work/mnt"
trap 'hdiutil detach -quiet "$mnt" 2>/dev/null || true; rm -rf "$work"' EXIT
stage="$work/stage"
mkdir -p "$stage/.background" "$mnt" "$(dirname "$dmg")"

# ditto keeps the signature's extended attributes; the names are the ones the layout knows.
ditto "$app" "$stage/KestremDM.app"
ln -s /Applications "$stage/Applications"
cp "$root/packaging/dmg/window.tiff" "$stage/.background/window.tiff"
cp "$root/packaging/dmg/window.DS_Store" "$stage/.DS_Store"
cp "$root/app/src-tauri/icons/icon.icns" "$stage/.VolumeIcon.icns"

# The volume's name is part of how the layout finds its picture: no version in it.
hdiutil create -quiet -volname KestremDM -srcfolder "$stage" -fs HFS+ -format UDRW "$work/rw.dmg"

# The volume shows its icon only with the custom-icon bit on its root (byte 8 of
# FinderInfo, 0x04), which can only be set while it is mounted. xattr rather than
# SetFile, because SetFile is an xcrun shim and dies on an unaccepted licence.
hdiutil attach -quiet -nobrowse -noautoopen -mountpoint "$mnt" "$work/rw.dmg"
xattr -wx com.apple.FinderInfo \
  "0000000000000000040000000000000000000000000000000000000000000000" "$mnt"
codesign --verify --deep --strict "$mnt/KestremDM.app"
hdiutil detach -quiet "$mnt"

rm -f "$dmg"
hdiutil convert -quiet "$work/rw.dmg" -format UDZO -imagekey zlib-level=9 -o "$dmg"
hdiutil verify -quiet "$dmg"
echo "dmg: $dmg"
echo "dmg: $(stat -f%z "$dmg") B, sha256 $(shasum -a 256 "$dmg" | cut -d' ' -f1)"
