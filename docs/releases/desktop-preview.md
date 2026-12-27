# whats-rs desktop preview (experimental, isolated, not published)

**Status:** Experimental Windows x64 preview. Offline fixture CI is separate from release packaging. The published executable still uses the iced client in `crates/dak`. There is no public preview asset or installer.

`desktop/` is the partial [ZapFast](../../UPSTREAM.md) import extended with a Baileys backend and separately built/packaged by `packaging/package-desktop.ps1`. It is excluded from the root Cargo workspace and `.github/workflows/windows.yml`, uses a separate `whats-rs-preview` profile, has no login/session transfer, and has no in-app updates. A restricted Settings > Files **Import Dak history** workflow can copy verified permanent plain text from a Dak archive into already locked direct chats (no sign-in, account or session transfer); imported rows are also seeded into the preview bridge raw cache through bounded, idempotent `seedRaw` batches, with a warning if raw seeding partially fails. Packaging produces a local ZIP with `whats-rs.exe`, `runtime/node.exe` (Node.js 26.3.1 x64), `bridge/`, `media/` and notice files; extract it and keep the sibling directories together.

Coverage and remaining gaps: [desktop Baileys port matrix](../desktop-port-matrix.md).

## What has been verified

All checks are local and synthetic; none contacted WhatsApp.

