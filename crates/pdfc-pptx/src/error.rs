//! Error type of the presentation writer.

use std::fmt;

/// Why a presentation could not be built or written.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PptxError {
    /// A colour string is not `RRGGBB` (optionally with a leading `#`).
    InvalidColor(String),
    /// Image bytes are not a supported image or their header is corrupt;
    /// the message says what was wrong.
    InvalidImage(&'static str),
    /// A slide size is outside the range `PresentationML` allows
    /// (1 to 56 inches on each side).
    InvalidSlideSize {
        /// Requested width in EMU.
        width_emu: i64,
        /// Requested height in EMU.
        height_emu: i64,
    },
    /// A table's cells are inconsistent; the message says how.
    InvalidTable(&'static str),
    /// A chart's data is inconsistent; the message says how.
    InvalidChart(&'static str),
    /// A slide refers to a layout that was not defined in this presentation.
    UnknownLayout(usize),
    /// A slide fills a placeholder its layout does not have.
    UnknownPlaceholder(String),
    /// A hyperlink points at a slide number that does not exist.
    UnknownSlide(u32),
    /// Something other than shapes, images and tables was put on a master.
    UnsupportedOnMaster(&'static str),
    /// A configured [`Limits`](crate::Limits) value would be exceeded.
    LimitExceeded {
        /// Which limit.
        what: &'static str,
        /// Its configured value.
        limit: u64,
    },
    /// The ZIP container could not be written.
    Zip(pdfc_zip::ZipError),
}

impl fmt::Display for PptxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidColor(s) => write!(f, "invalid colour {s:?}: expected RRGGBB"),
            Self::InvalidImage(why) => write!(f, "invalid image: {why}"),
            Self::InvalidSlideSize {
                width_emu,
                height_emu,
            } => write!(
                f,
                "slide size {width_emu} x {height_emu} EMU is outside 914400..=51206400"
            ),
            Self::InvalidTable(why) => write!(f, "invalid table: {why}"),
            Self::InvalidChart(why) => write!(f, "invalid chart: {why}"),
            Self::UnknownLayout(id) => write!(f, "layout {id} was not defined"),
            Self::UnknownPlaceholder(name) => {
                write!(f, "the slide's layout has no placeholder named {name:?}")
            }
            Self::UnknownSlide(n) => write!(f, "hyperlink to slide {n}, which does not exist"),
            Self::UnsupportedOnMaster(what) => write!(f, "{what} cannot be placed on a master"),
            Self::LimitExceeded { what, limit } => {
                write!(f, "limit exceeded: at most {limit} {what}")
            }
            Self::Zip(e) => write!(f, "zip: {e}"),
        }
    }
}

impl std::error::Error for PptxError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Zip(e) => Some(e),
            _ => None,
        }
    }
}

impl From<pdfc_zip::ZipError> for PptxError {
    fn from(e: pdfc_zip::ZipError) -> Self {
        Self::Zip(e)
    }
}
