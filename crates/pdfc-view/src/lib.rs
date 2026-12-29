//! Draws any PDF page the way a viewer does.
//!
//! Where `pdfc-render` is strict and refuses what it does not support, this
//! crate forgives: it repairs damaged files, skips what it cannot read and
//! draws the rest. Pages are interpreted into a display list and painted in
//! horizontal bands by several threads.
mod crypt;
mod doc;
mod filter;
// The renderer that calls it is not here yet.
#[allow(dead_code)]
mod font;
mod inflate;
mod lex;
mod obj;
mod path;
mod store;
mod sync;

pub use doc::{Document, Error, Page};
pub use font::allow_system_fonts;
