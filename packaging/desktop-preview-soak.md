# Offline Windows preview smoke and soak

Use PowerShell 7 and an existing local Windows preview ZIP with its trusted build checksum. The script accepts the local-smoke-only ZIP. The packaged checks need an unlocked interactive Windows desktop with a working credential store.

```powershell
$zip = 'target\desktop-proof\whats-rs-desktop-preview-windows-x64-local-smoke-only.zip'
$hash = ((Get-Content -LiteralPath "$zip.sha256" -Raw) -split '\s+')[0]

# Quick check: start, crash the fixture bridge, reconnect, close cleanly
pwsh -NoProfile -File packaging/soak-desktop-preview.ps1 -ZipPath $zip -ExpectedSha256 $hash

# Two-hour soak: repeat the disconnect roughly every five minutes
pwsh -NoProfile -File packaging/soak-desktop-preview.ps1 -ZipPath $zip -ExpectedSha256 $hash -TwoHours
```

Each run checks a responsive preview window, verifies the saved synthetic account/store proof on reconnect, and requires acknowledgement of both the replayed message and a fresh message. The soak also watches for missed bridge heartbeats. Closing the window must exit the preview and make its final bridge acknowledge `shutdown` and exit successfully. The JSON summary identifies the build by ZIP SHA-256 and records the Windows version, reconnect count, and initial, sampled peak, and final combined working set in MiB.

The preview runs from a temporary copy with a dedicated `DAK_DATA`, one synthetic account, and a replacement bridge using local pipes and files. The runner removes its profile and its exact archive credential. No pairing, live WhatsApp traffic, build, download, or publication is part of the check. This exercises the preview supervisor and synthetic archive traffic; it does not cover paired-device, media, or call behavior.

## Headless CI

With PowerShell 7 and Node.js already installed, run the fixture smoke from the repo root. It checks fresh and verified handshakes, replay sequencing, heartbeat, graceful fixture shutdown, and rejection of wrong-store proof. It uses no ZIP, desktop, credential store, or external service. A failure exits nonzero.

```powershell
pwsh -NoProfile -File packaging/soak-desktop-preview.ps1 -FixtureOnly
```

An interactive Windows runner with a pre-staged ZIP can run the packaged quick check for end-to-end coverage.
