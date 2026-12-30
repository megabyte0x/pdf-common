//! Brotli (RFC 7932, "Brotli Compressed Data Format") written from the
//! specification: a decoder with the large window of RFC 9841, and an
//! encoder.
//!
//! PDF uses Brotli in the `BrotliDecode` stream filter and WOFF2 uses it
//! for font tables. The stream is the bare format of RFC 7932 in both: no
//! framing and no shared dictionary beyond the one the format builds in.
//!
//! ```
//! let text = b"the same words, the same words, the same words".repeat(8);
//! let packed = pdfc_brotli::compress(&text);
//! assert!(packed.len() < text.len() / 4);
//! assert_eq!(pdfc_brotli::decompress(&packed, text.len()).unwrap(), text);
//! ```
//!
//! # Limits
//!
//! Input is untrusted. The caller caps the decoded size; every size and
//! count in a stream is checked, and a work budget bounds the time spent
//! on streams that decode many prefix codes or emit empty dictionary
//! words. Nothing here panics on malformed input.

mod bits;
mod decode;
mod encode;
mod huffman;
mod tables;
mod transform;

pub use decode::{decompress, decompress_large_window};
pub use encode::compress;

/// Why a Brotli stream could not be decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BrotliError {
    /// The stream ends before its last meta-block does.
    Truncated,
    /// The stream breaks a rule of the format; the message names it.
    Invalid(&'static str),
    /// The output would be larger than the caller allows, or decoding
    /// would take more work than the budget allows; the message says
    /// which.
    LimitExceeded(&'static str),
}

impl std::fmt::Display for BrotliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => f.write_str("brotli stream is truncated"),
            Self::Invalid(what) => write!(f, "invalid brotli stream: {what}"),
            Self::LimitExceeded(what) => write!(f, "brotli limit exceeded: {what}"),
        }
    }
}

impl std::error::Error for BrotliError {}

/// The result of this crate's functions.
pub type Result<T> = std::result::Result<T, BrotliError>;
