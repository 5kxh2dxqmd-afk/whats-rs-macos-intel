# Third-party notices

whats-rs is released under the MIT License (see [`LICENSE`](LICENSE)). The
standalone Windows executable redistributes the following third-party
components:

| Component | Version | License | License text |
|---|---|---|---|
| Node.js (bundled runtime) | 26.3.1 | MIT and third-party licenses | [`licenses/Node.js-LICENSE.txt`](licenses/Node.js-LICENSE.txt) |
| Baileys | 7.3.0 | MIT | [`licenses/Baileys-LICENSE.txt`](licenses/Baileys-LICENSE.txt) |
| baileys-voip | 0.1.3 | MIT | [`licenses/baileys-voip-LICENSE.txt`](licenses/baileys-voip-LICENSE.txt) |
| node-datachannel | 0.33.7 | MPL-2.0 | [`licenses/node-datachannel-LICENSE.txt`](licenses/node-datachannel-LICENSE.txt) |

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
