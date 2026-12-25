# iced_tiny_skia 0.14.1, patched for Dak

Upstream: https://github.com/iced-rs/iced (MIT, Copyright 2019 Héctor Ramón, Iced contributors)

Wired in by `[patch.crates-io]` in the root `Cargo.toml`. What differs:

- `src/fast.rs` (new): integer clipping, blitting and rectangle fills, disjoint
  damage regions, and list diffs that survive insertions. Everything else calls it.
- No full-window clip mask per layer; blank glyphs and scaled pictures are cached.
- Pictures stay cached for 300 frames instead of being dropped after one unused.
- Shadows are drawn only inside the repainted area and count as damage. Upstream
  draws them again in full on every partial repaint, which darkens them.
- The unused `geometry` feature is removed.

When upgrading iced, copy the new upstream crate here and reapply these, or drop
the patch if `cargo test -p dak --lib bench -- --ignored --nocapture` is as fast without it.
