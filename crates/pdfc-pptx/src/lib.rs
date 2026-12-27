//! `PowerPoint` presentation (`.pptx`) writer, written from scratch.
//!
//! # Scope
//!
//! Replaces `pptxgenjs` for generating decks. Implemented from ECMA-376
//! (Office Open XML), 5th edition: Part 1 (`PresentationML`, `DrawingML`,
//! `DrawingML` Charts, `SpreadsheetML` for embedded chart data) and Part 2
//! (Open Packaging Conventions), plus the published `PowerPoint` 2010
//! section-list and Office 2016 SVG-picture extensions.
//!
//! * [`Presentation`]: slide size ([`SlideSize`]: 16:9, 16:10, 4:3,
//!   widescreen or custom), [`Metadata`] (title, author, subject, company,
//!   keywords, revision, timestamps), theme fonts and colours ([`Theme`]),
//!   sections, and [`Limits`].
//! * Masters: one built-in master with title, body and other text styles
//!   and a blank layout, plus any number of custom [`SlideMaster`]s, each
//!   written as a layout with its own background, fixed objects,
//!   [`Placeholder`]s and slide-number position.
//! * [`Slide`]: background colour or picture, speaker notes, slide number,
//!   hidden flag, and objects:
//!   * text boxes and [`Shape`]s: all 187 preset geometries
//!     ([`ShapeType`]), fill with transparency, outline colour, width and
//!     dash, arrowheads, shadow, rotation and flips, rounded corners,
//!     click links;
//!   * text ([`TextBody`], [`Paragraph`], [`Run`]): font face and size,
//!     bold, italic, underline styles, strike, colour, highlight,
//!     superscript/subscript, character spacing, hyperlinks (web or slide),
//!     alignment, line spacing, space before/after, bullets and numbering
//!     with levels, insets, autofit, vertical text, columns, slide-number
//!     fields;
//!   * pictures ([`Image`]): PNG, JPEG, GIF and SVG (with PNG fallback),
//!     stretch / contain / cover / crop sizing, ellipse or rounded
//!     clipping, transparency, rotation; identical images are stored once;
//!   * [`Table`]s: per-cell text formatting, borders, fills, insets,
//!     anchoring, column and row spans, column widths and row heights, and
//!     automatic paging of long tables onto continuation slides with
//!     repeated header rows;
//!   * [`Chart`]s: column, bar, line, area, pie, doughnut and scatter, with
//!     stacking, titles, legends, data labels, axis titles and bounds,
//!     colours, and the data embedded as a workbook so it stays editable.
//!
//! Not implemented: slide transitions and animations, media (audio,
//! video), gradient and pattern fills, group shapes, custom geometry,
//! 3-D effects, comments, reading or editing existing files, and
//! rasterising SVG (the caller supplies the fallback PNG).
//!
//! # Validity
//!
//! Every part is generated in schema order with escaped text (characters
//! XML 1.0 forbids are dropped), unique shape ids per part, slide ids from
//! 256, master and layout ids from 2^31, relationship ids per part, and
//! content-type overrides for every part. Lengths are EMU integers
//! (see [`units`]).
//!
//! # Security
//!
//! No `unsafe` code. The only input parsed is image headers (PNG IHDR,
//! JPEG frame headers, GIF screen descriptors, the SVG root element); the
//! parsers bounds-check every read and return [`PptxError::InvalidImage`]
//! on malformed data. Sizes of slides, images, tables and charts are
//! checked against [`Limits`] when added, and numeric input (NaN,
//! infinities, out-of-range values) is clamped rather than trusted.
//!
//! # Examples
//!
//! ```
//! use pdfc_pptx::*;
//!
//! let mut pres = Presentation::with_size(SlideSize::WIDESCREEN);
//! pres.metadata.title = Some("Results".into());
//!
//! let mut slide = Slide::new();
//! slide
//!     .add_text(
//!         Rect::inches(0.5, 0.4, 12.0, 1.0),
//!         TextBody::plain("Quarterly results").font_size(36.0).bold(),
//!     )
//!     .add_shape(
//!         Shape::new(ShapeType::RoundRect, Rect::inches(0.5, 1.8, 4.0, 2.0))
//!             .fill(Fill::solid(Color::from_u32(0x4472C4)))
//!             .text("Revenue up 12%"),
//!     )
//!     .add_table(Table::new(
//!         Rect::inches(5.0, 1.8, 7.0, 2.0),
//!         vec![
//!             vec![Cell::new("Region").bold(), Cell::new("Sales").bold()],
//!             vec![Cell::new("North"), Cell::new("1,200")],
//!         ],
//!     ))
//!     .set_notes("Mention the new office.");
//! pres.add_slide(slide)?;
//!
//! let pptx: Vec<u8> = pres.write()?;
//! assert!(pptx.starts_with(b"PK"));
//! # Ok::<(), PptxError>(())
//! ```

mod chart;
mod color;
mod error;
mod image;
mod master;
mod package;
mod presentation;
mod rels;
mod shape;
mod slide;
mod table;
mod text;
mod theme;
pub mod units;
mod xml;

pub use chart::{Chart, ChartKind, Grouping, LegendPosition, Series};
pub use color::{Color, Fill, SchemeColor};
pub use error::PptxError;
pub use image::{Image, ImageData, ImageFormat, ImageShape, Sizing};
pub use master::{Placeholder, PlaceholderKind, SlideMaster};
pub use pdfc_zip::Compression;
pub use presentation::{Limits, Metadata, Presentation, SlideSize, Timestamp, WriteOptions};
pub use shape::{ArrowHead, Dash, LineStyle, Shadow, Shape, ShapeType, Transform};
pub use slide::{Background, LayoutId, Object, Slide, SlideNumber, TableObject};
pub use table::{AutoPage, Border, Cell, Table};
pub use text::{
    Align, Anchor, Autofit, Baseline, BodyProps, Bullet, Hyperlink, HyperlinkTarget, NumberScheme,
    Paragraph, ParagraphProps, ParagraphStyled, Run, RunKind, RunStyle, Spacing, Strike, Styled,
    TextBody, TextDirection, Underline,
};
pub use theme::Theme;
pub use units::{Length, Rect};
