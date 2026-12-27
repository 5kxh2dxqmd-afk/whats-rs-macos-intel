# whats-rs desktop preview (isolated, not published)

**Status:** isolated local Windows x64 preview only (2026-12-27). There is **no public release** for this preview: no GitHub release asset, tag, CI job, or installer is published. The current and default client is still the iced UI and Rust engine in `crates/dak` with the Baileys bridge in `bridge/`; all existing `whats-rs.exe` releases and CI packaging continue to build only that client.

`desktop/` is the partial [ZapFast](../../UPSTREAM.md) import, now extended with a Baileys backend and separately built and packaged by `packaging/package-desktop.ps1`. It is excluded from the root Cargo workspace and from `.github/workflows/windows.yml`. Packaging produces a local ZIP laid out as `whats-rs.exe`, `runtime/node.exe` (Node.js 26.3.1 x64), `bridge/`, and notice files; extract the ZIP before running it and keep the sibling directories in place.

## What has actually been verified

All checks below are local synthetic checks; none contacted WhatsApp.

- **Bridge:** `npm test` in `bridge/` passed **133 tests** before the desktop integration was committed.
- **Desktop library:** `cargo test --locked --lib` in `desktop/` passed **3,473 tests, 27 ignored**, at commit `6e5ed59`. The ignored tests were not run.
- **Earlier debug ZIP smoke:** before the whats-rs Preview branding changes (and before the current crate-notice gate), a **debug** desktop build was packaged as a preview ZIP and passed `packaging/smoke-desktop.ps1` against an offline simulated bridge. It showed a responsive window, completed the `hello` and `connect` handshake, and shut down cleanly with the bridge acknowledging `shutdown`. The historical ZIP had SHA-256 `e0411f76dcb2666510fa468f33f3b3a7788e92afa5edd34911c4c7fa45f44ca0`. It is not a release artifact and predates the current branding and license gate.
- **Optimized Windows x64 build:** verified the `whats-rs Preview` product metadata and the local-only ZIP (SHA-256 `e097c5a36a141bdc588db197898e7ffe1558aaa3967e406c0703550bc20dbe30`). The extracted app opened a responsive window, completed `hello` and `connect` with the simulated bridge, and shut down cleanly. The linker warned about missing OpenSSL debug symbols.

