// Shim for production ui/frame.rs, like bubble.rs.
use super::{Chrome, Element, Message, theme, view, widgets};

#[path = "../../../src/ui/frame.rs"]
mod prod;

pub use prod::*;
