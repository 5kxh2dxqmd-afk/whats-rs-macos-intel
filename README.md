# Dak

A small, fast desktop client for WhatsApp: a native Rust app with [Baileys](https://github.com/WhiskeySockets/Baileys) behind a narrow, versioned bridge.

**Status: in development, not usable yet.** The bridge, storage and supervisor work and are tested. The interface is in progress on the `ui` branch.

Dak is independent. It is not made or endorsed by WhatsApp, and using unofficial clients can get an account restricted.

## How it fits together

- `bridge/` is the only code that knows Baileys. It is bundled into one file and run by Node as a child process.
- `bridge/src/protocol.ts` is the contract: one JSON object per line over stdio. The app depends on this, never on Baileys.
- `crates/dak/` stores every message in SQLite and keeps the bridge running. Events are kept until confirmed and applied once, so a crash on either side does not lose or double them.

A Baileys update changes `bridge/package.json` and nothing else, as long as the contract and live tests pass.

## Develop

Needs Rust 1.96 and Node 26.

    cd bridge && npm ci && npm run build && npm test && npm run test:live
    cargo test

`test:live` connects to WhatsApp without an account and checks that it offers a pairing code.

## Left to do

1. Interface: write `crates/dak/src/ui/view.rs` on the `ui` branch, then compile, run and compare with the design.
2. Link a real spare account and test sending, receiving, history and files.
3. Measure the app's memory. The bridge alone used 79 MB waiting for a pairing code on Windows.
4. Windows installer containing the app, Node and the bridge.
5. CI, releases, and a scheduled job that tests each new Baileys version and opens a pull request.

MIT licensed.
