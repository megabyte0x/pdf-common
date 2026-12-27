//! Error type shared by the reader and the writer.

use std::fmt;

/// Why an archive could not be written or read.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ZipError {
    /// No end-of-central-directory record was found: not a ZIP archive.
    NotZip,
    /// A record or entry extends past the end of the data.
    Truncated,
    /// A structure is internally inconsistent; the message names it.
    InvalidArchive(&'static str),
    /// The archive spans several disks, which is not supported.
    MultiDisk,
    /// The entry uses a compression method other than 0 (stored) or 8 (deflate).
    UnsupportedMethod(u16),
    /// The entry is encrypted.
    Encrypted,
    /// The decompressed data does not match the recorded CRC-32.
    ChecksumMismatch {
        /// CRC-32 recorded in the central directory.
        expected: u32,
        /// CRC-32 of the extracted data.
        actual: u32,
    },
    /// The extracted size differs from the size recorded in the archive.
    SizeMismatch {
        /// Size recorded in the central directory.
        expected: u64,
        /// Size actually produced.
        actual: u64,
    },
    /// The entry is larger than the caller's limit.
    SizeLimitExceeded {
        /// Uncompressed size recorded for the entry.
        size: u64,
        /// The limit that was passed in.
        limit: u64,
    },
    /// The deflate stream of an entry is corrupt.
    Inflate(pdfc_flate::InflateError),
    /// The name is absolute, contains `..`, a backslash, a drive letter or
    /// NUL, or is empty (see [`is_safe_path`](crate::is_safe_path)).
    UnsafePath(String),
    /// An entry with this name was already added.
    DuplicateName(String),
    /// A name or comment is longer than the 65 535 bytes ZIP allows.
    FieldTooLong(&'static str),
    /// A [`DosDateTime`](crate::DosDateTime) field is out of range for the
    /// MS-DOS format (years 1980–2107).
    InvalidDateTime,
}

impl fmt::Display for ZipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotZip => f.write_str("not a ZIP archive: end of central directory not found"),
            Self::Truncated => f.write_str("ZIP archive is truncated"),
            Self::InvalidArchive(what) => write!(f, "invalid ZIP archive: {what}"),
            Self::MultiDisk => f.write_str("multi-disk ZIP archives are not supported"),
            Self::UnsupportedMethod(m) => write!(f, "unsupported ZIP compression method {m}"),
            Self::Encrypted => f.write_str("encrypted ZIP entries are not supported"),
            Self::ChecksumMismatch { expected, actual } => {
                write!(
                    f,
                    "CRC-32 mismatch: expected {expected:08x}, got {actual:08x}"
                )
            }
            Self::SizeMismatch { expected, actual } => {
                write!(
                    f,
                    "entry size mismatch: expected {expected} bytes, got {actual}"
                )
            }
            Self::SizeLimitExceeded { size, limit } => {
                write!(
                    f,
                    "entry of {size} bytes exceeds the limit of {limit} bytes"
                )
            }
            Self::Inflate(e) => write!(f, "corrupt deflate data: {e}"),
            Self::UnsafePath(name) => write!(f, "unsafe entry name {name:?}"),
            Self::DuplicateName(name) => write!(f, "duplicate entry name {name:?}"),
            Self::FieldTooLong(what) => write!(f, "{what} is longer than 65535 bytes"),
            Self::InvalidDateTime => f.write_str("date/time cannot be stored in MS-DOS format"),
        }
    }
}

impl std::error::Error for ZipError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Inflate(e) => Some(e),
            _ => None,
        }
    }
}

impl From<pdfc_flate::InflateError> for ZipError {
    fn from(e: pdfc_flate::InflateError) -> Self {
        Self::Inflate(e)
    }
}
