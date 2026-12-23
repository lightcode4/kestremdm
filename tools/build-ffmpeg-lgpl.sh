#!/bin/sh
# Build the LGPL ffmpeg/ffprobe pair that ships inside the macOS bundle.
#
#   tools/build-ffmpeg-lgpl.sh                 # native arch, printed sizes only
#   tools/build-ffmpeg-lgpl.sh --universal     # arm64 + x86_64, joined with lipo
#   tools/build-ffmpeg-lgpl.sh --vendor        # (plus --universal) install into
#                                              # app/src-tauri/vendor/
#   tools/build-ffmpeg-lgpl.sh --universal --out .ffmpeg   # CI artifact drop
#
# Why build our own: Homebrew's ffmpeg is a 90-library tree that cannot be
# copied into a bundle, and the static arm64 builds that are advertised
# (ffmpeg-static, osxexperts) are configured --enable-gpl --enable-nonfree.
# Nonfree components may not be redistributed at all, so shipping one inside a
# dmg is a licence violation. --disable-gpl --disable-nonfree keeps the muxer,
# demuxers and copy path that yt-dlp needs — which is all this app uses — under
# LGPL v2.1-or-later.
#
# The app executes these as separate programs, so there is no LGPL relinking
# obligation on the app; this script is the corresponding source recipe.
set -eu

version=7.1.1
universal=0
vendor=0
outdir=
while [ $# -gt 0 ]; do
  case "$1" in
    --universal) universal=1 ;;
    --vendor) vendor=1 ;;
    --out) shift; outdir=${1:-} ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

root=$(cd "$(dirname "$0")/.." && pwd)
work=${TMPDIR:-/tmp}/kestrem-ffmpeg-lgpl
mkdir -p "$work"

# --out is relative to where the caller stands, not to the build tree we are
# about to enter: a relative path resolved after `cd "$work"` lands in TMPDIR and
# the artifact upload then finds an empty directory (that is what happened to the
# first CI run of this job).
if [ -n "$outdir" ]; then
  case "$outdir" in
    /*) ;;
    *) outdir="$(pwd)/$outdir" ;;
  esac
fi

cd "$work"

[ -f "ffmpeg-$version.tar.xz" ] || {
  case "$(uname -s)" in
    Darwin) curl -fL -o "ffmpeg-$version.tar.xz" "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz" ;;
    *) echo "download ffmpeg-$version.tar.xz into $work first" >&2; exit 1 ;;
  esac
}

build() { # build <dir> <configure args...>
  dir=$1; shift
  if [ -x "$dir/ffmpeg" ] && [ -x "$dir/ffprobe" ]; then
    echo "have    $dir"
    return 0
  fi
  rm -rf "$dir"
  mkdir -p "$dir"
  tar xf "ffmpeg-$version.tar.xz" -C "$dir" --strip-components=1
  ( cd "$dir" && ./configure "$@" > configure.log 2>&1 &&
    make -j"$(sysctl -n hw.ncpu 2>/dev/null || echo 4)" > make.log 2>&1 ) ||
    { echo "build failed in $dir:" >&2; tail -20 "$dir"/configure.log "$dir"/make.log >&2; exit 1; }
  echo "built   $dir"
}

common="--disable-gpl --disable-nonfree --disable-debug --disable-doc
        --disable-htmlpages --disable-manpages --disable-podpages --disable-txtpages
        --enable-static --disable-shared"

# shellcheck disable=SC2086
build "$work/native" $common

if [ "$universal" = "1" ]; then
  if [ "$(uname -m)" != "arm64" ]; then
    echo "--universal needs an Apple Silicon host with clang's x86_64 backend" >&2
    exit 1
  fi
  # nasm is not installed here and this build only muxes, so the Intel slice
  # drops hand-written assembly; correctness is unaffected.
  # shellcheck disable=SC2086
  build "$work/x86_64" $common --disable-x86asm --enable-cross-compile \
        --arch=x86_64 --target-os=darwin --cc="clang -arch x86_64" \
        --extra-cflags="-arch x86_64" --extra-ldflags="-arch x86_64"
  lipo -create "$work/native/ffmpeg" "$work/x86_64/ffmpeg" -output "$work/ffmpeg.universal"
  lipo -create "$work/native/ffprobe" "$work/x86_64/ffprobe" -output "$work/ffprobe.universal"
  src_ffmpeg="$work/ffmpeg.universal"
  src_ffprobe="$work/ffprobe.universal"
else
  src_ffmpeg="$work/native/ffmpeg"
  src_ffprobe="$work/native/ffprobe"
fi

# The licence banner is the check that matters: it must not say GPL.
"$src_ffmpeg" -hide_banner -L 2>&1 | head -1
"$src_ffmpeg" -hide_banner -version | sed -n '3p'
lipo -archs "$src_ffmpeg" 2>/dev/null || true
for f in "$src_ffmpeg" "$src_ffprobe"; do
  printf '%-28s %12s B  %s\n' "$(basename "$f")" "$(stat -f%z "$f")" "$(shasum -a 256 "$f" | cut -c1-12)"
done

if [ -n "$outdir" ]; then
  mkdir -p "$outdir"
  cp "$src_ffmpeg" "$outdir/ffmpeg"
  cp "$src_ffprobe" "$outdir/ffprobe"
  chmod +x "$outdir/ffmpeg" "$outdir/ffprobe"
  echo "dropped into $outdir/"
fi

if [ "$vendor" = "1" ]; then
  mkdir -p "$root/app/src-tauri/vendor"
  cp "$src_ffmpeg" "$root/app/src-tauri/vendor/ffmpeg"
  cp "$src_ffprobe" "$root/app/src-tauri/vendor/ffprobe"
  chmod +x "$root/app/src-tauri/vendor/ffmpeg" "$root/app/src-tauri/vendor/ffprobe"
  echo "installed into app/src-tauri/vendor/"
fi
