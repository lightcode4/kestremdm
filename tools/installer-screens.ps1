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

# The button is found and clicked where it is on the screen. Bringing the window
# to the front by its title worked for setup.exe and never for msiexec.
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class Win {
  delegate bool Each(IntPtr h, IntPtr l);
  [StructLayout(LayoutKind.Sequential)] struct Rect { public int L, T, R, B; }
  [DllImport("user32.dll")] static extern bool EnumWindows(Each e, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr p, Each e, IntPtr l);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr h);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out Rect r);
  [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
  static string Text(IntPtr h) { var s = new StringBuilder(256); GetWindowText(h, s, 256); return s.ToString(); }
  public static IntPtr Button(string title, string label) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((w, a) => {
      if (!IsWindowVisible(w) || !Text(w).StartsWith(title)) return true;
      EnumChildWindows(w, (c, b) => {
        if (IsWindowVisible(c) && IsWindowEnabled(c) && Text(c).Replace("&", "").StartsWith(label)) { found = c; return false; }
        return true;
      }, IntPtr.Zero);
      return found == IntPtr.Zero;
    }, IntPtr.Zero);
    return found;
  }
  public static void Click(IntPtr h) {
    Rect r; GetWindowRect(h, out r);
    SetCursorPos((r.L + r.R) / 2, (r.T + r.B) / 2);
    mouse_event(2, 0, 0, 0, UIntPtr.Zero);
    mouse_event(4, 0, 0, 0, UIntPtr.Zero);
  }
}
"@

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
  $next = [IntPtr]::Zero
  foreach ($i in 1..40) {
    $next = [Win]::Button("KestremDM", "Next")
    if ($next -ne [IntPtr]::Zero) { break }
    Start-Sleep 1
  }
  if ($next -eq [IntPtr]::Zero) { Write-Warning "$($job.name): no Next button after 40 s" }
  Start-Sleep 3
  Save-Screen "$($job.name)-1"
  if ($next -ne [IntPtr]::Zero) {
    [Win]::Click($next)
    Start-Sleep 3
    Save-Screen "$($job.name)-2"
  }
  Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
  Start-Sleep 2
}
Get-ChildItem $Out | ForEach-Object { "$($_.Name) $($_.Length) B" }
