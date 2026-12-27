# Open each Windows installer, photograph its first two pages, close it again.
#
#   pwsh tools/installer-screens.ps1 -Bundle target\release\bundle -Out installer-screens
#
# Nothing is installed: the second page is where the folder is chosen, and the
# window is closed there. release.yml runs this on a dispatch, because the
# pictures in packaging/windows can only be seen where Windows draws them.
param([string]$Bundle = "target\release\bundle", [string]$Out = "installer-screens")
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
New-Item -ItemType Directory -Force $Out | Out-Null
$shell = New-Object -ComObject WScript.Shell

function Save-Screen([string]$name) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save((Join-Path (Resolve-Path $Out) "$name.png"), [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose()
}

$setup = Get-ChildItem $Bundle -Recurse -Filter *-setup.exe | Select-Object -First 1
$msi = Get-ChildItem $Bundle -Recurse -Filter *.msi | Select-Object -First 1
if (-not $setup -or -not $msi) { throw "need both installers under $Bundle" }

foreach ($job in @(
    @{ name = "setup-exe"; file = $setup.FullName; args = @() },
    @{ name = "msi"; file = "msiexec.exe"; args = @("/i", "`"$($msi.FullName)`"") })) {
  $start = @{ FilePath = $job.file; PassThru = $true }
  if ($job.args) { $start.ArgumentList = $job.args }
  $p = Start-Process @start
  $up = $false
  foreach ($i in 1..40) { if ($shell.AppActivate("KestremDM")) { $up = $true; break }; Start-Sleep 1 }
  if (-not $up) { Write-Warning "$($job.name): no window after 40 s" }
  Start-Sleep 3
  Save-Screen "$($job.name)-1"
  if ($up -and $shell.AppActivate("KestremDM")) {
    [System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
    Start-Sleep 3
    Save-Screen "$($job.name)-2"
  }
  Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
  Start-Sleep 2
}
Get-ChildItem $Out | ForEach-Object { "$($_.Name) $($_.Length) B" }
