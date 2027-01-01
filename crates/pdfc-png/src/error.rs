//! Error types for decoding and encoding.

use core::fmt;

use pdfc_flate::InflateError;

/// Why a PNG or APNG file could not be decoded.
///
/// Every variant describes malformed or unsupported input, or a limit set
/// by the caller; decoding never panics on untrusted data.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeError {
    /// The file does not start with the eight-byte PNG signature.
    NotPng,
    /// The file ended in the middle of a chunk, or before any image data.
    UnexpectedEof,
    /// A chunk's CRC-32 does not match its type and data.
    CrcMismatch {
        /// Type of the damaged chunk, such as `*b"IDAT"`.
        chunk: [u8; 4],
    },
    /// A chunk declares a length above 2^31 - 1 bytes or past the end of
    /// the file.
    ChunkTooLong,
    /// A critical chunk this decoder does not know (its type's first letter
    /// is upper case), which the specification says must stop decoding.
    UnknownCriticalChunk([u8; 4]),
    /// The `IHDR` chunk is missing, misplaced or holds invalid values.
    InvalidHeader(&'static str),
    /// A critical or animation chunk is malformed or out of order.
    InvalidChunk {
        /// Type of the offending chunk.
        chunk: [u8; 4],
        /// What is wrong with it.
        reason: &'static str,
    },
    /// An indexed-colour image has no `PLTE` chunk before its image data.
    MissingPalette,
    /// The file has no `IDAT` chunk.
    MissingImageData,
    /// The zlib stream of the image data is malformed.
    Inflate(InflateError),
    /// The decompressed image data is shorter or longer than the image
    /// dimensions require.
    ImageDataSize {
        /// Bytes the dimensions require.
        expected_bytes: usize,
        /// Bytes found (a lower bound when there is too much data).
        actual_bytes: usize,
    },
    /// A scanline starts with a filter type other than 0 to 4.
    InvalidFilter(u8),
    /// A limit in [`crate::Limits`] would be exceeded; the name says which.
    LimitExceeded(&'static str),
    /// The requested operation does not apply to this image.
    Unsupported(&'static str),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotPng => f.write_str("not a PNG file (bad signature)"),
            Self::UnexpectedEof => f.write_str("PNG data ended unexpectedly"),
            Self::CrcMismatch { chunk } => {
                write!(f, "CRC mismatch in {} chunk", ChunkName(*chunk))
            }
            Self::ChunkTooLong => f.write_str("chunk length exceeds the file or 2^31 - 1"),
            Self::UnknownCriticalChunk(chunk) => {
                write!(f, "unknown critical chunk {}", ChunkName(*chunk))
            }
            Self::InvalidHeader(reason) => write!(f, "invalid IHDR: {reason}"),
            Self::InvalidChunk { chunk, reason } => {
                write!(f, "invalid {} chunk: {reason}", ChunkName(*chunk))
            }
            Self::MissingPalette => f.write_str("indexed-colour image without a PLTE chunk"),
            Self::MissingImageData => f.write_str("no IDAT chunk"),
            Self::Inflate(error) => write!(f, "image data: {error}"),
            Self::ImageDataSize {
                expected_bytes,
                actual_bytes,
            } => write!(
                f,
                "image data has {actual_bytes} bytes, dimensions require {expected_bytes}"
            ),
            Self::InvalidFilter(filter) => write!(f, "invalid scanline filter type {filter}"),
            Self::LimitExceeded(limit) => write!(f, "limit exceeded: {limit}"),
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
        }
    }
}

impl std::error::Error for DecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Inflate(error) => Some(error),
            _ => None,
        }
    }
}

impl From<InflateError> for DecodeError {
    fn from(error: InflateError) -> Self {
        Self::Inflate(error)
    }
}

/// Why an image could not be encoded. Each variant names an argument or
/// option that is inconsistent; encoding never panics on caller data.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// Width or height is zero or above 2^31 - 1.
    InvalidDimensions,
    /// The colour type does not allow the bit depth.
    InvalidColorDepth,
    /// The pixel buffer's length does not match the dimensions and format.
    BufferSize {
        /// Bytes the dimensions and format require.
        expected_bytes: usize,
        /// Bytes given.
        actual_bytes: usize,
    },
    /// The palette is missing, empty, longer than 256 entries or longer
    /// than the bit depth can index.
    InvalidPalette(&'static str),
    /// The transparency option does not match the colour type.
    InvalidTransparency(&'static str),
    /// A metadata entry cannot be written (bad keyword, non-Latin-1 text
    /// in a Latin-1 chunk, and so on).
    InvalidMetadata(&'static str),
    /// An animation's structure, frame geometry or control data is invalid.
    InvalidAnimation(&'static str),
    /// A limit in [`crate::Limits`] would be exceeded; the name says which.
    LimitExceeded(&'static str),
    /// The requested encoding profile is not supported.
    Unsupported(&'static str),
    /// The image would need more memory than this platform can address.
    TooLarge,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions => f.write_str("width and height must be 1 to 2^31 - 1"),
            Self::InvalidColorDepth => f.write_str("colour type does not allow this bit depth"),
            Self::BufferSize {
                expected_bytes,
                actual_bytes,
            } => write!(
                f,
                "pixel buffer has {actual_bytes} bytes, expected {expected_bytes}"
            ),
            Self::InvalidPalette(reason) => write!(f, "invalid palette: {reason}"),
            Self::InvalidTransparency(reason) => write!(f, "invalid transparency: {reason}"),
            Self::InvalidMetadata(reason) => write!(f, "invalid metadata: {reason}"),
            Self::InvalidAnimation(reason) => write!(f, "invalid animation: {reason}"),
            Self::LimitExceeded(limit) => write!(f, "limit exceeded: {limit}"),
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
            Self::TooLarge => f.write_str("image too large for this platform"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// Why an image could not be encoded to a [`std::io::Write`] sink.
#[derive(Debug)]
#[non_exhaustive]
pub enum WriteError {
    /// The arguments, pixel buffer, palette, transparency or metadata were
    /// invalid.
    Encode(EncodeError),
    /// Writing to the destination failed.
    Io(std::io::Error),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Encode(error) => error.fmt(f),
            Self::Io(error) => write!(f, "failed to write PNG: {error}"),
        }
    }
}

impl std::error::Error for WriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Encode(error) => Some(error),
            Self::Io(error) => Some(error),
        }
    }
}

impl From<EncodeError> for WriteError {
    fn from(error: EncodeError) -> Self {
        Self::Encode(error)
    }
}

impl From<std::io::Error> for WriteError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// Formats a chunk type as text when it is ASCII, as hex bytes otherwise.
struct ChunkName([u8; 4]);

impl fmt::Display for ChunkName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.iter().all(u8::is_ascii_alphabetic) {
            for &byte in &self.0 {
                write!(f, "{}", char::from(byte))?;
            }
            Ok(())
        } else {
            write!(
                f,
                "{:02x}{:02x}{:02x}{:02x}",
                self.0[0], self.0[1], self.0[2], self.0[3]
            )
        }
    }
}
