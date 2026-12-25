# Baileys compatibility

Dak pins Baileys and keeps its types inside `bridge/`. Check the [release notes](https://baileys.wiki/release-notes/v7-3-0) and [production guide](https://baileys.wiki/production) before merging an upgrade. The TypeScript check, bridge contract tests, Rust tests and live QR handshake are release gates. The handshake checks connectivity only; linked-device history, media, receipts and reactions also need a test account.

- [Session management](https://baileys.wiki/authentication/session-management): keep one socket per local profile; persist `creds.update` via the SQLite auth store and close the store after the socket.
- [Connection lifecycle](https://baileys.wiki/concepts/connection): reconnect immediately after the normal pairing restart, back off for temporary disconnects, and stop when the session is replaced or rejected. A temporary service failure must not erase the auth store.
- [Socket config](https://baileys.wiki/concepts/socket-config): keep original message bodies for `getMessage`, including retries after a restart, and invalidate cached group metadata after group or membership changes.
- [History sync](https://baileys.wiki/advanced/history-sync) and [message add-ons](https://baileys.wiki/messaging/message-addons): ingest offline history without live notifications. Reactions can arrive on their own or already attached to a message. Replace or remove one sender’s reaction without counting it as a new message.
- [Chat themes](https://baileys.wiki/messaging/chat-themes): Dak’s wallpaper is a local appearance setting. WhatsApp’s shared chat theme changes the conversation for other participants and is a separate feature.
