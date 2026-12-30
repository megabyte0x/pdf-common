//! A PDF toolkit with no third-party dependencies, split into groups.
//!
//! Nothing is on by default. Turn on the groups you need:
//!
//! ```toml
//! pdfc = { version = "0.1", features = ["pdf", "images"] }
//! ```
//!
//! | Feature | Modules | What it does |
//! | --- | --- | --- |
//! | `pdf` | `core`, `crypto`, `ops` | Open, repair, decrypt, merge, split, edit and save PDFs |
//! | `read` | `core`, `content`, `text`, `render`, `raster` | Extract text and outlines, and turn pages into images |
//! | `create` | `build` | Build new PDFs with text, drawings, images and fonts, tagged for PDF/UA if wanted |
//! | `accessibility` | `core`, `ua` | Check PDFs against PDF/UA, the standard for accessible PDF, and read their tags |
//! | `signatures` | `core`, `sign` | Verify the digital signatures and timestamps of a PDF, and sign through a signer of your own |
//! | `check` | `core`, `check` | Check a PDF against the object model of PDF 2.0: required keys, types, allowed values, versions |
//! | `compress` | `compress` | Shrink PDFs and convert them to PDF/A |
//! | `images` | `jpeg`, `png`, `webp`, `jpx`, `jbig2`, `ccitt`, `color` | JPEG, PNG, WebP, JPEG 2000, JBIG2 and fax images, and color profiles |
//! | `fonts` | `font`, `shape`, `encoding` | Fonts, text shaping and character encodings |
//! | `ocr` | `ocr` | Read printed text from images |
//! | `office` | `office`, `pptx` | Convert DOCX, XLSX and PPTX to PDF, and write `PowerPoint` files |
//! | `archives` | `flate`, `brotli`, `zip` | DEFLATE, zlib, Brotli and ZIP |
//! | `brotli` | (adds to `pdf` and `read`) | PDF streams compressed with Brotli, an extension to PDF 2.0 |
//! | `web` | `http`, `sanitize` | Small HTTP server and HTML, SVG and `MathML` sanitizer |
//!
//! Each module is one `pdfc-*` crate, which you can also install by itself.

#[cfg(feature = "archives")]
pub use pdfc_brotli as brotli;
#[cfg(feature = "create")]
pub use pdfc_build as build;
#[cfg(feature = "images")]
pub use pdfc_ccitt as ccitt;
#[cfg(feature = "check")]
pub use pdfc_check as check;
#[cfg(feature = "images")]
pub use pdfc_color as color;
#[cfg(feature = "compress")]
pub use pdfc_compress as compress;
#[cfg(feature = "read")]
pub use pdfc_content as content;
#[cfg(any(
    feature = "pdf",
    feature = "read",
    feature = "accessibility",
    feature = "signatures",
    feature = "check"
))]
pub use pdfc_core as core;
#[cfg(feature = "pdf")]
pub use pdfc_crypto as crypto;
#[cfg(feature = "fonts")]
pub use pdfc_encoding as encoding;
#[cfg(feature = "archives")]
pub use pdfc_flate as flate;
#[cfg(feature = "fonts")]
pub use pdfc_font as font;
#[cfg(feature = "web")]
pub use pdfc_http as http;
#[cfg(feature = "images")]
pub use pdfc_jbig2 as jbig2;
#[cfg(feature = "images")]
pub use pdfc_jpeg as jpeg;
#[cfg(feature = "images")]
pub use pdfc_jpx as jpx;
#[cfg(feature = "ocr")]
pub use pdfc_ocr as ocr;
#[cfg(feature = "office")]
pub use pdfc_office as office;
#[cfg(feature = "pdf")]
pub use pdfc_ops as ops;
#[cfg(feature = "images")]
pub use pdfc_png as png;
#[cfg(feature = "office")]
pub use pdfc_pptx as pptx;
#[cfg(feature = "read")]
pub use pdfc_raster as raster;
#[cfg(feature = "read")]
pub use pdfc_render as render;
#[cfg(feature = "web")]
pub use pdfc_sanitize as sanitize;
#[cfg(feature = "fonts")]
pub use pdfc_shape as shape;
#[cfg(feature = "signatures")]
pub use pdfc_sign as sign;
#[cfg(feature = "read")]
pub use pdfc_text as text;
#[cfg(feature = "accessibility")]
pub use pdfc_ua as ua;
#[cfg(feature = "images")]
pub use pdfc_webp as webp;
#[cfg(feature = "archives")]
pub use pdfc_zip as zip;
