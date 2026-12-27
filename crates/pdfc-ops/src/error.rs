//! The error type of the document-editing operations.

use std::fmt;

/// Why an editing operation failed.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OpsError {
    /// The input is not a usable PDF, or the request is invalid (an empty
    /// selection, a page number out of range, a malformed range ...).
    Invalid(String),
    /// The input uses a feature the operation does not handle (for example
    /// it is encrypted and no working password was given).
    Unsupported(&'static str),
    /// A resource limit protecting against hostile input was exceeded.
    Limit(&'static str),
    /// The supplied password opens neither as the user nor as the owner password.
    Password,
}

impl fmt::Display for OpsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => f.write_str(message),
            Self::Unsupported(message) => write!(f, "unsupported: {message}"),
            Self::Limit(message) => write!(f, "limit exceeded: {message}"),
            Self::Password => f.write_str("incorrect password"),
        }
    }
}

impl std::error::Error for OpsError {}

impl From<pdfc_core::Error> for OpsError {
    fn from(error: pdfc_core::Error) -> Self {
        match error {
            pdfc_core::Error::Unsupported(what) => Self::Unsupported(what),
            pdfc_core::Error::Decryption(_) => Self::Unsupported("encrypted document"),
            pdfc_core::Error::Limit(what) => Self::Limit(what),
            other => Self::Invalid(other.to_string()),
        }
    }
}

/// Shorthand for `Result<T, OpsError>`.
pub type OpsResult<T> = Result<T, OpsError>;

/// Builds an [`OpsError::Invalid`].
pub(crate) fn invalid(message: impl Into<String>) -> OpsError {
    OpsError::Invalid(message.into())
}
