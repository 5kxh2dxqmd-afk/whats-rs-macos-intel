# Upstream notice resolution and crate-notice packaging support

This directory now includes supporting files for the standalone
[`packaging/desktop-crate-notices.ps1`](../../packaging/desktop-crate-notices.ps1)
assembler. The script consumes these files offline; it performs no network
access and executes no package code.

This is an engineering/notice-assembly record, **not legal clearance**.

## What is stored here

- `upstream-sources.json` — pinned provenance for every upstream notice file
  and supplemental notice: repository, exact commit, source URL, original path,
  SHA-256, byte size, role, and version-check result.
- `upstream/` — byte-for-byte copies of the verified files referenced by that
  manifest (20 sources covering 37 previously-license-text-missing active
  packages, plus 2 supplemental notices).

The baseline cache-only gap list remains
[`license-text-gaps.csv`](license-text-gaps.csv) (37 active packages). The
resolution status is:

- **34 of 37** previously missing packages resolved from verified pinned
  upstream sources or pinned source-file headers.
- **3 packages remain blocked**: `crc32c 0.6.8` now has supplemental
  upstream notices to review, and `oncemutex 0.1.1` and `openh264 0.9.10`
  still lack crate-specific notice texts (see below).
- **2 supplemental notices added** from already-verified cached payloads for
  known metadata/notice gaps: full Apache-2.0 text for `fastframe-ui 0.20.0`
  (its NOTICE names gpui-kit Apache-2.0 but ships no full text) and the SQLite
  public-domain blessing for `sqlcipher-src 420.0.0+sqlcipher-4.20.0-sqlite-3.54.1-libtomcrypt-1.18.2`.

## Provenance and verification method

The upstream files were retrieved with public HTTPS GET requests to
`raw.githubusercontent.com`, normally at the commit recorded in the package's
`.cargo_vcs_info.json` (`git.sha1`). The `oncemutex` release commit was matched
from its archive contents; separately pinned supplemental sources are
identified below. No credentials, tokens, secrets, cloning, or
downloaded-code execution were used.

- For each package, the pinned commit's `Cargo.toml` was checked against the
  package name/version (37/37 matched; older workspace crates use their
  package subdirectory or workspace version).
- For the three remaining packages, the exact crates.io download and cached
  `.crate` matched the sparse registry index checksum and `desktop/Cargo.lock`.
  GitHub commit snapshots were compared byte-for-byte with the archive
  members. For modern crates, compare `Cargo.toml.orig` to upstream
  `Cargo.toml` and exclude the normalized `Cargo.toml`, `.cargo_vcs_info.json`
  and packaged `Cargo.lock`. For `oncemutex`, all archive members, including
  `Cargo.toml`, were compared directly. Reproduction inputs and counts are
  below; the offline assembler checks the recorded SHA-256 against both the
  lockfile and cached archive before using the package's notice evidence.
- License/notice files fetched were limited to text files (no HTML/binary,
  <=1 MiB), and each is stored with the exact SHA-256 recorded in
  `upstream-sources.json`. `packaging/desktop-crate-notices.ps1` re-verifies
  every stored SHA-256/byte count before copying anything.
- Two `tr 0.1.11` notices are exact leading `/* ... */` MIT headers extracted
  from pinned `tr/src/lib.rs` (Olivier Goffart) and
  `tr/src/rspolib_translator.rs` (SixtyFPS GmbH); source-file SHA-256 values
  are recorded in each file's `derivation` field. Its pinned README is also
  retained as evidence.
- `audio-core 0.2.1` has `dirty: true` in `.cargo_vcs_info.json`; the license
  files were fetched at its pinned commit, but the local dirty difference was
  not audited. This is recorded in its resolution notes.
- `AccessKit` repositories include additional root `LICENSE.chromium` (BSD-3
  style) and `AUTHORS`; both are included as additional notices for all four
  AccessKit packages.
- `nokhwa` and `gl-rs` have different pinned commits for different package
  versions; each package resolution points to its own commit.
- The `fastframe-ui` Apache text was copied byte-for-byte from cached
  `openssl-src 300.6.1+3.6.3/LICENSE-APACHE`; the SQLite blessing was extracted
  from the opening C comment of cached `sqlcipher-src`'s `sqlcipher/sqlite3.h`.
  Their exact source hashes are recorded in `upstream-sources.json`.

## Resolved sources by repository

