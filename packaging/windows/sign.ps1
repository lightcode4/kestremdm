# Signs a single Windows binary with an Authenticode certificate supplied through
# CI secrets. Tauri calls this through `bundle.windows.signCommand`, passing the
# file path as %1.
#
# Required secrets:
#   WINDOWS_CERTIFICATE_BASE64  base64 of the .pfx (see docs/SIGNING.md)
#   WINDOWS_CERTIFICATE_PASSWORD  its password
#
# If the secret is absent the script exits 0 without signing, so forks and
# pull requests still build. A signing *failure* when the secret is present is a
# hard error: shipping an unsigned Windows binary is worse than failing the run.

param(
    [Parameter(Mandatory = $true, Position = 0)]
    [string]$FilePath
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $FilePath)) {
    Write-Error "sign.ps1: file not found: $FilePath"
    exit 1
}

$b64 = $env:WINDOWS_CERTIFICATE_BASE64
$password = $env:WINDOWS_CERTIFICATE_PASSWORD

if ([string]::IsNullOrWhiteSpace($b64)) {
    Write-Host "sign.ps1: WINDOWS_CERTIFICATE_BASE64 is not set - leaving $(Split-Path -Leaf $FilePath) unsigned."
    exit 0
}

function Resolve-SignTool {
    $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }

    $roots = @(
        "${env:ProgramFiles(x86)}\Windows Kits\10\bin",
        "$env:ProgramFiles\Windows Kits\10\bin"
    )
    foreach ($root in $roots) {
        if (-not (Test-Path -LiteralPath $root)) { continue }
        $found = Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue |
            Sort-Object Name -Descending |
            ForEach-Object { Join-Path $_.FullName 'x64\signtool.exe' } |
            Where-Object { Test-Path -LiteralPath $_ } |
            Select-Object -First 1
        if ($found) { return $found }
    }
    throw 'sign.ps1: signtool.exe not found. Install the Windows 10/11 SDK on the runner.'
}

$pfxPath = Join-Path ([System.IO.Path]::GetTempPath()) ("kestrem-" + [guid]::NewGuid().ToString() + ".pfx")
$cert = $null

try {
    [System.IO.File]::WriteAllBytes($pfxPath, [System.Convert]::FromBase64String($b64))

    $secure = ConvertTo-SecureString -String $password -AsPlainText -Force
    $cert = Import-PfxCertificate -FilePath $pfxPath -CertStoreLocation 'Cert:\CurrentUser\My' -Password $secure

    $signtool = Resolve-SignTool
    Write-Host "sign.ps1: signing $(Split-Path -Leaf $FilePath) with $($cert.Subject)"

    & $signtool sign `
        /sha1 $cert.Thumbprint `
        /fd sha256 `
        /td sha256 `
        /tr 'http://timestamp.digicert.com' `
        /d 'KestremDM' `
        $FilePath

    if ($LASTEXITCODE -ne 0) {
        throw "signtool sign failed with exit code $LASTEXITCODE for $FilePath"
    }

    & $signtool verify /pa /v $FilePath | Out-Host
    if ($LASTEXITCODE -ne 0) {
        throw "signtool verify failed with exit code $LASTEXITCODE for $FilePath"
    }
}
finally {
    if (Test-Path -LiteralPath $pfxPath) { Remove-Item -LiteralPath $pfxPath -Force -ErrorAction SilentlyContinue }
    if ($cert) { Remove-Item -LiteralPath ("Cert:\CurrentUser\My\" + $cert.Thumbprint) -Force -ErrorAction SilentlyContinue }
}
