//! JPEG encoder, decoder and header reader, written from scratch.
//!
//! # Scope
//!
//! This crate replaces three pieces of a typical PDF toolchain:
//!
//! * **A JPEG encoder** (`MozJPEG`, `jpeg-encoder`) used to turn rendered
//!   PDF pages and images into JPEG files ([`encode`]), followed by a patch of
//!   the JFIF density to the export DPI ([`set_density`]).
//! * **A JPEG decoder** (the decode side of the `MozJPEG`/libjpeg-turbo
//!   build the encoder came with) used to turn JPEG files and embedded
//!   `/DCTDecode` images into pixels ([`decode`], [`read_metadata`]).
//! * **The JPEG header parsing in `pdf-lib`'s `embedJpg`**, which only needs
//!   the frame dimensions, component count and bit depth to describe a PDF
//!   `/DCTDecode` image ([`read_info`]).
//!
//! ## Encoder
//!
//! [`encode`] produces baseline sequential DCT files (`SOF0`, ITU-T T.81) with
//! a JFIF APP0 header (ITU-T T.871): 8-bit samples, greyscale or YCbCr with
//! 4:4:4, 4:2:2 or 4:2:0 chroma subsampling, the Annex K example quantization
//! tables scaled by the familiar 0–100 quality convention, a scaled
//! Arai–Agui–Nakajima forward DCT, edge-replicated padding of partial MCUs,
//! optional restart markers and optional two-pass optimized Huffman tables
//! built per T.81 Annex K.2.
//!
//! [`encode_progressive`] reuses the exact same quantized blocks in a bounded
//! coefficient store (`EncodeLimits`) and emits progressive DCT files (`SOF2`,
//! ITU-T T.81 Annex G) with interleaved DC first/refinement scans, per-component
//! AC spectral and successive-approximation scans with EOB runs, optimized or
//! fixed progressive Huffman tables and restart intervals, producing visible
//! blocks identical to baseline.
//!
//! Not implemented in the encoder, by design: arithmetic coding, 12-bit
//! encoding, CMYK encoding, EXIF/ICC metadata, and `MozJPEG`'s trellis
//! quantization and alternative quantization tables.
//!
//! ## Decoder
//!
//! [`decode`] reads 8-bit Huffman-coded files of the baseline, extended
//! sequential and progressive processes (T.81 Annexes B, F and G):
//! interleaved and non-interleaved scans, spectral selection and successive
//! approximation, restart intervals, DNL-defined heights, 8- and 16-bit
//! quantization tables, and sampling factors 1–4 in any combination.
//! [`decode12`] decodes 12-bit Huffman-coded extended sequential (`SOF1`) and
//! progressive (`SOF2`) files into [`Image16`] (`u16` samples in `0..=4095`),
//! widening predictors, dequantization, IDCT, upsampling and colour math while
//! leaving 8-bit [`decode`] callers unchanged.
//! Components are interpreted as greyscale, YCbCr (T.871), RGB, CMYK or
//! YCCK from the component count, the JFIF and Adobe APP14 markers and the
//! component identifiers. Output is RGB, RGBA, grey or the four stored
//! CMYK channels ([`OutputFormat`]); subsampled chroma is upsampled with
//! triangle filtering for 2:1 ratios or by replication ([`Upsampling`]).
//! [`Scale`] decodes at 1/2, 1/4 or 1/8 size with reduced inverse DCTs.
//! [`read_metadata`] returns the frame description, the EXIF orientation
//! (TIFF 6.0 IFD), the ICC profile assembled from APP2 chunks (ICC.1
//! Annex B.4) and the JFIF density.
//!
//! The inverse DCT is the 8-point factorization of Loeffler, Ligtenberg and
//! Moschytz ("Practical fast 1-D DCT algorithms with 11 multiplications",
//! ICASSP 1989) in 13-bit fixed point (8-bit) or 20-bit `i64` fixed point
//! (12-bit); it meets the IEEE 1180-1990 accuracy
//! limits (tested) and skips work for blocks whose coefficients are all in
//! the low-frequency quarter or are DC only. Sequential images are decoded
//! in one streaming pass that keeps three MCU rows of samples per
//! component; progressive images keep their coefficients until the last
//! scan. Images of half a megapixel or more are split into bands of MCU
//! rows that helper threads transform and convert while the calling
//! thread decodes the entropy-coded data ([`DecodeOptions::threads`]).
//!
//! Damaged entropy-coded data is concealed by default: the rest of the
//! affected restart interval stays at the mid-grey of zero coefficients,
//! decoding resumes at the next restart marker, and
//! [`DecodedImage::warnings`] counts the events. [`DecodeOptions::strict`]
//! turns them into [`DecodeError::Corrupt`].
//!
//! Not implemented in the decoder: arithmetic coding and the lossless and
//! hierarchical processes, which return [`DecodeError::Unsupported`]
//! ([`read_metadata`] still describes them), and colour management (CMYK is
//! converted to RGB naively).
//!
//! # Security
//!
//! * No `unsafe` code except one audited pattern: on `x86_64` the decoder's
//!   hot loops are also compiled with `#[target_feature(enable = "avx2,
//!   bmi1,bmi2")]` and entered through `unsafe` calls (one dispatch macro
//!   and one in the band workers) only after `is_x86_feature_detected!`
//!   confirms the features. The code inside is
//!   the same safe Rust as the portable build, and tests check that both
//!   produce identical output. No panics on any input.
//! * [`encode`] validates dimensions (1..=65 535 per side, at most
//!   [`MAX_PIXELS`] in total) and the exact buffer length before allocating,
//!   and reserves memory fallibly, so oversized requests return
//!   [`EncodeError`] instead of aborting.
//! * [`read_info`] and [`set_density`] treat their input as untrusted: every
//!   segment length is bounds-checked, stray bytes and fill bytes are skipped,
//!   and truncated data is reported as [`ParseError::Truncated`].
//! * [`decode`] and [`read_metadata`] enforce [`Limits`] on the frame size,
//!   total memory, scan count and metadata size before allocating; every
//!   loop over the input is bounded by its length, nothing recurses, and
//!   truncated, random and mutated files are tested to return errors or
//!   concealed images, never to panic.
//!
//! # Examples
//!
//! ```
//! use pdfc_jpeg::{EncodeOptions, PixelFormat, encode, read_info, set_density};
//!
//! let pixels = vec![200u8; 16 * 8 * 3];
//! let jpeg = encode(&pixels, 16, 8, PixelFormat::Rgb8, &EncodeOptions::default())?;
//! let jpeg = set_density(&jpeg, 300)?;
//! let info = read_info(&jpeg)?;
//! assert_eq!((info.width, info.height, info.components), (16, 8, 3));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod bitwriter;
mod color;
#[cfg(target_arch = "x86_64")]
mod color_x86;
mod dct;
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod dct_neon;
#[cfg(target_arch = "x86_64")]
mod dct_x86;
mod decode;
mod density;
mod encoder;
mod entropy;
mod error;
mod huffman;
mod info;
mod markers;
mod progressive_enc;
mod quant;
mod segments;
mod tables;

