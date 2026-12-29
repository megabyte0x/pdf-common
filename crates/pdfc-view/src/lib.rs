//! Draws any PDF page the way a viewer does.
//!
//! Where `pdfc-render` is strict and refuses what it does not support, this
//! crate forgives: it repairs damaged files, skips what it cannot read and
//! draws the rest. Pages are interpreted into a display list and painted in
//! horizontal bands by several threads.
#[allow(dead_code)]
mod blend;
#[allow(dead_code)]
mod color;
mod crypt;
mod doc;
#[allow(dead_code)]
mod edges;
mod filter;
// The renderer that calls it is not here yet.
#[allow(dead_code)]
mod font;
#[allow(dead_code)]
mod func;
mod inflate;
mod lex;
#[allow(dead_code)]
mod list;
mod obj;
#[allow(dead_code)]
mod paint;
mod path;
#[allow(dead_code)]
mod psfunc;
#[allow(dead_code)]
mod raster;
mod store;
mod sync;

pub use doc::{Document, Error, Page};
pub use font::allow_system_fonts;
