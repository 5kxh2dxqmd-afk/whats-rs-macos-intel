# whats-rs desktop preview (experimental, isolated, not published)

**Status:** Experimental Windows x64 preview. Offline fixture CI is separate from release packaging. The published executable still uses the iced client in `crates/dak`. There is no public preview asset or installer.

`desktop/` is the partial [ZapFast](../../UPSTREAM.md) import extended with a Baileys backend and separately built/packaged by `packaging/package-desktop.ps1`. It is excluded from the root Cargo workspace and `.github/workflows/windows.yml`, uses a separate `whats-rs-preview` profile, and has no migration from the default client. Packaging produces a local ZIP with `whats-rs.exe`, `runtime/node.exe` (Node.js 26.3.1 x64), `bridge/`, and notice files; extract it and keep the sibling directories together.

Coverage and remaining gaps: [desktop Baileys port matrix](../desktop-port-matrix.md).

## What has been verified

All checks are local and synthetic; none contacted WhatsApp.

- **Bridge:** `npm test` in `bridge/` passed **215** synthetic tests. See the [separate upstream experiment](../BAILEYS.md#isolated-upstream-experiment).
- **Desktop:** `cargo test --locked --lib` in `desktop/` with isolated `DAK_DATA` passed **3,621** tests with **0 failures and 27 ignored**.
- **Legacy client:** `cargo test --locked -p dak` passed 260 tests with 6 ignored.
- **Reliability:** The packaged offline reconnect smoke passed. The two-hour run exited early with code 0, so sustained reliability remains unverified.
- **Scope:** Local Clear Chat keeps stars and checks the confirmed message range. The experimental MCP transport denies reads without authoritative unlock evidence. Migration routines have synthetic coverage only; there is no user-facing import or login transfer.
- **Production check:** production `cargo check` passed.
- **Local-only smoke ZIP:** the `-LocalSmokeOnly` smoke ZIP under `target/desktop-proof/` (SHA-256 `a5ae0a1c113d9542435f160eb452063c6a6c9aafff47811d9dbcf01829a42430`) passed `packaging/smoke-desktop.ps1` against the offline simulated bridge: it completed the simulated `hello`/`connect` handshake, opened a responsive window, and shut down gracefully. It is a non-distributable local smoke artifact, not a release. The optimized build used for this smoke was started before the final subgroup UX and translation edits, so it is **not exact `587f006`**.
- **Not verified live:** WhatsApp pairing (QR or phone code), real messages, history sync, media, calls, communities, Status, migration, or MCP. Desktop test totals are not stated here.

## Reproducible PowerShell steps

Prerequisites: Windows x64, PowerShell 7, the `desktop/rust-toolchain.toml` toolchain, and Node.js **26.3.1 x64** on `PATH` (plus Visual Studio C++ tools, Windows SDK, CMake, and Perl for a local build).

```powershell
$env:DAK_DATA = Join-Path $env:TEMP "whats-preview-$([guid]::NewGuid())"
New-Item -ItemType Directory -Path $env:DAK_DATA | Out-Null
$env:FASTFRAME_EGUI_BIDI = '1'
cd bridge; npm ci; npm run build; npm test; cd ..
cd desktop; cargo test --locked --lib; cargo build --locked --release; cd ..

# Packaging gate and non-distributable local smoke ZIP path
.\packaging\package-desktop-test.ps1
.\packaging\package-desktop.ps1 -LocalSmokeOnly -OutputDirectory target\desktop-proof

# Optional packaged smoke in an interactive Windows desktop session
$zip = 'target\desktop-proof\whats-rs-desktop-preview-windows-x64-local-smoke-only.zip'
$hash = (Get-Content "$zip.sha256" -Raw).Split()[0]
.\packaging\smoke-desktop.ps1 -ZipPath $zip -ExpectedSha256 $hash
```

`packaging/smoke-desktop.ps1` stages the ZIP, a synthetic `whats-rs-preview` profile, and an offline fixture bridge implementing `hello`, `connect`, `ack`, and `shutdown`; it requires an interactive desktop and cleans up its temporary profile/credential.

## License/notice gate

Default distribution packaging remains blocked until desktop crate licensing review completes: `crc32c 0.6.8`, `oncemutex 0.1.1`, and `openh264 0.9.10` still have explicit notice/source gaps, so `packaging/package-desktop.ps1` rejects the default ZIP when they remain. `-LocalSmokeOnly` is the only permitted path while gaps exist and emits a distinctly named, non-distributable smoke ZIP (`LOCAL-SMOKE-ONLY.txt`). Legal review also remains open for H.264/AAC patent questions, SQLCipher/libtomcrypt terms, and font/election items; see [REPORT.md](../desktop-licenses/REPORT.md) and [UPSTREAM-NOTICES.md](../desktop-licenses/UPSTREAM-NOTICES.md). The default client's `packaging/package.ps1`, `packaging/smoke.ps1`, and release workflow are unchanged.

## Limitations

- **Not released and not in CI:** no public preview artifact, installer, tag, or CI build; `desktop/` remains outside the root workspace.
- **No live verification:** only synthetic tests and the offline simulated-bridge smoke. Feature coverage and gaps are tracked in the [port matrix](../desktop-port-matrix.md).
- **No migration:** the preview uses its own `whats-rs-preview` profile namespace, single-instance channel, and archive credential scope; default-client data is not imported.
- **Preview scope:** MCP is absent and in-app updates are disabled; experimental features and unsupported actions are listed in the port matrix.
- **Not distributable yet:** default packaging is gated by notice gaps and legal review; only the local smoke-only ZIP is allowed.
- **Upstream dependencies:** the crate still carries pinned upstream ZapFast UI/modules/assets and its `desktop/Cargo.lock` graph; refreshing from upstream requires preserving the local Baileys backend, preview paths/branding, sound replacements, and notice changes in [UPSTREAM.md](../../UPSTREAM.md).
