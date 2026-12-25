# Dak

A small, fast desktop client for WhatsApp: a native Rust app with [Baileys](https://github.com/WhiskeySockets/Baileys) behind a narrow, versioned bridge.

**Windows alpha.** Account linking, chat history and delivery still need testing with a spare account.

Extract `Dak-Windows-x64.zip` and run `install.cmd`. The unsigned installer copies Dak and its bundled runtime into `%LOCALAPPDATA%\Programs\Dak`, adds a Start menu shortcut and launches the app. Close Dak before updating. To uninstall, close Dak and remove that folder and the shortcut. Local chats and login files remain in `%LOCALAPPDATA%\Dak`; unlink the device on your phone before deleting those files.

Dak is independent. It is not made or endorsed by WhatsApp, and using unofficial clients can get an account restricted.

## How it fits together

- `bridge/` is the only code that knows Baileys. It is bundled into one file and run by Node as a child process.
- `bridge/src/protocol.ts` is the contract: one JSON object per line over stdio. The app depends on this, never on Baileys.
- `crates/dak/` stores every message in SQLite and keeps the bridge running. Events are kept until confirmed and applied once, so a crash on either side does not lose or double them.

Once the configuration reaches the default branch, Dependabot checks Baileys daily and proposes manifest and lockfile updates. Windows CI tests the bridge, live handshake and Rust app, then builds a ZIP. Review updates before merging; existing installations need a new build.

## Develop

Needs Rust 1.96 and Node 26.

    cd bridge && npm ci && npm run build && npm test && npm run test:live
    cargo test --locked
    cargo build --release --locked
    ./packaging/package.ps1

`test:live` connects to WhatsApp without an account and checks that it offers a pairing code.

## Left to do

1. Compare the UI to the approved screenshots.
2. Test sending, receiving, history, files and memory use with a spare account.
3. Review redistribution notices, sign builds and validate releases before public distribution.

MIT licensed.
