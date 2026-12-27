//! The crate-wide error type.

use std::fmt;

use crate::object::ObjectId;

/// Everything that can go wrong while reading, decoding, decrypting or
/// writing a PDF.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// No `%PDF-` header was found in the first 1024 bytes of the input.
    Header,
    /// The input is not syntactically valid PDF at the given byte offset.
    Parse {
        /// Byte offset (from the start of the parsed buffer) where parsing failed.
        offset: usize,
        /// Short description of what was expected.
        reason: &'static str,
    },
    /// The cross-reference data is unusable and could not be rebuilt.
    Xref(&'static str),
    /// The requested object does not exist in the document.
    ObjectNotFound(ObjectId),
    /// An object had a different type than the caller asked for.
    ObjectType {
        /// The type the caller expected.
        expected: &'static str,
        /// The type that was actually found.
        found: &'static str,
    },
    /// A required dictionary key is missing.
    DictKey(String),
    /// A stream filter failed to decode its input.
    Filter {
        /// The filter name, e.g. `FlateDecode`.
        filter: &'static str,
        /// What went wrong.
        reason: &'static str,
    },
    /// A hard resource limit (nesting depth, object count, decoded size,
    /// ...) protecting against hostile input was exceeded.
    Limit(&'static str),
    /// Decryption failed: wrong password or corrupt encryption data.
    Decryption(&'static str),
    /// The document uses a feature this crate deliberately does not
    /// implement (for example a non-standard security handler).
    Unsupported(&'static str),
    /// The page tree is malformed.
    PageTree(&'static str),
    /// Writing the output failed.
    Io(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Header => f.write_str("missing %PDF- header"),
            Self::Parse { offset, reason } => {
                write!(f, "PDF syntax error at byte {offset}: {reason}")
            }
            Self::Xref(reason) => write!(f, "cross-reference error: {reason}"),
            Self::ObjectNotFound((number, generation)) => {
                write!(f, "object {number} {generation} R not found")
            }
            Self::ObjectType { expected, found } => {
                write!(f, "expected a {expected} object, found {found}")
            }
            Self::DictKey(key) => write!(f, "missing dictionary key /{key}"),
            Self::Filter { filter, reason } => write!(f, "{filter} decode error: {reason}"),
            Self::Limit(what) => write!(f, "resource limit exceeded: {what}"),
            Self::Decryption(reason) => write!(f, "decryption failed: {reason}"),
            Self::Unsupported(what) => write!(f, "unsupported PDF feature: {what}"),
            Self::PageTree(reason) => write!(f, "invalid page tree: {reason}"),
            Self::Io(error) => write!(f, "I/O error: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// Shorthand for `Result<T, pdfc_core::Error>`.
pub type Result<T, E = Error> = std::result::Result<T, E>;
