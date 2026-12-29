//! Draws any PDF page the way a viewer does.
//!
//! Where `pdfc-render` is strict and refuses what it does not support, this
//! crate forgives: it repairs damaged files, skips what it cannot read and
//! draws the rest. Pages are interpreted into a display list and painted in
//! horizontal bands by several threads.
mod blend;
mod color;
mod crypt;
mod doc;
mod edges;
mod feed;
mod filter;
mod font;
mod func;
mod glyphs;
mod image;
mod inflate;
mod interp;
mod layers;
mod lex;
mod list;
mod obj;
mod paint;
mod path;
mod psfunc;
mod raster;
mod render;
mod shade;
mod stamp;
mod store;
mod sync;
mod tape;
mod tile;

pub use doc::{Document, Error, Page};
pub use font::allow_system_fonts;
pub use render::{Bitmap, RenderOptions};
