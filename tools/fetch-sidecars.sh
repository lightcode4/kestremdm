#!/bin/sh
# Fetch the media tools the app shells out to, into app/src-tauri/vendor/.
#
#   tools/fetch-sidecars.sh            # fill in whatever is missing
#   tools/fetch-sidecars.sh --force    # re-download everything
#
# yt-dlp does the media extraction; ffmpeg muxes the separate tracks back into
# one file; ffprobe is what yt-dlp uses to read durations. They are ~100 MB, so
# they never enter git — tauri.macos.conf.json maps this directory into
# Contents/Resources/sidecars, which is the first place find_binary looks.
#
# Every download has a size floor. A truncated yt-dlp is still an executable
# file that "exists", so existence alone would happily bundle a broken tool.
#
# ffmpeg has three sources, in order: a prebuilt directory named by
# KESTREM_FFMPEG_DIR (how CI passes the artifact between jobs), the release
# asset, and finally a local build with tools/build-ffmpeg-lgpl.sh. Uploading a
# 44 MB asset to a flaky link produces an asset stuck in "starter", so the build
# path is not a theoretical fallback.
set -eu

cd "$(dirname "$0")/.."
vendor=app/src-tauri/vendor
force=${1:-}
mkdir -p "$vendor"

yturl=https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos
ffbase=${KESTREM_FFMPEG_BASE:-https://github.com/lightcode4/kestremdm/releases/download/sidecars-ffmpeg-lgpl-7.1.1}

fetch() { # fetch <url> <dest> <floor-bytes>
  url=$1 dest=$2 floor=$3
  if [ "$force" != "--force" ] && [ -f "$dest" ]; then
    size=$(stat -f%z "$dest")
    if [ "$size" -ge "$floor" ]; then
      echo "have    $(basename "$dest")  $size B"
      return 0
    fi
    echo "stale   $(basename "$dest")  $size B < $floor B, refetching"
  fi
  echo "fetch   $url"
  curl -fL --retry 3 --progress-bar -o "$dest.part" "$url" || { rm -f "$dest.part"; return 1; }
  size=$(stat -f%z "$dest.part")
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
  [ -f "$1" ] && [ "$(stat -f%z "$1")" -ge "$2" ]
}

fetch "$yturl" "$vendor/yt-dlp" 20000000

if [ "$force" = "--force" ] || ! present "$vendor/ffmpeg" 15000000 || ! present "$vendor/ffprobe" 15000000; then
  if [ -n "${KESTREM_FFMPEG_DIR:-}" ] && present "$KESTREM_FFMPEG_DIR/ffmpeg" 15000000; then
    echo "copy    $KESTREM_FFMPEG_DIR (KESTREM_FFMPEG_DIR)"
    cp "$KESTREM_FFMPEG_DIR/ffmpeg" "$vendor/ffmpeg"
    cp "$KESTREM_FFMPEG_DIR/ffprobe" "$vendor/ffprobe"
    chmod +x "$vendor/ffmpeg" "$vendor/ffprobe"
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
  printf '%-8s %12s B  %s\n' "$f" "$(stat -f%z "$vendor/$f")" "$(shasum -a 256 "$vendor/$f" | cut -c1-12)"
done
lipo -archs "$vendor/ffmpeg" 2>/dev/null | sed 's/^/ffmpeg slices: /' || true
echo
"$vendor/yt-dlp" --version | sed 's/^/yt-dlp   /'
"$vendor/ffmpeg" -version 2>&1 | head -1 | sed 's/^/ffmpeg   /'
echo
echo "licence: yt-dlp is Unlicense; ffmpeg/ffprobe are our own"
echo "         --disable-gpl --disable-nonfree 7.1.1 build, LGPL v2.1-or-later,"
echo "         and are redistributable with the app."
