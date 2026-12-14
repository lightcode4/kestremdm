# Signing KestremDM for Windows

An unsigned `.exe` from an unknown publisher is the single biggest conversion
killer for a download manager on Windows: SmartScreen shows "Windows protected
your PC" and most people stop there. This document covers what to buy, what to
put in GitHub, and how to confirm the result.

macOS signing/notarization is already wired up through the `APPLE_*` secrets.
Windows is the gap this closes.

## What you need

| Option | Cost / lead time | SmartScreen reputation | Notes |
| --- | --- | --- | --- |
| **OV code signing certificate** | ~$200–400/yr, 3–10 business days (identity verification is mandatory since June 2023) | Reputation accrues over downloads; warnings fade in days-to-weeks | Cheapest workable route. Delivered as a `.pfx` or a hardware token. |
| **EV code signing certificate** | ~$300–600/yr, 1–3 weeks, hardware token required | Immediate reputation | Token must be plugged into the build machine — awkward in CI, usually done on a self-hosted runner or via the CA's cloud signing. |
| **Azure Trusted Signing** | ~$10/month, 1–2 weeks onboarding | Same as OV | Cloud HSM, no token, best fit for CI. Requires a 3-year-old verifiable business presence. |

Solo developers with no registered business usually buy an OV certificate in
their own legal name; the "individual" validation is stricter than it used to be,
so start early — this is the longest lead time in the release path.

Do not buy a cheap "SHA-1" certificate: Windows 10/11 require SHA-256, and
timestamping is not optional if you want signatures to outlive the certificate.

## Secrets to add

Repository → Settings → Secrets and variables → Actions:

| Secret | Value |
| --- | --- |
| `WINDOWS_CERTIFICATE_BASE64` | base64 of your `.pfx` file (one line, no wrapping) |
| `WINDOWS_CERTIFICATE_PASSWORD` | the `.pfx` export password |

Produce the base64 on macOS or Linux:

```bash
base64 -i kestremdm-codesign.pfx | tr -d '\n'      # macOS
base64 -w0 kestremdm-codesign.pfx                  # Linux
```

Or on Windows PowerShell:

```powershell
[Convert]::ToBase64String([IO.File]::ReadAllBytes("kestremdm-codesign.pfx")) | Set-Clipboard
```

Keep the `.pfx` out of the repository. If it was ever committed, revoke it with
the CA — a leaked signing key is worse than no signature.

## How the workflow uses it

1. `Configure Windows code signing` writes `app/src-tauri/tauri.win-sign.json`
   with a `bundle.windows.signCommand` that points at
   `packaging/windows/sign.ps1`. The step only runs on `windows-latest` **and**
   when `WINDOWS_CERTIFICATE_BASE64` is set.
2. `Build Tauri bundles` passes that file via `--config`, so Tauri invokes
   `sign.ps1` on every `.exe` it emits — the app binary *and* the NSIS
   installer — before packaging. Signing the inner binary matters: it is what
   Windows sees when the app runs, not just what the browser downloads.
3. `sign.ps1` imports the `.pfx` into the runner's temporary user store, signs
   with SHA-256 plus an RFC 3161 timestamp from DigiCert, then verifies with
   `signtool verify /pa` and removes the certificate. A failure here fails the
   build rather than shipping something unsigned.
4. `Record artifact checksums` writes a CSV of SHA-256 hashes and signature
   status for every `.exe`/`.msi` and uploads it as a build artifact, so the
   hashes published alongside a release are generated from the actual files.

If the secret is missing, step 1 is skipped, the `--config` flag disappears, and
the build behaves exactly as before. Forks and pull requests still build.

## Verifying

On a Windows machine, with no admin rights needed:

```powershell
Get-AuthenticodeSignature .\KestremDM_0.3.0_x64-setup.exe | Format-List
```

Expect `Status : Valid`, your publisher name in `SignerCertificate.Subject`, and
a timestamp in `TimeStamperCertificate`.

In CI, the checksum CSV's third column reads `Authenticode OK` when the
signature verified.

## Caveats

- **This path has not been run end to end.** It was written and reviewed without
  a certificate, so the first tagged release with the secret set is the real
  test. Watch the `Configure Windows code signing` step output; it echoes the
  config JSON it generated, which makes a schema mismatch obvious.
- **EV tokens are not supported here.** A USB token cannot be attached to a
  hosted runner. Use Azure Trusted Signing, a self-hosted runner, or sign the
  release manually with `packaging/windows/sign.ps1` on a machine holding the
  token.
- **Reputation is per-certificate, not per-project.** A fresh OV certificate
  starts with no reputation; SmartScreen will still warn on the first builds
  until enough downloads accumulate.
- **Linux is unsigned by design.** AppImage/deb have no equivalent gate; publish
  the checksums from the Windows job as the integrity signal there.
