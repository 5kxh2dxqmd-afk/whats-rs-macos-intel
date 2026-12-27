# Upstream sources: ZapFast `desktop/` import

`desktop/` is a **partial, source-only import** of [ZapFast](https://github.com/crmne/zapfast), a separate MIT-licensed WhatsApp client written in Rust with egui. It is staged in this repository for reference and possible selective reuse.

It is **not integrated**: `desktop/` is excluded from the Cargo workspace, is not built, tested, packaged, or wired into the app, and is not part of the supported client. This note records provenance and intent only; it does not claim a completed integration.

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
  - At staging time all 336 imported upstream files matched their upstream blobs byte for byte (`git hash-object` comparison). Later local edits, including the sound replacement noted below, are deliberate divergences from the upstream snapshot.

### What was imported

Staged commit `2739897` contains 337 files under `desktop/`:

- `src/` (180 files), `assets/` (136 files), `tests/` (13 files), `examples/` (1 file) — every tracked upstream file under those directories.
- `Cargo.toml`, `Cargo.lock`, `build.rs`, `rust-toolchain.toml`.
- `LICENSE`, `THIRD-PARTY-NOTICES.md`.
- `.gitignore` (new, contains only `/target/`).

Upstream had 505 tracked files; 169 were not imported into the staged commit:

- `.github/` (21), `docs/` (57), `packaging/` (63), `contrib/` (3), `scripts/` (3), `nix/` (1), `.cargo/` (1), and upstream `.gitignore`.
- Root project/CI/tooling files: `README.md`, `PACKAGING.md`, `DEMO.md`, `PRODUCT.md`, `AGENTS.md`, `CONTRIBUTING.md`, `SECURITY.md`, `flake.nix`, `flake.lock`, `takt.toml`, `takt.yml`, `mise.toml`, `renovate.json`, `native-packages.yaml`, `clippy.toml`, `.gitattributes`, `.coderabbit.yaml`, `.dockerignore`, `Dockerfile`.

Compile or test references that point outside the staged subset:

- `build.rs` embeds `packaging/windows/zapfast.ico`.
- `src/main.rs` and `src/notify.rs` include `packaging/macos/icon-1024.png`, `packaging/macos/Info.plist`, `packaging/macos/bundle.sh`, and `packaging/windows/zapfast.iss`; `tests/packaging_macos.rs` also reads the macOS packaging files.
- `src/util.rs` includes `packaging/icons/zapfast.svg` and `packaging/icons/zapfast-small.svg`.
- `src/theme.rs` includes `contrib/omarchy/zapfast.json.tpl`, `contrib/omarchy/previous/zapfast-1.json.tpl`, and `contrib/omarchy/zapfast-theme`; `tests/fixtures/omarchy/README.md` refers to that template.
- `assets/emoji/README.md` and `src/ui/picker.rs` refer to `scripts/update-emoji-keywords.py`, which is not imported.

Additional working-tree files not in staged commit `2739897` include `desktop/contrib/` and `desktop/packaging/` copies covering the compile-time includes above, backend files, and the local sound replacement files; check `git status`. They do not wire `desktop/` into the workspace, build, packaging, or tests, and `scripts/update-emoji-keywords.py`, docs, and CI remain absent.

## Attribution and notices

ZapFast is MIT-licensed, copyright 2026 Carmine Paolino; its license is kept verbatim at `desktop/LICENSE`. whats-rs is MIT-licensed, copyright 2026 Parth Khandelwal, under the root `LICENSE`. Imported upstream files remain under ZapFast's MIT license and keep ZapFast's notices; do not present them as whats-rs originals.

Notice-bearing files in the staged package:

- `desktop/THIRD-PARTY-NOTICES.md` — keeps the historical Pidgin 2.14.14 notification-sound notice and full GPLv2 text under “Pidgin notification sounds (historical)”, plus Unicode CLDR 49 emoji keywords (Unicode License v3, full text).
- `desktop/assets/icons/LICENSE.txt` — Lucide icons (ISC, copyright 2026 Lucide Icons and Contributors) and Feather-derived icons (MIT, copyright 2013-present Cole Bemis).
- `desktop/assets/fonts/Inter-LICENSE.txt` and `NotoColorEmoji-LICENSE.txt` — SIL Open Font License 1.1; `NotoColorEmoji.ttf` is embedded by the desktop crate.
- `desktop/assets/demo/SOURCES.md` — demo media provenance (CC0/public domain, except `photos/spotifast.png`, MIT by Carmine Paolino); compiled only with the desktop `demo` feature.
- `desktop/assets/emoji/README.md` — CLDR keyword terms; `scripts/update-emoji-keywords.py` is not imported, so refresh `keywords-en.tsv` only from upstream.
- Rust crate dependencies of the desktop package are recorded in `desktop/Cargo.lock` but not individually inventoried in `desktop/THIRD-PARTY-NOTICES.md`.

Local divergence — notification sounds: upstream snapshot files `desktop/assets/sounds/receive.wav` and `alert.wav` were Pidgin 2.14.14 GPLv2 copies. They have been replaced with **original whats-rs sound effects** generated by `desktop/assets/sounds/generate.py`, licensed under the root `LICENSE` (MIT, copyright 2026 Parth Khandelwal), not derived from Pidgin or ZapFast. The old Pidgin files are no longer in the tree; historical attribution and full GPLv2 text are retained in `desktop/THIRD-PARTY-NOTICES.md#pidgin-notification-sounds-historical` and at the [pinned upstream commit](https://github.com/crmne/zapfast/blob/3e8b8629f231a0fcf161ad3fec517b315b9c02c4/THIRD-PARTY-NOTICES.md#pidgin-notification-sounds). Do not restore or ship the old Pidgin WAVs.

Release blockers before distributing a build that ships `desktop/` sources or assets:

- Packaging still bundles only root `LICENSE`, `THIRD_PARTY_NOTICES.md`, and `licenses/`; it does not include the desktop notice/license files or link destinations. `packaging/desktop-notices.ps1` assembles a complete notice bundle with repository-relative paths (validated against the current sound replacement files), but `packaging/package.ps1` does not call it yet. The GitHub release also attaches only `whats-rs.exe` and its checksum. Future packaging must ship the bundle and preserve the notices.
- Pidgin GPLv2 sound distribution blocker is resolved for the in-tree files: no Pidgin WAVs remain and the current `whats-rs.exe` contains neither old nor replacement sounds. Keep the historical notice intact and never redistribute the old WAVs.
- Audit `desktop/Cargo.lock` crate licenses before building or distributing the desktop crate.

## Ignored files audit

- The upstream checkout at `$env:TEMP\opencode\zapfast-estimate-1227` had no untracked or ignored files (`git status --porcelain=v1 --ignored` was empty). None of upstream's ignored paths (`/target/`, `**/target/`, `.idea/`, `.vscode/`, `.claude/`, `.direnv/`, `/.cache/`, `/dist/`, Flatpak build paths) existed there, so no ignored build artifact or local file was omitted by the import.
- Upstream `.gitignore` was not copied verbatim; `desktop/.gitignore` only ignores `/target/`. The narrower rules drop upstream's IDE directories (`.idea/`, `.vscode/`, `.claude/`), `.direnv/`, `/.cache/`, `/dist/`, and Flatpak build paths under `desktop/`. Root `.gitignore` does not cover all of those under `desktop/` either. If desktop development happens in-tree, add those rules deliberately; never commit `desktop/target/` or generated build output.
- Build output present in the working tree (for example `desktop/target/`) is ignored scratch state, not part of the import.

## Intended architecture and support status

The current client stays supported and unchanged:

- whats-rs is the supported client: the iced UI and Rust engine/store in `crates/dak/`, with WhatsApp behavior in `bridge/` using the pinned Baileys stack (Baileys 7.3.1, `baileys-voip`, `node-datachannel`) over the newline-delimited JSON stdio contract mirrored in `bridge/src/protocol.ts` and `crates/dak/src/protocol.rs`.
- The intended Baileys architecture keeps that bridge as the one WhatsApp transport and contract for whats-rs. WhatsApp-specific behavior stays in `bridge/`; any future reuse of `desktop/` UI code or assets would have to be adapted to the existing Rust engine/store and Baileys bridge, not replace it with desktop's own `whatsapp-rust`/wacore protocol stack or run a second WhatsApp session stack.
- `desktop/` is reference staging only: not a workspace member, not a feature flag, not a second supported client, and not included in existing `README.md` build, test, packaging, smoke, or release commands.
- No integration work is completed here: no bridge or protocol changes, no engine/UI wiring, no packaging or CI changes, no desktop build or test verification as part of this documentation change. Treat any buildability of `desktop/` as unverified until checked separately.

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
3. Replace only the imported paths from the pinned commit (for example with `git -C $src archive <sha> src assets tests examples Cargo.toml Cargo.lock build.rs rust-toolchain.toml LICENSE THIRD-PARTY-NOTICES.md` extracted into `desktop/`), removing files upstream deleted. Keep `desktop/.gitignore`, the root `Cargo.toml` `exclude = ["desktop"]`, the local `desktop/assets/sounds/README.md`, `generate.py`, and the original whats-rs WAVs, and the historical Pidgin section in `desktop/THIRD-PARTY-NOTICES.md`; never restore the upstream Pidgin WAVs over the replacement. Expanding the import to include `packaging/`, `contrib/`, `scripts/`, docs, or CI is a separate intentional change that requires updating this file.
4. If local modifications to imported files are needed, record them here instead of overwriting silently; otherwise keep files byte-identical to upstream. Verify changed/upstream files with `git hash-object`.
5. Update the commit SHA, date, subject, import counts, omission list, and notice status in this file. Update the short README development note if the staged status changes. Check that root `THIRD_PARTY_NOTICES.md` is updated before anything from `desktop/` is built into a distributed artifact.
6. Do not commit or publish as part of a refresh unless explicitly requested. The existing release workflow and stable `v*` tag publication rules are unchanged, and no desktop source is included in current packaging.
