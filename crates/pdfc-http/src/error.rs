//! Error types.

use std::fmt;
use std::io;

/// Why a request could not be read. Each maps to the response status a
/// server sends before closing the connection ([`ParseError::status`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseError {
    /// The request violates the HTTP/1.1 grammar or its framing rules; the
    /// message names the part. Status 400.
    Malformed(&'static str),
    /// The request line is longer than
    /// [`Limits::request_line_bytes_max`](crate::Limits::request_line_bytes_max).
    /// Status 414.
    RequestLineTooLong,
    /// The head is larger than
    /// [`Limits::head_bytes_max`](crate::Limits::head_bytes_max). Status 431.
    HeadTooLarge,
    /// More header fields than
    /// [`Limits::header_count_max`](crate::Limits::header_count_max).
    /// Status 431.
    TooManyHeaders,
    /// The body is larger than
    /// [`Limits::body_bytes_max`](crate::Limits::body_bytes_max). Status 413.
    BodyTooLarge,
    /// A protocol version other than HTTP/1.0 or HTTP/1.1. Status 505.
    UnsupportedVersion,
    /// A transfer coding other than a single `chunked`. Status 501.
    UnsupportedTransferEncoding,
    /// An `Expect` value other than `100-continue`. Status 417.
    ExpectationFailed,
    /// The client did not send the head or the body in time. Status 408.
    Timeout,
}

impl ParseError {
    /// The status code to answer with.
    #[must_use]
    pub fn status(self) -> u16 {
        match self {
            Self::Malformed(_) => 400,
            Self::RequestLineTooLong => 414,
            Self::HeadTooLarge | Self::TooManyHeaders => 431,
            Self::BodyTooLarge => 413,
            Self::UnsupportedVersion => 505,
            Self::UnsupportedTransferEncoding => 501,
            Self::ExpectationFailed => 417,
            Self::Timeout => 408,
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(part) => write!(f, "malformed request: {part}"),
            Self::RequestLineTooLong => f.write_str("request line too long"),
            Self::HeadTooLarge => f.write_str("request head too large"),
            Self::TooManyHeaders => f.write_str("too many header fields"),
            Self::BodyTooLarge => f.write_str("request body too large"),
            Self::UnsupportedVersion => f.write_str("unsupported HTTP version"),
            Self::UnsupportedTransferEncoding => f.write_str("unsupported transfer coding"),
            Self::ExpectationFailed => f.write_str("unsupported expectation"),
            Self::Timeout => f.write_str("request not received in time"),
        }
    }
}

impl std::error::Error for ParseError {}

/// Why a server could not start.
#[derive(Debug)]
#[non_exhaustive]
pub enum ServerError {
    /// The [`ServerConfig`](crate::ServerConfig) failed
    /// [`ServerConfig::is_valid`](crate::ServerConfig::is_valid).
    InvalidConfig,
    /// Binding, reading the bound address or starting a thread failed.
    Io(io::Error),
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig => f.write_str("invalid server configuration"),
            Self::Io(error) => write!(f, "server I/O error: {error}"),
        }
    }
}

impl std::error::Error for ServerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidConfig => None,
            Self::Io(error) => Some(error),
        }
    }
}

impl From<io::Error> for ServerError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_and_messages() {
        assert_eq!(ParseError::Malformed("x").status(), 400);
        assert_eq!(ParseError::TooManyHeaders.status(), 431);
        assert_eq!(
            ParseError::Timeout.to_string(),
            "request not received in time"
        );
        let error = ServerError::from(io::Error::other("boom"));
        assert!(error.to_string().contains("boom"));
        assert!(std::error::Error::source(&error).is_some());
    }
}
