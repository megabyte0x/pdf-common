//! Error types returned by the decoder and the encoders.

use std::fmt;

/// Why a WebP file could not be decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeError {
    /// The data ended before the structure being read was complete.
    Truncated,
    /// The data is not a WebP file (no `RIFF....WEBP` header).
    NotWebp,
    /// The file is structurally invalid; the text names the defect.
    Malformed(&'static str),
    /// The file uses a feature this decoder does not implement.
    Unsupported(&'static str),
    /// Decoding would exceed one of the configured [`Limits`](crate::Limits).
    LimitExceeded(&'static str),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("WebP data is truncated"),
            Self::NotWebp => f.write_str("not a WebP file"),
            Self::Malformed(what) => write!(f, "malformed WebP data: {what}"),
            Self::Unsupported(what) => write!(f, "unsupported WebP feature: {what}"),
            Self::LimitExceeded(what) => write!(f, "WebP decode limit exceeded: {what}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Why an image could not be encoded.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// Width or height is zero or above the format limit (16,383 lossy or 16,384 lossless).
    InvalidDimensions {
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
    },
    /// The pixel buffer length does not match `width * height * bytes_per_pixel`.
    BufferSizeMismatch {
        /// Length implied by the dimensions and pixel layout.
        expected: usize,
        /// Length of the buffer that was passed in.
        actual: usize,
    },
    /// Animation parameters or frame placement violate the WebP specification.
    InvalidAnimation(&'static str),
    /// Encoding would exceed one of the configured [`Limits`](crate::Limits).
    LimitExceeded(&'static str),
    /// The encoded data would not fit in a VP8 partition or RIFF container.
    TooLarge,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions { width, height } => write!(
                f,
                "invalid image dimensions {width}x{height} (each must be 1..=16384)"
            ),
            Self::BufferSizeMismatch { expected, actual } => {
                write!(f, "pixel buffer has {actual} bytes, expected {expected}")
            }
            Self::InvalidAnimation(what) => write!(f, "invalid WebP animation: {what}"),
            Self::LimitExceeded(what) => write!(f, "WebP encode limit exceeded: {what}"),
            Self::TooLarge => f.write_str("encoded image is too large for WebP"),
        }
    }
}

impl std::error::Error for EncodeError {}
