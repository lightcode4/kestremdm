#!/bin/sh
# Fetch the media tools the app shells out to, into app/src-tauri/vendor/.
#
#   tools/fetch-sidecars.sh            # download whatever is missing
#   tools/fetch-sidecars.sh --force    # re-download everything
#
# yt-dlp does the media extraction; ffmpeg muxes the separate tracks back into
# one file; ffprobe is what yt-dlp uses to read durations. They are ~137 MB, so
# they never enter git - tauri.macos.conf.json maps this directory into
# Contents/Resources/sidecars, which is the first place find_binary looks.
#
# Every download has a size floor. A truncated yt-dlp is still an executable
# file that "exists", so existence alone would happily bundle a broken tool.
set -eu

cd "$(dirname "$0")/.."
vendor=app/src-tauri/vendor
force=${1:-}
mkdir -p "$vendor"

arch=$(uname -m)
case "$arch" in
  arm64) ffarch=arm64 ;;
  x86_64) ffarch=x64 ;;
  *) echo "unsupported arch: $arch" >&2; exit 1 ;;
esac

# The build upstream publishes ffmpeg 6.0 arm64/x64 statically linked, which is
# the property that matters here: Homebrew's ffmpeg is a 90-library tree that
# cannot be copied into a bundle.
ffbase=https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1
yturl=https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos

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

fetch "$yturl"                            "$vendor/yt-dlp"  20000000
fetch "$ffbase/ffmpeg-darwin-$ffarch"     "$vendor/ffmpeg"  30000000
fetch "$ffbase/ffprobe-darwin-$ffarch"    "$vendor/ffprobe" 30000000

echo
for f in yt-dlp ffmpeg ffprobe; do
  printf '%-8s %12s B  %s\n' "$f" "$(stat -f%z "$vendor/$f")" "$(shasum -a 256 "$vendor/$f" | cut -c1-12)"
done
echo
"$vendor/yt-dlp" --version | sed 's/^/yt-dlp   /'
"$vendor/ffmpeg" -version 2>&1 | head -1 | sed 's/^/ffmpeg   /'
echo
echo "licence: yt-dlp is Unlicense; these ffmpeg/ffprobe builds are"
echo "         --enable-gpl --enable-nonfree (GPL v3 + nonfree), which is"
echo "         redistributable only with their source offered."
