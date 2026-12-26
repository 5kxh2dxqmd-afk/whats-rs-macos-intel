// Shim for production ui/call.rs, like bubble.rs.
use super::theme;
use super::widgets;
use super::*;

#[path = "../../../src/ui/call.rs"]
mod prod;

pub use prod::*;
