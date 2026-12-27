//! Font parsing, glyph outlines, text layout and subsetting for PDF, in
//! safe Rust with no dependencies beyond `pdfc-flate`.
//!
//! # What it reads
//!
//! - Containers: TrueType/OpenType (`sfnt`, `OTTO`), collections (`ttcf`),
//!   WOFF 1.0 (zlib through `pdfc-flate`) and WOFF 2.0, including the
//!   `glyf`/`loca` and `hmtx` transforms and collections, decoded with the
//!   crate's own [`brotli`] decoder.
//! - Tables: `head`, `hhea`, `hmtx`, `vhea`/`vmtx`, `maxp`, `cmap`
//!   (formats 0, 4, 6, 10, 12, 13 and 14), `name`, `OS/2`, `post` (glyph
//!   names), `kern`, `loca`/`glyf` (simple and composite glyphs), `CFF `
//!   (Type 2 charstrings, local and global subroutines, `seac`, CID-keyed
//!   fonts), `CFF2` at the default instance, `GDEF`, `GSUB`, `GPOS` and
//!   `fvar` (axes only).
//!
//! # API overview
//!
//! - [`Font::parse`] / [`Font::parse_index`] read a font under [`Limits`];
//!   [`Font::glyph_for_char`], [`Font::advance_width`],
//!   [`Font::glyph_bbox`], [`Font::glyph_name`] and friends answer
//!   per-glyph questions.
//! - [`Font::outline`] streams a glyph into any [`OutlineSink`]
//!   (`move_to`, `line_to`, `quad_to`, `curve_to`, `close`, font units, y
//!   up). TrueType gives lines and quadratic curves with composites
//!   flattened; CFF gives lines and cubic curves. [`OutlineBuilder`]
//!   records [`Segment`]s.
//! - [`Font::layout`] maps text to a [`GlyphRun`] of glyph ids, advances,
//!   offsets and UTF-8 byte clusters, applying GSUB and GPOS (or `kern`)
//!   with [`Feature`] switches.
//! - [`Font::pdf_metrics`] gives the values of a PDF font descriptor
//!   ([`PdfMetrics`], [`pdf_flags`]) and [`Font::pdf_width`] widths, in
//!   PDF glyph space.
//! - [`Font::subset`] writes a [`Subset`]: a TrueType font for
//!   `FontFile2`, or a bare CFF table (`FontFile3`, `Type1C` or
//!   `CIDFontType0C`) or OpenType font, with the old-to-new glyph mapping
//!   and `ToUnicode` entries; see [`SubsetOptions`].
//!
//! ```no_run
//! use pdfc_font::{Font, Limits, OutlineBuilder, SubsetOptions};
//!
//! let data = std::fs::read("font.ttf")?;
//! let font = Font::parse(&data, Limits::default())?;
//! let run = font.layout("Hello", &[])?;
//! let mut path = OutlineBuilder::default();
//! font.outline(run.glyphs[0].glyph, &mut path)?;
//! let glyphs: Vec<_> = run.glyphs.iter().map(|g| g.glyph).collect();
//! let subset = font.subset(&glyphs, &SubsetOptions::default())?;
//! let descriptor = font.pdf_metrics();
//! # let _ = (subset, descriptor);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Layout scope
//!
//! [`Font::layout_complex`] adds Arabic joining, Hebrew positioning and
//! selected Indic syllables. [`Font::layout_run_checked`] selects language
//! and direction explicitly.
//!
//! [`Font::layout_arabic`] separately supports a single unmarked word
//! limited to beh, teh, alef and dal with strict joining substitutions.
//!
//! [`Font::layout`] targets scripts that need no complex shaper: Latin, Greek,
//! Cyrillic and CJK. It normalizes (canonical composition/decomposition
//! when the font lacks a glyph), applies the default features (`ccmp`,
//! `locl`, `rlig`, `liga`, `clig`, `calt`, `kern`, `mark`, `mkmk`, ...)
//! and the caller's features, and supports every GSUB lookup type
//! (single, multiple, alternate, ligature, contextual, chained contextual,
//! extension, reverse chained) and the GPOS types single, pair, cursive,
//! mark-to-base, mark-to-ligature, mark-to-mark, contextual, chained
//! contextual and extension. Limitations include nested ligature component
//! tracking, `frac`/`rand` special handling, emoji ZWJ sequences,
//! feature variations, the CGJ special case, and vertical layout.
//!
//! # Subsetting notes
//!
//! TrueType subsets keep hinting and rebuild `cmap` (formats 4 and 12),
//! `hmtx`, `loca` (long), `post` (version 3) and `maxp`. CFF subsets copy
//! charstrings, empty unused subroutines and keep the String INDEX whole;
//! name-keyed output keeps glyph names with the Standard Encoding, CID
//! output uses CID = new glyph id and `Adobe-Identity-0` when converting.
//! `seac` accents are kept in the subset, which is only meaningful in
//! name-keyed output. [`Font::subset_static`] freezes default CFF2 outlines and
//! [`Font::subset_cff2`] retains variation data and remaps variable metrics.
//!
//! # Untrusted input
//!
//! Every read is bounds-checked and every count, size, nesting depth and
//! loop is bounded by [`Limits`]: input and decompressed sizes, table
//! counts, composite depth and component count, charstring operations
//! and subroutine depth, layout characters and steps, lookup nesting and
//! the work spent decoding lookup lists. Malformed data returns a
//! [`FontError`]; it never panics, recurses without a bound or allocates
//! without a bound. The crate forbids `unsafe`.
//!
//! # Specifications
//!
//! Written from the published specifications: OpenType 1.9 (ISO/IEC
//! 14496-22), Adobe Technical Note 5176 (The Compact Font Format
//! Specification), Adobe Technical Note 5177 (The Type 2 Charstring
//! Format), W3C WOFF File Format 1.0, W3C WOFF File Format 2.0, IETF RFC
//! 7932 (Brotli Compressed Data Format), the Unicode Character Database
//! 15.1, and ISO 32000-2 (font descriptors).
//!
//! # Data notices
//!
//! The Brotli static dictionary and transform tables are generated from
//! RFC 7932: Copyright (c) 2016 IETF Trust and the persons identified as
//! the document authors; code components are available under the
//! Simplified BSD License. Unicode tables are generated from the Unicode
//! Character Database: Copyright (c) 1991-2023 Unicode, Inc., under the
//! Unicode License v3.

pub mod brotli;
mod cff;
mod container;
mod error;
mod font;
mod limits;
mod outline;
mod pdf;
mod reader;
mod shape;
mod subset;
mod tables;
mod tag;

pub use container::Container;
pub use error::FontError;
pub use font::{CffProgram, Font, GlyphId, OutlineFormat};
pub use limits::Limits;
pub use outline::{OutlineBuilder, OutlineSink, Rect, Segment};
pub use pdf::{PdfMetrics, pdf_flags};
pub use shape::{ComplexScript, Feature, GlyphRun, PositionedGlyph, RunDirection};
pub use subset::{Subset, SubsetFormat, SubsetOptions};
pub use tables::basic::{Head, MetricsHeader, Os2, PostHeader, VariationAxis};
pub use tables::name::name_id;
pub use tag::Tag;
