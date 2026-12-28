# whats-rs <version> for Windows x64

<One or two sentences describing this release and whether it is a prerelease.>

## Release metadata

```yaml
version: <version without leading v>
tag: v<version>
channel: <prerelease or stable>
platform: windows-x64
artifacts:
  portable: whats-rs-v<version>-x86_64-pc-windows-msvc.zip (root folder whats-rs-v<version>-x86_64-pc-windows-msvc/)
  installer: whats-rs-v<version>-x86_64-pc-windows-msvc-setup.exe
portable_marker: whats-rs-portable.txt inside the portable ZIP root folder (content: whats-rs-portable-v1)
checksums: checksums.txt (covers portable ZIP, installer and both .sha256 sidecars)
update_signature: checksums.txt.sig (64-byte Ed25519 signature over checksums.txt, produced by the publish job)
authenticode: unsigned installer and executable (no code signing certificate)
bridge: Baileys 7.3.1 + candidate cf8c754135a4269d8e6b1438271685dc6ca113b4 (release packaging)
profile: whats-rs-preview (separate from legacy Dak)
notices: 0 explicit notice/source gaps; 15 shipped disclosures (not legal clearance)
in_app_updates: signed release manifest required (checksums.txt.sig)
```

## Highlights

- <User-visible change.>
- <Bridge, desktop or packaging change.>

## Download and verify

- **Installer (recommended):** `whats-rs-v<version>-x86_64-pc-windows-msvc-setup.exe` installs the complete package per-user under `%LOCALAPPDATA%\Programs\whats-rs Preview` and needs no administrator rights.
- **Portable ZIP:** `whats-rs-v<version>-x86_64-pc-windows-msvc.zip`; extract it and open the top-level `whats-rs-v<version>-x86_64-pc-windows-msvc/` folder. Keep its `whats-rs.exe`, `whats-rs-portable.txt` portable marker, and sibling directories (`runtime/`, `bridge/`, `media/`, `desktop/`, `desktop-crates/`, `licenses/`) together.

```powershell
Get-FileHash .\whats-rs-v<version>-x86_64-pc-windows-msvc-setup.exe -Algorithm SHA256
Get-Content .\whats-rs-v<version>-x86_64-pc-windows-msvc-setup.exe.sha256
Get-Content .\checksums.txt
```

`checksums.txt` lists the sorted SHA-256 hashes of every regular release file except `checksums.txt` and `checksums.txt.sig` (the portable ZIP, installer and both `.sha256` sidecars). Each distribution asset also has a `<asset>.sha256` sidecar. The publish job signs `checksums.txt` into `checksums.txt.sig` for the in-app updater; the installer and executable themselves have no Authenticode signature. Verify hashes and the `.sig` against the committed update public key in `desktop/assets/update-public-key.hex` before treating an update as trusted.

## Verification and known limits

- The tagged workflow runs bridge checks/tests (baseline and candidate), desktop `cargo test --locked --lib` with an isolated synthetic `DAK_DATA`, strict notice/source-gap packaging, and checksum verification. Link the workflow run or state the verified commit here before publishing.
- <State whether live WhatsApp/paired-device QA was performed for this tag; do not claim it from synthetic fixtures alone.>
- <State candidate-bridge limits, unavailable features, proxy/version-gate caveats, and whether any signing exists.>
- The app is unofficial and not affiliated with WhatsApp/Meta. The installer and executable have no Authenticode signature (Windows SmartScreen may warn); in-app updates require the signed `checksums.txt.sig` manifest.
- The package includes the complete notice, MPL-2.0 source and disclosure bundle (`README.md`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `UPSTREAM.md`, `desktop/`, `licenses/`, `desktop-crates/`). The 15 shipped disclosures are not legal clearance.

## Links

- [Release process](https://github.com/parthkhxndelwal/whats-rs/blob/main/docs/release-process.md)
- [Desktop preview notes](https://github.com/parthkhxndelwal/whats-rs/blob/main/docs/releases/desktop-preview.md)
- [Third-party notices](https://github.com/parthkhxndelwal/whats-rs/blob/main/THIRD_PARTY_NOTICES.md)
