#!/bin/sh
# Fetch the media tools the app shells out to, into app/src-tauri/vendor/.
#
#   tools/fetch-sidecars.sh            # fill in whatever is missing
#   tools/fetch-sidecars.sh --force    # re-download everything
#
# yt-dlp does the media extraction; ffmpeg muxes the separate tracks back into
# one file; ffprobe is what yt-dlp uses to read durations. They are ~100 MB, so
# they never enter git — tauri.macos.conf.json and tauri.linux.conf.json map this
# directory into the bundle's sidecars/ directory, which is the first place
# find_binary looks.
#
# Every download has a size floor. A truncated yt-dlp is still an executable
# file that "exists", so existence alone would happily bundle a broken tool.
#
# macOS ffmpeg has three sources, in order: a prebuilt directory named by
# KESTREM_FFMPEG_DIR (how CI passes the artifact between jobs), the release
# asset, and finally a local build with tools/build-ffmpeg-lgpl.sh. Uploading a
# 44 MB asset to a flaky link produces an asset stuck in "starter", so the build
# path is not a theoretical fallback. Linux has no build of its own here, so it
# takes BtbN's LGPL autobuild — LGPL only, the same flags the Windows build
# uses, because the app execs ffmpeg as a separate process and never links it.
set -eu

cd "$(dirname "$0")/.."
vendor=app/src-tauri/vendor
force=${1:-}
mkdir -p "$vendor"

# BSD stat on macOS, GNU stat on Linux; shasum is macOS, sha256sum is Linux.
size_of() { stat -f%z "$1" 2>/dev/null || stat -c%s "$1"; }
sha256_of() {
  if command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -c1-12
  else sha256sum "$1" | cut -c1-12; fi
}

yuname=$(uname -s)
case "$yuname" in
  Darwin)
    yturl=https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos.zip
    ffbase=${KESTREM_FFMPEG_BASE:-https://github.com/lightcode4/kestremdm/releases/download/sidecars-ffmpeg-lgpl-7.1.1}
    ;;
  Linux)
    yturl=https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux
    ffbase=${KESTREM_FFMPEG_BASE:-https://github.com/BtbN/FFmpeg-Builds/releases/download/latest}
    ;;
  *)
    echo "fetch-sidecars: unsupported platform $yuname (Windows uses tools/fetch-sidecars.ps1)" >&2
    exit 1
    ;;
esac

fetch() { # fetch <url> <dest> <floor-bytes>
  url=$1 dest=$2 floor=$3
  if [ "$force" != "--force" ] && [ -f "$dest" ]; then
    size=$(size_of "$dest")
    if [ "$size" -ge "$floor" ]; then
      echo "have    $(basename "$dest")  $size B"
      return 0
    fi
    echo "stale   $(basename "$dest")  $size B < $floor B, refetching"
  fi
  echo "fetch   $url"
  curl -fL --retry 3 --progress-bar -o "$dest.part" "$url" || { rm -f "$dest.part"; return 1; }
  size=$(size_of "$dest.part")
  if [ "$size" -lt "$floor" ]; then
    echo "error   $(basename "$dest") downloaded $size B, under the $floor B floor" >&2
    rm -f "$dest.part"
    return 1
  fi
  mv "$dest.part" "$dest"
  chmod +x "$dest"
  echo "ok      $(basename "$dest")  $size B"
}

present() { # present <path> <floor-bytes>
  [ -f "$1" ] && [ "$(size_of "$1")" -ge "$2" ]
}