| Pinned source (`owner/repo@commit`) | Packages resolved | Stored notice files |
| --- | --- | --- |
| `pdeljanov/Symphonia@6d533f26...` | 11 `symphonia* 0.5.5` crates | `LICENSE` (MPL-2.0) |
| `AccessKit/accesskit@f3026222...` | `accesskit`, `accesskit_consumer`, `accesskit_windows`, `accesskit_winit` | `LICENSE-APACHE`, `LICENSE-MIT`, `LICENSE.chromium`, `AUTHORS` |
| `webrtc-rs/rtc@2a732df5...` | 5 `rtc-* 0.21.1` crates | `LICENSE-APACHE`, `LICENSE-MIT` |
| `dignifiedquire/sonora@a024d6ef...` | `sonora-aec3 0.2.0` | `LICENSE` |
| `aclysma/profiling@82715511...` | `profiling 1.0.18` | `LICENSE-APACHE`, `LICENSE-MIT` |
| `rusticata/asn1-rs@a20e5f73...` | `asn1-rs-impl 0.2.0` | `LICENSE-APACHE`, `LICENSE-MIT` |
| `udoprog/audio@10489fc4...` | `audio-core 0.2.1` | `LICENSE-APACHE`, `LICENSE-MIT` (dirty flag noted) |
| `DoumanAsh/clipboard-win@ed27008a...` | `clipboard-win 5.4.3` | `LICENSE` (BSL-1.0) |
| `rustaudio/sample@97c3bb9b...` | `dasp_sample 0.11.0` | `LICENSE-APACHE`, `LICENSE-MIT` |
| `diesel-rs/diesel@f01af46c...` | `diesel_attribute_parser 0.1.0` | `LICENSE-APACHE`, `LICENSE-MIT` |
| `rerun-io/egui_crates@5e68f409...` | `egui_table 0.12.0` | `LICENSE-APACHE`, `LICENSE-MIT` |
| `brendanzab/gl-rs@ea503e8d...` | `gl_generator 0.14.0` | `LICENSE` (Apache-2.0) |
| `brendanzab/gl-rs@f150967b...` | `khronos_api 3.1.0` | `LICENSE` (Apache-2.0) |
| `l1npengtul/nokhwa@fa5a1920...` | `nokhwa-bindings-windows 0.4.6` | `LICENSE` (Apache-2.0) |
| `l1npengtul/nokhwa@2ea08831...` | `nokhwa-core 0.1.9` | `LICENSE` (Apache-2.0) |
| `rust-bakery/nom@2cec1b3e...` | `nom-language 0.1.0` | `LICENSE` (MIT) |
| `woboq/tr@0070206f...` | `tr 0.1.11` | extracted MIT headers for Olivier Goffart and SixtyFPS GmbH; `README.md` evidence |

## Explicit unresolved gaps

The three package entries remain `gap` in `upstream-sources.json` and the
assembled manifest. The notice data records what was found and where.

