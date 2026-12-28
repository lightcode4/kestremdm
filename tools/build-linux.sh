#!/bin/sh
# Build the Linux bundles from a clean checkout.
#
#   tools/build-linux.sh              # deb (what the release ships)
#   tools/build-linux.sh deb,appimage
#
# The frontend is built by tauri's beforeBuildCommand, so there is nothing to
# run by hand. Two things are not stock:
#
# 1. The bundle carries yt-dlp/ffmpeg/ffprobe, so they are fetched first — a
#    clean checkout must install as a working downloader. Idempotent, and
#    skippable for a fast UI-only loop with SKIP_SIDECARS=1.
# 2. tauri.linux.conf.json maps app/src-tauri/vendor/* into the bundle's
#    resources as sidecars/*, and the engine looks for them under
#    /usr/lib/KestremDM/sidecars (deb), never under /usr/bin where Ubuntu keeps
#    its own 301,544 B ffmpeg 4.4.2 stub.
#
# WebKitGTK 4.1 (not 4.0) is required by tauri v2. On Ubuntu 22.04:
#
#   sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev \
#     patchelf libssl-dev libayatana-appindicator3-dev
set -eu

cd "$(dirname "$0")/.."
root=$(pwd)
bundles="${1:-deb}"

if [ "$(uname -s)" != "Linux" ]; then
  echo "build-linux: this script builds on Linux; macOS is tools/build-macos.sh, Windows is tools/build-windows.ps1" >&2
  exit 1
fi

if ! pkg-config --exists webkit2gtk-4.1 2>/dev/null; then
  echo "build-linux: webkit2gtk-4.1 is missing; install libwebkit2gtk-4.1-dev (see the header of this script)" >&2
  exit 1
fi

if [ "${SKIP_SIDECARS:-0}" != "1" ]; then
  tools/fetch-sidecars.sh
fi

# Prove the three files are on disk before tauri packages them: a silent miss
# here produces an installer that cannot download from any social platform.
for f in ffmpeg ffprobe yt-dlp; do
  p="app/src-tauri/vendor/$f"
  [ -x "$p" ] || { echo "build-linux: $p is missing or not executable; run tools/fetch-sidecars.sh" >&2; exit 1; }
  size=$(stat -c%s "$p")
  [ "$size" -gt 1000000 ] || { echo "build-linux: $p is only $size B" >&2; exit 1; }
  echo "build-linux: $f $size B"
done

cd app
exec npx tauri build --bundles "$bundles"
