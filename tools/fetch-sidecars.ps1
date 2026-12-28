# Put the media tools the installer ships into app/src-tauri/vendor/.
#
#   pwsh tools/fetch-sidecars.ps1
#
# yt-dlp and ffmpeg are 245 MB together, so they stay out of git: this script fetches
# them into a gitignored folder that the Windows bundle config maps into `sidecars\`
# next to the executable, which is where the engine looks first.
#
# Idempotent — anything already present at the expected size is left alone, so a
# rebuild costs no network.

param(
  [string]$Vendor = "",
  [switch]$Force
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
if (-not $Vendor) { $Vendor = Join-Path $root "app\src-tauri\vendor" }
New-Item -ItemType Directory -Force $Vendor | Out-Null
$ProgressPreference = "SilentlyContinue"

# Minimum sizes guard against a half-written download being bundled: a truncated
# yt-dlp.exe still "exists", and the installer would ship it happily.
$expect = @{
  "yt-dlp.exe"  = 20000000
  "ffmpeg.exe"  = 80000000
  "ffprobe.exe" = 80000000
}

function Need($name) {
  $p = Join-Path $Vendor $name
  if ($Force -or -not (Test-Path $p) -or (Get-Item $p).Length -lt $expect[$name]) { return $true }
  return $false
}

if (Need "yt-dlp.exe") {
  $out = Join-Path $Vendor "yt-dlp.exe"
  Write-Host "fetching yt-dlp.exe"
  Invoke-WebRequest -Uri "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe" -OutFile $out -TimeoutSec 900
  $len = (Get-Item $out).Length
  if ($len -lt $expect["yt-dlp.exe"]) { throw "yt-dlp.exe is $len B — download truncated" }
  Write-Host ("  {0:N0} B  version {1}" -f $len, (& $out --version))
}

if ((Need "ffmpeg.exe") -or (Need "ffprobe.exe")) {
  $zip = Join-Path $env:TEMP "kestrem-ffmpeg.zip"
  $dir = Join-Path $env:TEMP "kestrem-ffmpeg-x"
  Write-Host "fetching ffmpeg (BtbN win64, LGPL build)"
  # LGPL, not gyan.dev's GPL essentials: the installer redistributes this binary,
  # and the merge path needs no GPL-only component. BtbN publishes static win64
  # archives per licence; the lgpl one is the only redistributable choice.
  Invoke-WebRequest -Uri "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-lgpl.zip" -OutFile $zip -TimeoutSec 1800
  if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
  Expand-Archive -Path $zip -DestinationPath $dir -Force
  foreach ($n in @("ffmpeg.exe", "ffprobe.exe")) {
    $src = Get-ChildItem -Recurse $dir -Filter $n | Select-Object -First 1
    if (-not $src) { throw "$n missing from the ffmpeg archive" }
    Copy-Item $src.FullName (Join-Path $Vendor $n) -Force
    $len = (Get-Item (Join-Path $Vendor $n)).Length
    if ($len -lt $expect[$n]) { throw "$n is $len B — extract truncated" }
    Write-Host ("  {0} {1:N0} B" -f $n, $len)
  }
  Remove-Item -Force $zip
  Remove-Item -Recurse -Force $dir
}

$total = (Get-ChildItem $Vendor | Measure-Object -Property Length -Sum).Sum
Write-Host ("vendor: {0}  {1:N0} B" -f $Vendor, $total)
Get-ChildItem $Vendor | ForEach-Object { Write-Host ("  {0}  {1:N0} B  {2}" -f $_.Name, $_.Length, (Get-FileHash $_.FullName -Algorithm SHA256).Hash.Substring(0, 16)) }
