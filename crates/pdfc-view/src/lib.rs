//! Draws any PDF page the way a viewer does.
//!
//! Where `pdfc-render` is strict and refuses what it does not support, this
//! crate forgives: it repairs damaged files, skips what it cannot read and
//! draws the rest. Pages are interpreted into a display list and painted in
//! horizontal bands by several threads.
#![allow(
    // Numbers are compared with the very values they were given.
    clippy::float_cmp,
    clippy::float_cmp_const,
    // Kernels that are only fast in one piece.
    clippy::inline_always,
    // `NaN` must take the way of what is out of range.
    clippy::neg_cmp_op_on_partial_ord,
    clippy::manual_clamp,
    // Constants stand next to the code that explains them.
    clippy::items_after_statements,
    // As short as the other way, and clearer where both arms do work.
    clippy::single_match_else,
    clippy::match_same_arms,
    clippy::chunks_exact_to_as_chunks,
    // The outer one: not looked at yet. The inner one: there is none.
    clippy::option_option,
    // Moved around a lot, and large.
    clippy::vec_box
)]
mod ahead;
mod alike;
mod blend;
mod color;
mod crypt;
mod doc;
mod edges;
mod feed;
mod files;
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
mod quick;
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