- **Source checkpoint:** `4236d05`.
- **Bridge:** `npm test` in `bridge/` passed **268** synthetic tests on both the pinned npm Baileys `7.3.1` baseline and the isolated upstream candidate `cf8c754` built by `packaging/build-preview-bridge.ps1`. See [the candidate note](../BAILEYS.md#isolated-upstream-experiment).
- **Desktop preview:** `cargo test --locked --lib` in `desktop/` with isolated `DAK_DATA` passed **3,696** tests with **0 failures and 27 ignored**.
- **Legacy client:** `cargo test --locked -p dak` passed **262** tests with **0 failures and 6 ignored**.
- **Production check:** desktop `cargo check` passed.
- **Two-hour offline soak (prior fallback ZIP):** the earlier fallback local-smoke ZIP (SHA-256 `8cfad730…`) passed a two-hour offline soak: 7,201.7 s, 24 reconnects, peak 199.2 MiB, graceful shutdown and clean cleanup.
- **Latest QA package (candidate bridge):** built from the current tree at source checkpoint `4236d05` with candidate bridge directory `target/bridge-cf8c754135a4269d8e6b1438271685dc6ca113b4-db52c6ce-25db-42f5-a58e-708ad0d04eb6`:
  - ZIP: `D:\dak\target\qa-overnight\whats-rs-desktop-preview-windows-x64-local-smoke-only.zip`
  - ZIP SHA-256: `1817d71d96b1341fefdb5228e04d35fb1168cdf8aa8d812bec17410a5d1e5df6`
  - Snapshot executable SHA-256: `2cf8df6dbbf8d48daf19af4041de50daeb73d6c1041c176204bf83d0f44e160e`
  - Offline `hello`/`connect` smoke passed; quick soak passed in 5.7 s with 1 reconnect and peak 199.3 MiB.
  - Contains `LOCAL-SMOKE-ONLY.txt`, `desktop-crates/manifest.json` and `CRATE-NOTICES.md`: **0 explicit notice/source gaps** and **15 legal-review items**. This is a non-distributable local smoke artifact, not a release.
  - **Two-hour offline soak on this latest package passed:** loop 7,201.0 s (wrapper 7,221.1 s), 24 reconnects, combined working set 192.4 MiB initial / 193.7 MiB peak / 114.3 MiB final, graceful shutdown on Windows 10.0.26300.0, no diagnostics or failure, and cleanup with 0 leftover temp dirs/processes. Log: `C:\Users\parth\AppData\Local\Temp\opencode\soak-overnight-twohours-20261228-011411.log`.
- **Scope and bridge-build coverage:** explicit `@all`, local clear, durable message IDs via the bridge send journal and inbound `chats.lock` work on both bridge builds. Candidate-only features are chat favorites, synced keep-starred clear and remote `chats.clear`, community subgroup join, sticker favorite/recent events and `call-log.sync`. Unavailable in both builds: chat lock/unlock mutation, authoritative unlocked snapshot, motion-photo send helper, call-log clear/full sync and a favorites getter. The opt-in `--mcp` stdio transport has lock/disconnect/revocation checks and an audit log without content, but production reads are intentionally denied because authoritative unlock and archive permanence evidence are unavailable. Desktop proxy support accepts only an explicit `http://` HTTP CONNECT URL without credentials, validates `hello.proxy` before replay/connect, blocks startup for ambient/unsupported proxies and refuses direct previews/GIF/sticker imports/avatars in proxy mode. Durable send recovery covers `send`, `sendFile`, `sendContact`, `sendPoll`, `sendLocation`, `replyInteractive` and `postStatus`; Status posts keep stable client/wire IDs and a prepared JPEG retry. Migration raw seeding uses bounded, idempotent `seedRaw` batches with a warning on partial failure.
- **Not verified live:** no live WhatsApp or paired-device verification is recorded. WhatsApp pairing (QR or phone code), real messages, history sync, media, calls, communities, Status, migration, MCP, favorites, `@all`, subgroup join, clear, sticker sync and proxy operation remain unverified on devices.

## Reproducible PowerShell steps

Prerequisites: Windows x64, PowerShell 7, the `desktop/rust-toolchain.toml` toolchain, and Node.js **26.3.1 x64** on `PATH` (plus Visual Studio C++ tools, Windows SDK, CMake, and Perl for a local build).

```powershell
$env:DAK_DATA = Join-Path $env:TEMP "whats-preview-$([guid]::NewGuid())"
New-Item -ItemType Directory -Path $env:DAK_DATA | Out-Null
$env:FASTFRAME_EGUI_BIDI = '1'

# Pinned npm Baileys 7.3.1 baseline bridge and tests
cd bridge; npm ci; npm run build; npm test; cd ..
cd desktop; cargo test --locked --lib; cargo check; cargo build --locked --release; cd ..

# Isolated upstream candidate bridge (cf8c754...; local QA only)
# Writes target\bridge-<revision>\BAILEYS-PREVIEW.txt and runs bridge check/tests.
.\packaging\build-preview-bridge.ps1

# Packaging gate and non-distributable local smoke ZIP
.\packaging\package-desktop-test.ps1
# Baseline ZIP:
.\packaging\package-desktop.ps1 -LocalSmokeOnly -OutputDirectory target\qa-preview
# Candidate ZIP (required for candidate-only features; default packaging refuses it):
.\packaging\package-desktop.ps1 -BridgeDist .\target\bridge-<revision> -LocalSmokeOnly -OutputDirectory target\qa-preview

# Optional packaged smoke and soak in an interactive Windows desktop session
$zip = 'target\qa-preview\whats-rs-desktop-preview-windows-x64-local-smoke-only.zip'
$hash = (Get-Content "$zip.sha256" -Raw).Split()[0]
.\packaging\smoke-desktop.ps1 -ZipPath $zip -ExpectedSha256 $hash
.\packaging\soak-desktop-preview.ps1 -ZipPath $zip -ExpectedSha256 $hash -TwoHours
```

`packaging/smoke-desktop.ps1` stages the ZIP, a synthetic `whats-rs-preview` profile, and an offline fixture bridge implementing `hello`, `connect`, `ack`, and `shutdown`; it requires an interactive desktop and cleans up its temporary profile/credential. `packaging/soak-desktop-preview.ps1` runs the packaged offline reconnect soak; omit `-TwoHours` for the quick soak.

## License/notice gate

Default distribution packaging remains blocked by the legal-review gate. Explicit notice/source gaps for the locked desktop crate graph are now **zero** (including the previously open `crc32c`, `oncemutex` and `openh264` notice/source items), but **15 legal-review items** remain open. `packaging/package-desktop.ps1` runs crate notice assembly with `-FailOnGaps -FailOnLegalReview` and refuses the default ZIP while legal-review items remain; a candidate bridge containing `BAILEYS-PREVIEW.txt` is also refused unless `-LocalSmokeOnly` is passed. `-LocalSmokeOnly` is the only permitted path and emits the distinctly named, non-distributable smoke ZIP with `LOCAL-SMOKE-ONLY.txt`, `desktop-crates/manifest.json` and `CRATE-NOTICES.md` recording zero explicit gaps and the pending legal-review items. This is not legal clearance; legal review remains open for H.264/AVC and AAC patent questions, SQLCipher/libtomcrypt/SQLite terms, OpenSSL notices, font/OFL and license-election items, build provenance and the remaining items in [REPORT.md](../desktop-licenses/REPORT.md) and [UPSTREAM-NOTICES.md](../desktop-licenses/UPSTREAM-NOTICES.md). The default client's packaging scripts and release workflow are unchanged.

## Limitations

- **Not released and not in CI:** no public preview artifact, installer, tag, or CI build; `desktop/` remains outside the root workspace.
- **No live verification:** only synthetic tests and the offline simulated-bridge smoke/quick-soak/two-hour-soak evidence above; no paired-device or live WhatsApp check is recorded. Feature coverage and gaps are tracked in the [port matrix](../desktop-port-matrix.md).
- **Separate profile, no login transfer:** the preview uses its own `whats-rs-preview` profile namespace, single-instance channel, and archive credential scope; no default-client login, account or session is imported. The restricted Dak import copies only verified permanent text into already locked direct chats, retains an encrypted backup with an OS keyring key, and warns if raw-cache seeding partially fails.
- **Preview scope:** `--mcp` is opt-in via `--mcp` only and production reads are intentionally denied; in-app updates are disabled. Candidate-only features require the isolated `cf8c754` bridge and remain local-QA-only; unavailable features and remaining gaps are listed in the port matrix.
- **Not distributable yet:** default packaging is gated by the 15 pending legal-review items (explicit notice/source gaps are zero); only the local smoke-only ZIP is allowed.
- **Proxy limits:** only an explicit `http://` HTTP CONNECT proxy without credentials is accepted; ambient proxy environment variables or unsupported saved values block startup, bridge-side proxy requires exact Node 26.3.1 and Baileys 7.3.1, and calls/profile photos/link previews plus desktop direct preview/GIF/Signal-import/avatar fetches are disabled in proxy mode.
- **Upstream dependencies:** the crate still carries pinned upstream ZapFast UI/modules/assets and its `desktop/Cargo.lock` graph; refreshing from upstream requires preserving the local Baileys backend, preview paths/branding, sound replacements, and notice changes in [UPSTREAM.md](../../UPSTREAM.md).
