#!/bin/sh
# Build the LGPL ffmpeg/ffprobe pair that ships inside the macOS bundle, and
# publish it as the release asset tools/fetch-sidecars.sh downloads.
#
#   tools/build-ffmpeg-lgpl.sh            # build into /tmp, print sizes
#   tools/build-ffmpeg-lgpl.sh --publish  # also upload to the release tag
#
# Why build our own: Homebrew's ffmpeg is a 90-library tree that cannot be
# copied into a bundle, and the static arm64 builds that are advertised
# (ffmpeg-static, osxexperts) are configured --enable-gpl --enable-nonfree.
# Nonfree components may not be redistributed at all, so shipping one inside a
# dmg is a licence violation. --disable-gpl --disable-nonfree keeps the muxer,
# demuxers and copy path that yt-dlp needs - which is all this app uses - under
# LGPL v2.1-or-later.
set -eu

version=7.1.1
tag=sidecars-ffmpeg-lgpl-$version
work=${TMPDIR:-/tmp}/kestrem-ffmpeg-lgpl
publish=${1:-}

mkdir -p "$work"
cd "$work"
[ -f "ffmpeg-$version.tar.xz" ] || curl -fL -o "ffmpeg-$version.tar.xz" "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz"
[ -d "ffmpeg-$version" ] || tar xf "ffmpeg-$version.tar.xz"
cd "ffmpeg-$version"

if [ ! -x ffmpeg ] || [ ! -x ffprobe ]; then
  ./configure --disable-gpl --disable-nonfree --disable-debug --disable-doc \
              --disable-htmlpages --disable-manpages --disable-podpages \
              --disable-txtpages --enable-static --disable-shared
  make -j"$(sysctl -n hw.ncpu)"
fi

# The licence banner is the check that matters: it must not say GPL.
./ffmpeg -hide_banner -L 2>&1 | head -1
./ffmpeg -hide_banner -version | sed -n '3p'

cp ffmpeg ffprobe COPYING.LGPLv2.1 "$work/"
for f in ffmpeg ffprobe; do
  printf '%-8s %12s B  %s\n' "$f" "$(stat -f%z "$f")" "$(shasum -a 256 "$f" | cut -c1-12)"
done

if [ "$publish" = "--publish" ]; then
  cat > "$work/README.txt" <<EOF
Static ffmpeg/ffprobe for KestremDM's macOS bundle.

Built from the official ffmpeg-$version source with:

  ./configure --disable-gpl --disable-nonfree --disable-debug --disable-doc \\
              --enable-static --disable-shared

so the result is LGPL v2.1-or-later (see COPYING.LGPLv2.1) and can be
redistributed inside the app bundle. Only Apple system frameworks are linked;
there are no third-party static libraries, hence no other copyright holders.

Host: macOS $(uname -m), $(clang --version | head -1)
EOF
  gh release view "$tag" --repo lightcode4/kestremdm >/dev/null 2>&1 ||
    gh release create "$tag" --repo lightcode4/kestremdm \
      --title "ffmpeg $version LGPL static (macOS $(uname -m))" \
      --notes "Static LGPL ffmpeg/ffprobe for the macOS app bundle. Fetched by tools/fetch-sidecars.sh."
  gh release upload "$tag" --repo lightcode4/kestremdm --clobber \
    "$work/ffmpeg" "$work/ffprobe" "$work/COPYING.LGPLv2.1" "$work/README.txt"
  echo "published $tag"
fi