# macOS takes yt-dlp's unpacked build. The one-file build unpacks itself into a new
# temporary folder on every launch and macOS scans each copy again: 14.6-19.9 s per
# launch, against 0.3 s for this one once it has been scanned.
fetch_ytdlp_macos() {
  if [ "$force" != "--force" ] && present "$vendor/yt-dlp" 10000000 && present "$vendor/_internal/Python" 10000000; then
    echo "have    yt-dlp + _internal  $(size_of "$vendor/yt-dlp") B"
    return 0
  fi
  yttmp=$(mktemp -d)
  echo "fetch   $yturl"
  if ! curl -fL --retry 3 --progress-bar -o "$yttmp/yt-dlp_macos.zip" "$yturl" ||
     ! curl -fsSL --retry 3 -o "$yttmp/sums" "${yturl%/*}/SHA2-256SUMS"; then
    rm -rf "$yttmp"
    return 1
  fi
  want=$(awk '$2 == "yt-dlp_macos.zip" { print $1 }' "$yttmp/sums")
  got=$(shasum -a 256 "$yttmp/yt-dlp_macos.zip" | awk '{ print $1 }')
  if [ -z "$want" ] || [ "$want" != "$got" ]; then
    echo "error   yt-dlp_macos.zip is $got, yt-dlp published ${want:-nothing}" >&2
    rm -rf "$yttmp"
    return 1
  fi
  unzip -q "$yttmp/yt-dlp_macos.zip" -d "$yttmp/x"
  # The zip holds the same 16 MB Python library five times; only _internal/Python is loaded.
  rm -rf "$yttmp/x/_internal/Python.framework"
  rm -rf "$vendor/_internal" "$vendor/yt-dlp"
  mv "$yttmp/x/_internal" "$vendor/_internal"
  mv "$yttmp/x/yt-dlp_macos" "$vendor/yt-dlp"
  chmod +x "$vendor/yt-dlp"
  rm -rf "$yttmp"
  echo "ok      yt-dlp + _internal  sha256 $got"
}

if [ "$yuname" = "Darwin" ]; then
  fetch_ytdlp_macos
else
  fetch "$yturl" "$vendor/yt-dlp" 20000000
fi

if [ "$force" = "--force" ] || ! present "$vendor/ffmpeg" 15000000 || ! present "$vendor/ffprobe" 15000000; then
  if [ -n "${KESTREM_FFMPEG_DIR:-}" ] && present "$KESTREM_FFMPEG_DIR/ffmpeg" 15000000; then
    echo "copy    $KESTREM_FFMPEG_DIR (KESTREM_FFMPEG_DIR)"
    cp "$KESTREM_FFMPEG_DIR/ffmpeg" "$vendor/ffmpeg"
    cp "$KESTREM_FFMPEG_DIR/ffprobe" "$vendor/ffprobe"
    chmod +x "$vendor/ffmpeg" "$vendor/ffprobe"
  elif [ "$yuname" = "Linux" ]; then
    # One tarball carries both binaries; unpack into a scratch directory so a
    # failed download cannot leave half a tool in vendor/.
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    tarball=$tmp/ffmpeg-lgpl.tar.xz
    fetch "$ffbase/ffmpeg-master-latest-linux64-lgpl.tar.xz" "$tarball" 30000000
    tar -xJf "$tarball" -C "$tmp"
    dir=$(find "$tmp" -maxdepth 1 -type d -name 'ffmpeg-*' | head -1)
    [ -n "$dir" ] || { echo "error   the tarball did not unpack a ffmpeg-* directory" >&2; exit 1; }
    cp "$dir/bin/ffmpeg"  "$vendor/ffmpeg"
    cp "$dir/bin/ffprobe" "$vendor/ffprobe"
    chmod +x "$vendor/ffmpeg" "$vendor/ffprobe"
    cp "$dir/COPYING.LGPLv3" "$vendor/COPYING.LGPLv3" 2>/dev/null || true
    echo "ok      ffmpeg + ffprobe from $(basename "$dir")"
  elif curl -sfIL --max-time 20 "$ffbase/ffmpeg" >/dev/null 2>&1; then
    fetch "$ffbase/ffmpeg"  "$vendor/ffmpeg"  15000000
    fetch "$ffbase/ffprobe" "$vendor/ffprobe" 15000000
  else
    # No asset reachable (or it is a truncated "starter" upload): build it.
    # One tree per slice, ~10 minutes on 10 cores, only on a clean checkout.
    echo "ffmpeg asset not reachable — building LGPL ffmpeg from source"
    "$(dirname "$0")/build-ffmpeg-lgpl.sh" --universal --vendor
  fi
fi

echo
for f in yt-dlp ffmpeg ffprobe; do
  printf '%-8s %12s B  %s\n' "$f" "$(size_of "$vendor/$f")" "$(sha256_of "$vendor/$f")"
done
if command -v lipo >/dev/null 2>&1; then
  lipo -archs "$vendor/ffmpeg" 2>/dev/null | sed 's/^/ffmpeg slices: /' || true
fi
echo
"$vendor/yt-dlp" --version | sed 's/^/yt-dlp   /'
"$vendor/ffmpeg" -version 2>&1 | head -1 | sed 's/^/ffmpeg   /'
echo
echo "licence: yt-dlp is Unlicense; ffmpeg/ffprobe are the"
echo "         --disable-gpl --disable-nonfree LGPL builds, and are"
echo "         redistributable with the app."