pub use decode::{
    Coding, ColorSpace, DecodeOptions, DecodedImage, Density, DensityUnit, Image16, Limits,
    Metadata, OutputFormat, Scale, THREADS_MAX, Upsampling,
};
pub use error::{DecodeError, EncodeError, ParseError};
pub use info::JpegInfo;
pub use progressive_enc::EncodeLimits;

/// Largest image, in pixels, that [`encode`] accepts (2^28, e.g. 16 384 ×
/// 16 384). Larger requests fail with [`EncodeError::TooManyPixels`].
pub const MAX_PIXELS: u64 = 268_435_456;

/// Layout of the input pixel buffer: rows top to bottom, no padding between
/// rows, one byte per channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// Red, green, blue, alpha. Alpha is ignored: colour values are encoded
    /// as stored, exactly as a canvas `ImageData` would be.
    Rgba8,
    /// Red, green, blue.
    Rgb8,
    /// Single grey channel; produces a one-component JPEG.
    Gray8,
}

impl PixelFormat {
    /// Number of bytes per pixel in this format.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8 => 4,
            Self::Rgb8 => 3,
            Self::Gray8 => 1,
        }
    }
}

/// Chroma subsampling for colour images (ignored for [`PixelFormat::Gray8`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ChromaSubsampling {
    /// Full-resolution chroma (`MozJPEG` `chroma_subsample: 1`).
    #[default]
    Yuv444,
    /// Chroma halved horizontally.
    Yuv422,
    /// Chroma halved horizontally and vertically.
    Yuv420,
}

/// Encoder settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EncodeOptions {
    /// Quality 0–100 using the IJG scaling of the Annex K tables; values
    /// below 1 are treated as 1 and values above 100 as 100.
    pub quality: u8,
    /// Chroma subsampling for colour input.
    pub subsampling: ChromaSubsampling,
    /// Pixel density written to the JFIF header in dots per inch; `None`
    /// records only a 1:1 aspect ratio. `Some(0)` is rejected.
    pub density_dpi: Option<u16>,
    /// Build image-specific Huffman tables (T.81 Annex K.2) for smaller
    /// files; uses the Annex K.3 tables when `false`. The image is transformed
    /// once and its symbols are buffered at 4 bytes per symbol (typically
    /// 1–3 bytes per pixel at quality 85; at most 12 for 4:4:4 noise at
    /// quality 100) before being written with the optimized tables.
    pub optimize_huffman: bool,
    /// Insert a restart marker every this many MCUs; 0 disables them.
    pub restart_interval: u16,
}