| Package | Locked archive SHA-256 | Matching upstream commit | Files matched |
| --- | --- | --- | ---: |
| [`crc32c 0.6.8`](https://static.crates.io/crates/crc32c/crc32c-0.6.8.crate) | `3a47af21622d091a8f0fb295b88bc886ac74efcc613efc19f5d0b21de5c89e47` | [`254a861f7cc71bfe455e86f0e1d86e3c83c33390`](https://github.com/zowens/crc32c/tree/254a861f7cc71bfe455e86f0e1d86e3c83c33390) | 16 |
| [`oncemutex 0.1.1`](https://static.crates.io/crates/oncemutex/oncemutex-0.1.1.crate) | `44d11de466f4a3006fe8a5e7ec84e93b79c70cb992ae0aa0eb631ad2df8abfe2` | [`5d3d564184e752eced5f3a753906d21b80424716`](https://github.com/reem/rust-once-mutex/tree/5d3d564184e752eced5f3a753906d21b80424716) | 5 |
| [`openh264 0.9.10`](https://static.crates.io/crates/openh264/openh264-0.9.10.crate) | `5a30840cd2b2cd6ae39af2544f66adf55357f68e0e4938a096fe0e9f8f412b59` | [`8c6f1ccd38525d00afe9321c0c5cd90576f14cba`](https://github.com/ralfbiedert/openh264-rs/tree/8c6f1ccd38525d00afe9321c0c5cd90576f14cba/openh264) | 29 |

1. **`crc32c 0.6.8`** — the exact archive and its VCS commit have no
   standalone license files. The maintainer's later
   [license-addition commit](https://github.com/zowens/crc32c/commit/66c7c4905a6cf624cb1e1cbc21e7dd3cbce6faa1)
   still declares version `0.6.8` and supplies full `LICENSE-APACHE` and
   `LICENSE-MIT` (copyright Zack Owens); both are bundled byte-for-byte.
   The locked `src/combine.rs` identifies itself as a Rust translation of
   zlib's `crc32.c` and reproduces its Mark Adler attribution. Bundle the
   matching `crc32.c` attribution and referenced `zlib.h` license from pinned
   zlib `v1.2.11` (`cacf7f1d4e3d44d871b605da3b647f07d718623f`). Both are
   the exact leading C comment plus its following LF, with full-source hashes
   in `upstream-sources.json`. The crate does not identify a zlib revision.
   Review application of the later crate notices and zlib provenance before
   clearing the block.
2. **`oncemutex 0.1.1`** — all five archive members match the release commit
   despite the absence of `.cargo_vcs_info.json`. Its
   [relicensing commit](https://github.com/reem/rust-once-mutex/commit/5b8e1f4a8d21c65f62e07bbe29a9b333a13fa821)
   changed only the manifest and README declarations to `MIT/Apache-2.0`.
   The boilerplate proposed in [upstream issue #5](https://github.com/reem/rust-once-mutex/issues/5)
   was not added to the release. Crate-specific texts/attribution still need
   upstream clarification or review.
3. **`openh264 0.9.10`** — the release tag and the archive's VCS metadata
   identify the same commit. Its README names Ralf Biedert and links the
   BSD-2-Clause license. A pinned SPDX BSD-2-Clause template is bundled as
   evidence; it has copyright placeholders, and there is no wrapper notice
   at the release commit. Cisco's core notice is separately cached as
   `openh264-sys2/upstream/LICENSE`. Wrapper attribution and the separate
   H.264 patent review remain open.

## Assembler usage

```powershell
# Temporary output by default (prints the created path):
pwsh -NoProfile -File packaging/desktop-crate-notices.ps1

# Explicit new/empty output directory:
pwsh -NoProfile -File packaging/desktop-crate-notices.ps1 -OutputDirectory <dir>

# Optional gate: still writes the manifest, then fails because gaps remain:
pwsh -NoProfile -File packaging/desktop-crate-notices.ps1 -FailOnGaps
```

The script runs `$HOME/.cargo/bin/cargo.exe metadata --locked --offline
--format-version 1 --filter-platform x86_64-pc-windows-msvc` and `cargo tree
--locked --offline --target x86_64-pc-windows-msvc --edges normal,build
--prefix none --format "{p}"` from `desktop/`. It writes:

- `CRATE-NOTICES.md` — package index and explicit gaps
- `SOURCE-AVAILABILITY.md` — MPL-2.0 source availability notice
- `manifest.json` / `manifest.csv` — structured manifest including `gaps[]`
- `licenses/crates/<name>-<version>/` — copied cached/upstream/supplemental notices
- `MPL-SOURCES/` — exact `.crate` archives and extracted sources for all 12
  active MPL-2.0 packages, with `.sha256` sidecars and `LICENSE-MPL-2.0.txt`

### Packaging integration

[`packaging/package-desktop.ps1`](../../packaging/package-desktop.ps1) now
calls `packaging/desktop-crate-notices.ps1` into `desktop-crates/` inside the
staged preview before any artifact publication:

- Default packaging passes `-FailOnGaps`: explicit gaps reject packaging before
  the ZIP is created or an existing artifact is replaced.
- `-LocalSmokeOnly` permits gaps and produces a distinctly named
  `whats-rs-desktop-preview-windows-x64-local-smoke-only.zip[.sha256]`, with
  `LOCAL-SMOKE-ONLY.txt`, the gap manifest at `desktop-crates/manifest.json`,
  notices, and MPL sources included. It is explicitly non-distributable.
- [`packaging/package-desktop-test.ps1`](../../packaging/package-desktop-test.ps1)
  validates strict rejection with an existing artifact preserved and synthetic
  `-LocalSmokeOnly` packaging success (included gap manifest, notices, MPL
  archives, bridge hello, and missing-native rejection).

The verified upstream corpus is protected from Windows Git CRLF conversion by
the scoped [`docs/desktop-licenses/.gitattributes`](.gitattributes)
(`upstream/** -text` and `upstream-sources.json -text`), so the recorded SHA-256
values continue to match after checkouts.

## Outstanding issues beyond the three packages

- Default desktop packaging now correctly blocks on the 3 explicit crate
  notice/source gaps; only the non-distributable `-LocalSmokeOnly` path can
  succeed until those gaps and legal reviews are resolved.
- OpenH264/H.264 and Symphonia AAC patent/licensing review remains unresolved.
- `sqlcipher-src`'s non-SPDX `blessing` metadata and SQLCipher/libtomcrypt
  terms still need counsel review (their texts are now assembled).
- Fonts (`epaint_default_fonts`, `fastframe-fonts`) still need review of
  copyright lines, Reserved Font Name/modification terms, and Bitstream
  Vera conditions; `enum-map`'s unexplained CC0-1.0 file and `self_cell`'s
  Apache-2.0/GPL-2.0-only election remain review items.
- `libwebp-sys2` can link vcpkg/system libwebp instead of bundled `c_src`;
  record/control release linkage. This remains a build-provenance issue.
- 39 metadata-only locked packages are not active in the current Windows
  feature graph; rerun inventory and notice assembly if features change.
