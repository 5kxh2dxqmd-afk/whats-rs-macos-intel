// Shim for production ui/theme.rs. It lives in a separate module so the
// production file's inner doc comment and imports stay valid.
#[path = "../../../src/ui/theme.rs"]
mod prod;

pub use prod::*;