impl Default for EncodeOptions {
    /// Quality 85, 4:4:4, no density, optimized Huffman tables, no restarts.
    fn default() -> Self {
        Self {
            quality: 85,
            subsampling: ChromaSubsampling::Yuv444,
            density_dpi: None,
            optimize_huffman: true,
            restart_interval: 0,
        }
    }
}

/// Encodes `pixels` (`width` × `height`, laid out as `format`) as a baseline
/// JFIF JPEG.
///
/// # Errors
///
/// Returns [`EncodeError::InvalidDimensions`] if a side is 0 or above 65 535,
/// [`EncodeError::TooManyPixels`] above [`MAX_PIXELS`],
/// [`EncodeError::BufferSizeMismatch`] if `pixels.len()` is not exactly
/// `width * height * format.bytes_per_pixel()`, [`EncodeError::InvalidDensity`]
/// for `density_dpi: Some(0)` and [`EncodeError::OutOfMemory`] if buffers
/// cannot be allocated.
///
/// # Examples
///
/// ```
/// use pdfc_jpeg::{EncodeOptions, PixelFormat, encode};
///
/// let grey = [128u8; 4];
/// let jpeg = encode(&grey, 2, 2, PixelFormat::Gray8, &EncodeOptions::default())?;
/// assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
/// # Ok::<(), pdfc_jpeg::EncodeError>(())
/// ```
pub fn encode(
    pixels: &[u8],
    width: u32,
    height: u32,
    format: PixelFormat,
    options: &EncodeOptions,
) -> Result<Vec<u8>, EncodeError> {
    encoder::encode(pixels, width, height, format, options)
}

/// Encodes `pixels` (`width` × `height`, laid out as `format`) as a progressive
/// JFIF JPEG (`SOF2`, ITU-T T.81 Annex G).
///
/// Quantizes blocks identically to [`encode`] into a store capped by `limits`,
/// then writes interleaved DC first and refinement scans together with
/// per-component AC spectral and successive-approximation scans using EOB runs,
/// per-scan optimized Huffman tables (when [`EncodeOptions::optimize_huffman`]
/// is set) and optional restart intervals.
///
/// # Errors
///
/// Returns [`EncodeError::InvalidDimensions`] if a side is 0 or above 65 535,
/// [`EncodeError::TooManyPixels`] above [`MAX_PIXELS`],
/// [`EncodeError::BufferSizeMismatch`] if `pixels.len()` is not exactly
/// `width * height * format.bytes_per_pixel()`, [`EncodeError::InvalidDensity`]
/// for `density_dpi: Some(0)`, [`EncodeError::LimitExceeded`] when `limits`
/// would be exceeded, and [`EncodeError::OutOfMemory`] if buffers cannot be
/// allocated.
///
/// # Examples
///
/// ```
/// use pdfc_jpeg::{EncodeLimits, EncodeOptions, PixelFormat, encode_progressive, read_info};
///
/// let rgb = vec![128u8; 16 * 16 * 3];
/// let jpeg = encode_progressive(
///     &rgb,
///     16,
///     16,
///     PixelFormat::Rgb8,
///     &EncodeOptions::default(),
///     &EncodeLimits::default(),
/// )?;
/// assert!(read_info(&jpeg)?.progressive);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn encode_progressive(
    pixels: &[u8],
    width: u32,
    height: u32,
    format: PixelFormat,
    options: &EncodeOptions,
    limits: &EncodeLimits,
) -> Result<Vec<u8>, EncodeError> {
    progressive_enc::encode_progressive(pixels, width, height, format, options, limits)
}

/// Returns a copy of `jpeg` whose JFIF density is `dpi` × `dpi` dots per inch.
///
/// If a JFIF APP0 segment exists among the header segments, its units and
/// densities are rewritten in place; otherwise a JFIF 1.01 APP0 segment is
/// inserted directly after SOI. All other bytes are preserved.
///
/// # Errors
///
/// Returns [`ParseError::InvalidDensity`] for `dpi == 0`,
/// [`ParseError::NotJpeg`] if the data does not start with SOI, and
/// [`ParseError::Truncated`] or [`ParseError::InvalidSegmentLength`] if a
/// header segment is malformed.
///
/// # Examples
///
/// ```
/// let minimal = [0xFF, 0xD8, 0xFF, 0xD9];
/// let out = pdfc_jpeg::set_density(&minimal, 150)?;
/// assert_eq!(&out[6..11], b"JFIF\0");
/// # Ok::<(), pdfc_jpeg::ParseError>(())
/// ```
pub fn set_density(jpeg: &[u8], dpi: u16) -> Result<Vec<u8>, ParseError> {
    density::set_density(jpeg, dpi)
}

