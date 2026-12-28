# Agents.md — how work on KestremDM is done

Short contract for any agent (human or model) touching this repo. It exists because every
regression this project shipped came from a claim nobody measured.

## 1. The evidence rule

No claim enters a commit message, a doc, or a reply without a number or an observable behind it.

- "It builds" → the artifact path and its byte size.
- "The download works" → the destination file's SHA-256 equal to the source's.
- "The UI is fixed" → a screenshot plus the pixel measurement that changed.
- "The test passes" → the suite's pass/fail count and the elapsed time.

A file's existence, a non-zero length, or a process being alive is **not** evidence of success:
the engine preallocates the full file before the first byte arrives, and a Tauri window is alive
before its webview paints.

## 2. Git

- Commit as `git -c user.name=LightCode4 -c user.email=56872536+lightcode4@users.noreply.github.com commit -F <file>`.
- Never `git add -A`. Stage the files you changed, one path at a time.
- One commit = one measurable change, and its message states what was measured.
- Working branch is `feat/dual-ui`; `main` receives merges only.

## 3. Build environment (macOS, this machine)

The Command Line Tools SDK must be pointed at explicitly, or linking fails with
`ld: library 'System' not found`.

```sh
export PATH=/Library/Developer/CommandLineTools/usr/bin:$HOME/.cargo/bin:$PATH
CC=$PWD/tools/mac-cc CXX=$PWD/tools/mac-cc \
AR=/Library/Developer/CommandLineTools/usr/bin/ar \
RANLIB=/Library/Developer/CommandLineTools/usr/bin/ranlib \
SDKROOT=/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk \
./tools/build-macos.sh app
```

Windows packaging note: WiX and NSIS both fail when the user profile path contains non-ASCII
characters. Build under an ASCII path (e.g. `C:\kdm`) or in CI; the installed app itself runs
fine from a non-ASCII profile.

The Windows box's default toolchain is **GNU-hosted** (`rustc -V -v` reports
`host: x86_64-pc-windows-gnu`), so a plain `cargo build` targets `x86_64-pc-windows-gnu` and needs
a C toolchain plus binutils, not MSVC's `cl.exe`. Three things have to hold or the build dies in
library crates rather than in our code:

- `gcc/ar/as/ld/dlltool` on `PATH` — a portable mingw-w64 tree works (`C:\kdm\w64x\w64devkit\bin`).
  Without `dlltool` rustc fails on `windows-sys` with `error calling dlltool`; adding only
  `dlltool` is not enough, binutils' `dlltool` shells out to `as`.
- `CARGO_HOME` on an ASCII path (`C:\kdm\cargo`, mirrored with robocopy). mingw `ar` cannot open
  the `𠮷`-style profile directory, so `ring`'s `ar cq …` fails on the crate cache under
  `C:\Users\𓂀\.cargo`. Installing another toolchain is not required; the path is the problem.
- MSI packaging installs per machine, so `msiexec /i` returns 1925/1603 in an unelevated session.
  `msiexec /a … TARGETDIR=…` extracts the payload and is enough to verify what the package
  contains when no admin prompt is available.
- **A bare `cargo build --release` produces a dev binary.** `tauri`'s build script sets
  `cfg(dev)` when the `custom-protocol` feature is off, and this crate does not declare it, so
  the binary loads `devUrl` and the window shows Chromium's `ERR_CONNECTION_REFUSED` at
  `localhost` — with no build error anywhere. Build release binaries with
  `npx tauri build` or `cargo build --release -p kestrem-app --features tauri/custom-protocol`;
  both produce the same 19,884,544 B / sha256 `5BF4BB5A…CA18A4` executable here, while the bare
  build is 19,480,576 B and paints nothing. `pwsh tools/build-windows.ps1` (or `-Bundles msi`)
  sets the three environment conditions, builds the right way, and fails if the artifact is under
  the 19,700,000 B floor that separates the two.

## 4. The gates

Run these before any commit that touches Rust, and the UI ones before any commit that touches
`app/src`. Details and expected values live in `spec.md`.

```sh
cargo test -p kestrem-engine      # spec G1
cargo test -p kestrem-cli         # spec G2
cd app && ./node_modules/.bin/tsc --noEmit   # spec G3
```

## 5. Evidence capture (macOS)

The window is restored to `224,104,1280,800`, never assumed at 1440×900 — AppleScript `set size`
does not resize the webview.

```sh
osascript -e 'quit app "KestremDM"'; sleep 2
ditto target/release/bundle/macos/KestremDM.app /Applications/KestremDM.app
open -a /Applications/KestremDM.app; sleep 9
osascript -e 'tell application "System Events" to set visible of process "Doubao" to false'
osascript -e 'tell application "System Events" to set frontmost of process "kestrem-app" to true'
screencapture -x -o -R 224,104,1280,800 /tmp/shot.png
```

Then measure with `python3` + PNG decode; never `sips -c --cropOffset`, its offsets are not pixel
offsets.

## 6. Don't

- Don't reintroduce what the owner has explicitly rejected: soft icons, teal glow, pill soup,
  uppercase micro-labels, dashed empty boxes, a permanent half-grey toolbar, an inset selected
  bar, a full progress bar on a completed row.
- Don't add a third colour system. `pu-*` (main view) and `k-*` (telemetry view) both read the
  tokens in `precision.css` / `theme.css`; hardcoded Tailwind palette classes are a review reject.
- Don't guess a date. Ask `calculator`, or read the clock.
