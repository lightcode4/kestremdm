#!/bin/sh
# Build the macOS app (and optionally the disk image) from a clean checkout.
#
#   tools/build-macos.sh            # app bundle
#   tools/build-macos.sh app,dmg    # app plus a .dmg
#   TARGET=x86_64-apple-darwin tools/build-macos.sh app,dmg
#
# The frontend is built by tauri's beforeBuildCommand, so there is nothing to
# run by hand. The only unusual part is the toolchain: if xcrun works, nothing
# here touches CC/CXX and the build is stock. If it does not - the Xcode licence
# is unaccepted - every C dependency fails deep inside its own build script, so
# we hand rustc the toolchain through tools/mac-cc instead and say so loudly.
#
# TARGET cross-builds the other slice on the same machine (Intel .dmg from an
# Apple Silicon host, or the reverse). The bundled media tools are already
# universal, so nothing extra is fetched; only the Rust app changes arch. The
# standard library for the requested target has to be installed first - the
# Homebrew `rustc` ships the host's std alone, so use rustup:
#
#   rustup target add x86_64-apple-darwin
#   TARGET=x86_64-apple-darwin tools/build-macos.sh app,dmg
set -eu

cd "$(dirname "$0")/.."
root=$(pwd)
bundles="${1:-app}"
target="${TARGET:-}"

target_args=""
target_env=""
if [ -n "$target" ]; then
  # CARGO_TARGET_<TRIPLE>_LINKER wants the triple upper-cased with underscores.
  target_env=$(printf '%s' "$target" | tr 'a-z-' 'A-Z_')
  target_args="--target $target"
  # `rustc --print target-libdir` answers with a path even when that directory is
  # empty (Homebrew's rustc does), so look for the standard library itself.
  libdir=$(rustc --print target-libdir --target "$target" 2>/dev/null || true)
  if [ -z "$libdir" ] || ! ls "$libdir"/libstd-*.rlib >/dev/null 2>&1; then
    echo "build-macos: no standard library for $target; run 'rustup target add $target'" >&2
    exit 1
  fi
  echo "build-macos: cross-compiling for $target"
fi

if xcrun --show-sdk-path >/dev/null 2>&1; then
  echo "toolchain: xcrun works, using the system default"
else
  echo "toolchain: xcrun is unusable (Xcode licence not accepted?)"
  echo "toolchain: falling back to tools/mac-cc; run 'sudo xcodebuild -license' to stop needing it"
  ar=/Library/Developer/CommandLineTools/usr/bin/ar
  [ -x "$ar" ] || ar=/Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/ar
  CC="$root/tools/mac-cc"
  CXX="$root/tools/mac-cc"
  AR="$ar"
  RANLIB="${ar%ar}ranlib"
  CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER="$root/tools/mac-cc"
  # The .dmg step calls SetFile, another shim with the same problem; the real
  # one lives next to ar, so putting that directory first fixes it too.
  PATH="$(dirname "$ar"):$PATH"
  export CC CXX AR RANLIB CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER PATH
fi

# A cross build needs the C toolchain pointed at the *target* too, or every C
# dependency is compiled for the host arch and the link fails with a pile of
# "building for macOS-x86_64 but attempting to link with file built for
# macOS-arm64". That is what a --target build of this tree did before.
if [ -n "$target" ]; then
  eval "export CC_$(printf '%s' "$target_env" | tr 'A-Z' 'a-z')=\"\${CC:-$root/tools/mac-cc}\""
  eval "export CXX_$(printf '%s' "$target_env" | tr 'A-Z' 'a-z')=\"\${CXX:-$root/tools/mac-cc}\""
  eval "export CARGO_TARGET_${target_env}_LINKER=\"$root/tools/mac-cc\""
  export SDKROOT="${SDKROOT:-/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk}"
fi

# The bundle carries yt-dlp/ffmpeg/ffprobe; fetch them first so a clean checkout
# still installs as a working downloader. Idempotent, and skippable for a fast
# UI-only loop with SKIP_SIDECARS=1.
if [ "${SKIP_SIDECARS:-0}" != "1" ]; then
  tools/fetch-sidecars.sh
fi

# tauri builds the app; the disk image is ours (tools/dmg.sh), so its window has
# the picture in packaging/dmg on every machine.
want_dmg=0
case ",$bundles," in *,dmg,*) want_dmg=1 ;; esac
rest=$(printf '%s' "$bundles" | tr ',' '\n' | grep -vx -e dmg -e app | tr '\n' ',' || true)
( cd app && npx tauri build --bundles "${rest}app" $target_args )
[ "$want_dmg" -eq 1 ] || exit 0

version=$(node -p 'require("./app/src-tauri/tauri.conf.json").version')
case "${target:-$(uname -m)}" in
  x86_64*) arch=x64 ;;
  *) arch=aarch64 ;;
esac
bundle="target/${target:+$target/}release/bundle"
tools/dmg.sh "$bundle/macos/KestremDM.app" "$bundle/dmg/KestremDM_${version}_${arch}.dmg"
