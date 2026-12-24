# Build the Windows app from a clean checkout.
#
#   pwsh tools/build-windows.ps1            # release exe only (fast, no WiX)
#   pwsh tools/build-windows.ps1 -Bundles msi   # plus the MSI, needs WiX (ASCII paths only)
#
# Two things bite on this box and both are silent, so the script refuses to be quiet about them.
#
# 1. The toolchain is GNU-hosted (rustc reports x86_64-pc-windows-gnu), so gcc/ar/as/ld/dlltool
#    must be on PATH and CARGO_HOME must live on an ASCII path: mingw `ar` cannot open the
#    `𠮷`-style profile directory and `ring`'s `ar cq` fails there with no hint why.
# 2. `cargo build --release` without `tauri/custom-protocol` produces a DEV binary: tauri sets
#    cfg(dev) when that feature is absent, so the window loads devUrl and paints
#    ERR_CONNECTION_REFUSED at localhost. It compiles clean and the process stays alive.
#    The size is the tell — 19.48 MB dev, 19.88 MB with the frontend embedded.

param(
  [string]$Bundles = "",
  [string]$CargoHome = "C:\kdm\cargo",
  [string]$Mingw = "C:\kdm\w64x\w64devkit\bin",
  [string]$TargetDir = "C:\kdm\target",
  # The MSI carries yt-dlp/ffmpeg in `sidecars\`, so a bundle build needs them in
  # app/src-tauri/vendor first. They are gitignored; this pulls them if absent.
  [switch]$SkipSidecars
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root

if (-not (Test-Path (Join-Path $Mingw "gcc.exe"))) { throw "no gcc in $Mingw — unzip w64devkit there first" }
if (-not (Test-Path (Join-Path $Mingw "dlltool.exe"))) { throw "no dlltool in $Mingw — rustc fails on windows-sys without it" }
if ($CargoHome -match '[^\x00-\x7F]') { throw "CARGO_HOME must be ASCII, got $CargoHome" }

$env:CARGO_HOME = $CargoHome
$env:CARGO_TARGET_DIR = $TargetDir
$env:PATH = "$Mingw;$CargoHome\bin;$env:PATH"

$host_ = (& rustc -vV | Select-String '^host:').ToString()
Write-Host "toolchain: $host_"

Set-Location (Join-Path $root "app")
if ($Bundles -and -not $SkipSidecars) {
  & pwsh -NoProfile -File (Join-Path $root "tools\fetch-sidecars.ps1")
  if ($LASTEXITCODE -ne 0) { throw "fetch-sidecars failed with exit $LASTEXITCODE" }
}
if ($Bundles) {
  & npx tauri build --bundles $Bundles
} else {
  & cargo build --release -p kestrem-app --features tauri/custom-protocol
}
if ($LASTEXITCODE -ne 0) { throw "build failed with exit $LASTEXITCODE" }

$exe = Join-Path $TargetDir "release\kestrem-app.exe"
$f = Get-Item $exe
$hash = (Get-FileHash $exe -Algorithm SHA256).Hash
Write-Host ("artifact: {0}  {1:N0} B  sha256 {2}" -f $exe, $f.Length, $hash)

# Anything under this is the dev binary: it has no frontend inside it. Measured on this box —
# bare `cargo build --release` 19,480,576 B, with the frontend embedded 19,884,544 B, and the
# embedded assets are brotli-compressed, so grepping the exe for UI strings finds nothing either
# way. The size is the only tell short of launching it.
$FrontendFloor = 19700000
if (-not $Bundles -and $f.Length -lt $FrontendFloor) {
  throw "artifact is $($f.Length) B, under the $FrontendFloor B floor — that is the dev binary (no frontend embedded); the window would show ERR_CONNECTION_REFUSED"
}
