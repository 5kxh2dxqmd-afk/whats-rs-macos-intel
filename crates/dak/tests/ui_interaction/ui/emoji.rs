// Shim for production ui/emoji.rs, like bubble.rs.
use super::{Element, Message, theme, widgets};

#[path = "../../../src/ui/emoji.rs"]
mod prod;

pub use prod::*;
