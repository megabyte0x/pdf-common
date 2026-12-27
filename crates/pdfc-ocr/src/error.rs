//! The error type shared by model loading, image decoding and recognition.

use std::fmt;

/// Why a model, an image or a recognition request was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OcrError {
    /// The data ended before a structure was complete; the message names it.
    Truncated(&'static str),
    /// A structure is internally inconsistent; the message names it.
    Invalid(&'static str),
    /// The data is valid but uses a feature this crate does not implement.
    Unsupported(&'static str),
    /// A size or count exceeds the caller's [`Limits`](crate::Limits).
    LimitExceeded {
        /// Which limit was hit.
        what: &'static str,
        /// The value found in the input.
        value: u64,
        /// The configured maximum.
        limit: u64,
    },
    /// The `.traineddata` container has no LSTM model component.
    MissingComponent(&'static str),
    /// A compressed image stream could not be inflated.
    Inflate(pdfc_flate::InflateError),
    /// A JPEG image could not be decoded.
    Jpeg(pdfc_jpeg::DecodeError),
}

impl OcrError {
    /// Checks `value <= limit`, naming the limit in the error.
    pub(crate) fn check_limit(what: &'static str, value: u64, limit: u64) -> Result<(), Self> {
        if value > limit {
            return Err(Self::LimitExceeded { what, value, limit });
        }
        Ok(())
    }
}

impl fmt::Display for OcrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated(what) => write!(f, "data ends inside {what}"),
            Self::Invalid(what) => write!(f, "invalid data: {what}"),
            Self::Unsupported(what) => write!(f, "unsupported feature: {what}"),
            Self::LimitExceeded { what, value, limit } => {
                write!(f, "{what} is {value}, over the limit of {limit}")
            }
            Self::MissingComponent(what) => write!(f, "model has no {what} component"),
            Self::Inflate(err) => write!(f, "compressed image data: {err}"),
            Self::Jpeg(err) => write!(f, "JPEG data: {err}"),
        }
    }
}

impl std::error::Error for OcrError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Inflate(err) => Some(err),
            Self::Jpeg(err) => Some(err),
            _ => None,
        }
    }
}

impl From<pdfc_flate::InflateError> for OcrError {
    fn from(err: pdfc_flate::InflateError) -> Self {
        Self::Inflate(err)
    }
}

impl From<pdfc_jpeg::DecodeError> for OcrError {
    fn from(err: pdfc_jpeg::DecodeError) -> Self {
        Self::Jpeg(err)
    }
}
