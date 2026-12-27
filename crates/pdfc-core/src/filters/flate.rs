//! `FlateDecode` on top of `pdfc-flate`.

use pdfc_flate::InflateOptions;

use crate::error::{Error, Result};

/// Inflates zlib (or, as a fallback, raw DEFLATE) data.
///
/// Real-world PDFs frequently carry a wrong Adler-32 checksum or are cut
/// short, so the checksum is not enforced and a truncated stream yields the
/// bytes decoded so far. The output cap is always enforced.
pub(super) fn decode(input: &[u8], max_output: usize) -> Result<Vec<u8>> {
    let options = InflateOptions {
        max_output,
        verify_checksum: false,
        allow_truncated: true,
    };
    match pdfc_flate::zlib_decompress_with(input, &options) {
        Ok(data) => Ok(data),
        Err(zlib_error) => {
            // Some producers omit the two-byte zlib header.
            if let Ok(data) = pdfc_flate::inflate_with(input, &options) {
                return Ok(data);
            }
            if is_limit_error(zlib_error) {
                Err(Error::Limit("decoded stream size"))
            } else {
                Err(Error::Filter {
                    filter: "FlateDecode",
                    reason: "corrupt deflate data",
                })
            }
        }
    }
}

fn is_limit_error(error: pdfc_flate::InflateError) -> bool {
    matches!(error, pdfc_flate::InflateError::OutputLimitExceeded)
}
