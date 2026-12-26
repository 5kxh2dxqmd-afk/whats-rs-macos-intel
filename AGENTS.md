# Working in whats-rs

Use [CONTRIBUTING.md](CONTRIBUTING.md) for setup and test commands. [Release notes](docs/releases/) record verified behavior, binary hashes and known gaps. Check the issue’s acceptance criteria and existing behavior before expanding scope.

- Keep WhatsApp-specific behavior in `bridge/`. Mirror bridge contract changes in `bridge/src/protocol.ts` and `crates/dak/src/protocol.rs`; check existing stored data and older payloads.
- `crates/dak/src/ui/mod.rs` is the production UI. `packaging/ui-regression.ps1` regenerates the test harness copy in `crates/dak/tests/ui_interaction/ui/mod.rs`. Update production first.
- Use synthetic fixtures and isolate `DAK_DATA` for development and smoke tests. Never capture or commit personal profile data, pairing codes, credentials or messages.
- Record the checks actually run and whether results came from an isolated profile or paired devices. Don’t claim WhatsApp Web parity from a synthetic fixture alone.
- Only publish releases when requested. The release workflow automatically publishes successful stable `v*` tags.
