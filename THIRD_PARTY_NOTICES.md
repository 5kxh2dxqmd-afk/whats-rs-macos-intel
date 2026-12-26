# Third-party notices

whats-rs is released under the MIT License (see [`LICENSE`](LICENSE)). The
standalone Windows executable redistributes the following third-party
components:

| Component | Version | License | License text |
|---|---|---|---|
| Node.js (bundled runtime) | 26.3.1 | MIT and third-party licenses | [`licenses/Node.js-LICENSE.txt`](licenses/Node.js-LICENSE.txt) |
| FFmpeg (bundled programs and shared libraries) | 8.1.3 | LGPL-3.0-or-later | [`licenses/FFmpeg-LICENSE.txt`](licenses/FFmpeg-LICENSE.txt) |
| emojibase-data (emoji keywords) | 18.0.0 | MIT | [`licenses/emojibase-data-LICENSE.txt`](licenses/emojibase-data-LICENSE.txt) |
| Baileys | 7.3.1 | MIT | [`licenses/Baileys-LICENSE.txt`](licenses/Baileys-LICENSE.txt) |
| baileys-voip | 0.1.3 | MIT | [`licenses/baileys-voip-LICENSE.txt`](licenses/baileys-voip-LICENSE.txt) |
| node-datachannel | 0.33.7 | MPL-2.0 | [`licenses/node-datachannel-LICENSE.txt`](licenses/node-datachannel-LICENSE.txt) |

FFmpeg is unmodified and runs as separate programs. It is the `lgpl-shared`
Windows build pinned in `packaging/fetch-ffmpeg.ps1`, made by
[BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds), whose scripts and
the [FFmpeg source](https://github.com/FFmpeg/FFmpeg/tree/945159fc5b) it was
built from are public. The files are unpacked to `bundles\<id>\media` in the
profile, where they can be replaced; `FFMPEG_PATH` and `FFPLAY_PATH` select
others. The LGPL refers to the [GPL](licenses/GPL-3.0.txt), which is included too.

`bridge/dist/bridge.mjs` also contains code bundled from the npm dependencies
listed in `bridge/package-lock.json`, and Node.js itself contains the libraries
listed in `licenses/Node.js-LICENSE.txt`. Their license files are available in
the respective packages under `bridge/node_modules/`.

Rust dependencies are statically linked into the executable; their licenses are
recorded in `Cargo.lock` and can be listed with `cargo metadata` or
`cargo deny`. Fonts (Roboto) are licensed under the Apache License 2.0; see
`crates/dak/assets/fonts/OFL.txt`.

If you redistribute a modified build, keep these notices and license texts with
it.
