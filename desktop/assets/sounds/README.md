# Notification sounds

`receive.wav` (one-to-one chats) is a soft, single pop. `alert.wav` (groups)
is a brighter double pop. Both are original whats-rs sound effects made from
filtered noise, with no music or third-party samples. They are mono, 16-bit
PCM WAVs at 24 kHz, released under the project's root [MIT License](../../../LICENSE).

From the repository root, regenerate them with Python 3 (standard library only):

```sh
python desktop/assets/sounds/generate.py
python desktop/assets/sounds/generate.py --check
```

The check verifies format, duration, signal level, silent endpoints, and
byte-for-byte agreement with the deterministic generator.

For the Pidgin sounds shipped in older upstream ZapFast versions (replaced
here by the original whats-rs effects above), see the
[historical notice](../../THIRD-PARTY-NOTICES.md#pidgin-notification-sounds-historical).
