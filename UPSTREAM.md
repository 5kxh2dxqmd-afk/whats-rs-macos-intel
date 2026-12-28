# Upstream sources: ZapFast `desktop/` import

`desktop/` is a **partial import** of [ZapFast](https://github.com/crmne/zapfast), a separate MIT-licensed WhatsApp client written in Rust with egui. It was staged as reference source at commit `3e8b862`, and is now developed as an **isolated experimental Windows desktop preview** with a Baileys backend, its own profile namespace, and separate opt-in packaging scripts.

The supported client remains `crates/dak/` with `bridge/`. The preview is separate from the root workspace, CI and public releases. See `docs/releases/desktop-preview.md` in the source repository for verification and limitations.

## Exact provenance

- **Upstream repository:** `https://github.com/crmne/zapfast.git`
- **Upstream commit:** `3e8b8629f231a0fcf161ad3fec517b315b9c02c4`
  - Author: Carmine Paolino <carmine@paolino.me>
  - Date: Sat Dec 26 14:25:43 2026 +0100
  - Subject: `Ask a silent phone for older messages once, not over and over`
- **Local source checkout used for the import:** `$env:TEMP\opencode\zapfast-estimate-1227`
  - `origin` pointed at the upstream repository above.
  - At audit time `HEAD` was the commit above and `git status --porcelain=v1 --ignored` was empty.
- **Staged in this repository by commit** `2739897e734735ba951e6e230593d26974f541ef` (2026-12-27, `Stage ZapFast 3e8b862 desktop sources as an isolated package`).
  - That commit changed the root `Cargo.toml` only to add `exclude = ["desktop"]`, and added `desktop/.gitignore` (`/target/`) plus the imported files.
  - At staging time all 336 imported upstream files matched their upstream blobs byte for byte (`git hash-object` comparison). Later local edits and additions are deliberate divergences from the upstream snapshot.

### What was imported and what changed locally

Staged commit `2739897` contains 337 files under `desktop/`:

- `src/` (180 files), `assets/` (136 files), `tests/` (13 files), `examples/` (1 file) — every tracked upstream file under those directories.
- `Cargo.toml`, `Cargo.lock`, `build.rs`, `rust-toolchain.toml`.
- `LICENSE`, `THIRD-PARTY-NOTICES.md`.
- `.gitignore` (new, contains only `/target/`).

The current tree tracks **352 files** under `desktop/` (15 added after staging; 68 files differ from `2739897` in total). Deliberate local changes include:

- **Preview branding and upstream credit retention:** the binary/window/package identity is whats-rs Preview, and the crate, strings, translations and file names use whats-rs. The original project is credited here, in the licence files and in the notices. `build.rs` now uses `crates/dak/assets/icon.ico`; `src/main.rs` / `src/util.rs` use `crates/dak/assets` icons.
- **Isolated preview runtime:** `src/paths.rs`, `src/single_instance.rs`, `src/archive/encryption.rs`, `src/autostart.rs`, `src/updates.rs` and related code use the `whats-rs-preview` profile namespace, instance identity, archive credential scope, and disable in-app updates. `DAK_DATA` is scoped under `whats-rs-preview`; no default-client migration is performed.
- **Baileys backend:** added `desktop/src/backend/baileys.rs` and `desktop/src/backend/baileys_mapping.rs`, wired through `src/backend.rs`, `src/app.rs`, `src/main.rs`, settings, localization, and integration tests. The active WhatsApp transport is the shared `bridge/` process over protocol 1.
- **Local sound replacement:** `desktop/assets/sounds/receive.wav`, `alert.wav`, `generate.py`, `README.md` and localization updates (see the notice section below).
- **Compile-support copies:** added `desktop/contrib/omarchy/` and `desktop/packaging/` files needed by existing `include_str!`/`include_bytes!` and tests. These are local support copies, not upstream's full packaging/CI integration.
- **Windows preview packaging:** `packaging/package-desktop.ps1`, `package-desktop-test.ps1`, `smoke-desktop.ps1`, `desktop-notices.ps1`, `desktop-crate-notices.ps1`, and `docs/desktop-licenses/` are whats-rs additions and are not part of the upstream import.

Upstream had 505 tracked files; 169 were not imported into the staged commit:

- `.github/` (21), `docs/` (57), `packaging/` (63), `contrib/` (3), `scripts/` (3), `nix/` (1), `.cargo/` (1), and upstream `.gitignore`.
- Root project/CI/tooling files: `README.md`, `PACKAGING.md`, `DEMO.md`, `PRODUCT.md`, `AGENTS.md`, `CONTRIBUTING.md`, `SECURITY.md`, `flake.nix`, `flake.lock`, `takt.toml`, `takt.yml`, `mise.toml`, `renovate.json`, `native-packages.yaml`, `clippy.toml`, `.gitattributes`, `.coderabbit.yaml`, `.dockerignore`, `Dockerfile`.

Compile or test references that still shape the local subset:

- `src/notify.rs` includes `packaging/macos/icon-1024.png`, `packaging/macos/Info.plist`, `packaging/macos/bundle.sh`, and `packaging/windows/whats-rs.iss`; `tests/packaging_macos.rs` reads the macOS packaging files. Local copies now live under `desktop/packaging/`.
- `src/theme.rs` includes `contrib/omarchy/whats-rs.json.tpl`, `contrib/omarchy/previous/whats-rs-1.json.tpl`, and `contrib/omarchy/whats-rs-theme`; local copies now live under `desktop/contrib/`.
- `assets/emoji/README.md` and `src/ui/picker.rs` refer to `scripts/update-emoji-keywords.py`, which is still not imported.
- Upstream docs, CI, nix/Flatpak/release packaging, and `scripts/update-emoji-keywords.py` remain absent. The desktop preview is packaged only by whats-rs's own scripts above.

## Attribution and notices

ZapFast is MIT-licensed, copyright 2026 Carmine Paolino; its license is kept verbatim at `desktop/LICENSE`. whats-rs is MIT-licensed, copyright 2026 Parth Khandelwal, under the root `LICENSE`. Imported upstream files remain under ZapFast's MIT license and keep ZapFast's notices; do not present them as whats-rs originals.

Notice-bearing files in the desktop package:

- `desktop/THIRD-PARTY-NOTICES.md` — keeps the historical Pidgin 2.14.14 notification-sound notice and full GPLv2 text under “Pidgin notification sounds (historical)”, plus Unicode CLDR 49 emoji keywords (Unicode License v3, full text).
- `desktop/assets/icons/LICENSE.txt` — Lucide icons (ISC, copyright 2026 Lucide Icons and Contributors) and Feather-derived icons (MIT, copyright 2013-present Cole Bemis).
- `desktop/assets/fonts/Inter-LICENSE.txt` and `NotoColorEmoji-LICENSE.txt` — SIL Open Font License 1.1; `NotoColorEmoji.ttf` is embedded by the desktop crate.
- `desktop/assets/demo/SOURCES.md` — demo media provenance (CC0/public domain, except `photos/spotifast.png`, MIT by Carmine Paolino); compiled only with the desktop `demo` feature.
- `desktop/assets/emoji/README.md` — CLDR keyword terms; `scripts/update-emoji-keywords.py` is not imported, so refresh `keywords-en.tsv` only from upstream.
- `desktop/Cargo.lock` pins the dependencies. The repository's `docs/desktop-licenses/REPORT.md` inventories 617 packages, 578 active in Windows builds. `packaging/desktop-crate-notices.ps1` assembles notices, MPL-2.0 sources, shipped disclosures and a manifest; the locked graph has 0 explicit notice/source gaps. The packaged root `README.md` carries the unofficial-client/WhatsApp trademark disclaimer.

Local divergence — notification sounds: upstream snapshot files `desktop/assets/sounds/receive.wav` and `alert.wav` were Pidgin 2.14.14 GPLv2 copies. They have been replaced with **original whats-rs sound effects** generated by `desktop/assets/sounds/generate.py`, licensed under the root `LICENSE` (MIT, copyright 2026 Parth Khandelwal), not derived from Pidgin or ZapFast. The old Pidgin files are no longer in the tree; historical attribution and full GPLv2 text are retained in `desktop/THIRD-PARTY-NOTICES.md#pidgin-notification-sounds-historical` and at the [pinned upstream commit](https://github.com/crmne/zapfast/blob/3e8b8629f231a0fcf161ad3fec517b315b9c02c4/THIRD-PARTY-NOTICES.md#pidgin-notification-sounds). Do not restore or ship the old Pidgin WAVs.

Notice/disclosure status for a build that ships `desktop/` sources or assets:

- **Notice/source bundle complete, 0 explicit gaps:** for the locked desktop crate graph, `packaging/desktop-crate-notices.ps1 -FailOnGaps` passes (including the previously open `crc32c 0.6.8`, `oncemutex 0.1.1` and `openh264 0.9.10` notice/source items). Default `packaging/package-desktop.ps1` packaging includes `desktop-crates/CRATE-NOTICES.md`, `DISCLOSURES.md`, `SOURCE-AVAILABILITY.md`, `licenses/`, `MPL-SOURCES/` and `manifest.json`, plus root `README.md`. See `docs/desktop-licenses/UPSTREAM-NOTICES.md` in the repository.
- **Shipped disclosures, not legal clearance:** 15 patent, attribution and provenance disclosures (OpenH264/H.264 source-build patent question, AAC/Symphonia patent question, SQLCipher/libtomcrypt/SQLite terms, OpenSSL notices, fonts/RFN terms, `fastframe-ui` NOTICE, ambiguous license elections, `libwebp-sys2` linkage provenance, `audio-core` dirty flag, and `crc32c`/`oncemutex`/`openh264` attribution provenance) are recorded in `desktop-crates/DISCLOSURES.md` and `manifest.json`. They are not a packaging blocker and do not claim legal or patent clearance.
- Pidgin GPLv2 sound distribution blocker is resolved for the in-tree files: no Pidgin WAVs remain and the default `whats-rs.exe` contains neither old nor replacement sounds. The preview package includes the original whats-rs replacements, not Pidgin files. Keep the historical notice intact and never redistribute the old WAVs.
- The default client's `packaging/package.ps1` and GitHub release workflow still bundle only the default client and its root notices; they must not accidentally ship `desktop/` assets. A candidate bridge (`BAILEYS-PREVIEW.txt`) and synthetic smoke-only artifacts still require `-LocalSmokeOnly`, which produces a distinctly named non-distributable ZIP with `LOCAL-SMOKE-ONLY.txt` listing gaps and shipped disclosures.

## Ignored files audit

- The upstream checkout at `$env:TEMP\opencode\zapfast-estimate-1227` had no untracked or ignored files (`git status --porcelain=v1 --ignored` was empty). None of upstream's ignored paths (`/target/`, `**/target/`, `.idea/`, `.vscode/`, `.claude/`, `.direnv/`, `/.cache/`, `/dist/`, Flatpak build paths) existed there, so no ignored build artifact or local file was omitted by the import.
- Upstream `.gitignore` was not copied verbatim; `desktop/.gitignore` only ignores `/target/`. The narrower rules drop upstream's IDE directories (`.idea/`, `.vscode/`, `.claude/`), `.direnv/`, `/.cache/`, `/dist/`, and Flatpak build paths under `desktop/`. If desktop development continues in-tree, add those rules deliberately; never commit `desktop/target/` or generated build output.
- Build output present in the working tree (for example `desktop/target/`) is ignored scratch state, not part of the import.

## Actual architecture and support status

The default client stays supported and unchanged:

- whats-rs is the supported default client: the iced UI and Rust engine/store in `crates/dak/`, with WhatsApp behavior in `bridge/` using the pinned Baileys stack (Baileys 7.3.1, `baileys-voip`, `node-datachannel`) over the newline-delimited JSON stdio contract mirrored in `bridge/src/protocol.ts` and `crates/dak/src/protocol.rs`.
- Root workspace tests, CI, `packaging/package.ps1`, `packaging/smoke.ps1`, and GitHub releases build and publish only that client. There is no public desktop preview release.

The isolated desktop preview is real but limited:

- `desktop/` is a separate Cargo package (named `whats-rs`), excluded from the root workspace and not built by `.github/workflows/windows.yml`. It is built with `cargo build --locked --release` from `desktop/` and packaged by `packaging/package-desktop.ps1` together with the built `bridge/dist` runtime and Node.js 26.3.1 x64.
- The preview's active WhatsApp connection is the shared Baileys bridge (`bridge/bridge.mjs`) over protocol 1, supervised by `desktop/src/backend/baileys.rs`. It does not launch a second WhatsApp session stack.
- The preview uses the isolated `whats-rs-preview` profile namespace under `DAK_DATA` or platform data directories, its own single-instance identity, and its own archive credential scope. It does not migrate or read the default client's `%LOCALAPPDATA%\Dak` profile.
- In-app updates are disabled. MCP, media and calls lack parity with the default client.
- Local checks passed: 133 bridge tests and 3,473 desktop library tests (27 ignored). The optimized Windows ZIP passed an isolated offline launch, simulated bridge handshake and shutdown. Live WhatsApp verification remains outstanding; the notice/source bundle is complete with 0 explicit gaps and 15 shipped disclosures, not legal clearance.
- **Remaining upstream dependencies:** the preview still depends on ZapFast's UI stack and pinned git crates in `desktop/Cargo.lock` (`fastframe` v0.20.0 crates, `crmne/egui`, `crmne/cpal`, `crmne/winit`, `crmne/mp4-rust`, `crmne/rodio`, and the `oxidezap/whatsapp-rust` revision with `wacore` crates already in Cargo.toml/lock), upstream desktop modules (archive, calls, media, codec/audio, assets), and local copies of upstream `contrib/`/`packaging/` files needed for compilation. Removing or replacing those remaining upstream modules/dependencies is unfinished work; only the active backend has moved to Baileys.

## Refresh procedure

1. Fetch upstream into a temporary checkout and pin a full commit SHA:

   ```powershell
   $src = "$env:TEMP\opencode\zapfast-estimate-1227"
   git -C $src fetch origin
   git -C $src checkout <full-40-character-sha>
   git -C $src rev-parse HEAD
   git -C $src status --porcelain=v1 --ignored   # must be empty
   ```

2. Review `git -C $src log --oneline <old-sha>..<new-sha>` and the diff for `LICENSE`, `THIRD-PARTY-NOTICES.md`, asset license/README/SOURCES files, new or renamed binary assets, `Cargo.lock`, and any compile-time `include_*!`/path references that escape the imported subset.
3. Replace upstream paths only from the pinned commit (for example with `git -C $src archive <sha> src assets tests examples Cargo.toml Cargo.lock build.rs rust-toolchain.toml LICENSE THIRD-PARTY-NOTICES.md` extracted into `desktop/`), taking care not to overwrite the deliberate local divergences. Preserve: preview branding and icon references, `desktop/src/backend/baileys.rs` and `baileys_mapping.rs` plus their wiring, preview path/single-instance/archive-credential/update isolation, `desktop/contrib` and `desktop/packaging` support copies where still referenced, `desktop/.gitignore`, the root `Cargo.toml` `exclude = ["desktop"]`, the local `desktop/assets/sounds/README.md`, `generate.py`, and the original whats-rs WAVs, and the historical Pidgin section in `desktop/THIRD-PARTY-NOTICES.md`; never restore the upstream Pidgin WAVs. Expanding the import to include upstream docs or CI is a separate intentional change that requires updating this file.
4. If local modifications to imported files are needed, record them here instead of overwriting silently; otherwise keep untouched files byte-identical to upstream. Verify changed/upstream files with `git hash-object`.
5. Refresh the provenance above, `docs/releases/desktop-preview.md` and the README. Regenerate the inventory if dependencies change and check [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) before distribution.
6. Do not commit or publish as part of a refresh unless explicitly requested. The default release workflow and stable `v*` tag publication rules are unchanged; desktop preview packaging is opt-in local tooling and is triggered by no tag.
