//! PNG and APNG decoder and encoder, written from scratch.
//!
//! # Scope
//!
//! Replaces the `png` crate. Implemented from the W3C *Portable Network
//! Graphics (PNG) Specification (Third Edition)*, which is also
//! ISO/IEC 15948, including its animated PNG (APNG) chunks; zlib and
//! CRC-32 come from `pdfc-flate`.
//!
//! Decoding ([`decode`], [`decode_with`], [`decode_animation`],
//! [`read_info`]):
//!
//! * every colour type (grey, RGB, indexed, grey with alpha, RGBA) at
//!   every bit depth it allows (1, 2, 4, 8, 16), `PLTE`, `tRNS`, Adam7
//!   interlacing, all five scanline filters, image data split over any
//!   number of `IDAT` chunks;
//! * CRC-32 checking of every chunk (on by default, see
//!   [`DecodeOptions::check_crc`]) and optional Adler-32 checking;
//! * metadata: `gAMA`, `cHRM`, `sRGB`, `iCCP` (decompressed), `pHYs`,
//!   `tEXt`, `zTXt`, `iTXt` in [`Metadata`]; other ancillary chunks are
//!   skipped, unknown critical chunks rejected;
//! * APNG: `acTL`, `fcTL` and `fdAT`, with sequence-number checks; frames
//!   come back as stored, and [`Animation::visit_rgba8_frames`] composites
//!   them onto a full RGBA8 canvas with `Source`/`Over` blending and
//!   `None`/`Background`/`Previous` disposals;
//! * output in the file's own layout or expanded to 8-bit RGBA, RGB or
//!   grey ([`OutputFormat`]).
//!
//! Encoding ([`encode`], [`encode_to_writer`], [`encode_animation`]): every
//! colour type and bit depth for stills, fixed filters or the adaptive
//! minimum-sum-of-absolute-differences heuristic, zlib levels 0 to 9,
//! palette and `tRNS`, optional automatic palette reduction, the metadata
//! chunks above, optional Adam7 interlacing, and RGBA8 APNG animations with
//! independent zlib streams and optional hidden default image.
//!
//! All still compression levels stream filtered scanlines through bounded
//! working buffers instead of materializing a full filtered raster in memory,
//! and [`encode_to_writer`] emits 64 KiB `IDAT` chunks directly to a
//! [`std::io::Write`] sink without buffering the whole output file.
//!
//! Level 1 is a dedicated fast path rather than `pdfc-flate`'s level 1:
//! filtered rows go straight to a streaming deflate coder (RFC 1950 and
//! RFC 1951) that emits literals and distance-1 runs only (the matches
//! that filtered image rows mostly offer), one dynamic Huffman block per
//! 256 KiB, with over-long codes capped and the code space then
//! rebalanced, and a stored block when that is smaller. The
//! adaptive filter at this level, and the literal histograms of long
//! stretches, are estimated from a sample (one 128-byte block in eight,
//! one 64-byte block in four). Levels 2 to 9 use a streaming image-tuned
//! DEFLATE coder with a 32 KiB sliding window and the full adaptive filter,
//! bypassing hash chains over uniform runs and omitting unprofitable short
//! far matches on low-entropy residuals.
//!
//! PDF embedding ([`to_pdf_image`], [`raw_image_data`], [`split_alpha`]):
//! the stored `IDAT` stream with its predictor parameters
//! (`/Predictor 15`), so a PDF writer can embed a PNG without
//! recompressing; alpha split into a soft mask where needed.
//!
//! Not implemented: non-RGBA8 APNG encoding, gamma or colour
//! management, `sBIT`/`bKGD`/`tIME`/`eXIf`/`cICP` and other chunks (they
//! are skipped), streaming decoding (decoded images are built in memory).
//!
//! # Examples
//!
//! ```
//! use pdfc_png::{ColorType, DecodeOptions, EncodeOptions, OutputFormat};
//!
//! let rgb = [255u8, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
//! let file = pdfc_png::encode(&rgb, 2, 2, &EncodeOptions::new(ColorType::Rgb))?;
//!
//! let options = DecodeOptions { output: OutputFormat::Rgba8, ..DecodeOptions::default() };
//! let image = pdfc_png::decode_with(&file, &options)?;
//! assert_eq!((image.width_px(), image.height_px()), (2, 2));
//! assert_eq!(&image.pixels[..4], &[255, 0, 0, 255]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Security
//!
//! * Malformed input never panics: every defect is a [`DecodeError`].
//! * The only `unsafe` code is calls into NEON or AVX2 builds of scanline
//!   filtering and reconstruction kernels, each made right after a target or
//!   runtime CPU feature check, with a portable build used otherwise.
//! * [`Limits`] bounds the image size, the decompressed image data, the
//!   output, decoded metadata and the number of frames. Each is checked
//!   from the declared sizes before memory is allocated, and zlib output
//!   is capped at exactly the size the header implies, so a decompression
//!   bomb stops at that size.
//! * Chunk lengths are checked against the file before use; the chunk
//!   loop consumes at least 12 bytes per step, and nothing recurses.

mod adam7;
mod apng;
mod chunk;
mod convert;
mod decode;
mod deflate;
mod encode;
mod error;
mod fast;
mod filter;
mod inflate;
mod metadata;
mod pdf;
mod types;
mod wave;

pub use apng::{Animation, AnimationControl, BlendOp, DisposeOp, Frame, FrameControl, Rgba8Frame};
pub use convert::OutputFormat;
pub use decode::{
    DecodeOptions, Image, ImageInfo, Limits, decode, decode_animation, decode_with, read_info,
};
pub use encode::{EncodeOptions, FilterStrategy, encode, encode_animation, encode_to_writer};
pub use error::{DecodeError, EncodeError, WriteError};
pub use filter::FilterType;
pub use metadata::{
    Chromaticities, IccProfile, Metadata, PhysicalDimensions, PhysicalUnit, RenderingIntent,
    TextEncoding, TextEntry,
};
pub use pdf::{
    PdfColorSpace, PdfImage, PdfStream, PredictorParams, RawImageData, raw_image_data, split_alpha,
    to_pdf_image,
};
pub use types::{BitDepth, ColorType, DIMENSION_MAX_PX, Header, Transparency};
