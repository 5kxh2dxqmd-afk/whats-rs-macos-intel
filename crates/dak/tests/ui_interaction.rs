//! Windowless interaction regression harness for Dak's real iced UI.
//!
//! This test target compiles the production `engine`, `protocol`, `store`,
//! `platform` and `ui` modules so the real `view` and `App::update` can be
//! driven by synthetic iced events without a window, a real profile, a real
//! bridge, or desktop input.
//!
//! `tests/ui_interaction/ui/mod.rs` is a generated copy of
//! `crates/dak/src/ui/mod.rs`; `packaging/ui-regression.ps1` refreshes it before
//! running so this harness always lays out the current production UI. The
//! production source tree is never modified.
//!
//! Run the interaction tests with:
//!     powershell -NoProfile -ExecutionPolicy Bypass -File packaging/ui-regression.ps1
//! or, after regenerating the shim:
//!     cargo test --locked --offline --test ui_interaction ui::view::harness::tests::

#![allow(dead_code, unused_imports, unused_variables)]

#[path = "../src/bundle.rs"]
mod bundle;
#[path = "../src/engine.rs"]
mod engine;
#[path = "../src/platform.rs"]
mod platform;
#[path = "../src/protocol.rs"]
mod protocol;
#[path = "../src/store.rs"]
mod store;
#[path = "ui_interaction/ui/mod.rs"]
mod ui;
