//! Error types returned by the encoder and the header parser.

use std::fmt;

/// Why [`encode`](crate::encode) refused or failed to produce a JPEG.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// Width or height is zero or larger than 65 535 (the JPEG frame limit).
    InvalidDimensions {
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
    },
    /// `width * height` exceeds [`MAX_PIXELS`](crate::MAX_PIXELS).
    TooManyPixels {
        /// Requested pixel count.
        pixels: u64,
    },
    /// The pixel buffer length does not match `width * height * bytes_per_pixel`.
    BufferSizeMismatch {
        /// Length implied by the dimensions and pixel format.
        expected: usize,
        /// Length of the buffer that was passed in.
        actual: usize,
    },
    /// `density_dpi` was `Some(0)`; JFIF densities must be non-zero.
    InvalidDensity,
    /// The image or its working buffers exceed an [`EncodeLimits`](crate::EncodeLimits) setting.
    LimitExceeded(&'static str),
    /// Memory for the output or intermediate buffers could not be reserved.
    OutOfMemory,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions { width, height } => {
                write!(
                    f,
                    "invalid image dimensions {width}x{height} (each must be 1..=65535)"
                )
            }
            Self::TooManyPixels { pixels } => write!(
                f,
                "image has {pixels} pixels, more than the limit of {}",
                crate::MAX_PIXELS
            ),
            Self::BufferSizeMismatch { expected, actual } => {
                write!(f, "pixel buffer has {actual} bytes, expected {expected}")
            }
            Self::InvalidDensity => f.write_str("JFIF density must be non-zero"),
            Self::LimitExceeded(what) => write!(f, "JPEG exceeds an encoding limit: {what}"),
            Self::OutOfMemory => f.write_str("could not allocate memory for the encoded image"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// Why a JPEG byte stream could not be parsed or rewritten.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseError {
    /// The data does not start with the SOI marker `FF D8`.
    NotJpeg,
    /// The data ended in the middle of a marker segment.
    Truncated,
    /// A marker segment declares a length below the minimum of 2.
    InvalidSegmentLength {
        /// Byte offset of the segment's `FF` marker prefix.
        offset: usize,
    },
    /// No `SOFn` (frame header) marker precedes the first scan or the end of data.
    NoFrameHeader,
    /// The frame header is too short or describes an impossible image
    /// (zero width or height, zero precision, or not 1..=4 components).
    InvalidFrameHeader,
    /// A density of zero was requested; JFIF densities must be non-zero.
    InvalidDensity,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotJpeg => f.write_str("not a JPEG: missing SOI marker"),
            Self::Truncated => f.write_str("JPEG data is truncated"),
            Self::InvalidSegmentLength { offset } => {
                write!(f, "invalid marker segment length at offset {offset}")
            }
            Self::NoFrameHeader => f.write_str("no JPEG frame header (SOFn) found"),
            Self::InvalidFrameHeader => f.write_str("invalid JPEG frame header"),
            Self::InvalidDensity => f.write_str("JFIF density must be non-zero"),
        }
    }
}

impl std::error::Error for ParseError {}

/// Why [`decode`](crate::decode) or [`read_metadata`](crate::read_metadata)
/// could not produce a result.
///
/// Damage inside the entropy-coded data is not an error unless
/// [`DecodeOptions::strict`](crate::DecodeOptions::strict) is set: the decoder
/// then resynchronizes at the next restart marker or fills the rest of the
/// image with grey, and counts the event in
/// [`DecodedImage::warnings`](crate::DecodedImage::warnings).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeError {
    /// The data does not start with the SOI marker `FF D8`.
    NotJpeg,
    /// The data ended before the frame header or the first scan.
    Truncated,
    /// A marker segment is malformed; the text names the problem.
    Malformed(&'static str),
    /// The file uses a feature this decoder does not implement; the text
    /// names it (for example arithmetic coding or 12-bit samples).
    Unsupported(&'static str),
    /// The image exceeds a [`Limits`](crate::Limits) setting; the text names it.
    LimitExceeded(&'static str),
    /// The entropy-coded data is damaged (only reported in strict mode).
    Corrupt(&'static str),
    /// The requested output format cannot be produced from this image.
    InvalidOutputFormat,
    /// Memory for the coefficients or the output could not be reserved.
    OutOfMemory,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotJpeg => f.write_str("not a JPEG: missing SOI marker"),
            Self::Truncated => f.write_str("JPEG data ends before the image data"),
            Self::Malformed(what) => write!(f, "malformed JPEG: {what}"),
            Self::Unsupported(what) => write!(f, "unsupported JPEG feature: {what}"),
            Self::LimitExceeded(what) => write!(f, "JPEG exceeds a decoding limit: {what}"),
            Self::Corrupt(what) => write!(f, "corrupt JPEG data: {what}"),
            Self::InvalidOutputFormat => {
                f.write_str("CMYK output needs a 4-component (CMYK or YCCK) image")
            }
            Self::OutOfMemory => f.write_str("could not allocate memory for the decoded image"),
        }
    }
}

impl std::error::Error for DecodeError {}
