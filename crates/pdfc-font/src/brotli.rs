//! The Brotli decoder that WOFF2 needs: `pdfc-brotli`'s, with this
//! crate's error type.

use crate::error::{FontError, Result};

/// Decompresses a complete Brotli stream (RFC 7932), failing with
/// [`FontError::LimitExceeded`] if the output would exceed `max_output`
/// bytes.
///
/// # Errors
///
/// [`FontError::Truncated`] when the stream ends early,
/// [`FontError::Invalid`] for malformed streams and
/// [`FontError::LimitExceeded`] for oversized output or excessive work.
pub fn decompress(data: &[u8], max_output: usize) -> Result<Vec<u8>> {
    pdfc_brotli::decompress(data, max_output).map_err(|error| match error {
        pdfc_brotli::BrotliError::Truncated => FontError::Truncated,
        pdfc_brotli::BrotliError::LimitExceeded(what) => FontError::LimitExceeded(what),
        pdfc_brotli::BrotliError::Invalid(what) => FontError::Invalid(what),
        _ => FontError::Invalid("brotli stream"),
    })
}
