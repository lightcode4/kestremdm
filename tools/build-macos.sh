#!/bin/sh
# Build the macOS app (and optionally the disk image) from a clean checkout.
#
#   tools/build-macos.sh            # app bundle
#   tools/build-macos.sh app,dmg    # app plus a .dmg
#
# The frontend is built by tauri's beforeBuildCommand, so there is nothing to
# run by hand. The only unusual part is the toolchain: if xcrun works, nothing
# here touches CC/CXX and the build is stock. If it does not - the Xcode licence
# is unaccepted - every C dependency fails deep inside its own build script, so
# we hand rustc the toolchain through tools/mac-cc instead and say so loudly.
set -eu

cd "$(dirname "$0")/.."
root=$(pwd)
bundles="${1:-app}"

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

# The bundle carries yt-dlp/ffmpeg/ffprobe; fetch them first so a clean checkout
# still installs as a working downloader. Idempotent, and skippable for a fast
# UI-only loop with SKIP_SIDECARS=1.
if [ "${SKIP_SIDECARS:-0}" != "1" ]; then
  tools/fetch-sidecars.sh
fi

cd app
if [ "$bundles" = "app" ]; then
  exec npx tauri build --bundles app
fi
exec npx tauri build --bundles "$bundles"
