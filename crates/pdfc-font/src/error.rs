//! The error type shared by every parser, the layout engine and the
//! subsetter.

use std::fmt;

/// Why a font could not be read, laid out or subset.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FontError {
    /// A structure extends past the end of the data it lives in.
    Truncated,
    /// The data is not a font container this crate understands.
    UnknownFormat,
    /// A structure is internally inconsistent; the message names it.
    Invalid(&'static str),
    /// A required table is missing; the payload is its tag.
    MissingTable([u8; 4]),
    /// A valid but unsupported feature; the message names it.
    Unsupported(&'static str),
    /// A [`Limits`](crate::Limits) bound was hit; the message names it.
    LimitExceeded(&'static str),
    /// The glyph id is not below the font's glyph count.
    GlyphOutOfRange(u16),
    /// A zlib stream inside a WOFF file is corrupt.
    Inflate(pdfc_flate::InflateError),
    /// The Brotli stream inside a WOFF2 file is corrupt; the message names
    /// the defect.
    Brotli(&'static str),
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("font data is truncated"),
            Self::UnknownFormat => f.write_str("not a TrueType, OpenType, TTC, WOFF or WOFF2 font"),
            Self::Invalid(what) => write!(f, "invalid font data: {what}"),
            Self::MissingTable(tag) => {
                write!(
                    f,
                    "missing required table '{}'",
                    String::from_utf8_lossy(tag)
                )
            }
            Self::Unsupported(what) => write!(f, "unsupported font feature: {what}"),
            Self::LimitExceeded(what) => write!(f, "font limit exceeded: {what}"),
            Self::GlyphOutOfRange(id) => write!(f, "glyph id {id} is out of range"),
            Self::Inflate(e) => write!(f, "WOFF zlib data: {e}"),
            Self::Brotli(what) => write!(f, "WOFF2 Brotli data: {what}"),
        }
    }
}

impl std::error::Error for FontError {}

impl From<pdfc_flate::InflateError> for FontError {
    fn from(e: pdfc_flate::InflateError) -> Self {
        Self::Inflate(e)
    }
}

/// Shorthand used throughout the crate.
pub(crate) type Result<T> = core::result::Result<T, FontError>;