Not verified at all: a live WhatsApp connection (QR or phone pairing), receiving or sending real messages, migration, MCP, media, or calls. See [Limitations](#limitations).

## Reproducible PowerShell steps

Prerequisites: Windows x64, PowerShell 7, the `desktop/rust-toolchain.toml` Rust toolchain (1.100.1), and Node.js **26.3.1 x64** on `PATH`. `package-desktop.ps1` checks for exactly `win32/x64/v26.3.1` and verifies that the bundled Node can load the `node-datachannel` native binding.

From the repository root:

```powershell
# Use a fresh test profile. Install Visual Studio C++ tools, Windows SDK,
# CMake and Perl (for vendored OpenSSL) before building.
$env:DAK_DATA = Join-Path $env:TEMP "whats-preview-$([guid]::NewGuid())"
New-Item -ItemType Directory -Path $env:DAK_DATA | Out-Null
$env:FASTFRAME_EGUI_BIDI = '1'
# Build and test the shared Baileys bridge.
cd bridge
npm ci
npm run build
npm test
cd ..

# Build and test the isolated desktop crate. The executable is desktop\target\release\zapfast.exe.
cd desktop
cargo test --locked --lib
cargo build --locked --release
cd ..

# Test the packaging gate and the non-distributable smoke ZIP path.
.\packaging\package-desktop-test.ps1

# Default packaging: intentionally fails while the three crate notice/source gaps remain.
# It must not create or replace an artifact when it rejects.
.\packaging\package-desktop.ps1

# Non-distributable local smoke ZIP for testing only:
# target\desktop-preview\whats-rs-desktop-preview-windows-x64-local-smoke-only.zip[.sha256]
.\packaging\package-desktop.ps1 -LocalSmokeOnly

# Optional packaged smoke, in an interactive Windows desktop session, using the sidecar hash:
$zip = 'target\desktop-preview\whats-rs-desktop-preview-windows-x64-local-smoke-only.zip'
$hash = (Get-Content "$zip.sha256" -Raw).Split()[0]
.\packaging\smoke-desktop.ps1 -ZipPath $zip -ExpectedSha256 $hash
```

`packaging/smoke-desktop.ps1` stages the ZIP, app profile, and marker files in a fresh temporary directory. It runs with `DAK_DATA` pointing at a synthetic `whats-rs-preview\state\accounts\1\baileys` profile and `DAK_BRIDGE` pointing at an offline fixture that implements only `hello`, `connect`, `ack`, and `shutdown`. It requires an interactive Windows desktop and removes its own temporary profile and archive credential afterward.

## License/notice gate

The default distribution path is deliberately blocked until the desktop crate licensing work is complete and reviewed:

- `packaging/package-desktop.ps1` first runs `packaging/desktop-notices.ps1`, then assembles the Rust crate notices and MPL sources into `desktop-crates/` with `packaging/desktop-crate-notices.ps1 -FailOnGaps` **before** creating the ZIP.
- Three active packages still have explicit missing notice/source gaps: `crc32c 0.6.8`, `oncemutex 0.1.1`, and `openh264 0.9.10`. The default preview ZIP (`whats-rs-desktop-preview-windows-x64.zip`) is rejected whenever those gaps remain, and an existing distribution artifact is left untouched.
- `-LocalSmokeOnly` is the only way to package with gaps present. It emits the differently named `whats-rs-desktop-preview-windows-x64-local-smoke-only.zip`, includes `LOCAL-SMOKE-ONLY.txt` and `desktop-crates/manifest.json`, and is explicitly **not for distribution or release**.
- The bundle includes crate notices, the verified pinned upstream notice texts, MPL-2.0 source archives/extracted sources with a source-availability notice, and desktop asset/root notices. Legal review remains outstanding for open items (H.264/AAC patent questions, SQLCipher/libtomcrypt terms, font and election review items). See [docs/desktop-licenses/REPORT.md](../desktop-licenses/REPORT.md) and [docs/desktop-licenses/UPSTREAM-NOTICES.md](../desktop-licenses/UPSTREAM-NOTICES.md). This is not legal clearance.

The default whats-rs client's own `packaging/package.ps1`, `packaging/smoke.ps1`, and GitHub release workflow are unchanged and do not include `desktop/` sources or assets.

## Limitations

- **Not released and not in CI:** no public preview download, installer, tag publication, or CI build; `desktop/` remains outside the root workspace.
- **No live verification:** only unit/integration tests and the offline simulated-bridge smoke. No real pairing, QR login, account link, message delivery, or WhatsApp server interaction has been checked.
- **No migration:** the preview uses its own `whats-rs-preview` profile namespace under `DAK_DATA` (or platform data directories), its own single-instance channel, and a separate archive credential scope. Existing default-client data in `%LOCALAPPDATA%\Dak` is not imported or migrated, and preview data does not replace it.
- **No MCP, media, or calls parity:** the desktop Baileys backend implements the chat/handshake plumbing only; MCP support is absent, media workflows (download/send/playback) and calls are not at parity with the default client, and unsupported actions are refused or reported as unavailable. In-app updates are disabled for the preview.
- **Packaging is not distributable yet:** default desktop packaging is gated by the three explicit crate notice gaps above and unresolved legal review. The optimized/release build has not been smoke-verified; only the earlier debug ZIP smoke is recorded above.
- **Remaining upstream dependencies:** the desktop crate still builds upstream ZapFast UI/modules/assets and carries its pinned `desktop/Cargo.lock` dependency graph (including `fastframe`/egui forks and the `whatsapp-rust`/`wacore` git dependencies) even though the Baileys bridge is the active WhatsApp backend. Local copies of upstream `desktop/contrib` and `desktop/packaging` support compile-time includes; upstream `scripts/update-emoji-keywords.py`, docs, and CI are still absent. Refreshing from upstream requires preserving the local Baileys backend, preview paths/branding, sound replacements, and notice changes documented in [UPSTREAM.md](../../UPSTREAM.md).
