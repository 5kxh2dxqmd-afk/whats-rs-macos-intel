// Shim for production ui/panels.rs, like bubble.rs.
use super::*;

#[path = "../../../src/ui/panels.rs"]
mod prod;

pub use prod::*;