/// Reads the first frame header (`SOFn`) of a JPEG and any Adobe APP14
/// transform flag before the first scan, without decoding image data.
///
/// # Errors
///
/// Returns [`ParseError::NotJpeg`] without a leading SOI marker,
/// [`ParseError::NoFrameHeader`] if no `SOFn` precedes the first scan or the
/// end of data, [`ParseError::InvalidFrameHeader`] for a malformed or
/// zero-sized frame, and [`ParseError::Truncated`] or
/// [`ParseError::InvalidSegmentLength`] if a segment before the frame header
/// is damaged.
pub fn read_info(jpeg: &[u8]) -> Result<JpegInfo, ParseError> {
    info::read_info(jpeg)
}

/// Decodes a JPEG file into pixels laid out as `options.format`.
///
/// Supports baseline and extended sequential and progressive Huffman-coded
/// frames with 8-bit samples, 1, 3 or 4 components, any sampling factors up
/// to 4×4, restart markers and a DNL-defined height. Damaged entropy-coded
/// data is concealed (see [`DecodedImage::warnings`]) unless
/// [`DecodeOptions::strict`] is set.
///
/// # Errors
///
/// Returns [`DecodeError::NotJpeg`] without a leading SOI marker,
/// [`DecodeError::Truncated`] if the data ends before the first scan,
/// [`DecodeError::Malformed`] for broken marker segments,
/// [`DecodeError::Unsupported`] for arithmetic coding, 12-bit samples and
/// the lossless and hierarchical processes,
/// [`DecodeError::LimitExceeded`] when [`DecodeOptions::limits`] would be
/// exceeded, [`DecodeError::InvalidOutputFormat`] for CMYK output of a
/// non-CMYK image, [`DecodeError::OutOfMemory`], and in strict mode
/// [`DecodeError::Corrupt`].
///
/// # Examples
///
/// ```
/// use pdfc_jpeg::{DecodeOptions, EncodeOptions, PixelFormat, decode, encode};
///
/// let jpeg = encode(&[90u8; 16 * 16 * 3], 16, 16, PixelFormat::Rgb8, &EncodeOptions::default())?;
/// let image = decode(&jpeg, &DecodeOptions::default())?;
/// assert_eq!((image.width, image.height, image.pixels.len()), (16, 16, 16 * 16 * 3));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn decode(jpeg: &[u8], options: &DecodeOptions) -> Result<DecodedImage, DecodeError> {
    decode::decode(jpeg, options)
}

/// Decodes a 12-bit Huffman-coded JPEG (`SOF1` extended sequential or `SOF2`
/// progressive) into [`Image16`] with sample values in `0..=4095`.
///
/// Keeps 8-bit [`decode`] callers unchanged: 8-bit frames are rejected with
/// [`DecodeError::Unsupported`], and baseline `SOF0` frames with 12-bit
/// precision are rejected with [`DecodeError::Malformed`]. Supports 1, 3 or 4
/// components, 8- and 16-bit quantization tables, arbitrary sampling factors up
/// to 4×4, restart intervals, DNL-defined heights, [`Scale`], [`Upsampling`],
/// [`OutputFormat`] and [`DecodeOptions::strict`].
///
/// # Errors
///
/// Returns [`DecodeError::NotJpeg`] without a leading SOI marker,
/// [`DecodeError::Truncated`] if the data ends before the first scan,
/// [`DecodeError::Malformed`] for broken marker segments or invalid `SOF0`
/// 12-bit headers, [`DecodeError::Unsupported`] for non-12-bit samples,
/// arithmetic coding and lossless or hierarchical processes,
/// [`DecodeError::LimitExceeded`] when [`DecodeOptions::limits`] would be
/// exceeded, [`DecodeError::InvalidOutputFormat`] for CMYK output of a
/// non-CMYK image, [`DecodeError::OutOfMemory`], and in strict mode
/// [`DecodeError::Corrupt`].
pub fn decode12(jpeg: &[u8], options: &DecodeOptions) -> Result<Image16, DecodeError> {
    decode::decode12(jpeg, options)
}

/// Reads the header and metadata of a JPEG file (dimensions, colour space,
/// sampling, EXIF orientation, ICC profile, density) without decoding the
/// image data. Works for every coding process, including those
/// [`decode`] does not support.
///
/// # Errors
///
/// As [`decode`], except that unsupported processes are not an error.
pub fn read_metadata(jpeg: &[u8], limits: &Limits) -> Result<Metadata, DecodeError> {
    decode::read_metadata(jpeg, limits)
}
